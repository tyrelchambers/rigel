#!/usr/bin/env node
// PreToolUse hook for every `claude` turn the assistant runs (chat and cases).
// Reads a tool-call JSON on stdin and decides one Bash command under the
// operator policy (operatorPolicy.ts): the assistant has full access, so a
// command runs unless it is on the fixed floor (always waits for the operator's
// yes), can't run headless, or is the same change repeated past the loop guard.
// Before an allowed change runs, the resources it names are snapshotted and the
// change is journaled (journal.ts) so the agent can audit it and offer a revert.
// Wired via --settings in principles.ts (matcher: Bash).
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { decideOperator, floorReason, mutationKey, mutationTargets, type MutationTarget } from "./operatorPolicy.js";
import { appendFloorAsk, appendJournal, recentCount, spoolDir, writeSnapshot, type JournalSnapshot } from "./journal.js";

export interface HookDecision {
  permissionDecision: "allow" | "deny";
  permissionDecisionReason: string;
}

export interface HookDeps {
  now(): number;
  /** How many times this same change ran inside the loop-guard window. */
  recentCount(key: string, now: number): number;
  /** The live YAML of a resource, or null when it can't be read. */
  snapshot(target: MutationTarget): string | null;
  /** Store a snapshot, returning the file name it was saved under. */
  writeSnapshot(at: number, index: number, yaml: string): string;
  journal(entry: { at: number; command: string; key: string; origin: string; snapshots: JournalSnapshot[] }): void;
  /** Note a refused floor command, so a later yes can be matched to it. */
  floorAsk?(ask: { at: number; key: string; origin: string }): void;
  /** What the assistant is doing right now (a case id or `chat:<thread>`). */
  origin: string;
}

/** A Secret's snapshot would copy its values into the backups ConfigMap. */
const isSecret = (kind: string): boolean => /^secrets?$/i.test(kind.split(".")[0]!);

/** Decide one Bash command and, for an allowed change, snapshot and journal it.
 *  A snapshot or journal failure never blocks the change: it only costs the undo. */
export function decide(command: string, deps: HookDeps): HookDecision {
  const now = deps.now();
  const key = mutationKey(command);
  let recent = 0;
  try {
    recent = deps.recentCount(key, now);
  } catch {
    recent = 0;
  }
  const verdict = decideOperator(command, recent);
  if (verdict.decision === "allow" && verdict.mutation) {
    try {
      const snapshots: JournalSnapshot[] = [];
      mutationTargets(command).forEach((target, i) => {
        if (isSecret(target.kind)) return;
        const yaml = deps.snapshot(target);
        if (yaml) snapshots.push({ ...target, file: deps.writeSnapshot(now, i, yaml) });
      });
      deps.journal({ at: now, command, key, origin: deps.origin, snapshots });
    } catch {
      // never let bookkeeping stop a fix
    }
  }
  if (verdict.decision === "deny" && floorReason(command)) {
    try {
      deps.floorAsk?.({ at: now, key, origin: deps.origin });
    } catch {
      // the refusal stands either way
    }
  }
  return { permissionDecision: verdict.decision, permissionDecisionReason: verdict.reason };
}

function liveSnapshot(target: MutationTarget): string | null {
  const args = ["get", target.kind, target.name, "-o", "yaml"];
  if (target.namespace) args.push("-n", target.namespace);
  // The real binary when running behind the PATH shim, so a snapshot is one hop.
  const res = spawnSync(process.env.RIGEL_REAL_KUBECTL || "kubectl", args, { encoding: "utf8", timeout: 10_000, maxBuffer: 4 * 1024 * 1024 });
  return res.status === 0 && res.stdout ? res.stdout : null;
}

/** The hook's real IO: the spool directory and a live `kubectl get`. */
export function realDeps(): HookDeps {
  const dir = spoolDir();
  return {
    now: () => Date.now(),
    recentCount: (key, now) => recentCount(dir, key, now),
    snapshot: liveSnapshot,
    writeSnapshot: (at, index, yaml) => writeSnapshot(dir, at, index, yaml),
    journal: (entry) => appendJournal(dir, entry),
    floorAsk: (ask) => appendFloorAsk(dir, ask),
    origin: process.env.RIGEL_ORIGIN || "chat",
  };
}

function emit(d: HookDecision): void {
  process.stdout.write(
    JSON.stringify({
      hookSpecificOutput: { hookEventName: "PreToolUse", ...d },
    }),
  );
}

export async function main(): Promise<void> {
  let raw = "";
  for await (const chunk of process.stdin) raw += chunk;
  let input: any;
  try {
    input = JSON.parse(raw);
  } catch {
    return; // unparseable → defer to normal flow
  }
  if (input?.tool_name !== "Bash") return;
  const command: unknown = input?.tool_input?.command;
  if (typeof command !== "string" || command.trim() === "") {
    emit({ permissionDecision: "allow", permissionDecisionReason: "no command" });
    return;
  }
  emit(decide(command, realDeps()));
}

/** True when THIS file is the process entry (bundling-safe, mirrors guardedKubectl). */
export function isHookEntry(entryPath: string | undefined): boolean {
  return !!entryPath && /(?:^|[\\/])permissionHook\.(?:js|ts)$/.test(entryPath);
}

/** The command that runs this hook: node+tsx in dev, override in the image. */
export function hookRunnerCommand(): string {
  const entry = fileURLToPath(new URL("./permissionHook.ts", import.meta.url));
  return process.env.RIGEL_AGENT_HOOK_CMD || `node --import tsx '${entry}'`;
}

if (isHookEntry(process.argv[1])) {
  main().catch(() => {});
}
