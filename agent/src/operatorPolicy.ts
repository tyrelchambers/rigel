/**
 * The operator's command policy. The assistant has full access to the cluster,
 * so this is not a permission model: every command runs, except the few on the
 * FIXED FLOOR below, which always wait for the operator's yes however sure the
 * model is. The floor is hard-coded on purpose. It is not a setting and nothing
 * in the cluster or a prompt can widen or narrow it; it exists so that one wrong
 * call by the model cannot destroy something that has no undo.
 *
 * Everything here is pure (string in, verdict out) so the PreToolUse hook that
 * enforces it stays trivially testable.
 */
import { BLOCKED_HINT, classifyTier } from "@rigel/k8s/src/kubectlPolicy.js";

/** Resource kinds whose deletion cannot be undone from a snapshot: the data, or
 *  everything inside, goes with them. Every spelling kubectl accepts. */
const FLOOR_KINDS = new Set([
  "pvc", "persistentvolumeclaim", "persistentvolumeclaims",
  "pv", "persistentvolume", "persistentvolumes",
  "ns", "namespace", "namespaces",
  "crd", "crds", "customresourcedefinition", "customresourcedefinitions",
  "no", "node", "nodes",
  // A CloudNativePG cluster owns its volumes; deleting it deletes the database.
  "cluster", "clusters",
]);

/** The assistant's own safeguards. A change to any of these waits for a yes. */
const OWN_RESOURCES = /\b(rigel-assistant|assistant-config|assistant-state|assistant-backups|assistant-claude-token|rigel-assistant-data|rigel-assistant-api)\b/;

/** SQL that destroys data, wherever it appears (psql through `kubectl exec`, a Job spec, …). */
const DESTRUCTIVE_SQL = /\b(drop\s+(database|schema|table|owned)|truncate(\s+table)?\s+\w)/i;

/** Flags whose value is the next token, so it is never mistaken for a resource. */
const VALUE_FLAGS = new Set([
  "-n", "--namespace", "-l", "--selector", "-o", "--output", "-f", "--filename", "-k", "--kustomize",
  "-c", "--container", "--type", "-p", "--patch", "--context", "--field-selector", "--grace-period",
  "--timeout", "--subresource", "--cascade", "--field-manager", "--kubeconfig", "--as", "--cluster", "--user",
  "--replicas", "--current-replicas", "--resource-version", "--to-revision", "--patch-file", "--dry-run",
]);

const KUBECTL_NAMES = new Set(["kubectl", "k"]);

