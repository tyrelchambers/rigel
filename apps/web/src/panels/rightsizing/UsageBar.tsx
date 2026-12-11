import { cn } from "@/lib/utils";

interface UsageBarProps {
  label: string;
  typical: number;
  peak: number;
  reserved: number | undefined;
  limit: number | undefined;
  format: (value: number) => string;
  overReserved: boolean;
  nearLimit: boolean;
}

export function UsageBar({ label, typical, peak, reserved, limit, format, overReserved, nearLimit }: UsageBarProps) {
  const scale = Math.max(limit ?? 0, reserved ?? 0, peak, typical) || 1;
  const reservedColor = overReserved
    ? "bg-[color-mix(in_oklab,var(--status-pending)_40%,transparent)]"
    : "bg-[var(--fg-tertiary)]";
  const peakColor = nearLimit
    ? "bg-[var(--status-failed)]"
    : "bg-[color-mix(in_oklab,var(--accent-primary)_55%,var(--surface-elevated))]";
  const layers = [
    { key: "reserved", value: reserved ?? 0, color: reservedColor },
    { key: "peak", value: peak, color: peakColor },
    { key: "typical", value: typical, color: "bg-[var(--accent-primary)]" },
  ];
  const legend = [
    { name: "Typical", value: typical, color: "bg-[var(--accent-primary)]" },
    { name: "Peak", value: peak, color: peakColor },
    { name: "Reserved", value: reserved, color: reservedColor },
    { name: "Limit", value: limit, color: "bg-[var(--border-strong)]" },
  ];
  return (
    <div>
      <h4 className="text-xs font-semibold">{label}</h4>
      <div aria-hidden className="relative mt-2 h-2 overflow-hidden rounded-full bg-[var(--border-strong)]">
        {layers.map((l) => (
          <span
            key={l.key}
            className={cn("absolute inset-y-0 left-0 rounded-full", l.color)}
            style={{ width: `${(l.value / scale) * 100}%` }}
          />
        ))}
      </div>
      <dl className="mt-2 flex flex-wrap gap-x-3.5 gap-y-1 text-2xs">
        {legend.map((l) => (
          <div key={l.name} className="flex items-center gap-1.5">
            <span aria-hidden className={cn("size-1.5 rounded-full", l.color)} />
            <dt className="text-muted-foreground">{l.name}</dt>
            <dd className="font-mono font-medium">{l.value === undefined ? "none" : format(l.value)}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}
