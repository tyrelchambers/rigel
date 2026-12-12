import { Fragment, useMemo, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import { GroupCard } from "./GroupCard";
import type { HealthEntry, HealthSummary } from "./tones";

interface HealthGroupedListProps<T, G extends string, S extends HealthSummary<G>> {
  entries: HealthEntry<T, S>[];
  groups: { value: G; label: string }[];
  filter: G | "all";
  onFilterChange: (filter: G | "all") => void;
  sectionOf?: (item: T) => string;
  collapsed: Set<string>;
  onCollapsedChange: (collapsed: Set<string>) => void;
  renderRow: (entry: HealthEntry<T, S>) => ReactNode;
  trailing?: ReactNode;
  leading?: ReactNode;
  drawer?: ReactNode;
  children?: ReactNode;
}

export function HealthGroupedList<T, G extends string, S extends HealthSummary<G>>({
  entries,
  groups,
  filter,
  onFilterChange,
  sectionOf,
  collapsed,
  onCollapsedChange,
  renderRow,
  trailing,
  leading,
  drawer,
  children,
}: HealthGroupedListProps<T, G, S>) {
  const sections = useMemo(() => {
    const shown = filter === "all" ? entries : entries.filter((e) => e.summary.group === filter);
    const titles = sectionOf
      ? [...new Set(shown.map((e) => sectionOf(e.item)))].sort().map((s) => ({ value: s, label: s }))
      : groups;
    return titles
      .map(({ value, label }) => ({
        id: value as string,
        label,
        items: shown.filter((e) => (sectionOf ? sectionOf(e.item) : e.summary.group) === value),
      }))
      .filter((s) => s.items.length > 0);
  }, [entries, groups, filter, sectionOf]);

  function setOpen(id: string, open: boolean) {
    const next = new Set(collapsed);
    if (open) next.delete(id);
    else next.add(id);
    onCollapsedChange(next);
  }

  const filters: { value: G | "all"; label: string }[] = [{ value: "all", label: "All" }, ...groups];

  return (
    <>
      <div
        role="group"
        aria-label="Filter by health"
        className="flex shrink-0 flex-wrap gap-1 border-b border-[var(--border-subtle)] px-5 py-2.5"
      >
        {filters.map((f) => (
          <button
            key={f.value}
            type="button"
            aria-pressed={filter === f.value}
            onClick={() => onFilterChange(f.value)}
            className={cn(
              "flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring/50",
              filter === f.value
                ? "border-[var(--border-strong)] bg-card font-semibold text-foreground"
                : "border-transparent text-muted-foreground hover:text-foreground",
            )}
          >
            {f.label}
            {f.value !== "all" && (
              <span className="tabular-nums">{entries.filter((e) => e.summary.group === f.value).length}</span>
            )}
          </button>
        ))}
        {trailing && <div className="ml-auto self-center text-xs text-muted-foreground">{trailing}</div>}
      </div>

      <div className="@container relative flex min-h-0 flex-1">
        <div className="@container min-w-0 flex-1 overflow-auto">
          {(leading || sections.length > 0) && (
            <div className="flex flex-col gap-3.5 p-5">
              {leading}
              {sections.map((section) => (
                <GroupCard
                  key={section.id}
                  title={section.label}
                  count={section.items.length}
                  open={!collapsed.has(section.id)}
                  onOpenChange={(open) => setOpen(section.id, open)}
                >
                  {section.items.map((entry) => (
                    <Fragment key={entry.key}>{renderRow(entry)}</Fragment>
                  ))}
                </GroupCard>
              ))}
            </div>
          )}
          {children}
        </div>
        {drawer}
      </div>
    </>
  );
}
