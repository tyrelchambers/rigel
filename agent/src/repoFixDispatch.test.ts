import { describe, expect, test, vi } from "vitest";
import { dispatchRepoFix, fixJobName, type RepoFixDeps, type RepoFixDispatch } from "./repoFixDispatch.js";
import { emptyState } from "./state.js";
import type { SuggestedAction } from "./action.js";
import type { ResolvedRepo } from "./autofixScope.js";
import type { KubectlResult } from "./kubectl.js";

const REPO: ResolvedRepo = { app: "default/memos", repoURL: "https://github.com/me/infra", branch: "main", path: "apps/memos" };

const ACTION: SuggestedAction = {
  label: "Open fix PR",
  kind: "openFixPR",
  title: "Bump memos image to a healthy tag",
  body: "The current tag CrashLoops.",
};

const MODEL = { provider: "claude", model: "claude-opus-5-6" } as RepoFixDispatch["model"];
const ok: KubectlResult = { stdout: "", stderr: "", code: 0 };

/** Deps with a fresh apply spy + a controllable job-existence answer. */
function deps(over: Partial<RepoFixDeps> = {}): { d: RepoFixDeps; applied: () => unknown[] } {
  const apply = vi.fn<(manifest: string) => Promise<KubectlResult>>(async () => ok);
  const d: RepoFixDeps = {
    jobExists: async () => false,
    apply,
    tokenSecret: async () => "rigel-github",
    ...over,
  };
  return { d, applied: () => apply.mock.calls.map((c) => JSON.parse(c[0])) };
}

function base(overrides: Partial<RepoFixDispatch> = {}): RepoFixDispatch {
  return {
    at: "2026-06-29T00:00:00.000Z",
    fingerprint: "unhealthyPod|default|memos-abc|CrashLoopBackOff",
    incident: "default/memos-abc: CrashLoopBackOff",
    action: ACTION,
    analysis: "image tag is wrong",
    repo: REPO,
    model: MODEL, legacyModel: MODEL, modelEnv: [], caseId: "c-1",
    auditMaxEntries: 200,
    namespace: "default",
    image: "ghcr.io/me/rigel-assistant:abc123",
    tier: "review",
    ...overrides,
  };
}

describe("dispatchRepoFix", () => {
  test("a known repository → creates the fix ConfigMap + Job and records a 'pending' queued outcome", async () => {
    const { d, applied } = deps();
    const { state, notification } = await dispatchRepoFix(d, emptyState(), base());

    const kinds = applied().map((m) => (m as { kind: string }).kind);
    expect(kinds).toEqual(["ConfigMap", "Job"]); // ConfigMap first, then the Job
    expect(state.audit[0]).toMatchObject({ outcome: "queued", tier: "review", proposal: ACTION.title, actor: "pr" });
    expect(state.audit[0]?.detail).toContain("github.com/me/infra");
    expect(state.queue[0]).toMatchObject({ suggestion: ACTION.title, action: { kind: "openFixPR" }, pending: true, caseId: "c-1" });
    expect(notification).toBe("▸ Working on a fix in default/memos's source: Bump memos image to a healthy tag");
  });

  test("the same problem on another pod is the same Job", () => {
    const name = fixJobName("default/memos", "loggedError|default|memos-abc-1|panic");
    expect(fixJobName("default/memos", "loggedError|default|memos-def-2|panic")).toBe(name);
    expect(fixJobName("default/memos", "loggedError|default|memos-abc-1|oom")).not.toBe(name);
  });

  test("no connected GitHub account → a failure that says so, NO Job created", async () => {
    const { d, applied } = deps({ tokenSecret: async () => null });
    const { state } = await dispatchRepoFix(d, emptyState(), base());
    expect(applied()).toHaveLength(0);
    expect(state.audit[0]?.detail).toMatch(/no GitHub account is connected/);
  });

  test("an item queued with a whole file hands it over as the proposed change", async () => {
    const { d, applied } = deps();
    await dispatchRepoFix(d, emptyState(), base({ action: { ...ACTION, filePath: "a.yaml", content: "kind: X" } }));
    const spec = JSON.parse((applied()[0] as { data: Record<string, string> }).data["spec.json"]!);
    expect(spec.brief).toMatch(/replace a\.yaml with:\n\nkind: X/);
  });

  test("no known repository → skipped, NO Job created", async () => {
    const { d, applied } = deps();
    const { state } = await dispatchRepoFix(d, emptyState(), base({ repo: null }));
    expect(applied()).toHaveLength(0);
    expect(state.audit[0]?.outcome).toBe("skipped");
    expect(state.audit[0]?.actor).toBe("pr");
    expect(state.audit[0]?.detail).toMatch(/repository isn't known/);
    expect(state.queue).toHaveLength(0);
  });

  test("falls back to the action label when no title is given", async () => {
    const { d } = deps();
    const { state } = await dispatchRepoFix(d, emptyState(), base({ action: { ...ACTION, title: undefined } }));
    expect(state.audit[0]?.proposal).toBe("Open fix PR");
  });

  test("does not double-queue, and skips re-creating the Job when one already exists (dedup)", async () => {
    const { d, applied } = deps({ jobExists: async () => true });
    const first = await dispatchRepoFix(d, emptyState(), base());
    const second = await dispatchRepoFix(d, first.state, base());
    expect(applied()).toHaveLength(0); // Job already exists → never re-applied
    expect(second.state.queue).toHaveLength(1);
  });

  test("an unconfigured image is recorded as a failure, no Job created", async () => {
    const { d, applied } = deps();
    const { state } = await dispatchRepoFix(d, emptyState(), base({ image: "" }));
    expect(applied()).toHaveLength(0);
    expect(state.audit[0]).toMatchObject({ outcome: "failure", actor: "pr" });
    expect(state.audit[0]?.detail).toMatch(/RIGEL_FIX_RUNNER_IMAGE/);
  });

  test("an apply failure is captured as a failure outcome, never thrown", async () => {
    const { d } = deps({ apply: async () => ({ stdout: "", stderr: "forbidden", code: 1 }) });
    const { state } = await dispatchRepoFix(d, emptyState(), base());
    expect(state.audit[0]).toMatchObject({ outcome: "failure", actor: "pr" });
    expect(state.audit[0]?.detail).toMatch(/could not be created/);
  });

  test("never throws", async () => {
    const { d } = deps();
    await expect(dispatchRepoFix(d, emptyState(), base())).resolves.toBeDefined();
  });
});
