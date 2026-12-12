import { useEffect, useMemo, useState } from "react";
import { useCluster, filterByNamespace } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { viewYaml } from "@/store/yamlViewer";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { KindAccessNotice } from "@/components/KindAccessNotice";
import { useNodeDisk, type ActionBlock } from "@/lib/api";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry, HealthSummary } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import { useFocusRow } from "@/panels/components/useFocusRow";
import { formatBytesValue } from "@/panels/nodes/nodeDisplay";
import type { ClaimMountingPod, PersistentVolume, PersistentVolumeClaim, StorageClass } from "./types";
import { ExpandDialog } from "./ExpandDialog";
import { StorageDrawer } from "./StorageDrawer";
import { StorageRow, itemName } from "./StorageRow";
import {
  STORAGE_GROUPS,
  claimFill,
  claimKey,
  claimMounts,
  claimSize,
  classOf,
  summarizeStorage,
  type ClaimUsage,
  type StorageContext,
  type StorageGroup,
  type StorageItem,
} from "./storageHealth";
import type { StorageActions } from "./storageMenu";
import { matchesStorage } from "./storageDisplay";

type Entry = HealthEntry<StorageItem, HealthSummary<StorageGroup>>;

const WATCHED = ["persistentvolumeclaims", "persistentvolumes", "storageclasses", "pods"];

function metaOf(i: StorageItem) {
  return i.kind === "pvc" ? i.pvc.metadata : i.kind === "pv" ? i.pv.metadata : i.sc.metadata;
}

function itemKey(i: StorageItem): string {
  const m = metaOf(i);
  return `${i.kind}/${m.uid || `${m.namespace ?? ""}/${m.name}`}`;
}

