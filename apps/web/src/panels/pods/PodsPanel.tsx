import { useEffect, useMemo, useState } from "react";
import { useNavigate } from "react-router";
import { useCluster, filterByNamespace } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { goToLogs } from "@/lib/resourceNav";
import { viewYaml } from "@/store/yamlViewer";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { KindAccessNotice } from "@/components/KindAccessNotice";
import { useMetricsHistory } from "@/lib/useMetricsHistory";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry } from "@/panels/components/health/tones";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { LoadingState } from "@/panels/components/LoadingState";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { useFocusRow } from "@/panels/components/useFocusRow";
import { PanelSort, applySort } from "@/panels/components/PanelSort";
import { PanelSelect } from "@/panels/components/PanelSelect";
import type { ActionBlock } from "@/lib/api";
import type { Pod } from "./types";
import { matchesNode, matchesSearch, podSortOptions } from "./podDisplay";
import { POD_GROUPS, summarizePod, type PodGroup, type PodSummary } from "./podHealth";
import { PodDrawer } from "./PodDrawer";
import type { PodActions } from "./podMenu";
import { PodRow } from "./PodRow";

type GroupBy = "health" | "namespace" | "node";

type Entry = HealthEntry<Pod, PodSummary>;

const SECTION_OF: Record<GroupBy, ((pod: Pod) => string) | undefined> = {
  health: undefined,
  namespace: (pod) => pod.metadata.namespace ?? "default",
  node: (pod) => pod.spec?.nodeName ?? "Not scheduled",
};

function podKey(pod: Pod): string {
  return pod.metadata.uid || `${pod.metadata.namespace}/${pod.metadata.name}`;
}

export default function PodsPanel() {
  const navigate = useNavigate();
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const access = useCluster((s) => s.accessByKind["pods"]);

  const [search, setSearch] = useState("");
  const [nodeFilter, setNodeFilter] = useState("");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<PodGroup | "all">("all");
  const [groupBy, setGroupBy] = useState<GroupBy>("health");
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const { available: metricsAvailable, history: metricsHistory } = useMetricsHistory();

  useEffect(() => {
    subscribe("pods", "*");
    return () => unsubscribe("pods", "*");
  }, []);

  const allPods = useMemo(
    () => filterByNamespace(resources["pods"], namespaceFilter) as Pod[],
    [resources, namespaceFilter],
  );
  // Nodes that the in-scope pods are actually scheduled on — the dropdown options.
  const nodeNames = useMemo(
    () => [...new Set(allPods.map((p) => p.spec?.nodeName).filter((n): n is string => !!n))].sort(),
    [allPods],
  );

  const sortOptions = useMemo(
    () =>
      podSortOptions(
        metricsAvailable
          ? (p: Pod) => {
              const m = metricsHistory.get(`${p.metadata.namespace ?? ""}/${p.metadata.name}`);
              return { cpu: m?.cpuNow ?? 0, mem: m?.memNow ?? 0 };
            }
          : undefined,
      ),
    [metricsAvailable, metricsHistory],
  );

  // Drop a sort selection that no longer has a matching option (e.g. CPU/Mem when metrics drop).
  useEffect(() => {
    if (!sortOptions.some((o) => o.value === sortValue)) setSortValue("name");
  }, [sortOptions, sortValue]);

  const entries = useMemo<Entry[]>(() => {
    const matched = allPods.filter((p) => matchesSearch(p, search) && matchesNode(p, nodeFilter));
    return applySort(matched, sortOptions.find((o) => o.value === sortValue), sortDir).map((item) => ({
      item,
      key: podKey(item),
      summary: summarizePod(item),
    }));
  }, [allPods, search, nodeFilter, sortOptions, sortValue, sortDir]);
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = allPods.find((p) => podKey(p) === selectedKey);

  // Drop a node selection that no longer has pods in scope (e.g. after a namespace change).
  useEffect(() => {
    if (nodeFilter && !nodeNames.includes(nodeFilter)) setNodeFilter("");
  }, [nodeNames, nodeFilter]);

  useFocusRow(
    "pod",
    allPods,
    podKey,
    (k) => {
      setSelectedKey(k);
      setGroupFilter("all");
      setNodeFilter("");
      setCollapsed(new Set());
    },
    setSearch,
  );

  function handleDelete(pod: Pod) {
    const ns = pod.metadata.namespace ?? "default";
    setPendingAction({
      kind: "deletePod",
      pod: pod.metadata.name,
      namespace: ns,
      destructive: true,
      label: `Delete pod ${pod.metadata.name}`,
    });
  }

  function actionsFor(pod: Pod): PodActions {
    const { name, namespace } = pod.metadata;
    const topic = summarizePod(pod).group === "attention" ? "Errors" : "Explain";
    return {
      ask: () => handoffToChat(buildHandoffPrompt("pod", name, namespace, topic)),
      logs: () => goToLogs(navigate, { kind: "pod", namespace, name }),
      viewYaml: () => viewYaml("pod", name, namespace),
      remove: () => handleDelete(pod),
    };
  }

  function metricsFor(pod: Pod) {
    return metricsAvailable ? metricsHistory.get(`${pod.metadata.namespace ?? ""}/${pod.metadata.name}`) : undefined;
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader
        title="Pods"
        subtitle="Running containers"
        count={shown.length}
        loading={isLoading}
      >
        <PanelSearch
          value={search}
          onValueChange={setSearch}
          placeholder="Search name, namespace, label"
          className="w-56"
        />
        {nodeNames.length > 0 && (
          <PanelSelect value={nodeFilter} onValueChange={setNodeFilter} ariaLabel="Filter by node" className="max-w-44">
            <option value="">All nodes</option>
            {nodeNames.map((n) => (
              <option key={n} value={n}>{n}</option>
            ))}
          </PanelSelect>
        )}
        <PanelSelect value={groupBy} onValueChange={(v) => setGroupBy(v as GroupBy)} ariaLabel="Group by" className="max-w-44">
          <option value="health">Group: Health</option>
          <option value="namespace">Group: Namespace</option>
          <option value="node">Group: Node</option>
        </PanelSelect>
        <PanelSort
          options={sortOptions}
          value={sortValue}
          onValueChange={setSortValue}
          direction={sortDir}
          onDirectionChange={setSortDir}
        />
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">
          {error}
        </pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={POD_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        sectionOf={SECTION_OF[groupBy]}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <PodRow
            pod={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            metrics={metricsFor(entry.item)}
            showMetrics={metricsAvailable}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <PodDrawer
              key={selectedKey}
              pod={selected}
              summary={summarizePod(selected)}
              metrics={metricsFor(selected)}
              actions={actionsFor(selected)}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && allPods.length === 0 && <LoadingState message="Loading pods…" />}
        {allPods.length === 0 &&
          (access && access.status !== "ok" ? (
            <KindAccessNotice kind="pods" access={access} />
          ) : (
            !isLoading && <p className="px-4 py-4 text-sm text-muted-foreground">No pods found</p>
          ))}
        {!isLoading && allPods.length > 0 && shown.length === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No pods match your filters</p>
        )}
      </HealthGroupedList>

      <ConfirmSheet
        action={pendingAction}
        open={!!pendingAction}
        onClose={() => setPendingAction(null)}
      />
    </div>
  );
}
