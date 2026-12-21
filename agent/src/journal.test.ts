import { afterEach, beforeEach, describe, expect, test } from "vitest";
import { existsSync, mkdtempSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { appendFloorAsk, appendJournal, drainJournal, floorAsks, recentCount, writeSnapshot } from "./journal.js";
import { LOOP_GUARD_WINDOW_MS } from "./operatorPolicy.js";

let dir: string;
beforeEach(() => { dir = mkdtempSync(join(tmpdir(), "rigel-journal-")); });
afterEach(() => { rmSync(dir, { recursive: true, force: true }); });

const entry = (at: number, key: string, file?: string) => ({
  at, command: `kubectl ${key}`, key, origin: "c-1",
  snapshots: file ? [{ kind: "deployment", name: "api", namespace: "payments", file }] : [],
});

describe("journal", () => {
  test("a drain returns each change with its snapshot and empties the spool", () => {
    const file = writeSnapshot(dir, 100, 0, "kind: Deployment\n");
    appendJournal(dir, entry(100, "rollout restart payments deploy/api", file));
    appendJournal(dir, entry(101, "scale payments deploy/api"));
    const drained = drainJournal(dir);
    expect(drained.map((e) => e.key)).toEqual(["rollout restart payments deploy/api", "scale payments deploy/api"]);
    expect(drained[0]!.yaml[file]).toBe("kind: Deployment\n");
    expect(drainJournal(dir)).toEqual([]);
    expect(readdirSync(dir).filter((n) => n.startsWith("snap-") || n.startsWith("draining-"))).toEqual([]);
  });

  test("draining an empty or missing spool is harmless", () => {
    expect(drainJournal(dir)).toEqual([]);
    expect(drainJournal(join(dir, "nope"))).toEqual([]);
    expect(existsSync(join(dir, "nope"))).toBe(false);
  });

  test("the loop guard counts the same change inside the window, even after a drain", () => {
    const now = 10 * LOOP_GUARD_WINDOW_MS;
    appendJournal(dir, entry(now - LOOP_GUARD_WINDOW_MS - 1, "restart api"));
    appendJournal(dir, entry(now - 1000, "restart api"));
    appendJournal(dir, entry(now - 500, "restart api"));
    appendJournal(dir, entry(now - 400, "restart web"));
    drainJournal(dir);
    expect(recentCount(dir, "restart api", now)).toBe(2);
    expect(recentCount(dir, "restart web", now)).toBe(1);
    expect(recentCount(dir, "never ran", now)).toBe(0);
  });

  test("refused floor commands are remembered for a day", () => {
    const now = 100 * 3_600_000;
    appendFloorAsk(dir, { at: now - 25 * 3_600_000, key: "delete x pvc old", origin: "chat:a" });
    appendFloorAsk(dir, { at: now - 1000, key: "delete x pvc data", origin: "chat:a" });
    expect(floorAsks(dir, now)).toEqual([{ at: now - 1000, key: "delete x pvc data", origin: "chat:a" }]);
    expect(floorAsks(join(dir, "nope"), now)).toEqual([]);
  });
});