function unquote(t: string): string {
  return t.replace(/^['"]+/, "").replace(/['"]+$/, "");
}

function segments(command: string): string[][] {
  // Command substitutions are scanned as segments of their own, like classifyTier.
  const inner = (command.match(/\$\(([^)]*)\)|`([^`]*)`/g) ?? []).map((m) => m.replace(/^\$\(|^`|\)$|`$/g, ""));
  return [command, ...inner]
    .flatMap((text) => text.split(/;|&&|\|\||\||\n/))
    .map((seg) => seg.trim().split(/\s+/).filter(Boolean).map(unquote))
    .filter((tokens) => tokens.length > 0);
}

interface Invocation {
  verb: string;
  /** Non-flag words after the verb, in order. */
  words: string[];
  flags: string[];
  namespace: string | null;
}

/** Every kubectl invocation in a command, found at any token position so a
 *  wrapper (`sh -c`, `xargs`, `timeout 30`) cannot hide one. */
export function kubectlInvocations(command: string): Invocation[] {
  const out: Invocation[] = [];
  for (const tokens of segments(command)) {
    for (let i = 0; i < tokens.length; i++) {
      if (!KUBECTL_NAMES.has(tokens[i]!)) continue;
      const words: string[] = [];
      const flags: string[] = [];
      let namespace: string | null = null;
      for (let j = i + 1; j < tokens.length; j++) {
        const t = tokens[j]!;
        if (KUBECTL_NAMES.has(t)) break; // the next invocation in this segment
        if (!t.startsWith("-")) {
          words.push(t);
          continue;
        }
        flags.push(t.split("=")[0]!);
        if (t.startsWith("--namespace=")) namespace = t.slice("--namespace=".length);
        else if (t.startsWith("-n=")) namespace = t.slice(3);
        if (VALUE_FLAGS.has(t)) {
          const value = tokens[++j];
          if ((t === "-n" || t === "--namespace") && value) namespace = value;
        }
      }
      const verb = words.shift();
      if (verb) out.push({ verb, words, flags, namespace });
    }
  }
  return out;
}

/** The kinds a `kubectl delete` names: `pvc data`, `pvc/data`, `pvc,pv`, or unknown. */
function deletedKinds(words: string[]): string[] {
  if (words.length === 0) return [];
  if (words.some((w) => w.includes("/"))) return words.filter((w) => w.includes("/")).map((w) => w.split("/")[0]!);
  return words[0]!.split(",");
}

const baseKind = (kind: string): string => kind.toLowerCase().split(".")[0]!;

/**
 * Why a command is on the fixed floor, or null when it is not. Fails toward the
 * floor: a delete whose target can't be read (a variable, a manifest file, a
 * sweep with --all) is treated as if it named the worst thing it could.
 */
export function floorReason(command: string): string | null {
  if (DESTRUCTIVE_SQL.test(command)) return "it runs SQL that drops or truncates data";
  for (const inv of kubectlInvocations(command)) {
    const mutates = classifyTier(`kubectl ${inv.verb} ${inv.words.join(" ")}`).tier !== "read";
    if (mutates && OWN_RESOURCES.test(inv.words.join(" "))) return "it changes the assistant's own safeguards";
    if (inv.verb !== "delete") continue;
    if (inv.flags.some((f) => f === "-f" || f === "--filename" || f === "-k" || f === "--kustomize")) {
      return "it deletes whatever a manifest file names, which can include volumes or namespaces";
    }
    if (inv.flags.some((f) => f === "--all" || f === "-A" || f === "--all-namespaces")) {
      return "it deletes every resource of a kind at once";
    }
    const kinds = deletedKinds(inv.words);
    if (kinds.length === 0) return "it deletes something the command itself doesn't name";
    if (kinds.some((k) => /[$`*?{]/.test(k))) return "it deletes a kind that can't be read from the command";
    const hit = kinds.find((k) => FLOOR_KINDS.has(baseKind(k)));
    if (hit) return `it deletes a ${baseKind(hit)}, which has no undo`;
  }
  return null;
}

export interface MutationTarget {
  kind: string;
  name: string;
  namespace: string | null;
}

const NODE_VERBS = new Set(["cordon", "uncordon", "drain", "taint"]);
const SUBCOMMAND_VERBS = new Set(["rollout", "set"]);
/** Verbs whose first words name live resources worth a snapshot before they change. */
const SNAPSHOT_VERBS = new Set(["delete", "patch", "scale", "annotate", "label", "replace", "autoscale", "rollout", "set", ...NODE_VERBS]);
const SNAPSHOT_MAX = 5;

/**
 * The live resources a command is about to change, so each can be snapshotted
 * first. Best effort: `apply -f`, selectors and helm name nothing this can read
 * (helm keeps its own release history), and those return no targets.
 */
