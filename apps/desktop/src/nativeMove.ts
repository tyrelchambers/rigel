/**
 * Rigel moved to a native app. This is the last Electron line: on launch it
 * tells the user once in a while, with a button to the download page. "Later"
 * snoozes the notice for a few days; the choice lives in userData.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const SNOOZE_MS = 3 * 24 * 60 * 60 * 1000;
const FILE = "native-move.json";

export interface NativeMoveState {
  snoozedUntil?: number;
}

/** Whether the notice should show now. */
export function shouldShowNativeMove(state: NativeMoveState, now: number): boolean {
  return !state.snoozedUntil || now >= state.snoozedUntil;
}

export function snooze(now: number): NativeMoveState {
  return { snoozedUntil: now + SNOOZE_MS };
}

export function loadNativeMove(dir: string): NativeMoveState {
  try {
    return JSON.parse(readFileSync(join(dir, FILE), "utf8")) as NativeMoveState;
  } catch {
    return {};
  }
}

export function saveNativeMove(dir: string, state: NativeMoveState): void {
  try {
    writeFileSync(join(dir, FILE), JSON.stringify(state));
  } catch {
    /* best-effort */
  }
}
