import type { PendingVerification } from "./verify.js";
import type { CaseRecord } from "./cases.js";
import type { ActionLevel } from "@rigel/k8s/src/actionLevels.js";
import { kubectl, type KubectlResult } from "./kubectl.js";
import type { SuggestedAction } from "./action.js";
import { emptyAlertState, type AlertState } from "./alerts.js";
import type { ThreadTurn } from "./threadHistory.js";
import type { OutboxItem } from "./outreach.js";

/**
 * The agent's externally-visible state, persisted to the `assistant-state`
 * ConfigMap so Rigel can render it (audit timeline, morning report, queued
 * suggestions). The agent owns this object; human-editable knobs and the
 * kill-switch live in a separate `assistant-config` ConfigMap (see config.ts)
 * so the agent never clobbers them.
 */

export type Tier = "low" | "medium" | "blocked" | ActionLevel;
export type Verdict = "auto" | "approved" | "rejected" | "escalated" | "skipped";
export type Outcome = "success" | "failure" | "queued" | "skipped";
/** Who initiated an action inside the agent's own loop. Desktop chat
 * mutations are stamped in the separate desktop ledger's `AiActionSource`
 * (packages/k8s/src/aiActionLedger.ts) instead, which answers a different
 * question (which AI surface ran the mutation, not who approved it). */
export type AuditActor = "autonomous" | "chat" | "pr" | "desktop";

export interface AuditEntry {
  at: string;
  fingerprint: string;
  incident: string;
  proposal?: string;
  command?: string;
  tier: Tier;
  verdict?: Verdict;
  outcome: Outcome;
  detail: string;
  backupRef?: string;
  /** The model's full prose reasoning, for the
   * Rigel drill-down (why the agent did what it did). */
  analysis?: string;
  /** Who initiated this action. Absent on entries written before actor stamping. */
  actor?: AuditActor;
}

/** A remediation left for the human to approve or run from Rigel. */
export interface QueuedSuggestion {
  at: string;
  incident: string;
  suggestion: string;
  reason: string;
  /** Stable incident identity (detector `fingerprint`) so the queue can be
   * re-validated each poll and moot items auto-cleared. Optional for back-compat
   * with items persisted before this field existed. */
  fingerprint?: string;
  /** The structured action, when one exists. Lets Rigel render a runnable
   * button → confirm sheet. Absent for notes and for proposals that aren't one of
   * the action kinds. */
  action?: SuggestedAction;
  /** The case that asked, when a case put this in front of the operator. */
  caseId?: string;
  /** Already dispatched (a fix PR the fix-runner is opening): shown, not approvable. */
  pending?: true;
}

/** Whether the operator can approve this item: it has an action and isn't already in flight. */
export function isApprovable(q: QueuedSuggestion): q is QueuedSuggestion & { action: SuggestedAction } {
  return !!q.action && !q.pending;
}

export interface QueueReconcileResult {
  kept: QueuedSuggestion[];
  cleared: { item: QueuedSuggestion; reason: string }[];
}

/**
 * Re-validate the approval queue against live detection so stale suggestions
 * don't linger. An item is moot when its incident fingerprint is no longer
 * present AND detection for that incident kind actually ran this tick — so an
 * empty/failed detection never wrongly clears the queue. Items we can't confirm
 * (no fingerprint, or their kind wasn't checked this tick) are kept until a long
 * TTL backstop expires them. A question an open case asked lives as long as the
 * case does: a symptom that pauses does not answer it. Pure.
 */
export function reconcileQueue(
  queue: QueuedSuggestion[],
  present: ReadonlySet<string>,
  checkedKinds: ReadonlySet<string>,
  nowMs: number,
  ttlMs: number,
  openCases: ReadonlySet<string> = new Set(),
): QueueReconcileResult {
  const kept: QueuedSuggestion[] = [];
  const cleared: { item: QueuedSuggestion; reason: string }[] = [];
  for (const item of queue) {
    if (item.caseId && openCases.has(item.caseId)) {
      kept.push(item);
      continue;
    }
    const fp = item.fingerprint;
    if (fp && present.has(fp)) {
      kept.push(item); // condition still active — keep awaiting approval
      continue;
    }
    const kind = fp ? fp.split("|")[0] : undefined;
    if (kind && checkedKinds.has(kind)) {
      cleared.push({ item, reason: "auto-cleared: the underlying condition is no longer present" });
      continue;
    }
    const ageMs = nowMs - Date.parse(item.at);
    if (Number.isFinite(ageMs) && ageMs > ttlMs) {
      cleared.push({ item, reason: `auto-cleared: stale (older than ${Math.round(ttlMs / 3_600_000)}h, unverified)` });
      continue;
    }
    kept.push(item);
  }
  return { kept, cleared };
}

