/**
 * The change journal: a small on-disk hand-off between the PreToolUse hook (a
 * separate process, run once per command the model issues) and the agent.
 *
 * Before any allowed change the hook snapshots what the command is about to
 * touch and appends one line here. The agent drains the journal after each turn
 * and turns every line into an audit entry plus revertible backups, so every
 * change the assistant makes has a record and an undo, not only the few that
 * used to come from a fixed menu. A second, hook-owned file remembers the last
 * hour of changes for the loop guard.
 */
import { appendFileSync, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { LOOP_GUARD_WINDOW_MS, type MutationTarget } from "./operatorPolicy.js";

export interface JournalSnapshot extends MutationTarget {
  /** File in the spool directory holding the pre-change YAML. */
  file: string;
}

export interface JournalEntry {
  at: number;
  command: string;
  /** Loop-guard key: the same change to the same thing. */
  key: string;
  /** What the assistant was doing: a case id, or `chat:<thread>`. */
  origin: string;
  snapshots: JournalSnapshot[];
}

const JOURNAL = "journal.jsonl";
const RECENT = "recent.jsonl";
const ASKS = "floor-asks.jsonl";
const ASK_KEEP_MS = 24 * 3_600_000;

/** Where the hook and the agent meet. On the data volume when there is one, so a
 *  restart between a change and its drain loses nothing. */
export function spoolDir(): string {
  return process.env.RIGEL_SPOOL || join(tmpdir(), "rigel-spool");
}

function ensure(dir: string): void {
  mkdirSync(dir, { recursive: true });
}

function parseLines<T>(text: string): T[] {
  const out: T[] = [];
  for (const line of text.split("\n")) {
    if (!line.trim()) continue;
    try {
      out.push(JSON.parse(line) as T);
    } catch {
      // a torn line from a killed process: skip it
    }
  }
  return out;
}

/** Hook side: store one pre-change snapshot, returning its file name. */
export function writeSnapshot(dir: string, at: number, index: number, yaml: string): string {
  ensure(dir);
  const file = `snap-${at}-${process.pid}-${index}.yaml`;
  writeFileSync(join(dir, file), yaml);
  return file;
}

/** Hook side: record a change that is about to run. */
export function appendJournal(dir: string, entry: JournalEntry): void {
  ensure(dir);
  const line = JSON.stringify(entry) + "\n";
  appendFileSync(join(dir, JOURNAL), line);
  appendFileSync(join(dir, RECENT), JSON.stringify({ at: entry.at, key: entry.key }) + "\n");
}

/** Hook side: how many times `key` ran inside the loop-guard window. Also trims
 *  the file so it never grows past the window. */
export function recentCount(dir: string, key: string, now: number): number {
  const path = join(dir, RECENT);
  if (!existsSync(path)) return 0;
  const live = parseLines<{ at: number; key: string }>(readFileSync(path, "utf8")).filter((e) => now - e.at < LOOP_GUARD_WINDOW_MS);
  try {
    writeFileSync(path, live.map((e) => JSON.stringify(e)).join("\n") + (live.length ? "\n" : ""));
  } catch {
    // trimming is housekeeping; the count below is still right
  }
  return live.filter((e) => e.key === key).length;
}

export interface DrainedEntry extends JournalEntry {
  /** Snapshot YAML by file name, read at drain time. */
  yaml: Record<string, string>;
}

/**
 * Agent side: take every journaled change, with its snapshots, and remove them
 * from the spool. The journal is renamed before it is read, so a line the hook
 * appends meanwhile lands in a fresh file and is picked up by the next drain.
 */
export function drainJournal(dir: string): DrainedEntry[] {
  if (!existsSync(dir)) return [];
  const live = join(dir, JOURNAL);
  if (existsSync(live)) {
    try {
      renameSync(live, join(dir, `draining-${Date.now()}-${process.pid}.jsonl`));
    } catch {
      return [];
    }
  }
  const out: DrainedEntry[] = [];
  // Includes any batch a crashed drain left behind.
  for (const name of readdirSync(dir).filter((n) => n.startsWith("draining-")).sort()) {
    const path = join(dir, name);
    for (const entry of parseLines<JournalEntry>(readFileSync(path, "utf8"))) {
      const yaml: Record<string, string> = {};
      for (const snap of entry.snapshots ?? []) {
        const file = join(dir, snap.file);
        if (!existsSync(file)) continue;
        yaml[snap.file] = readFileSync(file, "utf8");
        rmSync(file, { force: true });
      }
      out.push({ ...entry, snapshots: entry.snapshots ?? [], yaml });
    }
    rmSync(path, { force: true });
  }
  return out;
}

export interface FloorAsk {
  at: number;
  /** Loop-guard key of the refused command. */
  key: string;
  origin: string;
}

/** Hook side: note that a floor command was refused, so the agent can tell a
 *  command the operator was asked about from one they never saw. */
export function appendFloorAsk(dir: string, ask: FloorAsk): void {
  ensure(dir);
  appendFileSync(join(dir, ASKS), JSON.stringify(ask) + "\n");
}

/** Agent side: the floor commands refused in the last day. */
export function floorAsks(dir: string, now: number): FloorAsk[] {
  const path = join(dir, ASKS);
  if (!existsSync(path)) return [];
  const live = parseLines<FloorAsk>(readFileSync(path, "utf8")).filter((a) => now - a.at < ASK_KEEP_MS);
  try {
    writeFileSync(path, live.map((a) => JSON.stringify(a)).join("\n") + (live.length ? "\n" : ""));
  } catch {
    // housekeeping only
  }
  return live;
}
