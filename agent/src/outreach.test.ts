import { beforeEach, describe, expect, test, vi } from "vitest";

const runModelMock = vi.hoisted(() => vi.fn());
vi.mock("./runModel.js", () => ({ runModel: (...a: unknown[]) => runModelMock(...a) }));

import { CASE_SETTLE_MS, type CaseRecord } from "./cases.js";
import { assembleBrief, briefed, clockLine, closeOut, composeBrief, inQuietHours, isBriefDue, recoveries, REMIND_MS, REPEAT_MS, route } from "./outreach.js";
import { parseOperatorHours, type RuntimeConfig } from "./runtimeConfig.js";
import { emptyState, type AssistantState } from "./state.js";

const hours = { start: "22:00", end: "07:00", timezone: "America/Toronto" };
const NOON = Date.parse("2026-01-10T17:00:00Z");
const NIGHT = Date.parse("2026-01-10T08:00:00Z");

const kase = (over: Partial<CaseRecord> = {}): CaseRecord => ({
  id: "c-1", title: "shop/api: Degraded", scope: "ns:shop", status: "watching", openedAt: new Date(NOON - 3_600_000).toISOString(),
  updatedAt: "", fingerprints: ["degradedDeployment|shop|api|Degraded"], turns: 1, changes: 0, summary: "The shop is down.", ...over,
});
const withCases = (...cases: CaseRecord[]): AssistantState => ({ ...emptyState(), cases });

beforeEach(() => runModelMock.mockReset());

describe("operator hours", () => {
  test("quiet hours wrap midnight in the operator's timezone", () => {
    expect(inQuietHours(hours, NIGHT)).toBe(true);
    expect(inQuietHours(hours, NOON)).toBe(false);
    expect(inQuietHours(hours, Date.parse("2026-01-10T12:00:00Z"))).toBe(false);
    expect(clockLine(hours, NOON)).toContain("Saturday, January 10, 12:00 PM");
  });

  test("settings: an unreadable window uses the default, and a digest can supply the timezone", () => {
    expect(parseOperatorHours({ window: "23:00-06:30", timezone: "Europe/London" })).toEqual({ start: "23:00", end: "06:30", timezone: "Europe/London" });
    const digests = JSON.stringify([{ id: "a", enabled: false, label: "Morning", channel: "matrix", days: [1], time: "07:00", timezone: "America/Toronto", lookback: { mode: "sinceLast" }, createdAt: "x" }]);
    expect(parseOperatorHours({ window: "late", digests })).toEqual(hours);
    expect(parseOperatorHours({ timezone: "Nowhere/Land" }).timezone).toBe("UTC");
  });
});

describe("route", () => {
  test("urgent goes out at any hour, a question waits for the end of quiet hours", () => {
    expect(route(withCases(kase()), { level: "urgent", text: "Down.", caseId: "c-1" }, hours, NIGHT).send).toBe("Down.");
    const asking = withCases(kase({ status: "waiting", ask: "Restore?" }));
    expect(route(asking, { level: "question", text: "Restore?", caseId: "c-1" }, hours, NOON).send).toBe("Restore?");
    const held = route(asking, { level: "question", text: "Restore?", caseId: "c-1" }, hours, NIGHT);
    expect(held.send).toBeNull();
    expect(held.state.outbox).toHaveLength(1);
  });

  test("the brief keeps one line per case, and `none` keeps nothing", () => {
    const one = route(withCases(kase()), { level: "brief", text: "First.", caseId: "c-1" }, hours, NOON).state;
    const two = route(one, { level: "brief", text: "Second.", caseId: "c-1" }, hours, NOON).state;
    expect(two.outbox!.map((o) => o.text)).toEqual(["Second."]);
    expect(route(two, { level: "none", text: "x", caseId: "c-1" }, hours, NOON)).toEqual({ state: two, send: null });
  });

  test("one case interrupts once, until it gets worse, needs an answer, or time has passed", () => {
    const update = { level: "urgent" as const, text: "Down.", caseId: "c-1" };
    const told = route(withCases(kase()), update, hours, NOON).state;
    expect(route(told, update, hours, NOON + 60_000).send).toBeNull();
    expect(route(told, update, hours, NOON + REPEAT_MS).send).toBe("Down.");
    const needsAnswer = { ...told, cases: told.cases!.map((c) => ({ ...c, status: "waiting" as const })) };
    expect(route(needsAnswer, update, hours, NOON + 60_000).send).toBe("Down.");
    const minor = withCases(kase({ told: { at: NOON, level: "question", asked: true } }));
    expect(route(minor, update, hours, NOON + 60_000).send).toBe("Down.");
  });
});

