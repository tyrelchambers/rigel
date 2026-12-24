import { describe, expect, test } from "vitest";
import { HANDOVER_MS, handOver, settlePullRequest,
  applyCaseFailure, applyCaseReply, assignIncidents, casePrompt, casesContext, CASE_SETTLE_MS, MAX_CASE_TURNS, REOPEN_MS, tellOf, WAITING_CLEAR_MS,
  keepSteer, noteCase, steerCase, parseCaseNotes, parseCaseReply, scopeOf, sweepCases, type CaseIncident, type CaseRecord,
} from "./cases.js";

const inc = (name: string, ns = "payments", kind = "unhealthyPod", reason = "CrashLoopBackOff"): CaseIncident => ({
  fingerprint: `${kind}|${ns}|${name}|${reason}`, incidentKind: kind, namespace: ns, name, text: `${ns}/${name}: ${reason}`,
});
const T0 = Date.parse("2026-01-01T00:00:00Z");
const open1 = (over: Partial<CaseRecord> = {}): CaseRecord => ({ ...assignIncidents([], [inc("api-1")], T0).cases[0]!, ...over });
const sweep = (cases: CaseRecord[], present: string[], now: number, o: Partial<{ reliable: boolean; slots: number; running: string[] }> = {}) =>
  sweepCases(cases, new Set(present), new Set(o.running ?? []), now, { reliable: o.reliable ?? true, slots: o.slots ?? 3 });

describe("assignIncidents", () => {
  test("trouble in one namespace opens one case; a node gets its own", () => {
    const { cases, opened } = assignIncidents([], [inc("api-1"), inc("worker-1"), inc("db-0", "data"), inc("n1", "", "cordonedNode", "cordoned")], T0);
    expect(opened).toHaveLength(3);
    expect(cases.map((c) => c.scope).sort()).toEqual(["node:n1", "ns:data", "ns:payments"]);
    const payments = cases.find((c) => c.scope === "ns:payments")!;
    expect(payments).toMatchObject({ status: "working", turns: 0, title: "2 problems in payments", nextCheckAt: T0 });
    expect(new Set(cases.map((c) => c.id)).size).toBe(3);
  });

  test("an incident a case already covers changes nothing", () => {
    const first = assignIncidents([], [inc("api-1")], T0);
    const again = assignIncidents(first.cases, [inc("api-1")], T0 + 1000);
    expect(again.opened).toEqual([]);
    expect(again.cases).toEqual(first.cases);
  });

  test("new trouble joins the case being watched and brings its next look forward", () => {
    const watching = open1({ status: "watching", nextCheckAt: T0 + 600_000 });
    const { cases, opened } = assignIncidents([watching], [inc("worker-1")], T0 + 1000);
    expect(opened).toEqual([]);
    expect(cases[0]!.fingerprints).toHaveLength(2);
    expect(cases[0]!.nextCheckAt).toBe(T0 + 1000);
  });

  test("a case waiting on the operator, parked or stuck does not absorb new trouble", () => {
    for (const status of ["waiting", "parked", "stuck"] as const) {
      const { cases, opened } = assignIncidents([open1({ status })], [inc("worker-1")], T0 + 1000);
      expect(opened).toHaveLength(1);
      expect(cases).toHaveLength(2);
    }
  });

  test("trouble that returns within a week reopens its case, session and all", () => {
    const closed = open1({ status: "resolved", closedFrom: "watching", resolvedAt: new Date(T0).toISOString(), sessionId: "s1", turns: 3, summary: "api keeps crashing" });
    const { cases, opened } = assignIncidents([closed], [inc("api-1")], T0 + 3_600_000);
    expect(opened).toEqual([]);
    expect(cases).toHaveLength(1);
    expect(cases[0]).toMatchObject({ id: closed.id, status: "working", turns: 0, sessionId: "s1", summary: "api keeps crashing", nextCheckAt: T0 + 3_600_000 });
    expect(casePrompt(cases[0]!, { incidents: [inc("api-1")] })).toMatch(/This is back/);
    expect(assignIncidents([closed], [inc("api-1")], T0 + REOPEN_MS + 1).opened).toHaveLength(1);
    expect(assignIncidents([closed], [inc("worker-1")], T0 + 1000).opened).toHaveLength(1);
  });

  test("a case the operator left alone stays left alone when its trouble returns", () => {
    const closed = open1({ status: "resolved", closedFrom: "parked", resolvedAt: new Date(T0).toISOString() });
    const { cases } = assignIncidents([closed], [inc("api-1")], T0 + 1000);
    expect(cases[0]).toMatchObject({ status: "parked", nextCheckAt: undefined });
  });

  test("another pod of the same workload is the same trouble, even while waiting", () => {
    const pod = (n: string) => inc(`shop-api-77cbf4c6c-${n}`);
    const waiting = { ...assignIncidents([], [pod("s2c45")], T0).cases[0]!, status: "waiting" as const };
    const { cases, opened } = assignIncidents([waiting], [pod("8zlps")], T0 + 1000);
    expect(opened).toEqual([]);
    expect(cases[0]!.fingerprints).toHaveLength(2);
  });

  test("scopeOf", () => {
    expect(scopeOf({ incidentKind: "unhealthyPod", namespace: "a", name: "x" })).toBe("ns:a");
    expect(scopeOf({ incidentKind: "nodeNotReady", namespace: "", name: "n1" })).toBe("node:n1");
    expect(scopeOf({ incidentKind: "x", namespace: "", name: "y" })).toBe("cluster");
  });
});

