import { appendAudit, problemKey, type AssistantState, type AuditActor, type QueuedSuggestion, type Tier, type Verdict } from "./state.js";
import type { SuggestedAction } from "./action.js";
import type { ResolvedRepo } from "./autofixScope.js";
import type { EnvEntry } from "./config.js";
import type { ModelSelection } from "./providers/types.js";
import type { KubectlResult } from "./kubectl.js";
import {
  buildFixJob,
  buildFixSpecConfigMap,
  fixJobId,
  fixResourceName,
  type FixMeta,
  type FixSpec,
} from "./fixJob.js";

/**
 * The dispatch seam for an `openFixPR` proposal: creates the per-fix ConfigMap +
 * one-shot Job that writes the fix and opens the PR, and records the pending
 * outcome into the agent's state. It runs no git itself and never throws — every
 * cluster touch is the injected `deps`, and IO failures are captured into the
 * recorded outcome. An app with no known repository is skipped before anything is
 * created.
 */
export interface RepoFixDeps {
  /** True when a fix Job already exists for this id (dedup — don't re-create). */
  jobExists: (name: string, namespace: string) => Promise<boolean>;
  /** Apply a manifest (the agent's `kubectlApply` — JSON piped to `kubectl apply -f -`). */
  apply: (manifest: string) => Promise<KubectlResult>;
  /** The Secret in the state namespace to read the GitHub token from, or null when
   *  no GitHub account is connected. `name` is free for a copy, if one is needed. */
  tokenSecret: (name: string) => Promise<string | null>;
}

export interface RepoFixDispatch {
  at: string;
  fingerprint: string;
  /** Human-readable incident description (from the loop's `describe`). */
  incident: string;
  action: SuggestedAction;
  analysis: string;
  /** The app's repository, or null when auto-fix doesn't cover it. */
  repo: ResolvedRepo | null;
  /** The assistant's model, and the fallback for one without a credential. */
  model: ModelSelection;
  legacyModel: ModelSelection;
  /** The model credential env entries the Job signs in with. */
  modelEnv: EnvEntry[];
  /** The case that handed the fix over. */
  caseId?: string;
  auditMaxEntries: number;
  /** Namespace the fix ConfigMap + Job are created in (the agent's state ns). */
  namespace: string;
  /** The fix-runner image (same immutable tag as the agent) the Job runs. */
  image: string;
  tier: Tier;
  /** Who the audit names: "pr" by default, "chat" or "desktop" when approved there. */
  actor?: AuditActor;
  /** Set when an operator approved the queued fix. */
  verdict?: Verdict;
}

export interface RepoFixOutcome {
  state: AssistantState;
  /** A line to surface in this tick's notifications when a fix PR was queued. */
  notification?: string;
}

/** The Job's name for this problem in this app: the same problem maps to the same
 *  Job, so it is never worked on twice at once. */
export function fixJobName(app: string, fingerprint: string): string {
  return fixResourceName(fixJobId(app, problemKey(fingerprint)));
}

function toFixSpec(d: RepoFixDispatch, repo: ResolvedRepo, title: string): FixSpec {
  // Items queued before fixes were written in a checkout carry a whole file.
  const file = d.action.filePath && d.action.content
    ? `\n\nThe proposed change is to replace ${d.action.filePath} with:\n\n${d.action.content}` : "";
  return {
    app: repo.app, repoURL: repo.repoURL, branch: repo.branch, path: repo.path, title,
    brief: `${d.action.body ?? d.incident}${file}`,
    model: d.model, legacyModel: d.legacyModel,
  };
}