export default function StoragePanel() {
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const access = useCluster((s) => s.accessByKind["persistentvolumeclaims"]);

  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("full");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<StorageGroup | "all">("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set(["volumes", "classes"]));
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [expanding, setExpanding] = useState<PersistentVolumeClaim | null>(null);

  const { data: disk } = useNodeDisk();

  useEffect(() => {
    for (const k of WATCHED) subscribe(k, "*");
    return () => {
      for (const k of WATCHED) unsubscribe(k, "*");
    };
  }, []);

  const claims = useMemo(
    () => filterByNamespace(resources["persistentvolumeclaims"] as Record<string, PersistentVolumeClaim> | undefined, namespaceFilter),
    [resources, namespaceFilter],
  );
  const volumes = useMemo(() => Object.values((resources["persistentvolumes"] ?? {}) as Record<string, PersistentVolume>), [resources]);
  const classes = useMemo(() => Object.values((resources["storageclasses"] ?? {}) as Record<string, StorageClass>), [resources]);
  const mounts = useMemo(() => claimMounts(Object.values((resources["pods"] ?? {}) as Record<string, ClaimMountingPod>)), [resources]);
  const usage = useMemo(() => {
    const m = new Map<string, ClaimUsage>();
    for (const node of disk?.items ?? []) for (const v of node.volumes ?? []) m.set(claimKey(v.namespace, v.claim), v);
    return m;
  }, [disk]);

  const items = useMemo<StorageItem[]>(
    () => [
      ...claims.map((pvc) => ({ kind: "pvc" as const, pvc })),
      ...volumes.map((pv) => ({ kind: "pv" as const, pv })),
      ...classes.map((sc) => ({ kind: "class" as const, sc })),
    ],
    [claims, volumes, classes],
  );
  const ctx: StorageContext = useMemo(() => ({ classes, mounts, usage }), [classes, mounts, usage]);
  const summaries = useMemo(() => {
    const now = new Date();
    return new Map(items.map((i) => [i, summarizeStorage(i, ctx, now)]));
  }, [items, ctx]);
  const claimsPerClass = useMemo(() => {
    const m = new Map<string, number>();
    for (const pvc of claims) {
      const name = classOf(pvc, classes)?.metadata.name;
      if (name) m.set(name, (m.get(name) ?? 0) + 1);
    }
    return m;
  }, [claims, classes]);

  const fillOf = (i: StorageItem) => (i.kind === "pvc" ? (claimFill(i.pvc, usage.get(claimKey(i.pvc.metadata.namespace, i.pvc.metadata.name)))?.fraction ?? -1) : -1);
  const sizeOf = (i: StorageItem) => (i.kind === "pvc" ? claimSize(i.pvc) : -1);
  const sortOptions: SortOption<StorageItem>[] = [
    { value: "full", label: "Most full", compare: (a, b) => fillOf(b) - fillOf(a) || itemName(a).localeCompare(itemName(b)) },
    { value: "size", label: "Largest", compare: (a, b) => sizeOf(b) - sizeOf(a) },
    { value: "name", label: "Name", compare: (a, b) => itemName(a).localeCompare(itemName(b)) },
  ];

  const appsOf = (i: StorageItem) => (i.kind === "pvc" ? (mounts.get(claimKey(i.pvc.metadata.namespace, i.pvc.metadata.name)) ?? []).map((m) => m.pod) : []);
  const entries: Entry[] = applySort(
    items.filter((i) => matchesStorage(i, search, appsOf(i))),
    sortOptions.find((o) => o.value === sortValue),
    sortDir,
  ).map((item) => ({ item, key: itemKey(item), summary: summaries.get(item)! }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = items.find((i) => itemKey(i) === selectedKey);

  const totals = useMemo(() => {
    let used = 0;
    let size = 0;
    for (const pvc of claims) {
      const fill = claimFill(pvc, usage.get(claimKey(pvc.metadata.namespace, pvc.metadata.name)));
      if (fill) {
        used += fill.used;
        size += fill.size;
      }
    }
    return size > 0 ? `${formatBytesValue(used)} of ${formatBytesValue(size)} used` : null;
  }, [claims, usage]);

  // Links from other pages focus a claim or a volume; both open here.
  const reveal = (k: string) => {
    setSelectedKey(k);
    setGroupFilter("all");
    setSearch("");
    setCollapsed(new Set());
  };
  const claimItems = useMemo(() => items.filter((i) => i.kind === "pvc").map((i) => i.pvc), [items]);
  const volumeItems = useMemo(() => items.filter((i) => i.kind === "pv").map((i) => i.pv), [items]);
  useFocusRow("persistentvolumeclaim", claimItems, (pvc) => itemKey({ kind: "pvc", pvc }), reveal);
  useFocusRow("persistentvolume", volumeItems, (pv) => itemKey({ kind: "pv", pv }), reveal);

  function actionsFor(i: StorageItem): StorageActions {
    const m = metaOf(i);
    const kind = i.kind === "pvc" ? "persistentvolumeclaim" : i.kind === "pv" ? "persistentvolume" : "storageclass";
    const canExpand = i.kind === "pvc" && i.pvc.status?.phase === "Bound" && classOf(i.pvc, classes)?.allowVolumeExpansion === true;
    return {
      ask: () => handoffToChat(buildHandoffPrompt(kind, m.name, m.namespace, summaries.get(i)?.group === "attention" ? "Errors" : "Explain")),
      viewYaml: () => viewYaml(kind, m.name, m.namespace),
      expand: canExpand ? () => setExpanding((i as { pvc: PersistentVolumeClaim }).pvc) : undefined,
    };
  }

  function confirmExpand(gib: number) {
    const pvc = expanding!;
    setExpanding(null);
    setPendingAction({
      kind: "command",
      label: `Expand ${pvc.metadata.name} to ${gib} GiB`,
      args: [
        "patch",
        "pvc",
        pvc.metadata.name,
        "-n",
        pvc.metadata.namespace ?? "default",
        "--type",
        "merge",
        "-p",
        JSON.stringify({ spec: { resources: { requests: { storage: `${gib}Gi` } } } }),
      ],
    });
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Storage" subtitle="Volumes and claims" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search name, class, app" className="w-56" />
        <PanelSort options={sortOptions} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={STORAGE_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        trailing={totals}
        renderRow={(entry) => (
          <StorageRow
            item={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            mounts={mounts}
            usage={usage}
            claimsPerClass={claimsPerClass}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <StorageDrawer
              key={selectedKey}
              item={selected}
              summary={summaries.get(selected)!}
              mounts={mounts}
              usage={usage}
              classes={classes}
              volumes={volumes}
              claimsPerClass={claimsPerClass}
              actions={actionsFor(selected)}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && items.length === 0 && <LoadingState message="Loading storage…" />}
        {items.length === 0 &&
          (access && access.status !== "ok" ? (
            <KindAccessNotice kind="persistentvolumeclaims" access={access} />
          ) : (
            !isLoading && <p className="px-4 py-4 text-sm text-muted-foreground">No storage found</p>
          ))}
        {!isLoading && items.length > 0 && shown.length === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No storage matches your filters</p>
        )}
      </HealthGroupedList>

      {expanding && (
        <ExpandDialog
          name={expanding.metadata.name}
          currentBytes={claimSize(expanding)}
          open
          onOpenChange={(o) => !o && setExpanding(null)}
          onConfirm={confirmExpand}
        />
      )}
      <ConfirmSheet action={pendingAction} open={!!pendingAction} onClose={() => setPendingAction(null)} />
    </div>
  );
}