/**
 * A fix PR the agent opened (or tried to). Recorded by the Phase-4 reconcile once
 * the one-shot fix-runner Job finishes and reports its result, so Rigel can render
 * the agent's PR history. `at` is when it was recorded; `prUrl`/`branch` are absent
 * on a failure. `filePath` (with `fingerprint`) is the dedup identity so a Job
 * reconciled twice before GC is not double-recorded. */
export interface PullRequestRecord {
  at: string;
  fingerprint: string;
  /** The fixed file's repo-relative path — half the dedup key, also useful UI. */
  filePath: string;
  /** Human-readable incident description (the loop's `describe`). */
  incident: string;
  /** The workload / GitOps slug the PR is for. */
  app: string;
  /** The repo URL the PR was opened against. */
  repo: string;
  /** The PR's head branch (from the runner), absent on failure. */
  branch?: string;
  /** The opened PR URL, absent on failure. */
  prUrl?: string;
  title: string;
  /** A short result line — the runner's note, or the failure message. */
  summary: string;
  status: "open" | "failed" | "merged" | "closed";
  /** `config` on records from before fixes were written in a checkout. */
  kind: "config" | "code";
  /** The fix Job's uid, so the same problem fixed again later is a new record. */
  job?: string;
}

/** A compact, persisted record of a confirmed incident the agent observed in the
 * window, so a scheduled digest can describe everything that happened — not only
 * what it acted on (the audit log). Deliberately tiny: NO analysis/detail blobs,
 * to protect the assistant-state ConfigMap size. Upserted by fingerprint. */
export interface IncidentRecord {
  at: string;
  lastSeenAt: string;
  fingerprint: string;
  location: string;
  reason: string;
  disposition: "autoFixed" | "queued" | "flagged" | "failed" | "resolved";
  resolvedAt?: string;
  note?: string;
}

/** Per-subscription digest send-state. Agent-owned, persisted in assistant-state. */
export interface DigestState {
  /** subscriptionId -> ISO send time. Restart-safe gating; prevents double-sends. */
  lastSentAt: Record<string, string>;
  /** Idempotency token for the server-triggered "Send now"/"Preview". */
  lastRunNowToken?: string;
  /** Last rendered preview text, for the web to show. */
  lastPreview?: { id: string; at: string; text: string };
}

export interface AgentStatus {
  heartbeatAt: string;
  enabled: boolean;
  version: string;
}

/** Cached entitlement decision from the backend, with the fetch instant so the
 *  agent can honor a grace window during a backend outage. Agent-owned. */
export interface Entitlement {
  agentEntitled: boolean;
  fetchedAt: string;
}

