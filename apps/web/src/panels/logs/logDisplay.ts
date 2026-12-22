// Display + filtering logic for the Logs panel. Pure functions (no React) so
// they're unit-testable. The color assigner + probe filter + line parser are
// shared with the server via @rigel/k8s; this module wraps them with the
// web-side LogLine model (stable `id`), the 5000-line buffer cap, the
// filter pipeline, timestamp formatting, and sidebar helpers.
//
// Mirrors docs/parity/logs.md (Swift LogLine / PodColorAssigner / LogNoiseFilter).

import {
  POD_COLORS,
  parseLogLine,
  isProbeLine,
  isErrorLine,
  fnv1aColorIndex,
  deploymentColorIndex,
} from "@rigel/k8s";
import { format } from "date-fns";
import type { Deployment } from "../deployments/types";

export { POD_COLORS, isProbeLine, isErrorLine, fnv1aColorIndex, deploymentColorIndex };

/** Max retained lines; oldest are dropped past this cap (mirrors Swift maxLines). */
export const MAX_LINES = 5000;

/** A rendered log line. `id` is unique per line instance (parse time). */
export interface LogLine {
  id: string;
  sourcePod: string;
  timestamp: Date | null;
  text: string;
  colorIndex: number; // 0-7
  /** Source container (from the server's per-line attribution). "" when unknown. */
  container?: string;
}

/** Hex color for a pod, via the shared FNV-1a palette index. */
export function podColor(podName: string): string {
  return POD_COLORS[fnv1aColorIndex(podName)];
}

/** Hex accent color for a sidebar deployment row, keyed on "namespace/name". */
export function deploymentColor(namespace: string, name: string): string {
  return POD_COLORS[deploymentColorIndex(namespace, name)];
}

/**
 * Parse one raw kubectl line into a LogLine with a fresh unique id. Uses
 * `crypto.randomUUID` when available, else a monotonic counter fallback.
 */
let _counter = 0;
function nextId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  _counter += 1;
  return `line-${_counter}`;
}

/** Build a LogLine (with id) from a raw kubectl `--prefix --timestamps` line.
 *  `container` is the server-attributed container for this line (may be ""). */
export function toLogLine(raw: string, container = ""): LogLine {
  const p = parseLogLine(raw);
  return {
    id: nextId(),
    sourcePod: p.sourcePod,
    timestamp: p.timestamp,
    text: p.text,
    colorIndex: p.colorIndex,
    container,
  };
}

/**
 * A compiled filter query, built once per filter change and reused for both
 * line filtering (`test`) and highlight rendering (`ranges`). Empty query
 * matches everything with no highlights. In regex mode an invalid pattern sets
 * `error` and matches nothing (no silent fallback to substring).
 */
export interface LogQuery {
  error: string | null;
  test: (text: string) => boolean;
  ranges: (text: string) => Array<[number, number]>;
}

/** Build a LogQuery from the raw filter text and the regex toggle. */
export function buildLogQuery(query: string, useRegex: boolean): LogQuery {
  if (query === "") {
    return { error: null, test: () => true, ranges: () => [] };
  }
  if (useRegex) {
    let re: RegExp;
    try {
      re = new RegExp(query, "gi");
    } catch (e) {
      return { error: e instanceof Error ? e.message : "invalid pattern", test: () => false, ranges: () => [] };
    }
    return {
      error: null,
      test: (text) => { re.lastIndex = 0; return re.test(text); },
      ranges: (text) => {
        re.lastIndex = 0;
        const out: Array<[number, number]> = [];
        for (const m of text.matchAll(re)) {
          const start = m.index ?? 0;
          if (m[0].length > 0) out.push([start, start + m[0].length]);
        }
        return out;
      },
    };
  }
  const needle = query.toLowerCase();
  return {
    error: null,
    test: (text) => text.toLowerCase().includes(needle),
    ranges: (text) => {
      const out: Array<[number, number]> = [];
      const hay = text.toLowerCase();
      let i = hay.indexOf(needle);
      while (i >= 0) {
        out.push([i, i + needle.length]);
        i = hay.indexOf(needle, i + needle.length);
      }
      return out;
    },
  };
}

