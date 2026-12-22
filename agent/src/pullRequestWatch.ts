import { settlePullRequest, type CaseRecord } from "./cases.js";
import type { AssistantState } from "./state.js";

/** How often GitHub is asked about the pull requests cases wait on. */
export const PR_CHECK_MS = 10 * 60_000;

/** What became of a pull request, or null while it is open or can't be read. */
export async function pullRequestOutcome(prUrl: string, token: string): Promise<"merged" | "closed" | null> {
  const m = /^https:\/\/github\.com\/([^/]+\/[^/]+)\/pull\/(\d+)$/.exec(prUrl);
  if (!m) return null;
  try {
    const res = await fetch(`https://api.github.com/repos/${m[1]}/pulls/${m[2]}`, {
      headers: { Authorization: `Bearer ${token}`, Accept: "application/vnd.github+json", "User-Agent": "rigel" },
      signal: AbortSignal.timeout(15_000),
    });
    if (!res.ok) return null;
    const pr = (await res.json()) as { state?: string; merged_at?: string | null };
    if (pr.merged_at) return "merged";
    return pr.state === "closed" ? "closed" : null;
  } catch {
    return null;
  }
}

/** The cases waiting for the operator to deal with a pull request. */
export const waitingOnPr = (c: CaseRecord): boolean => c.status === "waiting" && !!c.prUrl;

/** Move the cases whose pull request was merged or closed on. */
export async function settlePullRequests(
  state: AssistantState,
  now: number,
  outcome: (prUrl: string) => Promise<"merged" | "closed" | null>,
): Promise<AssistantState> {
  for (const c of (state.cases ?? []).filter(waitingOnPr)) {
    const result = await outcome(c.prUrl!);
    if (!result) continue;
    state = {
      ...state,
      cases: state.cases!.map((x) => (x.id === c.id ? settlePullRequest(x, result === "merged", now) : x)),
      pullRequests: state.pullRequests?.map((p) => (p.prUrl === c.prUrl ? { ...p, status: result } : p)),
    };
  }
  return state;
}