export interface AssistantState {
  updatedAt: string;
  status?: AgentStatus;
  alertState?: AlertState;
  audit: AuditEntry[];
  queue: QueuedSuggestion[];
  report: string;
  /** Matrix /sync cursor, persisted so a restart resumes without reprocessing or
   *  missing events. Absent until the first inbound poll. */
  matrixSince?: string;
  /** Per-room Matrix `claude` session pointers (`roomId → sessionId`), so each
   *  topic room resumes its durable thread across pod restarts. Written
   *  alongside `matrixSince` on every inbound poll that advances the cursor.
   *  Absent until the first Matrix conversation. */
  threadSessions?: Record<string, string>;
  /** The last few exchanges of each chat thread, so a thread whose CLI session
   *  was lost (pod restart, idle expiry) picks up where it left off. */
  threadHistory?: Record<string, ThreadTurn[]>;
  /** Fingerprints the agent auto-silenced after an "acceptable" triage, so the
   *  same benign incident doesn't re-fire. Agent-owned and persisted here (the
   *  human `silenced` set lives separately in assistant-config); the loop unions
   *  both when filtering detected incidents. Capped, newest-first. */
  autoSilenced?: string[];
  /** Human-readable reason per auto-silenced fingerprint (the un-normalized log
   *  line behind the normalized signature), for display. Kept in lockstep with
   *  `autoSilenced` (same cap/prune). Absent until the first log-error silence. */
  autoSilencedReasons?: Record<string, string>;
  /** When each auto-silenced fingerprint was last detected, so one that has
   *  cleared can be dropped (see pruneAutoSilenced). */
  autoSilencedSeen?: Record<string, string>;
  /** Fix PRs the agent opened (or tried to), recorded by the reconcile once each
   *  one-shot fix-runner Job finishes. Capped, newest-first. Absent until the
   *  first fix is reconciled. */
  pullRequests?: PullRequestRecord[];
  /** The assistant's cases: every piece of trouble it is working or recently
   *  closed, newest first. */
  cases?: CaseRecord[];
  /** Rolling incident history for digests. Capped, newest-first. */
  incidents?: IncidentRecord[];
  /** Scheduled-digest send-state. */
  digestState?: DigestState;
  /** Cached entitlement decision (30-day grace) gating the agent's premium
   *  capabilities. Absent until the first entitlement check. */
  entitlement?: Entitlement;
  /** Last server-stamped entitlementRefreshAt the agent has honored, so a
   *  changed value force-triggers exactly one immediate entitlement check. */
  entitlementRefreshAt?: string;
  /** Tokens of desktop fix-PR approvals already acted on, so a marker left in
   *  assistant-config never dispatches twice. Capped, newest-first. */
  approvedFixTokens?: string[];
  verifications?: PendingVerification[];
  failedFixes?: FailedFix[];
  delivery?: DeliveryOutage;
  /** What the next daily brief will say, newest first. */
  outbox?: OutboxItem[];
  /** The last daily brief: when it was due, and the cases it asked about, in the
   *  order it numbered them. */
  brief?: { at: string; asks: string[] };
}

export interface FailedFix {
  atMs: number;
  namespace: string;
  label: string;
  why: string;
}

export interface DeliveryOutage {
  since: string;
  channels: string[];
  missed: string[];
}

/** Cap on the rolling incident history, and the max age before pruning. */
export const MAX_INCIDENTS = 300;
export const INCIDENT_MAX_AGE_MS = 14 * 24 * 3_600_000;

/** Shared cap + age-prune (newest-first, relative to a reference instant). */
function capPrune(list: IncidentRecord[], refMs: number, max: number): IncidentRecord[] {
  const cutoff = refMs - INCIDENT_MAX_AGE_MS;
  return list
    .filter((r) => {
      const t = Date.parse(r.lastSeenAt);
      return !Number.isFinite(t) || t >= cutoff;
    })
    .slice(0, max);
}

/** Upsert an incident by fingerprint, SETTING its disposition. An OPEN (unresolved)
 * record with the same fingerprint is refreshed in place (preserving first-seen
 * `at`, advancing `lastSeenAt`/`disposition`/`note`); otherwise it is prepended.
 * Used by the remediate funnel (record()). Pure — never mutates the input. */
export function recordIncident(state: AssistantState, rec: IncidentRecord, max = MAX_INCIDENTS): AssistantState {
  const existing = state.incidents ?? [];
  const idx = existing.findIndex((r) => r.fingerprint === rec.fingerprint && r.disposition !== "resolved");
  let next: IncidentRecord[];
  if (idx >= 0) {
    const cur = existing[idx]!;
    const merged: IncidentRecord = { ...cur, lastSeenAt: rec.lastSeenAt, disposition: rec.disposition, note: rec.note ?? cur.note };
    next = [merged, ...existing.slice(0, idx), ...existing.slice(idx + 1)];
  } else {
    next = [rec, ...existing];
  }
  return { ...state, incidents: capPrune(next, Date.parse(rec.lastSeenAt), max) };
}

/** Note an incident sighting WITHOUT changing an existing record's disposition:
 * create a "flagged" record if absent, else just refresh `lastSeenAt`. Used by the
 * always-on observe phase so it never downgrades a disposition the remediate phase
 * set (e.g. "autoFixed"/"queued"). Pure. */
export function touchIncident(
  state: AssistantState,
  sight: { at: string; lastSeenAt: string; fingerprint: string; location: string; reason: string },
  max = MAX_INCIDENTS,
): AssistantState {
  const existing = state.incidents ?? [];
  const idx = existing.findIndex((r) => r.fingerprint === sight.fingerprint && r.disposition !== "resolved");
  if (idx >= 0) {
    const cur = existing[idx]!;
    const merged: IncidentRecord = { ...cur, lastSeenAt: sight.lastSeenAt };
    const next = [merged, ...existing.slice(0, idx), ...existing.slice(idx + 1)];
    return { ...state, incidents: capPrune(next, Date.parse(sight.lastSeenAt), max) };
  }
  const rec: IncidentRecord = { ...sight, disposition: "flagged" };
  return { ...state, incidents: capPrune([rec, ...existing], Date.parse(sight.lastSeenAt), max) };
}

