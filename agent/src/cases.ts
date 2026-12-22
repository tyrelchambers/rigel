/**
 * Cases: one piece of trouble the assistant is working, from first sign to
 * resolved. A case replaces the old one-shot pipeline (diagnose once, pick a fix
 * from a menu, forget): it keeps one conversation with the model for as long as
 * the problem lasts, so each turn starts from everything already found and tried.
 *
 * This file is the pure part: grouping incidents into cases, deciding which
 * cases need a turn, reading what a turn decided, and the prompts. index.ts does
 * the IO.
 */
import type { SuggestedAction } from "./action.js";
import { problemKey } from "./state.js";

export type CaseStatus =
  /** A turn is running or due. */
  | "working"
  /** Asked the operator something; holds until they answer or it clears. */
  | "waiting"
  /** Made a change or chose to look again later; `nextCheckAt` says when. */
  | "watching"
  /** The operator said to leave it. Holds its incidents so they don't reopen. */
  | "parked"
  /** Out of ideas after several turns; the operator has been told. */
  | "stuck"
  | "resolved";

export interface CaseRecord {
  id: string;
  title: string;
  /** `ns:<namespace>`, `node:<name>` or `cluster`. */
  scope: string;
  status: CaseStatus;
  openedAt: string;
  updatedAt: string;
  resolvedAt?: string;
  /** Detector fingerprints this case covers, newest first. */
  fingerprints: string[];
  /** The model session carrying the investigation, resumed each turn. */
  sessionId?: string;
  /** Turns taken so far. */
  turns: number;
  /** The last thing the assistant told the operator about this case. */
  report?: string;
  /** The open question, while `waiting`. */
  ask?: string;
  /** The pull request that fixes it, once one is open. */
  prUrl?: string;
  /** Epoch ms until which a fix in the source code may still come back. */
  fixUntil?: number;
  /** Epoch ms of the next look, while `working` or `watching`. */
  nextCheckAt?: number;
  /** Why the next look was scheduled, in the assistant's words. */
  checkNote?: string;
  /** Epoch ms since every fingerprint has been absent. */
  clearSince?: number;
  /** Epoch ms the operator last told this case what to do, until a turn acts on it. */
  steeredAt?: number;
  /** Changes made to the cluster while working it. */
  changes: number;
  /** What the operator said or did about it over chat, newest first. */
  notes?: string[];
  /** The last turn failed to run (model or credential error). */
  lastError?: string;
}

/** Turns one case may take before it tells the operator it is stuck. */
export const MAX_CASE_TURNS = 4;
/** How long after a turn the case waits before judging whether the fix held,
 *  and how long the incidents must stay gone before the case resolves. */
export const CASE_SETTLE_MS = 3 * 60_000;
/** Retry delay after a turn that failed to run. */
export const CASE_RETRY_MS = 5 * 60_000;
/** Longer than a fix Job is allowed to take. */
export const HANDOVER_MS = 90 * 60_000;
export const MAX_FOLLOWUP_MS = 24 * 3_600_000;
const MAX_FINGERPRINTS = 30;
const MAX_NOTES = 5;
const MAX_RESOLVED_KEPT = 20;
const REPORT_MAX = 1500;

export interface CaseIncident {
  fingerprint: string;
  incidentKind: string;
  namespace: string;
  name: string;
  /** One line: where, what, detail. */
  text: string;
}

export const isOpen = (c: CaseRecord): boolean => c.status !== "resolved";

/** Which case an incident belongs with: trouble in one namespace is usually one
 *  problem, and a node's trouble is its own. */
export function scopeOf(i: Pick<CaseIncident, "incidentKind" | "namespace" | "name">): string {
  if (i.incidentKind === "cordonedNode" || i.incidentKind === "nodeNotReady" || i.incidentKind === "nodePressure") return `node:${i.name}`;
  return i.namespace ? `ns:${i.namespace}` : "cluster";
}

