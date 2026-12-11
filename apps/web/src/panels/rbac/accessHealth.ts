import type { HealthSummary } from "@/panels/components/health/tones";
import type { Grant, ListSubject, PolicyRule } from "./types";

export type PowerGroup = "anything" | "some" | "read" | "system";

export const POWER_GROUPS: { value: PowerGroup; label: string }[] = [
  { value: "anything", label: "Can change anything" },
  { value: "some", label: "Can change some things" },
  { value: "read", label: "Read only" },
  { value: "system", label: "System" },
];

const WRITE = new Set(["create", "update", "patch", "delete", "deletecollection", "*"]);
const READ = new Set(["get", "list", "watch", "*"]);
const ESCALATE = new Set(["escalate", "bind", "impersonate"]);
const RBAC = ["roles", "rolebindings", "clusterroles", "clusterrolebindings"];
const APPS = ["deployments", "statefulsets", "daemonsets", "replicasets", "pods", "jobs", "cronjobs"];
const SYSTEM_NAMESPACES = new Set(["kube-system", "kube-public", "kube-node-lease"]);

export const KIND_LABEL: Record<string, string> = { ServiceAccount: "Service account", User: "User", Group: "Group" };

const hits = (rule: PolicyRule, resources: string[]) =>
  (rule.resources ?? []).some((r) => r === "*" || resources.includes(r.split("/")[0]));
const can = (rule: PolicyRule, verbs: Set<string>) => (rule.verbs ?? []).some((v) => verbs.has(v));

/** Bound by Kubernetes or a controller for its own work. */
export function isSystemSubject(s: { kind: string; name: string; namespace?: string }): boolean {
  if (s.name.startsWith("system:")) return true;
  return s.kind === "ServiceAccount" && SYSTEM_NAMESPACES.has(s.namespace ?? "");
}

/** Whether rules let a subject do whatever it wants, including granting itself more. */
function unlimited(rules: PolicyRule[]): boolean {
  return rules.some(
    (r) => ((r.verbs ?? []).includes("*") && (r.resources ?? []).includes("*")) || can(r, ESCALATE) || (hits(r, RBAC) && can(r, WRITE)),
  );
}

export function powerOf(subject: ListSubject, grants: Grant[]): PowerGroup {
  if (isSystemSubject(subject)) return "system";
  const rules = grants.flatMap((g) => g.rules);
  if (unlimited(rules)) return "anything";
  if (rules.some((r) => can(r, WRITE))) return "some";
  return "read";
}

/** The binding that grants the most, to name a subject's role in one word. */
export function strongestGrant(grants: Grant[]): Grant | undefined {
  const score = (g: Grant) => (unlimited(g.rules) ? 3 : g.rules.some((r) => can(r, WRITE)) ? 2 : 1) * 10 + (g.scope.kind === "Cluster" ? 1 : 0);
  return [...grants].sort((a, b) => score(b) - score(a))[0];
}

/** "Cluster-wide" / "tools" / "3 namespaces" */
export function scopeText(grants: Grant[]): { text: string; namespace?: string } {
  if (grants.some((g) => g.scope.kind === "Cluster")) return { text: "Cluster-wide" };
  const nss = [...new Set(grants.map((g) => (g.scope.kind === "Namespaced" ? g.scope.namespace : "")))];
  return nss.length === 1 ? { text: nss[0], namespace: nss[0] } : { text: `${nss.length} namespaces` };
}

export interface Capability {
  area: string;
  text: string;
  /** The same, as a clause for a sentence: "read and change secrets in every namespace". */
  phrase: string;
  severity: "high" | "medium" | "low";
}