describe("sweepCases", () => {
  const fp = inc("api-1").fingerprint;

  test("a new case is dispatched, within the free slots, and never twice while running", () => {
    const cases = assignIncidents([], [inc("api-1"), inc("db-0", "data")], T0).cases;
    expect(sweep(cases, cases.flatMap((c) => c.fingerprints), T0).dispatch).toHaveLength(2);
    expect(sweep(cases, cases.flatMap((c) => c.fingerprints), T0, { slots: 1 }).dispatch).toHaveLength(1);
    expect(sweep(cases, cases.flatMap((c) => c.fingerprints), T0, { running: cases.map((c) => c.id) }).dispatch).toHaveLength(0);
  });

  test("a watched case is left alone until its next look, then called back if still failing", () => {
    const c = open1({ status: "watching", turns: 1, nextCheckAt: T0 + CASE_SETTLE_MS });
    expect(sweep([c], [fp], T0 + 1000).dispatch).toEqual([]);
    const due = sweep([c], [fp], T0 + CASE_SETTLE_MS);
    expect(due.dispatch.map((d) => d.id)).toEqual([c.id]);
    expect(due.cases[0]!.status).toBe("working");
  });

  test("resolves only after the trouble has stayed gone for the settle time", () => {
    const c = open1({ status: "watching", turns: 1, nextCheckAt: T0 + CASE_SETTLE_MS });
    const first = sweep([c], [], T0 + 1000);
    expect(first.resolved).toEqual([]);
    expect(first.dispatch).toEqual([]);
    expect(first.cases[0]!.clearSince).toBe(T0 + 1000);
    const back = sweep(first.cases, [fp], T0 + 2000);
    expect(back.cases[0]!.clearSince).toBeUndefined();
    const second = sweep(first.cases, [], T0 + 1000 + CASE_SETTLE_MS);
    expect(second.resolved.map((r) => r.id)).toEqual([c.id]);
    expect(second.cases[0]).toMatchObject({ status: "resolved", nextCheckAt: undefined });
  });

  test("an unreadable cluster never resolves a case", () => {
    const c = open1({ status: "waiting", clearSince: T0 });
    const out = sweep([c], [], T0 + 10 * CASE_SETTLE_MS, { reliable: false });
    expect(out.resolved).toEqual([]);
    expect(out.cases[0]!.status).toBe("waiting");
  });

  test("waiting, parked and stuck cases hold without a turn, and close when it clears", () => {
    for (const status of ["waiting", "parked", "stuck"] as const) {
      const c = open1({ status, nextCheckAt: undefined });
      expect(sweep([c], [fp], T0 + 3_600_000).dispatch).toEqual([]);
      const cleared = sweep([{ ...c, clearSince: T0 }], [], T0 + CASE_SETTLE_MS);
      expect(cleared.resolved).toHaveLength(status === "waiting" ? 0 : 1);
    }
  });

  test("a question outlives a pause in the symptom, but not two quiet days", () => {
    const c = open1({ status: "waiting", ask: "Raise the limit?", clearSince: T0 });
    expect(sweep([c], [], T0 + WAITING_CLEAR_MS - 1).cases[0]).toMatchObject({ status: "waiting", ask: "Raise the limit?" });
    expect(sweep([c], [], T0 + WAITING_CLEAR_MS).resolved).toHaveLength(1);
  });

  test("out of turns: the case goes stuck instead of being run again", () => {
    const c = open1({ status: "watching", turns: MAX_CASE_TURNS, nextCheckAt: T0 });
    const out = sweep([c], [fp], T0 + 1);
    expect(out.dispatch).toEqual([]);
    expect(out.stuck.map((s) => s.id)).toEqual([c.id]);
    expect(out.cases[0]!.status).toBe("stuck");
  });

  test("old resolved cases are pruned, open ones never", () => {
    const resolved = Array.from({ length: 50 }, (_, i) => open1({ id: `r${i}`, status: "resolved" }));
    const out = sweep([open1({ id: "open", status: "parked" }), ...resolved], [fp], T0);
    expect(out.cases.filter((c) => c.status === "resolved")).toHaveLength(40);
    expect(out.cases.some((c) => c.id === "open")).toBe(true);
  });
});