/** Mark the open record for `fingerprint` resolved (idempotent no-op otherwise). */
export function resolveIncident(state: AssistantState, fingerprint: string, at: string): AssistantState {
  const existing = state.incidents ?? [];
  let changed = false;
  const next = existing.map((r) => {
    if (r.fingerprint === fingerprint && r.disposition !== "resolved") {
      changed = true;
      return { ...r, disposition: "resolved" as const, resolvedAt: at, lastSeenAt: at };
    }
    return r;
  });
  return changed ? { ...state, incidents: next } : state;
}

/** Map an audit outcome to an incident disposition. */
export function dispositionFromAudit(entry: AuditEntry): IncidentRecord["disposition"] {
  switch (entry.outcome as Outcome) {
    case "success": return "autoFixed";
    case "queued": return "queued";
    case "failure": return "failed";
    default: return "flagged"; // "skipped"
  }
}

/** Cap on the agent-owned auto-silence list, so it can't grow without bound. On
 *  overflow the oldest entry drops; if its incident recurs and is still benign it
 *  is simply re-triaged and re-silenced. */
const MAX_AUTO_SILENCED = 200;

export function emptyState(): AssistantState {
  return { updatedAt: "", audit: [], queue: [], report: "", alertState: emptyAlertState() };
}

/** Prepend an audit entry (newest first), cap the log, and stamp updatedAt.
 * Pure — returns a new state, never mutates the input. */
export function appendAudit(state: AssistantState, entry: AuditEntry, maxEntries: number): AssistantState {
  const audit = [entry, ...state.audit].slice(0, maxEntries);
  return { ...state, audit, updatedAt: entry.at };
}

/** Add a fingerprint to the agent-owned auto-silence set (newest-first, deduped,
 * capped). Pure — returns a new state, never mutates the input. A no-op when the
 * fingerprint is already silenced, so it doesn't reorder/grow the list. */
export function autoSilence(
  state: AssistantState,
  fingerprint: string,
  opts: { reason?: string; max?: number } = {},
): AssistantState {
  const { reason, max = MAX_AUTO_SILENCED } = opts;
  const existing = state.autoSilenced ?? [];
  if (existing.includes(fingerprint)) return state;
  const autoSilenced = [fingerprint, ...existing].slice(0, max);
  // Rebuild the reason map against the capped list so it can't outgrow it.
  const prev = state.autoSilencedReasons ?? {};
  const autoSilencedReasons: Record<string, string> = {};
  for (const fp of autoSilenced) {
    const r = fp === fingerprint ? reason : prev[fp];
    if (r) autoSilencedReasons[fp] = r;
  }
  return { ...state, autoSilenced, autoSilencedReasons };
}

/** How long an auto-silenced issue may go undetected before it is forgotten.
 *  Long enough that something harmless that happens nightly stays silenced. */
export const AUTO_SILENCE_KEEP_MS = 48 * 3_600_000;

/** Drop auto-silenced issues that are over: the object is gone, or the issue
 *  has not been detected for AUTO_SILENCE_KEEP_MS. `present` is every
 *  fingerprint detected this tick, silenced ones included. */
export function pruneAutoSilenced(
  state: AssistantState,
  present: ReadonlySet<string>,
  isGone: (kind: string, namespace: string, name: string) => boolean,
  now: number,
): AssistantState {
  const all = state.autoSilenced ?? [];
  if (all.length === 0) return state;
  const autoSilenced: string[] = [];
  const autoSilencedSeen: Record<string, string> = {};
  const autoSilencedReasons: Record<string, string> = {};
  for (const fp of all) {
    const [kind = "", namespace = "", name = ""] = fp.split("|");
    const live = present.has(fp);
    if (!live && isGone(kind, namespace, name)) continue;
    const seen = live ? now : Date.parse(state.autoSilencedSeen?.[fp] ?? "") || now;
    if (now - seen > AUTO_SILENCE_KEEP_MS) continue;
    autoSilenced.push(fp);
    autoSilencedSeen[fp] = new Date(seen).toISOString();
    const reason = state.autoSilencedReasons?.[fp];
    if (reason) autoSilencedReasons[fp] = reason;
  }
  return { ...state, autoSilenced, autoSilencedSeen, autoSilencedReasons };
}

