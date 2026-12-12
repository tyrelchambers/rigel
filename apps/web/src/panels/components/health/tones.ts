export type Tone = "failing" | "progressing" | "paused" | "ok" | "inactive";

export interface HealthProblem {
  headline: string;
  detail: string;
}

export interface HealthSummary<G extends string = string> {
  group: G;
  tone: Tone;
  status: string | null;
  reason: string | null;
  problem: HealthProblem | null;
}

export interface HealthEntry<T, S extends HealthSummary = HealthSummary> {
  item: T;
  key: string;
  summary: S;
}

export const TONE_DOT: Record<Tone, string> = {
  failing: "bg-[var(--status-failed)]",
  progressing: "bg-[var(--accent-primary)]",
  paused: "bg-[var(--status-pending)]",
  ok: "bg-[var(--status-running)]",
  inactive: "border-2 border-[var(--fg-tertiary)]",
};

export const TONE_TEXT: Record<Tone, string> = {
  failing: "text-[var(--status-failed)]",
  progressing: "text-[var(--accent-primary)]",
  paused: "text-[var(--status-pending)]",
  ok: "text-[var(--status-running)]",
  inactive: "text-muted-foreground",
};

export const TONE_CHIP: Record<Tone, string> = {
  failing: "border-[color-mix(in_oklab,var(--status-failed)_25%,transparent)] bg-[color-mix(in_oklab,var(--status-failed)_10%,transparent)]",
  progressing:
    "border-[color-mix(in_oklab,var(--accent-primary)_25%,transparent)] bg-[color-mix(in_oklab,var(--accent-primary)_10%,transparent)]",
  paused: "border-[color-mix(in_oklab,var(--status-pending)_25%,transparent)] bg-[color-mix(in_oklab,var(--status-pending)_10%,transparent)]",
  ok: "border-[color-mix(in_oklab,var(--status-running)_25%,transparent)] bg-[color-mix(in_oklab,var(--status-running)_10%,transparent)]",
  inactive: "border-[var(--border-strong)] bg-white/[0.04]",
};

export const TONE_LABEL: Record<Tone, string> = {
  failing: "Failing",
  progressing: "Starting or stopping",
  paused: "Paused",
  ok: "Running",
  inactive: "Finished",
};
