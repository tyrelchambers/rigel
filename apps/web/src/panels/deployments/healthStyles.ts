import type { HealthGroup, PodTone } from "./deploymentHealth";

export const HEALTH_DOT: Record<HealthGroup, string> = {
  attention: "bg-[var(--status-failed)]",
  rolling: "bg-[var(--accent-primary)]",
  paused: "bg-[var(--status-pending)]",
  healthy: "bg-[var(--status-running)]",
};

export const HEALTH_TEXT: Record<HealthGroup, string> = {
  attention: "text-[var(--status-failed)]",
  rolling: "text-[var(--accent-primary)]",
  paused: "text-[var(--status-pending)]",
  healthy: "text-[var(--status-running)]",
};

export const HEALTH_CHIP: Record<HealthGroup, string> = {
  attention: "border-[color-mix(in_oklab,var(--status-failed)_25%,transparent)] bg-[color-mix(in_oklab,var(--status-failed)_10%,transparent)]",
  rolling: "border-[color-mix(in_oklab,var(--accent-primary)_25%,transparent)] bg-[color-mix(in_oklab,var(--accent-primary)_10%,transparent)]",
  paused: "border-[color-mix(in_oklab,var(--status-pending)_25%,transparent)] bg-[color-mix(in_oklab,var(--status-pending)_10%,transparent)]",
  healthy: "border-[color-mix(in_oklab,var(--status-running)_25%,transparent)] bg-[color-mix(in_oklab,var(--status-running)_10%,transparent)]",
};

export const POD_DOT: Record<PodTone, string> = {
  failing: "bg-[var(--status-failed)]",
  ready: "bg-[var(--status-running)]",
  starting: "bg-[var(--accent-primary)]",
};