describe("closing a case", () => {
  const close = (c: Partial<CaseRecord>, outbox: AssistantState["outbox"] = []) => {
    const done = kase({ status: "resolved", closedFrom: "watching", ...c });
    return closeOut({ ...withCases(done), outbox }, done, NOON);
  };
  const told = { at: NOON - 1000, level: "urgent" as const, asked: false };

  test("trouble the operator never heard about closes silently", () => {
    expect(close({ changes: 2 })).toMatchObject({ send: null, state: { outbox: [] } });
  });
  test("an outage they were told about gets an end, and only a change is called a fix", () => {
    expect(close({ told, changes: 1 }).send).toMatch(/^It is fixed/);
    expect(close({ told }).send).toMatch(/nothing was changed/);
  });
  test("a blip still waiting for the brief drops out of it, a fix stays", () => {
    const item = { at: "", text: "x", caseId: "c-1" };
    expect(close({}, [item]).state.outbox).toEqual([]);
    expect(close({ changes: 1 }, [item]).state.outbox).toEqual([expect.objectContaining({ outcome: "fixed" })]);
  });
  test("a question dropped after two quiet days is mentioned in the brief", () => {
    expect(close({ closedFrom: "waiting" }).state.outbox).toEqual([expect.objectContaining({ outcome: "dropped" })]);
    expect(close({ closedFrom: "stuck", told: { ...told, level: "question", asked: true } }).state.outbox).toEqual([expect.objectContaining({ outcome: "dropped" })]);
  });
  test("an outage that passes while its question is open is reported once", () => {
    const s = withCases(kase({ status: "waiting", ask: "Restore?", told, clearSince: NOON - CASE_SETTLE_MS }));
    const first = recoveries(s, NOON);
    expect(first.send).toEqual([expect.stringContaining("Restore?")]);
    expect(recoveries(first.state, NOON).send).toEqual([]);
  });
});

describe("the daily brief", () => {
  const SEVEN = Date.parse("2026-01-10T12:00:00Z");

  test("is due once a day, when quiet hours end", () => {
    const s = { ...emptyState(), brief: { at: new Date(SEVEN - 3_600_000).toISOString(), asks: [] } };
    expect(isBriefDue(s, hours, SEVEN - 1000)).toBe(false);
    expect(isBriefDue(s, hours, SEVEN + 1000)).toBe(true);
    expect(isBriefDue(briefed(s, { asks: [], news: [] }, SEVEN + 1000), hours, SEVEN + 60_000)).toBe(false);
    expect(isBriefDue(emptyState(), hours, SEVEN)).toBe(false);
  });

  test("a question appears once, not also as news, and returns only after a few days", () => {
    const s = { ...withCases(kase({ status: "waiting", ask: "Raise the limit?" })), outbox: [{ at: "", text: "x", caseId: "c-1" }, { at: "", text: "A PR was opened." }] };
    const b = assembleBrief(s, SEVEN);
    expect(b.asks).toEqual([{ caseId: "c-1", about: "The shop is down.", ask: "Raise the limit?" }]);
    expect(b.news).toEqual([{ about: "A PR was opened.", status: "note" }]);
    const after = briefed(s, b, SEVEN);
    expect(after.brief!.asks).toEqual(["c-1"]);
    expect(after.outbox).toEqual([]);
    expect(assembleBrief(after, SEVEN + 86_400_000).asks).toEqual([]);
    expect(assembleBrief(after, SEVEN + REMIND_MS).asks).toHaveLength(1);
  });

  test("still reads as a message when the model is unavailable", async () => {
    runModelMock.mockRejectedValueOnce(new Error("down"));
    const text = await composeBrief({ hours } as RuntimeConfig, { asks: [{ caseId: "c", about: "The shop is slow.", ask: "Restart it?" }], news: [] }, SEVEN);
    expect(text).toBe("I need your answer on this:\n\n1. The shop is slow.\nRestart it?");
  });
});
