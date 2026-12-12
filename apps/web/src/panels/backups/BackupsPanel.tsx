import { useEffect, useMemo, useState } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faBoxArchive } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { filterByNamespace, useCluster } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { viewYaml } from "@/store/yamlViewer";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { KindAccessNotice } from "@/components/KindAccessNotice";
import { useCnpgPluginAvailable, type ActionBlock } from "@/lib/api";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry, HealthSummary } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSelect } from "@/panels/components/PanelSelect";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import { actionToBlock, instanceFromCNPG } from "@/panels/databases/databasesDisplay";
import type { CNPGBackup, CNPGCluster, CNPGScheduledBackup } from "@/panels/databases/types";
import type { VolumeSnapshot } from "./types";
import { BackupDrawer } from "./BackupDrawer";
import { BackupEventRow } from "./BackupEventRow";
import { BACKUP_GROUPS, eventTime, restoreManifest, summarizeBackup, type BackupItem, type BackupResultGroup } from "./backupHealth";
import type { BackupActions } from "./backupMenu";
import { backupsView, buildBackupGroups } from "./backupsDisplay";

const BACKUPS_KIND = "backups.postgresql.cnpg.io";
const SNAPSHOTS_KIND = "volumesnapshots.snapshot.storage.k8s.io";
const CLUSTERS_KIND = "clusters.postgresql.cnpg.io";
const SCHEDULED_KIND = "scheduledbackups.postgresql.cnpg.io";
const WATCHED = [CLUSTERS_KIND, SCHEDULED_KIND, BACKUPS_KIND, SNAPSHOTS_KIND];

type Entry = HealthEntry<BackupItem, HealthSummary<BackupResultGroup>>;

const keyOf = (i: BackupItem) => i.event.id;

export function matchesBackup(i: BackupItem, query: string): boolean {
  const q = query.trim().toLowerCase();
  return !q || [i.event.name, i.database, i.event.namespace].some((f) => f.toLowerCase().includes(q));
}

