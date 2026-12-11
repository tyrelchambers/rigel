import { cn } from "@/lib/utils";
import type { DeploymentSummary } from "./deploymentHealth";

export function ReplicaBar({ summary, className }: { summary: DeploymentSummary; className?: string }) {
  const { desired, ready, failing, group } = summary;
  const starting = group === "rolling" ? Math.max(0, desired - ready - failing) : 0;
  const total = Math.max(desired, ready + failing + starting, 1);
  const segments = [
    { key: "ready", count: ready, color: "bg-[var(--status-running)]" },
    { key: "failing", count: failing, color: "bg-[var(--status-failed)]" },
    { key: "starting", count: starting, color: "bg-[var(--accent-primary)]" },
  ];
  return (
    <div aria-hidden className={cn("flex shrink-0 overflow-hidden rounded-full bg-[var(--border-subtle)]", className)}>
      {segments.map((s) => (
        <span key={s.key} className={s.color} style={{ width: `${(Math.min(s.count, total) / total) * 100}%` }} />
      ))}
    </div>
  );
}