/** Cap on the recorded fix-PR history, so it can't grow without bound. */
const MAX_PULL_REQUESTS = 100;

/**
 * Record a fix PR (newest-first, capped), deduped by `fingerprint` + `filePath` + `job` so
 * a Job reconciled more than once before its GC isn't double-recorded. Returns the
 * new state and whether it was actually `added` — the reconcile gates the audit
 * update + the operator notification on `added` so they fire exactly once. Pure —
 * never mutates the input. */
export function recordPullRequest(
  state: AssistantState,
  record: PullRequestRecord,
  max = MAX_PULL_REQUESTS,
): { state: AssistantState; added: boolean } {
  const existing = state.pullRequests ?? [];
  const dup = existing.some(
    (p) => p.fingerprint === record.fingerprint && p.filePath === record.filePath && p.job === record.job,
  );
  if (dup) return { state, added: false };
  return { state: { ...state, pullRequests: [record, ...existing].slice(0, max) }, added: true };
}

/** How long one attempt stands in the way of another at the same problem. */
export const FIX_PR_REPEAT_MS = 24 * 3_600_000;

/** What a fingerprint is about without the pod's name, which changes with every
 *  rollout: kind, namespace and reason. */
export function problemKey(fingerprint: string): string {
  const [kind = "", ns = "", , ...reason] = fingerprint.split("|");
  return [kind, ns, ...reason].join("|");
}

const POD_KINDS = new Set(["unhealthyPod", "stuckPod"]);
/** What a controller adds to a pod's name: a template hash and five characters, five characters, or an ordinal. */
const POD_SUFFIX = /(-[a-z0-9]{6,10}-[a-z0-9]{5}|-[a-z0-9]{5}|-\d+)$/;

/** What an incident is about: its workload for a pod, its own name otherwise. A
 *  logged error is told apart by its text, whichever pod logged it. */
function subjectOf(fingerprint: string): string {
  const [kind = "", , name = ""] = fingerprint.split("|");
  if (kind === "loggedError") return "";
  return POD_KINDS.has(kind) ? name.replace(POD_SUFFIX, "") : name;
}

/** Are two fingerprints the same trouble with the same thing, even if a rollout
 *  or a restart changed the pod's name in between? */
export function sameProblem(a: string, b: string): boolean {
  return a === b || (problemKey(a) === problemKey(b) && subjectOf(a) === subjectOf(b));
}

/** The last day's attempt at this problem in this app, if there was one. */
export function recentFix(pullRequests: PullRequestRecord[] | undefined, app: string, fingerprint: string, nowMs: number): PullRequestRecord | undefined {
  return (pullRequests ?? []).find(
    (p) => p.app === app && problemKey(p.fingerprint) === problemKey(fingerprint) && nowMs - Date.parse(p.at) <= FIX_PR_REPEAT_MS,
  );
}

/**
 * Replace the dispatch's PENDING fix-PR audit entry (the "queued pending the
 * fix-runner" placeholder) for this `fingerprint` + `title` with its terminal
 * outcome (opened / failed), keeping the pending entry's tier (the level the fix
 * was dispatched at) and its approval verdict. When no pending entry is found
 * (e.g. rotated out of the capped log), the terminal entry is prepended instead.
 * The pending entry is the only queued entry for this fingerprint+proposal with
 * no verdict, or "approved" when an operator approved it — escalated items carry
 * an "escalated" verdict, so they are never matched. Pure. */
export function resolveFixAudit(
  state: AssistantState,
  fingerprint: string,
  title: string,
  terminal: AuditEntry,
  maxEntries: number,
): AssistantState {
  const idx = state.audit.findIndex(
    (e) => e.fingerprint === fingerprint && e.outcome === "queued" && (e.verdict === undefined || e.verdict === "approved") && e.proposal === title,
  );
  if (idx === -1) return appendAudit(state, terminal, maxEntries);
  const pending = state.audit[idx]!;
  const resolved: AuditEntry = { ...terminal, tier: pending.tier, ...(pending.verdict ? { verdict: pending.verdict } : {}) };
  const audit = state.audit.map((e, i) => (i === idx ? resolved : e));
  return { ...state, audit, updatedAt: terminal.at };
}

/** Keep only the newest `max` backup keys. Backup keys are timestamp-prefixed,
 * so lexical order is chronological — we keep the largest (newest) keys. Pure. */