function titleFor(scope: string, incidents: CaseIncident[]): string {
  const where = scope.startsWith("ns:") ? scope.slice(3) : scope.startsWith("node:") ? `node ${scope.slice(5)}` : "the cluster";
  if (incidents.length === 1) return incidents[0]!.text.slice(0, 120);
  return `${incidents.length} problems in ${where}`;
}

export function newCaseId(now: number, taken: ReadonlySet<string>): string {
  const base = `c-${now.toString(36)}`;
  let id = base;
  for (let n = 2; taken.has(id); n++) id = `${base}-${n}`;
  return id;
}

/**
 * Put newly confirmed incidents into cases. An incident already covered by an
 * open case changes nothing. Otherwise it joins the case being actively worked
 * for its scope (and brings its next look forward), or opens a new one. A case
 * that is waiting on the operator, parked or stuck does not absorb new trouble:
 * that would hide it behind a decision already made.
 */
export function assignIncidents(cases: CaseRecord[], confirmed: CaseIncident[], now: number): { cases: CaseRecord[]; opened: string[] } {
  const next = cases.map((c) => ({ ...c }));
  const ts = new Date(now).toISOString();
  const opened: string[] = [];
  const fresh = new Map<string, CaseIncident[]>();
  for (const inc of confirmed) {
    if (next.some((c) => isOpen(c) && c.fingerprints.includes(inc.fingerprint))) continue;
    // The same logged error from a new pod is the same problem, whatever its case
    // is waiting for: every rollout and every replica would otherwise open another.
    const same = inc.incidentKind === "loggedError" && next.find((c) => isOpen(c) && c.fingerprints.some((fp) => problemKey(fp) === problemKey(inc.fingerprint)));
    if (same) {
      same.fingerprints = [inc.fingerprint, ...same.fingerprints].slice(0, MAX_FINGERPRINTS);
      same.clearSince = undefined;
      continue;
    }
    const scope = scopeOf(inc);
    const active = next.find((c) => c.scope === scope && (c.status === "working" || c.status === "watching"));
    if (active) {
      active.fingerprints = [inc.fingerprint, ...active.fingerprints].slice(0, MAX_FINGERPRINTS);
      active.updatedAt = ts;
      active.clearSince = undefined;
      if (active.status === "watching") active.nextCheckAt = Math.min(active.nextCheckAt ?? now, now);
      continue;
    }
    fresh.set(scope, [...(fresh.get(scope) ?? []), inc]);
  }
  for (const [scope, incidents] of fresh) {
    const id = newCaseId(now, new Set(next.map((c) => c.id)));
    next.unshift({
      id, title: titleFor(scope, incidents), scope, status: "working", openedAt: ts, updatedAt: ts,
      fingerprints: incidents.map((i) => i.fingerprint).slice(0, MAX_FINGERPRINTS), turns: 0, nextCheckAt: now, changes: 0,
    });
    opened.push(id);
  }
  return { cases: next, opened };
}

export interface CaseSweep {
  cases: CaseRecord[];
  /** Cases that need a turn now, oldest first. */
  dispatch: CaseRecord[];
  /** Cases whose trouble has stayed gone: resolved this sweep. */
  resolved: CaseRecord[];
  /** Cases that ran out of turns this sweep. */
  stuck: CaseRecord[];
}

/** A fix in the source is being written, or waits for the operator to merge it. */
const awaitsFix = (c: CaseRecord, now: number): boolean => (c.fixUntil ?? 0) > now || (c.status === "waiting" && !!c.prUrl);

/**
 * One pass over the open cases against what detection sees now. `present` is
 * every fingerprint currently detected; `reliable` is false when detection
 * could not read the cluster this tick, in which case absence proves nothing.
 */
