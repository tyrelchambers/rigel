import { MAX_APPROVED_FIXES, queuedSuggestionId, type ApprovedFix } from "@rigel/k8s/src/actionLevels.js";
import { resourceKeyFor } from "./action.js";
import type { ResolvedRepo } from "./autofixScope.js";
import type { EnvEntry } from "./config.js";
import type { ModelSelection } from "./providers/types.js";
import { incidentFromFingerprint, type Incident } from "./detector.js";
import type { CircuitBreaker } from "./guardrails.js";
import { dispatchRepoFix, fixJobName, type RepoFixDeps } from "./repoFixDispatch.js";
import {
  appendAudit,
  isApprovable,
  type AssistantState,
  type AuditActor,
  type QueuedSuggestion,
  type Tier,
} from "./state.js";

/**
 * Open a queued fix PR the operator approved, from chat or from the desktop.
 * The approval is the decision, so it skips the level, autonomy and breaker
 * checks (the breaker still counts it). The app's repository is looked up again now,
 * since the item may have waited a while. The item leaves the queue once dispatch is attempted.
 */
export interface ApproveFixDeps {
  repoFix: RepoFixDeps;
  /** The repository behind an incident's app, or null when it isn't covered. */
  repoFor(incident: Incident): Promise<ResolvedRepo | null>;
}

export interface ApproveFixContext {
  at: string;
  nowMs: number;
  actor: AuditActor;
  tier: Tier;
  auditMaxEntries: number;
  namespace: string;
  image: string;
  model: ModelSelection;
  legacyModel: ModelSelection;
  modelEnv: EnvEntry[];
}

export interface ApproveFixOutcome {
  state: AssistantState;
  /** The line to answer the operator with in chat. */
  reply: string;
  /** Set when the fix PR was dispatched, for the tick's notifications. */
  notification?: string;
}

export async function approveQueuedFix(
  deps: ApproveFixDeps,
  cb: CircuitBreaker,
  state: AssistantState,
  item: QueuedSuggestion & { action: NonNullable<QueuedSuggestion["action"]> },
  ctx: ApproveFixContext,
): Promise<ApproveFixOutcome> {
  const action = item.action;
  const fp = item.fingerprint ?? "";

  const incident = incidentFromFingerprint(fp);
  const repo = incident ? await deps.repoFor(incident).catch(() => null) : null;
  if (repo && (await deps.repoFix.jobExists(fixJobName(repo.app, fp), ctx.namespace))) {
    return { state, reply: `"${action.label}" is already being worked on.` };
  }

  cb.record(fp, resourceKeyFor(action), ctx.nowMs);
  const id = queuedSuggestionId(item);
  const remaining = { ...state, queue: state.queue.filter((q) => !(queuedSuggestionId(q) === id && q.fingerprint === item.fingerprint)) };
  const outcome = await dispatchRepoFix(deps.repoFix, remaining, {
    at: ctx.at, fingerprint: fp, incident: item.incident, action, analysis: "",
    repo, model: ctx.model, legacyModel: ctx.legacyModel, modelEnv: ctx.modelEnv, auditMaxEntries: ctx.auditMaxEntries,
    namespace: ctx.namespace, image: ctx.image, tier: ctx.tier, actor: ctx.actor, verdict: "approved",
  });
  if (!outcome.notification) {
    return { state: outcome.state, reply: `✗ Couldn't start the fix: ${outcome.state.audit[0]?.detail ?? "unknown error"}` };
  }
  return { state: outcome.state, reply: `✓ ${outcome.notification.replace(/^▸ /, "")}`, notification: outcome.notification };
}

/** Act on the desktop's fix-PR approvals: each marker dispatches its queued item
 *  at most once, then its token is stamped so a leftover marker never re-fires.
 *  A marker whose item is gone (dispatched, cleared, or re-queued) is retired. */
export async function consumeFixApprovals(
  deps: ApproveFixDeps,
  cb: CircuitBreaker,
  state: AssistantState,
  approvals: ApprovedFix[],
  ctx: ApproveFixContext,
): Promise<{ state: AssistantState; notifications: string[] }> {
  const notifications: string[] = [];
  for (const approval of approvals) {
    if ((state.approvedFixTokens ?? []).includes(approval.token)) continue;
    const item = state.queue.filter(isApprovable).find(
      (q) => queuedSuggestionId(q) === approval.id && q.fingerprint === approval.fingerprint && q.action.kind === "openFixPR",
    );
    if (item) {
      const out = await approveQueuedFix(deps, cb, state, item, ctx);
      state = out.state;
      if (out.notification) notifications.push(out.notification);
    }
    state = { ...state, approvedFixTokens: [approval.token, ...(state.approvedFixTokens ?? [])].slice(0, MAX_APPROVED_FIXES * 2) };
  }
  return { state, notifications };
}
