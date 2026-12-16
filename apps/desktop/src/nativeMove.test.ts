import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { loadNativeMove, saveNativeMove, shouldShowNativeMove, snooze, SNOOZE_MS } from "./nativeMove";

describe("native move notice", () => {
  it("shows when never snoozed", () => {
    expect(shouldShowNativeMove({}, 1000)).toBe(true);
  });

  it("stays quiet while snoozed, then shows again", () => {
    const s = snooze(1000);
    expect(shouldShowNativeMove(s, 1000 + SNOOZE_MS - 1)).toBe(false);
    expect(shouldShowNativeMove(s, 1000 + SNOOZE_MS)).toBe(true);
  });

  it("round-trips through userData and tolerates a missing file", () => {
    const dir = mkdtempSync(join(tmpdir(), "native-move-"));
    expect(loadNativeMove(dir)).toEqual({});
    saveNativeMove(dir, snooze(5));
    expect(loadNativeMove(dir)).toEqual({ snoozedUntil: 5 + SNOOZE_MS });
  });
});