export function sweepCases(
  cases: CaseRecord[],
  present: ReadonlySet<string>,
  running: ReadonlySet<string>,
  now: number,
  opts: { reliable: boolean; slots: number },
): CaseSweep {
  const ts = new Date(now).toISOString();
  const dispatch: CaseRecord[] = [];
  const resolved: CaseRecord[] = [];
  const stuck: CaseRecord[] = [];
  let slots = opts.slots;
  const next = cases.map((c) => {
    if (!isOpen(c) || running.has(c.id)) return c;
    const live = c.fingerprints.some((fp) => present.has(fp));
    if (live) {
      c = c.clearSince === undefined ? c : { ...c, clearSince: undefined };
    } else if (awaitsFix(c, now)) {
      // An error that isn't logged at this moment isn't fixed: the source still is.
      return c;
    } else if (opts.reliable) {
      const since = c.clearSince ?? now;
      if (now - since >= CASE_SETTLE_MS) {
        const done: CaseRecord = { ...c, status: "resolved", resolvedAt: ts, updatedAt: ts, clearSince: since, nextCheckAt: undefined, ask: undefined };
        resolved.push(done);
        return done;
      }
      // Gone, but not for long enough to call it: neither resolve nor re-run yet.
      return c.clearSince === undefined ? { ...c, clearSince: since } : c;
    } else {
      return c;
    }
    if (c.status !== "working" && c.status !== "watching") return c;
    if ((c.nextCheckAt ?? 0) > now) return c;
    if (c.turns >= MAX_CASE_TURNS) {
      const out: CaseRecord = { ...c, status: "stuck", updatedAt: ts, nextCheckAt: undefined };
      stuck.push(out);
      return out;
    }
    if (slots <= 0) return c;
    slots -= 1;
    const go: CaseRecord = { ...c, status: "working", updatedAt: ts };
    dispatch.push(go);
    return go;
  });
  return { cases: pruneCases(next), dispatch: dispatch.reverse(), resolved, stuck };
}

/** Keep every open case and the most recent resolved ones. */
export function pruneCases(cases: CaseRecord[]): CaseRecord[] {
  let kept = 0;
  return cases.filter((c) => isOpen(c) || kept++ < MAX_RESOLVED_KEPT);
}

// ---- reading a turn's reply ----

export interface CaseAsk {
  question: string;
  /** kubectl args (no binary) to run if the operator says yes. */
  command?: string[];
  label?: string;
}

export interface CaseReply {
  /** What to tell the operator, or "" when there is nothing worth a message. */
  message: string;
  ask?: CaseAsk;
  followup?: { inMinutes: number; note: string };
  /** Benign: stop raising these incidents. */
  silence?: { reason: string };
  /** A change to the workload's source repository, opened as a pull request. */
  fixPr?: SuggestedAction;
}

export const NOTHING_TO_REPORT = "NOTHING_TO_REPORT";
const BLOCK = /```(ask|followup|silence|action|case)\s*\n([\s\S]*?)```/g;

