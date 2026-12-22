import { describe, expect, test } from "vitest";
import { buildClaudeArgs, ClaudeStreamReader, parseClaudeResult } from "./claude.js";

describe("parseClaudeResult", () => {
  test("extracts result text, cost, and success flag from a json envelope", () => {
    const stdout = JSON.stringify({
      type: "result",
      subtype: "success",
      is_error: false,
      result: "pong",
      total_cost_usd: 0.17424125,
    });
    const r = parseClaudeResult(stdout);
    expect(r.text).toBe("pong");
    expect(r.costUsd).toBeCloseTo(0.17424125, 6);
    expect(r.isError).toBe(false);
  });

  test("surfaces is_error from the envelope", () => {
    const stdout = JSON.stringify({ type: "result", is_error: true, result: "boom", total_cost_usd: 0.01 });
    expect(parseClaudeResult(stdout).isError).toBe(true);
  });

  test("treats missing total_cost_usd as zero", () => {
    const stdout = JSON.stringify({ type: "result", is_error: false, result: "ok" });
    expect(parseClaudeResult(stdout).costUsd).toBe(0);
  });

  test("tolerates leading log noise before the json object", () => {
    const stdout = "some stderr-ish noise\n" + JSON.stringify({ is_error: false, result: "hi", total_cost_usd: 0 });
    expect(parseClaudeResult(stdout).text).toBe("hi");
  });

  test("throws on unparseable output", () => {
    expect(() => parseClaudeResult("not json at all")).toThrow();
  });

  test("surfaces structured_output when --json-schema was used", () => {
    const stdout = JSON.stringify({
      is_error: false,
      result: "{...}",
      total_cost_usd: 0.02,
      structured_output: { decision: "approve", confidence: 0.9, reason: "ok" },
    });
    expect(parseClaudeResult(stdout).structuredOutput).toEqual({
      decision: "approve",
      confidence: 0.9,
      reason: "ok",
    });
  });

  test("structuredOutput is undefined when absent", () => {
    const stdout = JSON.stringify({ is_error: false, result: "hi", total_cost_usd: 0 });
    expect(parseClaudeResult(stdout).structuredOutput).toBeUndefined();
  });

  test("captures session_id from the envelope", () => {
    const stdout = JSON.stringify({ is_error: false, result: "hi", total_cost_usd: 0, session_id: "sess-abc" });
    expect(parseClaudeResult(stdout).sessionId).toBe("sess-abc");
  });

  test("sessionId is undefined when absent", () => {
    const stdout = JSON.stringify({ is_error: false, result: "hi", total_cost_usd: 0 });
    expect(parseClaudeResult(stdout).sessionId).toBeUndefined();
  });
});

test("buildClaudeArgs includes --settings when settingsJson is set", () => {
  const args = buildClaudeArgs({ model: "sonnet", prompt: "hi", settingsJson: '{"hooks":{}}' });
  const i = args.indexOf("--settings");
  expect(i).toBeGreaterThan(-1);
  expect(args[i + 1]).toBe('{"hooks":{}}');
});

describe("streaming", () => {
  const ev = (o: unknown): string => JSON.stringify(o) + "\n";
  const text = (t: string) => ({ type: "assistant", message: { content: [{ type: "text", text: t }] } });
  const tool = () => ({ type: "assistant", message: { content: [{ type: "tool_use", id: "t1", name: "Bash", input: {} }] } });
  const result = (t: string) => ({ type: "result", is_error: false, result: t, total_cost_usd: 0.02, session_id: "s9" });

  test("asks for a stream only when a relay is given", () => {
    const base = { model: "m", prompt: "p" };
    expect(buildClaudeArgs(base).join(" ")).toContain("--output-format json");
    const args = buildClaudeArgs({ ...base, onInterimText: () => {} }).join(" ");
    expect(args).toContain("--output-format stream-json");
    expect(args).toContain("--verbose");
  });

  test("relays text that is followed by a tool call, and keeps the answer for the result", () => {
    const seen: string[] = [];
    const r = new ClaudeStreamReader((t) => seen.push(t));
    const all = ev({ type: "system", subtype: "init" }) + ev(text("Checking the payments pods.")) + ev(tool()) +
      ev({ type: "user", message: { content: [] } }) + ev(text("It was OOMKilled; I raised the limit.")) + ev(result("It was OOMKilled; I raised the limit."));
    // Fed in awkward pieces, as a pipe would deliver it.
    for (let i = 0; i < all.length; i += 37) r.push(all.slice(i, i + 37));
    expect(seen).toEqual(["Checking the payments pods."]);
    expect(r.result()).toMatchObject({ text: "It was OOMKilled; I raised the limit.", sessionId: "s9", isError: false });
  });

  test("text and tool call in one message, and a second text, both count as interim", () => {
    const seen: string[] = [];
    const r = new ClaudeStreamReader((t) => seen.push(t));
    r.push(ev({ type: "assistant", message: { content: [{ type: "text", text: "Looking." }, { type: "tool_use", id: "a", name: "Bash", input: {} }] } }));
    r.push(ev(text("Found a bad image tag.")) + ev(text("Rolled back.")) + ev(result("Rolled back.")));
    expect(seen).toEqual(["Looking.", "Found a bad image tag."]);
  });

  test("ignores a subagent's text and stray non-JSON lines; a throwing relay is harmless", () => {
    const r = new ClaudeStreamReader(() => { throw new Error("send failed"); });
    r.push("warning: something\n" + ev({ ...text("inner"), parent_tool_use_id: "x" }) + ev(text("one")) + ev(tool()));
    r.push(JSON.stringify(result("done"))); // no trailing newline
    expect(r.result().text).toBe("done");
  });

  test("a stream with no result is an error", () => {
    const r = new ClaudeStreamReader(() => {});
    r.push(ev(text("hello")));
    expect(() => r.result()).toThrow(/without a result/);
  });
});