export async function dispatchRepoFix(
  deps: RepoFixDeps,
  state: AssistantState,
  d: RepoFixDispatch,
): Promise<RepoFixOutcome> {
  if (!d.repo) {
    return {
      state: appendAudit(state, {
        at: d.at, fingerprint: d.fingerprint, incident: d.incident, proposal: d.action.label,
        tier: d.tier, outcome: "skipped",
        detail: "auto-fix is off for this app, or its repository isn't known",
        analysis: truncate(d.analysis),
        actor: d.actor ?? "pr", verdict: d.verdict,
      }, d.auditMaxEntries),
    };
  }

  const suggestion = d.action.title && d.action.title.trim() ? d.action.title.trim() : d.action.label;

  // The name is stable for the problem, so an existing Job is left to finish. A
  // misconfigured image or an apply error is recorded as a failure, never thrown.
  const name = fixJobName(d.repo.app, d.fingerprint);
  const id = fixJobId(d.repo.app, problemKey(d.fingerprint));
  try {
    if (!d.image) {
      return {
        state: appendAudit(state, {
          at: d.at, fingerprint: d.fingerprint, incident: d.incident, proposal: suggestion,
          tier: d.tier, outcome: "failure",
          detail: "the fix was wanted, but the fix-runner image is not configured (RIGEL_FIX_RUNNER_IMAGE): cannot open the PR",
          analysis: truncate(d.analysis),
          actor: d.actor ?? "pr", verdict: d.verdict,
        }, d.auditMaxEntries),
      };
    }
    if (!(await deps.jobExists(name, d.namespace))) {
      const tokenSecret = await deps.tokenSecret(name);
      if (!tokenSecret) throw new Error("no GitHub account is connected in Rigel");
      const spec = toFixSpec(d, d.repo, suggestion);
      // Provenance stamped on both resources so the Phase-4 reconcile can rebuild
      // the PullRequestRecord + notification from the completed Job alone.
      const meta: FixMeta = {
        fingerprint: d.fingerprint,
        incident: d.incident,
        repoURL: d.repo.repoURL,
        branch: d.repo.branch,
        source: d.repo.app,
        title: suggestion,
      };
      const cm = await deps.apply(JSON.stringify(buildFixSpecConfigMap(d.namespace, id, spec, meta)));
      if (cm.code !== 0) throw new Error(`creating the fix ConfigMap failed: ${cm.stderr || cm.stdout}`);
      const job = await deps.apply(JSON.stringify(buildFixJob({ namespace: d.namespace, id, image: d.image, tokenSecret, modelEnv: d.modelEnv, meta })));
      if (job.code !== 0) throw new Error(`creating the fix Job failed: ${job.stderr || job.stdout}`);
    }
  } catch (err) {
    return {
      state: appendAudit(state, {
        at: d.at, fingerprint: d.fingerprint, incident: d.incident, proposal: suggestion,
        tier: d.tier, outcome: "failure",
        detail: truncate(`the fix was wanted, but the fix Job could not be created (fail-safe): ${String(err)}`),
        analysis: truncate(d.analysis),
        actor: d.actor ?? "pr", verdict: d.verdict,
      }, d.auditMaxEntries),
    };
  }

  const detail = `working on a fix in ${d.repo.repoURL}`;
  let next = appendAudit(state, {
    at: d.at, fingerprint: d.fingerprint, incident: d.incident, proposal: suggestion,
    tier: d.tier, outcome: "queued", detail, analysis: truncate(d.analysis),
    actor: d.actor ?? "pr", verdict: d.verdict,
  }, d.auditMaxEntries);

  // Surface the pending fix in the approval queue for visibility. The fix-runner
  // Job (not the kubectl executor) opens the PR; the approve path refuses to
  // "run" a repo-fix item, so this can never reach the executor.
  const exists = next.queue.some((q) => q.incident === d.incident && q.suggestion === suggestion);
  if (!exists) {
    const queued: QueuedSuggestion = {
      at: d.at, fingerprint: d.fingerprint, incident: d.incident, suggestion,
      reason: "Working on a fix in the source code", action: d.action, pending: true,
      ...(d.caseId ? { caseId: d.caseId } : {}),
    };
    next = { ...next, queue: [queued, ...next.queue].slice(0, d.auditMaxEntries) };
  }
  return { state: next, notification: `▸ Working on a fix in ${d.repo.app}'s source: ${suggestion}` };
}

function truncate(s: string, max = 2000): string {
  return s.length > max ? s.slice(0, max) + "…" : s;
}