/** What a subject's rules let it do, in plain words, worst first. */
export function capabilities(grants: Grant[]): Capability[] {
  const out: Capability[] = [];
  const where = (gs: Grant[]) => (gs.some((g) => g.scope.kind === "Cluster") ? "in every namespace" : `in ${scopeText(gs).text}`);
  const with_ = (pred: (r: PolicyRule) => boolean) => grants.filter((g) => g.rules.some(pred));

  const rbacW = with_((r) => (hits(r, RBAC) && can(r, WRITE)) || can(r, ESCALATE));
  if (rbacW.length) out.push({ area: "Access rules", text: "Grant itself more access", phrase: "grant itself more access", severity: "high" });
  const secretW = with_((r) => hits(r, ["secrets"]) && can(r, WRITE));
  const secretR = with_((r) => hits(r, ["secrets"]) && can(r, READ));
  if (secretW.length) out.push({ area: "Secrets", text: `Read and change, ${where(secretW)}`, phrase: `read and change secrets ${where(secretW)}`, severity: "high" });
  else if (secretR.length) out.push({ area: "Secrets", text: `Read, ${where(secretR)}`, phrase: `read secrets ${where(secretR)}`, severity: "high" });
  const nsW = with_((r) => hits(r, ["namespaces"]) && can(r, WRITE));
  if (nsW.length) out.push({ area: "Namespaces", text: "Create and delete", phrase: "create and delete namespaces", severity: "high" });
  const nodesW = with_((r) => hits(r, ["nodes"]) && can(r, WRITE));
  if (nodesW.length) out.push({ area: "Nodes", text: "Change and remove", phrase: "change and remove nodes", severity: "high" });
  const exec = with_((r) => (r.resources ?? []).some((x) => x === "*" || x === "pods/exec") && can(r, new Set(["create", "*"])));
  if (exec.length) out.push({ area: "Shell into pods", text: `Run commands inside containers, ${where(exec)}`, phrase: `run commands inside containers ${where(exec)}`, severity: "medium" });
  const appsW = with_((r) => hits(r, APPS) && can(r, WRITE));
  const appsR = with_((r) => hits(r, APPS) && can(r, READ));
  if (appsW.length) out.push({ area: "Apps", text: `Create, change and delete, ${where(appsW)}`, phrase: `create, change and delete apps ${where(appsW)}`, severity: "medium" });
  else if (appsR.length) out.push({ area: "Apps", text: `View, ${where(appsR)}`, phrase: `view apps ${where(appsR)}`, severity: "low" });
  if (out.length === 0 && grants.some((g) => g.rules.length)) out.push({ area: "Other", text: "Limited access to specific resources", phrase: "use a few specific resources", severity: "low" });
  return out;
}

function sentenceList(items: string[]): string {
  if (items.length <= 1) return items[0] ?? "do anything";
  return `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
}

export function summarizeSubject(subject: ListSubject, grants: Grant[], usedBy: string[] = []): HealthSummary<PowerGroup> {
  const power = powerOf(subject, grants);
  const top = strongestGrant(grants);
  const role = top?.roleRef.name ?? "a role";
  if (power === "system") return { group: "system", tone: "inactive", status: null, reason: null, problem: null };
  if (power === "read") return { group: "read", tone: "ok", status: null, reason: null, problem: null };
  if (power === "some") return { group: "some", tone: "paused", status: null, reason: null, problem: null };

  const kind = KIND_LABEL[subject.kind] ?? subject.kind;
  const sa = subject.kind === "ServiceAccount";
  const caps = capabilities(grants).filter((c) => c.severity === "high");
  return {
    group: "anything",
    tone: "failing",
    status: "Can change anything",
    reason: sa ? `${kind} with ${role}${usedBy.length ? `, used by ${usedBy[0]}` : ""}` : `${kind} with ${role}`,
    // A person being an admin is a choice; an app being one is usually an accident.
    problem: sa
      ? {
          headline: "More access than an app usually needs",
          detail: `It can ${sentenceList(caps.slice(0, 3).map((c) => c.phrase))}. Apps usually only need to manage their own resources in their own namespace.`,
        }
      : null,
  };
}
