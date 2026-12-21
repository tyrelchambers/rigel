import { describe, expect, test } from "vitest";
import { ThreadHistory } from "./threadHistory.js";

describe("ThreadHistory", () => {
  test("a thread with no history has no preamble", () => {
    expect(new ThreadHistory().preamble("t", 1000)).toBe("");
  });

  test("keeps the newest turns, clipped, oldest first", () => {
    const h = new ThreadHistory(2, 10);
    h.add("t", "one", "a", 1);
    h.add("t", "two", "b", 2);
    h.add("t", "three is a long question", "c", 3);
    const p = h.preamble("t", 4);
    expect(p).not.toContain("Operator: one");
    expect(p.indexOf("Operator: two")).toBeLessThan(p.indexOf("Operator: three is …"));
    expect(p).toContain("You: c");
  });

  test("drops turns older than the age limit", () => {
    const h = new ThreadHistory(6, 600, 1000);
    h.add("t", "old", "a", 0);
    expect(h.preamble("t", 5000)).toBe("");
  });

  test("round-trips through a snapshot and ignores a malformed one", () => {
    const h = new ThreadHistory();
    h.add("t", "why is api down", "It was OOMKilled; I raised the limit.", 10);
    const copy = new ThreadHistory();
    copy.load(JSON.parse(JSON.stringify(h.snapshot())));
    copy.load({ bad: "nope" } as never);
    expect(copy.preamble("t", 20)).toContain("OOMKilled");
    copy.clear("t");
    expect(copy.preamble("t", 20)).toBe("");
  });
});