/**
 * Append `incoming` to `lines`, capping at MAX_LINES (drop oldest). Returns a
 * NEW array (never mutates the input) so React state updates are seen.
 */
export function appendLines(lines: LogLine[], incoming: LogLine[]): LogLine[] {
  const next = incoming.length === 1 ? [...lines, incoming[0]] : [...lines, ...incoming];
  if (next.length > MAX_LINES) return next.slice(next.length - MAX_LINES);
  return next;
}

/** Filters applied to the live line buffer before rendering. */
export interface FilterOptions {
  hideProbes: boolean;
  errorsOnly: boolean;
  query: LogQuery;
  /** When non-empty, keep only lines from this container (live client-side filter). */
  container?: string;
  /** When non-empty, keep only lines from this pod (client-side isolation). */
  pod?: string;
}

/**
 * Apply the probe, errors-only, and text-query filters (all independent and
 * order-irrelevant). Mirrors the Swift `filteredLines`, extended with
 * errors-only + regex. Build `query` once with `buildLogQuery`.
 */
export function filterLines(lines: LogLine[], opts: FilterOptions): LogLine[] {
  return lines.filter((l) => {
    if (opts.hideProbes && isProbeLine(l.text)) return false;
    if (opts.errorsOnly && !isErrorLine(l.text)) return false;
    if (!opts.query.test(l.text)) return false;
    if (opts.container && l.container !== opts.container) return false;
    if (opts.pod && l.sourcePod !== opts.pod) return false;
    return true;
  });
}

/** Conventional log levels recognized for coloring. */
export type LogLevel = "error" | "warn" | "info" | "debug";

/**
 * Detect a conventional level token in a line (word-boundary, case-insensitive),
 * or null. Priority: error (incl. fatal/panic) → warn → info → debug. Used only
 * for coloring; the substring `isErrorLine` still drives the errors-only filter.
 */
export function detectLevel(text: string): LogLevel | null {
  if (/\b(?:error|fatal|panic)\b/i.test(text)) return "error";
  if (/\b(?:warn|warning)\b/i.test(text)) return "warn";
  if (/\binfo\b/i.test(text)) return "info";
  if (/\bdebug\b/i.test(text)) return "debug";
  return null;
}

/**
 * Stable sort by parsed timestamp ascending, so lines from multiple replicas
 * (whose initial `--tail` batches arrive grouped per-pod) are merged into one
 * chronological stream. JS sort is stable, so same-timestamp lines keep arrival
 * order; lines with no timestamp sort to the end (kept in arrival order).
 */
export function sortByTimestamp(lines: LogLine[]): LogLine[] {
  return [...lines].sort((a, b) => {
    const ta = a.timestamp ? a.timestamp.getTime() : Number.POSITIVE_INFINITY;
    const tb = b.timestamp ? b.timestamp.getTime() : Number.POSITIVE_INFINITY;
    return ta - tb;
  });
}

/**
 * Format a parsed timestamp as "HH:MM:SS" (24h, local), or "HH:MM:SS.mmm" with
 * `withMillis`. "" when null.
 */
export function formatTimestamp(ts: Date | null, withMillis = false): string {
  if (!ts) return "";
  return format(ts, withMillis ? "HH:mm:ss.SSS" : "HH:mm:ss");
}

/**
 * The trailing segment of a pod name (its ReplicaSet/hash suffix), for the
 * compact colored pod column. "web-app-6c9f-r929r" → "r929r"; a name with no
 * dash is returned whole. The full name is still available for the tooltip.
 */
export function shortPodId(podName: string): string {
  const i = podName.lastIndexOf("-");
  return i >= 0 ? podName.slice(i + 1) : podName;
}

// --- Sidebar (deployment list) helpers -------------------------------------

/** Stable key for a deployment row / selection: "namespace/name". */
export function deploymentKey(d: Deployment): string {
  return `${d.metadata.namespace ?? "default"}/${d.metadata.name}`;
}

/**
 * Sort deployments by namespace, then by name (mirrors the Swift sidebar order).
 */
