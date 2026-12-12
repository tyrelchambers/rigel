import { useEffect, useMemo, useState } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faDatabase } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { filterByNamespace, useCluster } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { viewYaml } from "@/store/yamlViewer";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { PortForwardDialog, type PortForwardTarget } from "@/panels/services/PortForwardDialog";
import { useCnpgPluginAvailable, useForwards, useNodeDisk, type ActionBlock } from "@/lib/api";
import { toBackupRow } from "@/panels/backups/backupsDisplay";
import type { BackupRow } from "@/panels/backups/types";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry, HealthSummary } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import { claimFill, claimKey, claimMounts, claimSize } from "@/panels/storage/storageHealth";
import type { ClaimMountingPod, PersistentVolumeClaim } from "@/panels/storage/types";
import type { CNPGBackup, CNPGCluster, CNPGScheduledBackup, DatabaseAction, DatabaseInstance, DatabasePodRaw, DatabaseSecret, WorkloadDB } from "./types";
import { DatabaseDrawer, type DatabaseVolume } from "./DatabaseDrawer";
import { DatabaseRow, type DatabaseSpace } from "./DatabaseRow";
import { DATABASE_GROUPS, summarizeDatabase, type DatabaseGroup } from "./databaseHealth";
import type { DatabaseActions } from "./databaseMenu";
import { actionToBlock, buildInstances, capabilities, dsn, matchPods, matchesDatabase } from "./databasesDisplay";

const CLUSTERS = "clusters.postgresql.cnpg.io";
const SCHEDULED = "scheduledbackups.postgresql.cnpg.io";
const BACKUPS = "backups.postgresql.cnpg.io";
const WATCHED = [CLUSTERS, SCHEDULED, BACKUPS, "deployments", "statefulsets", "pods", "secrets", "persistentvolumeclaims"];

type Entry = HealthEntry<DatabaseInstance, HealthSummary<DatabaseGroup>>;

const backupTime = (b: BackupRow) => b.startedAt ?? b.finishedAt ?? "";