describe("a fix in the source code", () => {
  const other = "loggedError|prod|api-1-a|panic";
  test("holds the case open while it is written and while its pull request waits, even with the error quiet", () => {
    const c = handOver(open1(), T0);
    expect(sweep([c], [], T0 + HANDOVER_MS - 1).cases[0]).toEqual(c);
    const pr = open1({ status: "waiting", prUrl: "https://github.com/me/api/pull/1" });
    expect(sweep([pr], [], T0 + 7 * 24 * 3_600_000).cases[0]).toEqual(pr);
  });

  test("a merged one is looked at again after a deploy, a closed one is left alone", () => {
    const pr = open1({ status: "waiting", ask: "Review", prUrl: "https://github.com/me/api/pull/1" });
    expect(settlePullRequest(pr, true, T0)).toMatchObject({ status: "watching", nextCheckAt: T0 + HANDOVER_MS, ask: undefined });
    expect(settlePullRequest(pr, false, T0)).toMatchObject({ status: "parked", ask: undefined });
  });

  test("the same logged error from another pod joins the open case, a different one doesn't", () => {
    const c = open1({ status: "waiting", fingerprints: [other] });
    const at = (fingerprint: string) => assignIncidents([c], [{ fingerprint, incidentKind: "loggedError", namespace: "prod", name: "x", text: "t" }], T0);
    expect(at("loggedError|prod|api-2-b|panic").cases).toHaveLength(1);
    expect(at("loggedError|prod|api-2-b|oom").cases).toHaveLength(2);
  });
});

describe("parseCaseReply", () => {
  test("plain prose is the message and the case will be re-checked", () => {
    const r = parseCaseReply("api was OOMKilled. I raised its limit to 1Gi and it is serving again.");
    expect(r).toEqual({ message: "api was OOMKilled. I raised its limit to 1Gi and it is serving again." });
  });

  test("an ask carries the question and an optional command", () => {
    const r = parseCaseReply('The volume is full.\n```ask\n{"question":"Delete the old claim?","command":["delete","pvc","old","-n","data"],"label":"Delete old claim"}\n```');
    expect(r.message).toBe("The volume is full.");
    expect(r.ask).toEqual({ question: "Delete the old claim?", command: ["delete", "pvc", "old", "-n", "data"], label: "Delete old claim" });
    expect(parseCaseReply('```ask\n{"question":"Scale it back up?"}\n```').message).toBe("Scale it back up?");
  });

  test("followup, silence and a fix PR", () => {
    expect(parseCaseReply('Rolling out.\n```followup\n{"inMinutes":10,"note":"rollout done?"}\n```').followup).toEqual({ inMinutes: 10, note: "rollout done?" });
    const quiet = parseCaseReply('```silence\n{"reason":"expected during backups"}\n```\nNOTHING_TO_REPORT');
    expect(quiet).toEqual({ message: "", silence: { reason: "expected during backups" } });
    const pr = parseCaseReply('Limit is too low.\n```action\n{"kind":"openFixPR","title":"Raise api memory","body":"OOMKilled at 128Mi"}\n```');
    expect(pr.fixPr).toMatchObject({ kind: "openFixPR", body: "OOMKilled at 128Mi", label: "Raise api memory" });
  });

  test("a malformed or foreign block is ignored, never executed", () => {
    const r = parseCaseReply('Done.\n```ask\nnot json\n```\n```action\n{"kind":"command","args":["delete","ns","x"]}\n```');
    expect(r).toEqual({ message: "Done." });
  });
});

describe("what a turn tells the operator", () => {
  const tell = (level: string, message = "Short.") => "Long findings.\n```tell\n" + JSON.stringify({ level, message }) + "\n```";
  const ask = '\n```ask\n{"question":"Raise it?"}\n```';
  test("the message is separate from the findings", () => {
    const r = parseCaseReply(tell("urgent"));
    expect(r.message).toBe("Long findings.");
    expect(tellOf(r)).toEqual({ level: "urgent", message: "Short." });
    expect(applyCaseReply(open1(), r, "s", 0, T0)).toMatchObject({ report: "Long findings.", summary: "Short." });
  });
  test("a missing or unknown level waits for the brief", () => {
    expect(tellOf(parseCaseReply("Fixed it."))).toEqual({ level: "brief", message: "Fixed it." });
    expect(tellOf(parseCaseReply(tell("shout"))).level).toBe("brief");
  });
  test("a question is never dropped, and nothing else can claim to be one", () => {
    expect(tellOf(parseCaseReply(tell("none") + ask)).level).toBe("brief");
    expect(tellOf(parseCaseReply(tell("question") + ask)).level).toBe("question");
    expect(tellOf(parseCaseReply(tell("question"))).level).toBe("brief");
  });
});