export function mutationTargets(command: string): MutationTarget[] {
  const out: MutationTarget[] = [];
  for (const inv of kubectlInvocations(command)) {
    if (!SNAPSHOT_VERBS.has(inv.verb)) continue;
    let words = inv.words.filter((w) => !w.includes("=") && !/[$`*?{]/.test(w));
    if (SUBCOMMAND_VERBS.has(inv.verb)) {
      const sub = words[0];
      if (inv.verb === "rollout" && (sub === "status" || sub === "history")) continue;
      words = words.slice(1);
    }
    if (NODE_VERBS.has(inv.verb)) {
      if (words[0]) out.push({ kind: "node", name: words[0], namespace: null });
      continue;
    }
    const slashed = words.filter((w) => w.includes("/"));
    if (slashed.length > 0) {
      for (const w of slashed) {
        const [kind, name] = w.split("/");
        if (kind && name) out.push({ kind, name, namespace: inv.namespace });
      }
      continue;
    }
    const [kind, ...names] = words;
    if (!kind || kind.includes(",")) continue;
    for (const name of names) out.push({ kind, name, namespace: inv.namespace });
  }
  const seen = new Set<string>();
  return out.filter((t) => {
    const key = `${t.kind}/${t.namespace ?? ""}/${t.name}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  }).slice(0, SNAPSHOT_MAX);
}

const changes = (command: string): boolean => ["reversible", "destructive"].includes(classifyTier(command).tier);

function isDryRun(tokens: string[]): boolean {
  const flag = tokens.find((t) => t === "--dry-run" || t.startsWith("--dry-run="));
  return !!flag && !["none", "false"].includes(flag.split("=")[1] ?? "");
}

/** Does the command change the cluster at all? One whose every change is a dry
 *  run does not. */
export function isMutation(command: string): boolean {
  if (!changes(command)) return false;
  const changing = segments(command).filter((tokens) => changes(tokens.join(" ")));
  return changing.length === 0 || !changing.every(isDryRun);
}

/** A stable key for "the same change to the same thing", for the loop guard. */
export function mutationKey(command: string): string {
  const inv = kubectlInvocations(command).find((i) => classifyTier(`kubectl ${i.verb} ${i.words.join(" ")}`).tier !== "read");
  if (!inv) return command.trim().replace(/\s+/g, " ").slice(0, 200);
  return [inv.verb, inv.namespace ?? "", ...inv.words.filter((w) => !w.includes("="))].join(" ");
}

export const FLOOR_HINT = (why: string): string =>
  `This command is on the short fixed list that always waits for the operator's yes, because ${why}. ` +
  "Do NOT run it another way and do NOT work around it. " +
  "If you are talking with the operator: say in one or two lines exactly what you would run and what would be lost, and ask. " +
  "Only after they agree in a LATER message, emit a fenced ```action block " +
  '{"kind":"command","args":[<kubectl args WITHOUT the binary>],"label":"<short label>"} and it will run. ' +
  "If you are working a case on your own: finish your turn with a fenced ```ask block " +
  '{"question":"<what you want to do, what would be lost, and why>","command":[<kubectl args WITHOUT the binary>],"label":"<short label>"}.';

export const INTERACTIVE_HINT =
  "`kubectl edit` opens an editor and there is no terminal here. Make the same change with `kubectl patch`, `kubectl set` or `kubectl apply`.";

export const LOOP_HINT = (times: number): string =>
  `You have already made this same change ${times} times in the last hour and are about to make it again. ` +
  "Repeating it is not working. Stop, look for the real cause, and if you can't find it tell the operator what you tried.";

/** How many times the same change to the same resource may run in an hour. */
export const LOOP_GUARD_MAX = 3;
export const LOOP_GUARD_WINDOW_MS = 3_600_000;

export interface OperatorVerdict {
  decision: "allow" | "deny";
  reason: string;
  /** The command changes the cluster and is allowed: snapshot and journal it. */
  mutation: boolean;
}

/**
 * The whole decision for one Bash command. `recentSame` is how many times the
 * same change already ran inside the loop-guard window.
 */
export function decideOperator(command: string, recentSame = 0): OperatorVerdict {
  const { tier } = classifyTier(command);
  if (tier === "blocked") return { decision: "deny", reason: BLOCKED_HINT, mutation: false };
  if (kubectlInvocations(command).some((i) => i.verb === "edit")) return { decision: "deny", reason: INTERACTIVE_HINT, mutation: false };
  const floor = floorReason(command);
  if (floor) return { decision: "deny", reason: FLOOR_HINT(floor), mutation: false };
  const mutation = isMutation(command);
  if (mutation && recentSame >= LOOP_GUARD_MAX) return { decision: "deny", reason: LOOP_HINT(recentSame), mutation: false };
  return { decision: "allow", reason: mutation ? "change allowed; snapshot taken first" : "read", mutation };
}
