import { useEffect, useMemo, useState } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faPlus } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { useCluster, filterByNamespace } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { viewYaml, editYaml } from "@/store/yamlViewer";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { KindAccessNotice } from "@/components/KindAccessNotice";
import { Button } from "@/components/ui/button";
import type { ActionBlock } from "@/lib/api";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { CONSUMER_KINDS, configConsumers, configKey } from "@/panels/components/health/configUsage";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry, HealthSummary } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import { useFocusRow } from "@/panels/components/useFocusRow";
import type { ConfigMap } from "./types";
import { ConfigMapEditor } from "./ConfigMapEditor";
import { ConfigMapDrawer } from "./ConfigMapDrawer";
import { ConfigMapRow } from "./ConfigMapRow";
import { CONFIGMAP_GROUPS, configMapItems, summarizeConfigMap, type ConfigMapGroup, type ConfigMapItem } from "./configMapHealth";
import type { ConfigMapActions } from "./configMapMenu";
import { keyCount, matchesSearch, totalBytes } from "./configmapsDisplay";

// CREATE + EDIT go through ConfigMapEditor → POST /api/apply (`kubectl apply -f -`);
// see docs/parity/configmap-secret-edit.md. The watch refreshes the list afterwards.

type Entry = HealthEntry<ConfigMapItem, HealthSummary<ConfigMapGroup>>;

function itemKey(i: ConfigMapItem): string {
  return i.configMap?.metadata.uid || `missing:${configKey(i.namespace, i.name)}`;
}

export default function ConfigMapsPanel() {
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const access = useCluster((s) => s.accessByKind["configmaps"]);

  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<ConfigMapGroup | "all">("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set(["system"]));
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [pendingNotice, setPendingNotice] = useState<string | null>(null);

  // Editor sheet: `editTarget` null = create (optionally seeded), else edit.
  const [editorOpen, setEditorOpen] = useState(false);
  const [editTarget, setEditTarget] = useState<ConfigMap | null>(null);
  const [seed, setSeed] = useState<{ name: string; namespace: string } | null>(null);

  function openEditor(target: ConfigMap | null, from: { name: string; namespace: string } | null = null) {
    setEditTarget(target);
    setSeed(from);
    setEditorOpen(true);
  }

  useEffect(() => {
    for (const k of ["configmaps", ...CONSUMER_KINDS]) subscribe(k, "*");
    return () => {
      for (const k of ["configmaps", ...CONSUMER_KINDS]) unsubscribe(k, "*");
    };
  }, []);

  const items = useMemo(() => {
    const configMaps = filterByNamespace(resources["configmaps"], namespaceFilter) as ConfigMap[];
    return configMapItems(configMaps, configConsumers("configmap", resources), namespaceFilter);
  }, [resources, namespaceFilter]);
  const summaries = useMemo(() => new Map(items.map((i) => [i, summarizeConfigMap(i)])), [items]);

  const sortOptions: SortOption<ConfigMapItem>[] = [
    { value: "name", label: "Name", compare: (a, b) => a.name.localeCompare(b.name) },
    { value: "namespace", label: "Namespace", compare: (a, b) => a.namespace.localeCompare(b.namespace) || a.name.localeCompare(b.name) },
    { value: "size", label: "Largest", compare: (a, b) => (b.configMap ? totalBytes(b.configMap) : -1) - (a.configMap ? totalBytes(a.configMap) : -1) },
    { value: "keys", label: "Most keys", compare: (a, b) => (b.configMap ? keyCount(b.configMap) : -1) - (a.configMap ? keyCount(a.configMap) : -1) },
  ];

  const entries: Entry[] = applySort(
    items.filter((i) => matchesSearch(i, search)),
    sortOptions.find((o) => o.value === sortValue),
    sortDir,
  ).map((item) => ({ item, key: itemKey(item), summary: summaries.get(item)! }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = items.find((i) => itemKey(i) === selectedKey);

  const existing = useMemo(() => items.flatMap((i) => (i.configMap ? [i.configMap] : [])), [items]);
  useFocusRow("configmap", existing, (cm) => cm.metadata.uid, (k) => {
    setSelectedKey(k);
    setGroupFilter("all");
    setSearch("");
    setCollapsed(new Set());
  });

  function actionsFor(i: ConfigMapItem): ConfigMapActions {
    const { name, namespace, configMap } = i;
    return {
      ask: () => handoffToChat(buildHandoffPrompt("configmap", name, namespace, configMap ? "Explain" : "Errors")),
      edit: () => openEditor(configMap, configMap ? null : { name, namespace }),
      viewYaml: () => viewYaml("configmap", name, namespace),
      editYaml: () => editYaml("configmap", name, namespace),
      remove: () => {
        setPendingNotice(
          i.consumers.length > 0
            ? `${i.consumers.map((c) => c.name).join(", ")} ${i.consumers.length === 1 ? "reads" : "read"} it and won't start again without it.`
            : null,
        );
        setPendingAction({ kind: "deleteResource", resourceKind: "configmap", name, namespace, destructive: true, label: `Delete ConfigMap ${name}` });
      },
    };
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="ConfigMaps" subtitle="Configuration data" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search name, key" className="w-56" />
        <PanelSort options={sortOptions} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
        <Button size="sm" onClick={() => openEditor(null)}>
          <FontAwesomeIcon icon={faPlus} className="size-3" aria-hidden /> New
        </Button>
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={CONFIGMAP_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <ConfigMapRow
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
            <ConfigMapDrawer
              key={selectedKey}
              item={selected}
              summary={summaries.get(selected)!}
              actions={actionsFor(selected)}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && items.length === 0 && <LoadingState message="Loading configmaps…" />}
        {items.length === 0 &&
          (access && access.status !== "ok" ? (
            <KindAccessNotice kind="configmaps" access={access} />
          ) : (
            !isLoading && <p className="px-4 py-4 text-sm text-muted-foreground">No configmaps found</p>
          ))}
        {!isLoading && items.length > 0 && shown.length === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No configmaps match your filters</p>
        )}
      </HealthGroupedList>

      <ConfigMapEditor
        target={editTarget}
        seed={seed}
        open={editorOpen}
        onClose={() => setEditorOpen(false)}
        onApplied={() => setEditorOpen(false)}
      />
      <ConfirmSheet action={pendingAction} notice={pendingNotice} open={!!pendingAction} onClose={() => setPendingAction(null)} />
    </div>
  );
}