describe("applying a turn", () => {
  const reply = (text: string) => parseCaseReply(text);
  test("a report moves the case to watching with a settle check", () => {
    const c = applyCaseReply(open1(), reply("Restarted api."), "s1", 1, T0);
    expect(c).toMatchObject({ status: "watching", turns: 1, sessionId: "s1", changes: 1, report: "Restarted api.", nextCheckAt: T0 + CASE_SETTLE_MS });
  });
  test("an ask waits; a followup is clamped to a day; silence closes", () => {
    expect(applyCaseReply(open1(), reply('```ask\n{"question":"ok?"}\n```'), "s", 0, T0)).toMatchObject({ status: "waiting", ask: "ok?", nextCheckAt: undefined });
    expect(applyCaseReply(open1(), reply('x\n```followup\n{"inMinutes":99999,"note":"n"}\n```'), "s", 0, T0).nextCheckAt).toBe(T0 + 24 * 3_600_000);
    expect(applyCaseReply(open1(), reply('```silence\n{"reason":"r"}\n```'), "s", 0, T0).status).toBe("resolved");
  });
  test("a failed turn is retried later and counts toward the limit", () => {
    expect(applyCaseFailure(open1(), "timed out", T0)).toMatchObject({ status: "watching", turns: 1, lastError: "timed out" });
  });
  test("the operator's answer is noted; 'leave it' parks the case", () => {
    const waiting = open1({ status: "waiting", ask: "ok?", turns: MAX_CASE_TURNS });
    const answered = noteCase(waiting, "they said restart it; I did", false, T0);
    expect(answered).toMatchObject({ status: "watching", ask: undefined, notes: ["they said restart it; I did"], turns: MAX_CASE_TURNS - 1 });
    expect(noteCase(waiting, "leave it", true, T0).status).toBe("parked");
  });
});

describe("steering from the app", () => {
  const stuck = open1({ status: "stuck", turns: MAX_CASE_TURNS, sessionId: "s1", nextCheckAt: undefined, lastError: "timeout" });
  test("a word from the operator restarts a stuck case at once, and the turn is told", () => {
    const s = steerCase(stuck, "roll it back", false, T0);
    expect(s).toMatchObject({ status: "working", turns: 0, nextCheckAt: T0, notes: ["roll it back"] });
    expect(sweep([s], s.fingerprints, T0).dispatch).toHaveLength(1);
    expect(casePrompt({ ...s, turns: 1 }, { incidents: [inc("api-1")] })).toMatch(/just told you what to do/);
    expect(applyCaseReply(s, parseCaseReply("Rolled back."), "s1", 0, T0).steeredAt).toBeUndefined();
    expect(steerCase(stuck, "leave", true, T0).status).toBe("parked");
  });
  test("steering during a turn outlives that turn", () => {
    const started = open1({ sessionId: "s1" });
    const done = applyCaseReply(started, parseCaseReply("Restarted it."), "s1", 0, T0 + 5);
    expect(keepSteer(started, started, done, T0 + 5)).toBe(done);
    expect(keepSteer(started, steerCase(started, "scale it down", false, T0), done, T0 + 5)).toMatchObject({ status: "working", nextCheckAt: T0 + 5, report: "Restarted it." });
    expect(keepSteer(started, steerCase(started, "", true, T0), done, T0 + 5).status).toBe("parked");
  });
});

describe("prompts", () => {
  test("a first turn states the incidents; a callback says the fix did not hold", () => {
    const c = open1();
    expect(casePrompt(c, { incidents: [inc("api-1")] })).toMatch(/monitor found this[\s\S]*payments\/api-1: CrashLoopBackOff/);
    const back = casePrompt({ ...c, turns: 1, sessionId: "s1", notes: ["try a rollback"] }, { incidents: [inc("api-1")], hints: ["kubectl uncordon n1"] });
    expect(back).toMatch(/has not held/);
    expect(back).toMatch(/try a rollback/);
    expect(back).toMatch(/kubectl uncordon n1/);
  });
  test("the chat context lists open cases and how to record an answer", () => {
    const ctx = casesContext([open1({ status: "waiting", ask: "Delete the claim?" })], T0);
    expect(ctx).toMatch(/\[waiting\]/);
    expect(ctx).toMatch(/Delete the claim\?/);
    expect(casesContext([], T0)).toBe("");
    expect(parseCaseNotes('ok\n```case\n{"id":"c-1","note":"left alone","leave":true}\n```')).toEqual([{ id: "c-1", note: "left alone", leave: true }]);
  });
});
