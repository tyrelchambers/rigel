import { afterEach, describe, expect, test, vi } from "vitest";
import { pullRequestOutcome, settlePullRequests } from "./pullRequestWatch.js";
import { emptyState, type AssistantState } from "./state.js";

const URL = "https://github.com/me/api/pull/1";
afterEach(() => vi.unstubAllGlobals());

describe("pullRequestOutcome", () => {
  const github = (status: number, body: unknown) => vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify(body), { status })));

  test.each([
    [{ state: "open", merged_at: null }, null],
    [{ state: "closed", merged_at: null }, "closed"],
    [{ state: "closed", merged_at: "2026-01-01T00:00:00Z" }, "merged"],
  ])("%j is %s", async (body, want) => {
    github(200, body);
    expect(await pullRequestOutcome(URL, "t")).toBe(want);
  });

  test("an unreadable one counts as open, and only GitHub pull requests are asked about", async () => {
    github(404, {});
    expect(await pullRequestOutcome(URL, "t")).toBeNull();
    vi.mocked(fetch).mockClear();
    expect(await pullRequestOutcome("https://example.com/me/api/pull/1", "t")).toBeNull();
    expect(fetch).not.toHaveBeenCalled();
  });
});

test("settlePullRequests moves only the waiting case on and marks its record", async () => {
  const c = { id: "c-1", title: "api", scope: "s", status: "waiting", openedAt: "t", updatedAt: "t", fingerprints: ["f"], turns: 1, changes: 0, prUrl: URL };
  const state = { ...emptyState(), cases: [c, { ...c, id: "c-2", status: "resolved" }], pullRequests: [{ prUrl: URL, status: "open" }] } as unknown as AssistantState;
  const outcome = vi.fn(async () => "merged" as const);
  const out = await settlePullRequests(state, 5, outcome);
  expect(outcome).toHaveBeenCalledTimes(1);
  expect(out.cases!.map((x) => x.status)).toEqual(["watching", "resolved"]);
  expect(out.pullRequests![0]!.status).toBe("merged");
});
