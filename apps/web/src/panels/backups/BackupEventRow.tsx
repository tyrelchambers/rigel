import { faArrowRotateRight } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { HealthSummary } from "@/panels/components/health/tones";
import { whenText } from "@/panels/databases/databaseHealth";
import { eventTime, type BackupItem, type BackupResultGroup } from "./backupHealth";
import { backupMenu, type BackupActions } from "./backupMenu";

interface BackupEventRowProps {
  item: BackupItem;
  rowKey: string;
  summary: HealthSummary<BackupResultGroup>;
  selected: boolean;
  actions: BackupActions;
  onSelect: () => void;
}

export function triggerText(item: BackupItem): string {
  return item.event.kind === "volumeSnapshot" ? "Snapshot" : item.event.scheduled ? "Scheduled" : "Manual";
}

export function BackupEventRow({ item, rowKey, summary, selected, actions, onSelect }: BackupEventRowProps) {
  const e = item.event;
  const size = e.kind === "volumeSnapshot" ? e.restoreSize : undefined;
  return (
    <ResourceRow
      rowKey={rowKey}
      name={e.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={backupMenu(actions)}
      quickActions={summary.group === "failed" && actions.backupNow ? [{ icon: faArrowRotateRight, label: "Back up again", onClick: actions.backupNow }] : []}
    >
      <span className="hidden w-36 shrink-0 truncate font-mono text-2xs text-muted-foreground @3xl:block">{item.database}</span>
      <span className="hidden w-28 shrink-0 text-xs text-muted-foreground @2xl:block">{whenText(eventTime(e))}</span>
      <span className="hidden w-20 shrink-0 font-mono text-2xs text-muted-foreground @4xl:block">{size ?? "—"}</span>
      <span className="hidden w-20 shrink-0 text-xs text-muted-foreground @4xl:block">{triggerText(item)}</span>
      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{e.namespace}</NamespaceChip>
      </span>
    </ResourceRow>
  );
}