export default function BackupsPanel() {
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const backupsAccess = useCluster((s) => s.accessByKind[BACKUPS_KIND]);
  const snapshotsAccess = useCluster((s) => s.accessByKind[SNAPSHOTS_KIND]);

  const [search, setSearch] = useState(() => new URLSearchParams(window.location.search).get("q") ?? "");
  const [database, setDatabase] = useState("all");
  const [sortValue, setSortValue] = useState("newest");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<BackupResultGroup | "all">("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set(["older"]));
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);

  const { data: cnpgPluginAvailable = false } = useCnpgPluginAvailable();

  useEffect(() => {
    for (const k of WATCHED) subscribe(k, "*");
    return () => {
      for (const k of WATCHED) unsubscribe(k, "*");
    };
  }, []);

  const scheduledBackups = useMemo(() => Object.values((resources[SCHEDULED_KIND] ?? {}) as Record<string, CNPGScheduledBackup>), [resources]);
  const backups = useMemo(() => filterByNamespace(resources[BACKUPS_KIND] as Record<string, CNPGBackup> | undefined, namespaceFilter), [resources, namespaceFilter]);
  const groups = useMemo(
    () =>
      buildBackupGroups({
        cnpgClusters: filterByNamespace(resources[CLUSTERS_KIND] as Record<string, CNPGCluster> | undefined, namespaceFilter),
        backups,
        snapshots: filterByNamespace(resources[SNAPSHOTS_KIND] as Record<string, VolumeSnapshot> | undefined, namespaceFilter),
        scheduledBackups,
      }),
    [resources, namespaceFilter, backups, scheduledBackups],
  );

  const items = useMemo<BackupItem[]>(
    () =>
      groups.flatMap((g) =>
        g.events.map((event) => ({
          event,
          database: g.kind === "cnpg" ? g.title : event.kind === "volumeSnapshot" ? (event.sourcePvc ?? "—") : "—",
          cluster: g.cluster,
        })),
      ),
    [groups],
  );
  const summaries = useMemo(() => {
    const now = new Date();
    return new Map(items.map((i) => [i, summarizeBackup(i, now)]));
  }, [items]);
  const databases = useMemo(() => [...new Set(items.map((i) => i.database))].sort(), [items]);

  const time = (i: BackupItem) => eventTime(i.event) ?? "";
  const sortOptions: SortOption<BackupItem>[] = [
    { value: "newest", label: "Newest", compare: (a, b) => time(b).localeCompare(time(a)) },
    { value: "database", label: "Database", compare: (a, b) => a.database.localeCompare(b.database) || time(b).localeCompare(time(a)) },
  ];

  const entries: Entry[] = applySort(
    items.filter((i) => matchesBackup(i, search) && (database === "all" || i.database === database)),
    sortOptions.find((o) => o.value === sortValue),
    sortDir,
  ).map((item) => ({ item, key: keyOf(item), summary: summaries.get(item)! }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = items.find((i) => keyOf(i) === selectedKey);
  const view = backupsView({ isLoading, groups, backupsAccess, snapshotsAccess });

  function actionsFor(i: BackupItem): BackupActions {
    const e = i.event;
    const manifest = restoreManifest(i);
    const kind = e.kind === "cnpgBackup" ? "backup.postgresql.cnpg.io" : "volumesnapshot.snapshot.storage.k8s.io";
    const block = i.cluster && cnpgPluginAvailable ? actionToBlock({ type: "backupNow" }, instanceFromCNPG(i.cluster, scheduledBackups, backups)) : null;
    return {
      ask: () => handoffToChat(buildHandoffPrompt(e.kind === "cnpgBackup" ? "cnpg backup" : "volume snapshot", e.name, e.namespace, summaries.get(i)?.group === "failed" ? "Errors" : "Explain")),
      viewYaml: () => viewYaml(kind, e.name, e.namespace),
      backupNow: block ? () => setPendingAction(block) : undefined,
      restore: manifest ? () => setPendingAction({ kind: "applyManifest", label: `Restore ${i.database} from ${e.name} into a new database`, manifest }) : undefined,
    };
  }

  function newerThan(i: BackupItem) {
    return items
      .filter((o) => o !== i && o.database === i.database && time(o) > time(i))
      .sort((a, b) => time(b).localeCompare(time(a)))
      .map((item) => ({ key: keyOf(item), item }));
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Backups" subtitle="Recent backups & snapshots" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search database or backup" className="w-56" />
        <PanelSelect value={database} onValueChange={setDatabase} ariaLabel="Database" className="max-w-44">
          <option value="all">All databases</option>
          {databases.map((d) => (
            <option key={d} value={d}>
              {d}
            </option>
          ))}
        </PanelSelect>
        <PanelSort options={sortOptions} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={BACKUP_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <BackupEventRow
            item={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <BackupDrawer
              key={selectedKey}
              item={selected}
              summary={summaries.get(selected)!}
              newer={newerThan(selected)}
              actions={actionsFor(selected)}
              onSelect={setSelectedKey}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {view.kind === "loading" && <LoadingState message="Loading backups…" />}
        {view.kind === "forbidden" && view.forbiddenKinds.map((k) => <KindAccessNotice key={k} kind={k} access={{ status: "forbidden" }} />)}
        {view.kind === "empty" && items.length === 0 && (
          <div className="flex flex-col items-center justify-center gap-2 py-16 text-center">
            <FontAwesomeIcon icon={faBoxArchive} className="size-8 text-muted-foreground" />
            <p className="text-sm font-medium">No backups or snapshots found</p>
            <p className="max-w-md text-xs text-muted-foreground">Runs appear here once CloudNativePG has taken a backup or a VolumeSnapshot has been created.</p>
          </div>
        )}
        {items.length > 0 && shown.length === 0 && <p className="px-5 py-4 text-sm text-muted-foreground">No backups match your filters</p>}
      </HealthGroupedList>

      <ConfirmSheet action={pendingAction} open={!!pendingAction} onClose={() => setPendingAction(null)} />
    </div>
  );
}