export function sortDeployments(ds: Deployment[]): Deployment[] {
  return [...ds].sort((a, b) => {
    const an = a.metadata.namespace ?? "default";
    const bn = b.metadata.namespace ?? "default";
    if (an !== bn) return an.localeCompare(bn);
    return a.metadata.name.localeCompare(b.metadata.name);
  });
}

/** "ready/total" replica string for a sidebar row. */
export function replicaText(d: Deployment): string {
  const ready = d.status?.readyReplicas ?? 0;
  const total = d.status?.replicas ?? d.spec?.replicas ?? 0;
  return `${ready}/${total}`;
}

/** True when readyReplicas < total (sidebar shows replica text in red). */
export function replicasUnhealthy(d: Deployment): boolean {
  const ready = d.status?.readyReplicas ?? 0;
  const total = d.status?.replicas ?? d.spec?.replicas ?? 0;
  return ready < total;
}

/**
 * The `-l key=val,key=val` selector string from spec.selector.matchLabels,
 * sorted by key. Returns null when there are no matchLabels (the panel then
 * shows the "deployment has no spec.selector.matchLabels" error).
 */
/** Anything with `spec.selector.matchLabels` (Deployment/StatefulSet/DaemonSet). */
export interface Selectable {
  spec?: { selector?: { matchLabels?: Record<string, string> } };
}

export function labelSelector(d: Selectable): string | null {
  const labels = d.spec?.selector?.matchLabels ?? {};
  const keys = Object.keys(labels).sort();
  if (keys.length === 0) return null;
  return keys.map((k) => `${k}=${labels[k]}`).join(",");
}

/**
 * Context window for "Ask Claude about this line": the selected line plus up to
 * 5 lines before and 5 after (11 total) from the FULL line list (not filtered).
 */
export function lineContext(lines: LogLine[], lineId: string): LogLine[] {
  const idx = lines.findIndex((l) => l.id === lineId);
  if (idx < 0) return [];
  const start = Math.max(0, idx - 5);
  const end = Math.min(lines.length, idx + 6); // inclusive of +5
  return lines.slice(start, end);
}

/** A run of text that is either plain or highlighted (a query match). */
export interface TextSegment { text: string; mark: boolean }

/**
 * Split `text` into plain/marked segments using highlight ranges `[start,end)`.
 * Ranges may be unsorted or overlapping; they are sorted and clamped so no
 * character is emitted twice. Returns a single plain segment when no ranges.
 */
export function splitHighlight(text: string, ranges: Array<[number, number]>): TextSegment[] {
  if (ranges.length === 0) return [{ text, mark: false }];
  const sorted = [...ranges].sort((a, b) => a[0] - b[0]);
  const segs: TextSegment[] = [];
  let pos = 0;
  for (const [start, end] of sorted) {
    const s = Math.max(pos, start);
    if (s > pos) segs.push({ text: text.slice(pos, s), mark: false });
    if (end > s) {
      segs.push({ text: text.slice(s, end), mark: true });
      pos = end;
    }
  }
  if (pos < text.length) segs.push({ text: text.slice(pos), mark: false });
  return segs;
}

/** Distinct `sourcePod` names across the lines, in first-seen order. */
export function distinctPods(lines: LogLine[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const l of lines) {
    if (!seen.has(l.sourcePod)) {
      seen.add(l.sourcePod);
      out.push(l.sourcePod);
    }
  }
  return out;
}

/** Aggregate counts for the stats readout. */
export function streamStats(lines: LogLine[]): { total: number; errors: number } {
  let errors = 0;
  for (const l of lines) if (isErrorLine(l.text)) errors++;
  return { total: lines.length, errors };
}

/** Render lines as plain text ("pod HH:MM:SS text" per line) for copy/download. */
export function buildLogText(lines: LogLine[]): string {
  return lines
    .map((l) => [l.sourcePod, formatTimestamp(l.timestamp), l.text].filter(Boolean).join(" "))
    .join("\n");
}

/** Distinct non-empty `container` names across the lines, in first-seen order. */
export function distinctContainers(lines: LogLine[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const l of lines) {
    const c = l.container ?? "";
    if (c && !seen.has(c)) {
      seen.add(c);
      out.push(c);
    }
  }
  return out;
}
