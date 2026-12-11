import { faArrowsRotate, faFolderPlus } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { compactAge } from "@/lib/time";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { HealthSummary } from "@/panels/components/health/tones";
import { itemName, type GitOpsItem, type SyncGroup } from "./gitopsHealth";
import { gitopsMenu, type GitOpsActions } from "./gitopsMenu";

interface GitOpsRowProps {
  item: GitOpsItem;
  rowKey: string;
  summary: HealthSummary<SyncGroup>;
  selected: boolean;
  actions: GitOpsActions;
  onSelect: () => void;
}

export function GitOpsRow({ item, rowKey, summary, selected, actions, onSelect }: GitOpsRowProps) {
  const quick = actions.sync
    ? [{ icon: faArrowsRotate, label: "Sync now", onClick: actions.sync }]
    : actions.addFolder && item.kind === "repo"
      ? [{ icon: faFolderPlus, label: "Add folder", onClick: actions.addFolder }]
      : [];
  return (
    <ResourceRow rowKey={rowKey} name={itemName(item)} summary={summary} selected={selected} onSelect={onSelect} menu={gitopsMenu(actions)} quickActions={quick}>
      {item.kind === "unlinked" ? (
        <>
          <span className="hidden w-40 shrink-0 text-xs text-muted-foreground @3xl:block">Deployment</span>
          <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
            <NamespaceChip>{item.workload.metadata.namespace ?? "default"}</NamespaceChip>
          </span>
        </>
      ) : (
        <>
          <span className="hidden w-40 shrink-0 truncate font-mono text-2xs text-muted-foreground @3xl:block">{item.kind === "folder" ? item.dep.path : "—"}</span>
          <span className="hidden w-20 shrink-0 font-mono text-2xs text-muted-foreground @4xl:block">
            {item.kind === "folder" ? (item.dep.lastSyncedSha?.slice(0, 7) ?? "—") : "—"}
          </span>
          <span className="hidden w-16 shrink-0 text-xs text-muted-foreground @2xl:block">
            {item.kind === "folder" && item.dep.lastSyncedAt ? compactAge(item.dep.lastSyncedAt, { suffix: true }) : "—"}
          </span>
          <span className="w-28 shrink-0 truncate font-mono text-2xs text-muted-foreground">{item.source.branch}</span>
        </>
      )}
    </ResourceRow>
  );
}
