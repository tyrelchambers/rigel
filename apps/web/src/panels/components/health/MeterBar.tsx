import { cn } from "@/lib/utils";

export function meterColor(fraction: number): string {
  if (fraction >= 0.9) return "bg-[var(--status-failed)]";
  if (fraction >= 0.7) return "bg-[var(--status-pending)]";
  return "bg-[var(--status-running)]";
}

export function MeterBar({ fraction, className }: { fraction: number; className?: string }) {
  return (
    <span aria-hidden className={cn("block shrink-0 overflow-hidden rounded-full bg-[var(--border-subtle)]", className)}>
      <span className={cn("block h-full rounded-full", meterColor(fraction))} style={{ width: `${Math.min(1, Math.max(0, fraction)) * 100}%` }} />
    </span>
  );
}

export function MeterRow({ label, value, fraction }: { label: string; value: string; fraction: number | null }) {
  return (
    <div>
      <div className="mb-1.5 flex items-baseline justify-between gap-2 text-2xs">
        <span className="text-xs font-semibold">{label}</span>
        <span className={cn("font-mono", fraction !== null && fraction >= 0.9 ? "text-[var(--status-failed)]" : "text-muted-foreground")}>
          {value}
        </span>
      </div>
      {fraction === null ? (
        <span className="block h-2 rounded-full bg-[var(--border-subtle)]" />
      ) : (
        <MeterBar fraction={fraction} className="h-2 w-full" />
      )}
    </div>
  );
}
