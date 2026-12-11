import { format } from "date-fns";
import type { K8sEvent } from "./types";
import { compactAge } from "@/lib/time";

/**
 * Pure display helpers for the Events panel. Mirrors the Swift `K8sEvent`
 * computed properties (`isWarning`, `when`, `relativeAge(now:)`) and
 * `EventsViewModel` derivations, plus `Viz.eventBuckets` from
 * `Sources/Rigel/Charts/Aggregations.swift`. See `docs/parity/events.md`.
 *
 * All time-dependent helpers accept a `now` parameter (epoch ms) for test
 * determinism, mirroring the Swift `func relativeAge(now: Date = Date())`.
 */

/** `event.type === "Warning"`. Mirrors Swift `K8sEvent.isWarning`. */
export function isWarning(event: K8sEvent): boolean {
  return event.type === "Warning";
}

/**
 * Best timestamp for an event: `lastTimestamp ?? firstTimestamp ??
 * metadata.creationTimestamp`. Mirrors Swift `K8sEvent.when`.
 */
export function when(event: K8sEvent): string | undefined {
  return (
    event.lastTimestamp ??
    event.firstTimestamp ??
    event.metadata.creationTimestamp ??
    undefined
  );
}

/**
 * Relative age string ("5s", "3m", "2h", "1d"). Returns "—" when the timestamp
 * is missing or unparseable, "0s" for future timestamps. Pass `now` (epoch ms)
 * for determinism; defaults to `Date.now()` in production. Mirrors the Swift
 * `K8sEvent.relativeAge(now:)` and the shared web `relativeAge`.
 */
export function relativeAge(iso: string | undefined | null, now: number = Date.now()): string {
  return compactAge(iso, { now, clampFuture: true });
}

/**
 * Absolute timestamp for the Age tooltip, e.g. "Jun 1, 2026, 8:14:02 AM".
 * Returns null when the timestamp is missing or unparseable.
 */
export function absoluteWhen(iso: string | undefined | null): string | null {
  if (!iso) return null;
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return null;
  // en-US output is intentional and consistent with the rest of the app (no i18n).
  return format(date, "MMM d, yyyy, h:mm:ss a");
}

/**
 * Case-insensitive substring match across `reason`, `message`, and
 * `involvedObject.name`. Empty/blank query matches everything. Mirrors
 * `EventsViewModel.filteredEvents` (`localizedCaseInsensitiveContains`).
 */
export function matchesSearch(event: K8sEvent, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (q === "") return true;
  const fields: string[] = [
    event.reason ?? "",
    event.message ?? "",
    event.involvedObject?.name ?? "",
  ];
  return fields.some((f) => f.toLowerCase().includes(q));
}

/**
 * Sort events newest-first by `lastTimestamp ?? firstTimestamp ??
 * creationTimestamp`. Events with no usable timestamp sort to the bottom
 * (treated as the distant past). Mirrors `ClusterCache.applyEvent()` which
 * keeps `events.sort { ($0.when ?? .distantPast) > ($1.when ?? .distantPast) }`.
 */
export function sortEvents(events: K8sEvent[]): K8sEvent[] {
  const key = (e: K8sEvent): number => {
    const w = when(e);
    if (!w) return Number.NEGATIVE_INFINITY;
    const t = Date.parse(w);
    return Number.isNaN(t) ? Number.NEGATIVE_INFINITY : t;
  };
  return [...events].sort((a, b) => key(b) - key(a));
}