export default function DatabasesPanel() {
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);

  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<DatabaseGroup | "all">("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [pfTarget, setPfTarget] = useState<PortForwardTarget | null>(null);

  const { data: cnpgPluginAvailable = false } = useCnpgPluginAvailable();
  const { data: activeForwards = [] } = useForwards();
  const { data: disk } = useNodeDisk();

  useEffect(() => {
    for (const k of WATCHED) subscribe(k, "*");
    return () => {
      for (const k of WATCHED) unsubscribe(k, "*");
    };
  }, []);

  const all = <T,>(kind: string) => Object.values((resources[kind] ?? {}) as Record<string, T>);
  const clusters = useMemo(() => filterByNamespace(resources[CLUSTERS] as Record<string, CNPGCluster> | undefined, namespaceFilter), [resources, namespaceFilter]);
  const scheduledBackups = useMemo(() => all<CNPGScheduledBackup>(SCHEDULED), [resources]); // eslint-disable-line react-hooks/exhaustive-deps
  const rawBackups = useMemo(() => all<CNPGBackup>(BACKUPS), [resources]); // eslint-disable-line react-hooks/exhaustive-deps
  const pods = useMemo(() => all<DatabasePodRaw & ClaimMountingPod>("pods"), [resources]); // eslint-disable-line react-hooks/exhaustive-deps
  const secrets = useMemo(() => all<DatabaseSecret>("secrets"), [resources]); // eslint-disable-line react-hooks/exhaustive-deps
  const claims = useMemo(() => new Map(all<PersistentVolumeClaim>("persistentvolumeclaims").map((c) => [claimKey(c.metadata.namespace, c.metadata.name), c])), [resources]); // eslint-disable-line react-hooks/exhaustive-deps
  const mounts = useMemo(() => claimMounts(pods), [pods]);
  const usage = useMemo(() => {
    const m = new Map<string, { usedBytes: number; capacityBytes: number }>();
    for (const n of disk?.items ?? []) for (const v of n.volumes ?? []) m.set(claimKey(v.namespace, v.claim), v);
    return m;
  }, [disk]);

  const instances = useMemo(
    () =>
      buildInstances({
        cnpgClusters: clusters,
        scheduledBackups,
        backups: rawBackups,
        deployments: filterByNamespace(resources["deployments"] as Record<string, WorkloadDB> | undefined, namespaceFilter),
        statefulSets: filterByNamespace(resources["statefulsets"] as Record<string, WorkloadDB> | undefined, namespaceFilter),
      }),
    [clusters, scheduledBackups, rawBackups, resources, namespaceFilter],
  );

  const backupsByDb = useMemo(() => {
    const m = new Map<string, BackupRow[]>();
    for (const b of rawBackups) {
      const row = toBackupRow(b, new Map());
      const key = `${row.namespace}/${row.cluster}`;
      m.set(key, [...(m.get(key) ?? []), row]);
    }
    for (const rows of m.values()) rows.sort((a, b) => backupTime(b).localeCompare(backupTime(a)));
    return m;
  }, [rawBackups]);
  const backupsOf = (i: DatabaseInstance) => backupsByDb.get(`${i.namespace}/${i.name}`) ?? [];

  const summaries = useMemo(() => {
    const now = new Date();
    return new Map(instances.map((i) => [i, summarizeDatabase(i, backupsOf(i), now)]));
  }, [instances, backupsByDb]); // eslint-disable-line react-hooks/exhaustive-deps

  function volumesOf(i: DatabaseInstance): DatabaseVolume[] {
    const names = new Set(matchPods(i, pods).map((p) => p.name));
    const out: DatabaseVolume[] = [];
    for (const [key, list] of mounts) {
      const [ns, claim] = key.split("/");
      if (ns !== i.namespace || !list.some((m) => names.has(m.pod))) continue;
      const pvc = claims.get(key);
      if (!pvc) continue;
      const fill = claimFill(pvc, usage.get(key));
      out.push({ claim, used: fill?.used ?? null, size: fill?.size ?? claimSize(pvc) });
    }
    return out.sort((a, b) => a.claim.localeCompare(b.claim));
  }

  function spaceOf(i: DatabaseInstance): DatabaseSpace | null {
    const data = volumesOf(i).filter((v) => !v.claim.endsWith("-wal"));
    if (data.length === 0) return null;
    const fullest = data.reduce((a, b) => ((b.used ?? -1) / b.size > (a.used ?? -1) / a.size ? b : a));
    return { used: fullest.used, size: fullest.size };
  }

  function capsOf(i: DatabaseInstance) {
    return capabilities({
      instance: i,
      pods,
      cnpgCluster: clusters.find((c) => c.metadata.name === i.name && (c.metadata.namespace ?? "default") === i.namespace),
      scheduledBackups,
      secrets,
      cnpgPluginAvailable,
    });
  }

  function actionsFor(i: DatabaseInstance): DatabaseActions {
    const caps = capsOf(i);
    return {
      ask: () => handoffToChat(buildHandoffPrompt(i.kind, i.name, i.namespace, summaries.get(i)?.group === "attention" ? "Errors" : "Explain")),
      viewYaml: () => viewYaml(i.source === "cnpg" ? "cluster.postgresql.cnpg.io" : i.source, i.name, i.namespace),
      items: caps.actions,
      run: (action: DatabaseAction) => {
        const c = caps.connection;
        if (action.type === "portForward") {
          if (c) setPfTarget({ service: c.targetName, namespace: c.namespace, remotePort: c.port });
          return;
        }
        if (action.type === "copyDSN") {
          if (c) void navigator.clipboard.writeText(dsn(c));
          return;
        }
        if (action.type === "revealCredentials") return;
        const block = actionToBlock(action, i);
        if (block) setPendingAction(block);
      },
    };
  }

  const sortOptions: SortOption<DatabaseInstance>[] = [
    { value: "name", label: "Name", compare: (a, b) => a.name.localeCompare(b.name) },
    { value: "namespace", label: "Namespace", compare: (a, b) => a.namespace.localeCompare(b.namespace) || a.name.localeCompare(b.name) },
    { value: "engine", label: "Engine", compare: (a, b) => a.kind.localeCompare(b.kind) || a.name.localeCompare(b.name) },
  ];

  const entries: Entry[] = applySort(
    instances.filter((i) => matchesDatabase(i, search)),
    sortOptions.find((o) => o.value === sortValue),
    sortDir,
  ).map((item) => ({ item, key: item.id, summary: summaries.get(item)! }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = instances.find((i) => i.id === selectedKey);
  const selectedCaps = selected ? capsOf(selected) : undefined;
  const selectedCluster = selected && clusters.find((c) => c.metadata.name === selected.name && (c.metadata.namespace ?? "default") === selected.namespace);

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Databases" subtitle="CNPG clusters & image-detected" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search name or engine" className="w-56" />
        <PanelSort options={sortOptions} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={DATABASE_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <DatabaseRow
            instance={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            space={spaceOf(entry.item)}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <DatabaseDrawer
              key={selectedKey}
              instance={selected}
              summary={summaries.get(selected)!}
              pods={matchPods(selected, pods).map((p) => ({ ...p, uid: pods.find((r) => r.metadata.name === p.name && (r.metadata.namespace ?? "default") === selected.namespace)?.metadata.uid }))}
              backups={backupsOf(selected)}
              volumes={volumesOf(selected)}
              connection={selectedCaps?.connection}
              credentials={secrets.find((s) => s.metadata.name === selectedCaps?.connection?.secretName && (s.metadata.namespace ?? "default") === selected.namespace)}
              parameters={selectedCluster?.spec?.postgresql?.parameters}
              labels={selectedCluster?.metadata.labels}
              actions={actionsFor(selected)}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && instances.length === 0 && <LoadingState message="Loading databases…" />}
        {!isLoading && instances.length === 0 && !error && (
          <div className="flex flex-col items-center justify-center gap-2 py-16 text-center">
            <FontAwesomeIcon icon={faDatabase} className="size-8 text-muted-foreground" />
            <p className="text-sm font-medium">No CloudNativePG clusters found</p>
            <p className="max-w-md text-xs text-muted-foreground">
              Install the CloudNativePG operator and create a Cluster resource, or deploy a workload with a recognized database image to see it here.
            </p>
          </div>
        )}
        {!isLoading && instances.length > 0 && shown.length === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No databases match your filters</p>
        )}
      </HealthGroupedList>

      <ConfirmSheet action={pendingAction} open={!!pendingAction} onClose={() => setPendingAction(null)} />
      <PortForwardDialog target={pfTarget} activeForwards={activeForwards} onClose={() => setPfTarget(null)} />
    </div>
  );
}