export function capBackups(data: Record<string, string>, max: number): Record<string, string> {
  const keys = Object.keys(data).sort();
  const kept = keys.slice(Math.max(0, keys.length - max));
  const out: Record<string, string> = {};
  for (const k of kept) out[k] = data[k]!;
  return out;
}

// ── ConfigMap persistence (IO glue) ──────────────────────────────────────────

const STATE_KEY = "state.json";

export async function readState(name: string, namespace: string): Promise<AssistantState> {
  const res = await kubectl(["get", "configmap", name, "-n", namespace, "-o", "json"]);
  if (res.code !== 0) {
    // The ConfigMap genuinely not existing yet is the ONLY case where a blank state
    // is correct (first boot). Any other read failure is transient — throw so the
    // caller skips this cycle instead of operating on emptyState() and then having
    // the next writeState overwrite the real persisted state (audit, queue, incident
    // streaks, digest dedup) with the blank.
    if (/not\s*found/i.test(res.stderr)) return emptyState();
    throw new Error(`readState: kubectl get configmap ${name} failed (code ${res.code}): ${res.stderr.trim()}`);
  }
  const cm = JSON.parse(res.stdout) as { data?: Record<string, string> };
  const raw = cm.data?.[STATE_KEY];
  if (raw === undefined) return emptyState(); // ConfigMap exists but no state yet → start fresh
  try {
    return JSON.parse(raw) as AssistantState;
  } catch (e) {
    // Corrupt state.json: do NOT reset to empty — that would destroy the real state
    // on the next write and re-arm/re-fire. Fail loudly so the tick is skipped and
    // the data is preserved for inspection.
    throw new Error(`readState: parsing ${name}/${STATE_KEY} failed: ${String(e)}`);
  }
}

async function applyConfigMap(name: string, namespace: string, data: Record<string, string>): Promise<KubectlResult> {
  const manifest = {
    apiVersion: "v1",
    kind: "ConfigMap",
    metadata: { name, namespace, labels: { "app.kubernetes.io/managed-by": "rigel-assistant" } },
    data,
  };
  return kubectl(
    ["apply", "--server-side", "--force-conflicts", "--field-manager=rigel-assistant", "-f", "-"],
    JSON.stringify(manifest),
  );
}

/** How stale the persisted heartbeat (updatedAt, status.heartbeatAt) and Matrix
 *  cursor may get. Every tick restamps them, so writing on each one rewrote the
 *  ConfigMap a few hundred times an hour, which floods anything that watches it
 *  (the desktop app's change timeline). Real changes still write at once. */
export const HEARTBEAT_WRITE_MS = 5 * 60_000;

let lastWrite: { key: string; at: number } | undefined;

/** The state without the fields that change on every tick. */
function stableKey(name: string, namespace: string, state: AssistantState): string {
  const { updatedAt: _u, matrixSince: _m, status, ...rest } = state;
  const st = status ? { ...status, heartbeatAt: undefined } : undefined;
  return `${namespace}/${name}\n${JSON.stringify({ ...rest, status: st })}`;
}

/** Test hook: forget the last write. */
export function resetStateWriteCache(): void {
  lastWrite = undefined;
}

export async function writeState(name: string, namespace: string, state: AssistantState, now: number = Date.now()): Promise<void> {
  const key = stableKey(name, namespace, state);
  if (lastWrite && lastWrite.key === key && now - lastWrite.at < HEARTBEAT_WRITE_MS) return;
  const res = await applyConfigMap(name, namespace, { [STATE_KEY]: JSON.stringify(state) });
  if (res.code !== 0) throw new Error(`writeState: kubectl apply configmap ${name} failed (code ${res.code}): ${res.stderr.trim()}`);
  lastWrite = { key, at: now };
}

/** Append a pre-mutation backup snapshot to the backups ConfigMap (read-modify-
 * write), capping the total kept. Returns the backup key for the audit entry. */
export async function storeBackup(
  name: string,
  namespace: string,
  key: string,
  yaml: string,
  maxBackups: number,
): Promise<string> {
  const res = await kubectl(["get", "configmap", name, "-n", namespace, "-o", "json"]);
  let data: Record<string, string> = {};
  if (res.code === 0) {
    try {
      data = (JSON.parse(res.stdout) as { data?: Record<string, string> }).data ?? {};
    } catch {
      data = {};
    }
  }
  data[key] = yaml;
  await applyConfigMap(name, namespace, capBackups(data, maxBackups));
  return key;
}
