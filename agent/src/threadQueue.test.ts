import { describe, expect, test } from "vitest";
import { Mutex, ThreadQueue } from "./threadQueue.js";

const tick = (ms = 5) => new Promise((r) => setTimeout(r, ms));

describe("ThreadQueue", () => {
  test("runs one key in order and different keys side by side", async () => {
    const q = new ThreadQueue();
    const log: string[] = [];
    q.run("a", async () => { log.push("a1 start"); await tick(20); log.push("a1 end"); });
    q.run("a", async () => { log.push("a2"); });
    q.run("b", async () => { log.push("b1"); });
    expect(q.busy("a")).toBe(true);
    await q.idle();
    expect(log.indexOf("a1 end")).toBeLessThan(log.indexOf("a2"));
    expect(log.indexOf("b1")).toBeLessThan(log.indexOf("a1 end"));
    expect(q.busy("a")).toBe(false);
  });

  test("a failed task does not block the next one", async () => {
    const q = new ThreadQueue();
    let ran = false;
    q.run("a", async () => { throw new Error("boom"); });
    q.run("a", async () => { ran = true; });
    await q.idle();
    expect(ran).toBe(true);
  });
});

describe("Mutex", () => {
  test("holders never overlap, and a throw releases the lock", async () => {
    const m = new Mutex();
    const log: string[] = [];
    const first = m.run(async () => { log.push("1 in"); await tick(15); log.push("1 out"); });
    const failing = m.run(async () => { throw new Error("boom"); });
    const last = m.run(async () => { log.push("3 in"); return 3; });
    await expect(failing).rejects.toThrow("boom");
    await first;
    expect(await last).toBe(3);
    expect(log).toEqual(["1 in", "1 out", "3 in"]);
  });
});