function parseJson(body: string): Record<string, unknown> | null {
  try {
    const v = JSON.parse(body.trim()) as unknown;
    return v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

const str = (v: unknown): string => (typeof v === "string" ? v.trim() : "");
const strings = (v: unknown): string[] | undefined =>
  Array.isArray(v) && v.length > 0 && v.every((x) => typeof x === "string") ? (v as string[]) : undefined;

/** Remove every control block from a reply, leaving the prose. */
export function stripBlocks(text: string): string {
  return text.replace(BLOCK, "").replace(/\n{3,}/g, "\n\n").trim();
}

/** Read the final message of a case turn. Malformed blocks are ignored: the
 *  prose still reaches the operator and the case falls back to watching. */
export function parseCaseReply(text: string): CaseReply {
  const reply: CaseReply = { message: "" };
  for (const m of text.matchAll(BLOCK)) {
    const kind = m[1]!;
    const body = parseJson(m[2]!);
    if (!body) continue;
    if (kind === "ask" && str(body.question)) {
      reply.ask = { question: str(body.question), command: strings(body.command), label: str(body.label) || undefined };
    } else if (kind === "followup") {
      const mins = Number(body.inMinutes);
      if (Number.isFinite(mins) && mins > 0) reply.followup = { inMinutes: mins, note: str(body.note) };
    } else if (kind === "silence") {
      reply.silence = { reason: str(body.reason) || "judged harmless" };
    } else if (kind === "action" && body.kind === "openFixPR" && str(body.title) && str(body.body)) {
      reply.fixPr = { ...(body as unknown as SuggestedAction), label: str(body.label) || str(body.title) || "Open fix PR" };
    }
  }
  const prose = stripBlocks(text);
  reply.message = prose.replace(/[\s.`*"]/g, "") === NOTHING_TO_REPORT ? "" : prose;
  // A question with no prose around it is still a message.
  if (!reply.message && reply.ask) reply.message = reply.ask.question;
  return reply;
}

/** Fold a finished turn into its case. */
export function applyCaseReply(c: CaseRecord, reply: CaseReply, sessionId: string | undefined, changes: number, now: number): CaseRecord {
  const base: CaseRecord = {
    ...c,
    updatedAt: new Date(now).toISOString(),
    turns: c.turns + 1,
    sessionId: sessionId || c.sessionId,
    changes: c.changes + changes,
    report: reply.message ? reply.message.slice(0, REPORT_MAX) : c.report,
    lastError: undefined,
    ask: undefined,
    checkNote: undefined,
  };
  // What the operator said has been acted on by this turn.
  delete base.steeredAt;
  if (reply.silence) return { ...base, status: "resolved", resolvedAt: base.updatedAt, nextCheckAt: undefined };
  if (reply.ask) return { ...base, status: "waiting", ask: reply.ask.question.slice(0, REPORT_MAX), nextCheckAt: undefined };
  if (reply.followup) {
    const wait = Math.min(Math.max(reply.followup.inMinutes * 60_000, 60_000), MAX_FOLLOWUP_MS);
    return { ...base, status: "watching", nextCheckAt: now + wait, checkNote: reply.followup.note.slice(0, 300) || undefined };
  }
  return { ...base, status: "watching", nextCheckAt: now + CASE_SETTLE_MS };
}

/** The fix is being written in the source code: leave the case alone until the
 *  Job reports back, or long enough that it must have been lost. */
export function handOver(c: CaseRecord, now: number): CaseRecord {
  return { ...c, status: "watching", ask: undefined, prUrl: undefined, fixUntil: now + HANDOVER_MS, nextCheckAt: now + HANDOVER_MS, checkNote: "whether the fix in the source code came back" };
}

/** The operator merged or closed the pull request. Merged: look again once there
 *  was time to deploy it. Closed: they turned it down, so leave it. */
export function settlePullRequest(c: CaseRecord, merged: boolean, now: number): CaseRecord {
  const base = { ...c, ask: undefined, clearSince: undefined, updatedAt: new Date(now).toISOString() };
  return merged
    ? { ...base, status: "watching", nextCheckAt: now + HANDOVER_MS, checkNote: "whether the merged fix is deployed and working" }
    : { ...base, status: "parked", nextCheckAt: undefined };
}

/** Fold a turn that failed to run (model error, timeout) into its case. */
export function applyCaseFailure(c: CaseRecord, error: string, now: number): CaseRecord {
  return {
    ...c, updatedAt: new Date(now).toISOString(), turns: c.turns + 1, status: "watching",
    nextCheckAt: now + CASE_RETRY_MS, lastError: error.slice(0, 300),
  };
}

/** Record what the operator decided about a case over chat. */
export function noteCase(c: CaseRecord, note: string, leave: boolean, now: number): CaseRecord {
  const notes = [note.slice(0, 1000), ...(c.notes ?? [])].filter(Boolean).slice(0, MAX_NOTES);
  const base = { ...c, notes, updatedAt: new Date(now).toISOString(), ask: undefined };
  if (leave) return { ...base, status: "parked", nextCheckAt: undefined };
  // They answered or acted: look again once things have had time to settle.
  return { ...base, status: "watching", nextCheckAt: now + CASE_SETTLE_MS, turns: Math.min(base.turns, MAX_CASE_TURNS - 1) };
}

/** The operator told a case what to do from the app: take it up now with a full
 *  set of turns, or leave it alone. */
export function steerCase(c: CaseRecord, note: string, leave: boolean, now: number): CaseRecord {
  const noted = noteCase(c, note, leave, now);
  if (leave) return { ...noted, steeredAt: now };
  return { ...noted, status: "working", nextCheckAt: now, turns: 0, clearSince: undefined, lastError: undefined, steeredAt: now };
}

/** A turn finished on a case the operator steered while it was running: that
 *  turn never saw what they said, so their word stands over its outcome. */
export function keepSteer(started: CaseRecord, current: CaseRecord, updated: CaseRecord, now: number): CaseRecord {
  if (!current.steeredAt || current.steeredAt === started.steeredAt || updated.status === "resolved") return updated;
  const base = { ...updated, steeredAt: current.steeredAt, ask: undefined };
  return current.status === "parked"
    ? { ...base, status: "parked", nextCheckAt: undefined }
    : { ...base, status: "working", nextCheckAt: now, turns: 0 };
}

// ---- prompts ----

export interface CasePromptInput {
  /** Incidents currently detected for this case. */
  incidents: CaseIncident[];
  /** Known-safe fixes computed without a model, offered as a starting point. */
  hints?: string[];
  /** The source repository behind the workload, when a fix can go there as a PR. */
  fixRepo?: { app: string; repoURL: string } | null;
  /** The last day's attempt at this in the source code. */
  lastFix?: { at: string; prUrl?: string; summary: string; status: string };
}

/** The instructions a case turn runs under, on top of the operating principles. */
export function caseSystemPrompt(principles: string): string {
  return `${principles}

YOU ARE WORKING A CASE ON YOUR OWN. Nobody is watching this turn. The operator is elsewhere and will read only your FINAL message, as a text on their phone, so write it for someone who has not seen any of your work: what was wrong, what you did about it, and whether it is fixed. Lead with the outcome. Plain text, no tables, under about 900 characters. Name things by their real names.

End your turn in exactly one of these ways:
- You fixed it or made a change: just say so. It is checked again in a few minutes, and you are called back only if it did not hold.
- You need the operator: say what you found and ask, then add a fenced block
\`\`\`ask
{"question":"<the one thing you need answered, with your default>","command":[<kubectl args WITHOUT the binary, only if a single command would do it>],"label":"<short label for that command>"}
\`\`\`
- It needs time before you can tell (a rollout, a backoff, a sync): say what you are waiting for and add
\`\`\`followup
{"inMinutes":<number>,"note":"<what to check then>"}
\`\`\`
- It is harmless or expected and should stop being raised: add
\`\`\`silence
{"reason":"<why it is safe to ignore>"}
\`\`\`
and, unless the operator would want to know, make your whole message exactly ${NOTHING_TO_REPORT}.
- The real fix belongs in the app's source code or its manifests (only when you are told below that its repository is known): add
\`\`\`action
{"kind":"openFixPR","title":"<what is wrong, as a pull request title>","body":"<your diagnosis for the engineer who will fix it: what fails and when, the exact error and stack trace, the version running, what you ruled out>","label":"<short label>"}
\`\`\`
You can't see the code from here. An engineer downloads the repository, finds the cause, makes the change, tests it and opens a pull request for the operator to merge, or reports back if they aren't confident. They have no access to the cluster, so the body is all they get; leave secrets and personal data out of it, since it can end up in the pull request. Do this for a bug in the app instead of working around it live, unless it is down: then stabilise it first.`;
}

/** The message that starts or continues a case. */
export function casePrompt(c: CaseRecord, input: CasePromptInput): string {
  const lines: string[] = [];
  if (c.turns === 0 || !c.sessionId) {
    lines.push(`[Case ${c.id}] The cluster monitor found this and it has persisted across several checks:`);
  } else if (c.steeredAt) {
    lines.push(`[Case ${c.id}] The operator has just told you what to do about this case (their latest message is the first one below). Act on it now. Still detected:`);
  } else if (c.lastError) {
    lines.push(`[Case ${c.id}] Your last turn on this case did not finish (${c.lastError}). Pick it up again. Still detected:`);
  } else if (input.incidents.length > 0) {
    lines.push(`[Case ${c.id}] You were called back: after your last turn this is still being detected${c.checkNote ? ` (you wanted to check: ${c.checkNote})` : ""}. What you did has not held, or has not been enough. Do not repeat it. Look at what is different now:`);
  } else {
    lines.push(`[Case ${c.id}] You asked to look again${c.checkNote ? `: ${c.checkNote}` : ""}. The monitor no longer detects the original problem; confirm for yourself before you close it.`);
  }
  for (const i of input.incidents) lines.push(`- ${i.text}`);
  if (c.sessionId === undefined && c.report) lines.push("", `What you last told the operator about this case: ${c.report}`);
  if (c.notes?.length) lines.push("", "The operator said (newest first):", ...c.notes.map((n) => `- ${n}`));
  if (c.steeredAt) lines.push("", "Their word settles the question you asked. A command on the fixed floor still can't run in this turn, even with a yes: put it in an ask block with its command, and they run it themselves with one press.");
  if (input.hints?.length) lines.push("", "Known-safe starting points (verify before you rely on them):", ...input.hints.map((h) => `- ${h}`));
  if (input.fixRepo) {
    lines.push("", `The source of ${input.fixRepo.app} is known (${input.fixRepo.repoURL}), so a fix that belongs in its code or manifests can be handed over with an openFixPR block.`);
  }
  if (input.lastFix) {
    lines.push(
      input.lastFix.status === "merged"
        ? `A pull request for this was merged (${input.lastFix.at}): ${input.lastFix.prUrl}. Check whether the running version contains it. If it does and the error goes on, the fix wasn't enough: hand it over again with what you see now.`
        : input.lastFix.prUrl
        ? `A pull request for this was already opened (${input.lastFix.at}): ${input.lastFix.prUrl}. The error goes on until it is merged and deployed, so don't hand it over again.`
        : `A fix in the source was already tried (${input.lastFix.at}) and none was opened: ${input.lastFix.summary}`,
    );
  }
  return lines.join("\n");
}

/** A block shown to the chat model so the operator can talk about open cases. */
export function casesContext(cases: CaseRecord[], now: number): string {
  const open = cases.filter(isOpen).slice(0, 6);
  const recent = cases.filter((c) => !isOpen(c) && c.resolvedAt && now - Date.parse(c.resolvedAt) < 12 * 3_600_000).slice(0, 3);
  if (open.length === 0 && recent.length === 0) return "";
  const line = (c: CaseRecord): string => {
    const bits = [`${c.id} [${c.status}] ${c.title}`];
    if (c.ask) bits.push(`You asked them: ${c.ask}`);
    else if (c.report) bits.push(`You told them: ${c.report.slice(0, 400)}`);
    return `- ${bits.join(" | ")}`;
  };
  return [
    "[Context: cases you are working on your own in the background. The operator has seen what you told them about each. Don't bring these up unprompted.",
    "If their message answers a case's question or concerns one, deal with it here and now, then record it with a fenced ```case block {\"id\":\"<case id>\",\"note\":\"<what they decided or what you did>\"} so the case knows. If they want it left alone, add \"leave\":true.",
    ...open.map(line),
    ...(recent.length ? ["Recently closed:", ...recent.map(line)] : []),
    "]",
  ].join("\n");
}

/** `case` blocks a chat reply carries. */
export function parseCaseNotes(text: string): { id: string; note: string; leave: boolean }[] {
  const out: { id: string; note: string; leave: boolean }[] = [];
  for (const m of text.matchAll(BLOCK)) {
    if (m[1] !== "case") continue;
    const body = parseJson(m[2]!);
    if (body && str(body.id)) out.push({ id: str(body.id), note: str(body.note), leave: body.leave === true });
  }
  return out;
}
