import { useEffect, useMemo, useState } from "react";
import { useCluster } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { viewYaml } from "@/store/yamlViewer";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { KindAccessNotice } from "@/components/KindAccessNotice";
import { useNodeDisk, useNodeMetrics, type ActionBlock } from "@/lib/api";
import { useMetricsHistory } from "@/lib/useMetricsHistory";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSelect } from "@/panels/components/PanelSelect";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import { useFocusRow } from "@/panels/components/useFocusRow";
import type { Pod } from "@/panels/pods/types";
import type { Node } from "./types";
import { NodeDrawer, type NodeCapacity } from "./NodeDrawer";
import { NODE_GROUPS, summarizeNode, type NodeGroup, type NodeSummary } from "./nodeHealth";
import type { NodeActions } from "./nodeMenu";
import { NodeRow, ROLE_LABEL, type NodeUsage } from "./NodeRow";
import { capacityValue, formatBytesValue, formatCoresValue, isCordoned, matchesSearch, parseBytes, parseCpuCores, role } from "./nodeDisplay";

type GroupBy = "health" | "role";

type Entry = HealthEntry<Node, NodeSummary>;

const MIB = 1024 ** 2;

function nodeKey(n: Node): string {
  return n.metadata.uid || n.metadata.name;
}

export default function NodesPanel() {
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const access = useCluster((s) => s.accessByKind["nodes"]);

  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<NodeGroup | "all">("all");
  const [groupBy, setGroupBy] = useState<GroupBy>("health");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);

  const { data: nodeMetrics } = useNodeMetrics();
  const { data: nodeDisk } = useNodeDisk();
  const { available: podMetricsAvailable, history: podMetrics } = useMetricsHistory();

  useEffect(() => {
    subscribe("nodes", "*");
    subscribe("pods", "*");
    return () => {
      unsubscribe("nodes", "*");
      unsubscribe("pods", "*");
    };
  }, []);

  const allNodes = useMemo(() => Object.values((resources["nodes"] ?? {}) as Record<string, Node>), [resources]);
  const podsByNode = useMemo(() => {
    const map = new Map<string, Pod[]>();
    for (const p of Object.values((resources["pods"] ?? {}) as Record<string, Pod>)) {
      const n = p.spec?.nodeName;
      if (n) map.set(n, [...(map.get(n) ?? []), p]);
    }
    return map;
  }, [resources]);

  function capacityOf(n: Node): NodeCapacity {
    const metrics = nodeMetrics?.available ? nodeMetrics.items.find((m) => m.name === n.metadata.name) : undefined;
    const disk = nodeDisk?.items?.find((d) => d.name === n.metadata.name);
    return {
      cpuUsed: metrics ? Number(metrics.cpu) / 1000 : null,
      cpuTotal: parseCpuCores(capacityValue(n, "cpu")),
      memUsed: metrics ? parseBytes(String(metrics.memory)) : null,
      memTotal: parseBytes(capacityValue(n, "memory")),
      diskUsed: disk ? disk.usedBytes : null,
      diskTotal: disk?.capacityBytes ?? parseBytes(capacityValue(n, "ephemeral-storage")),
      pods: podsByNode.get(n.metadata.name) ?? [],
      maxPods: Number(capacityValue(n, "pods")) || 0,
      podMemory: (p) => {
        const m = podMetricsAvailable ? podMetrics.get(`${p.metadata.namespace ?? ""}/${p.metadata.name}`) : undefined;
        return m ? m.memNow * MIB : null;
      },
    };
  }

  function usageOf(n: Node): NodeUsage {
    const c = capacityOf(n);
    return {
      cpu: c.cpuUsed === null || c.cpuTotal <= 0 ? null : c.cpuUsed / c.cpuTotal,
      memory: c.memUsed === null || c.memTotal <= 0 ? null : c.memUsed / c.memTotal,
      cpuText: c.cpuUsed === null ? `${formatCoresValue(c.cpuTotal)} cores` : `${formatCoresValue(c.cpuUsed)} of ${formatCoresValue(c.cpuTotal)} cores`,
      memoryText: c.memUsed === null ? formatBytesValue(c.memTotal) : `${formatBytesValue(c.memUsed)} of ${formatBytesValue(c.memTotal)}`,
      disk: c.diskUsed === null || c.diskTotal <= 0 ? null : c.diskUsed / c.diskTotal,
      diskText: c.diskUsed === null ? formatBytesValue(c.diskTotal) : `${formatBytesValue(c.diskUsed)} of ${formatBytesValue(c.diskTotal)}`,
      pods: c.pods.length,
      maxPods: c.maxPods,
    };
  }

  const sortOptions: SortOption<Node>[] = [
    { value: "name", label: "Name", compare: (a, b) => a.metadata.name.localeCompare(b.metadata.name) },
    { value: "memory", label: "Most memory used", compare: (a, b) => (usageOf(b).memory ?? -1) - (usageOf(a).memory ?? -1) },
    { value: "cpu", label: "Most CPU used", compare: (a, b) => (usageOf(b).cpu ?? -1) - (usageOf(a).cpu ?? -1) },
    { value: "disk", label: "Most disk used", compare: (a, b) => (usageOf(b).disk ?? -1) - (usageOf(a).disk ?? -1) },
    { value: "pods", label: "Most pods", compare: (a, b) => usageOf(b).pods - usageOf(a).pods },
  ];

  const summaries = useMemo(() => new Map(allNodes.map((n) => [n, summarizeNode(n)])), [allNodes]);
  const entries: Entry[] = applySort(
    allNodes.filter((n) => matchesSearch(n, search) || (n.status?.addresses ?? []).some((a) => a.address.includes(search.trim()))),
    sortOptions.find((o) => o.value === sortValue),
    sortDir,
  ).map((item) => ({ item, key: nodeKey(item), summary: summaries.get(item)! }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = allNodes.find((n) => nodeKey(n) === selectedKey);

  useFocusRow("node", allNodes, nodeKey, (k) => {
    setSelectedKey(k);
    setGroupFilter("all");
    setSearch("");
    setCollapsed(new Set());
  });

  function actionsFor(n: Node): NodeActions {
    const name = n.metadata.name;
    const cordoned = isCordoned(n);
    return {
      ask: () => handoffToChat(buildHandoffPrompt("node", name, undefined, summaries.get(n)?.group === "attention" ? "Errors" : "Explain")),
      cordoned,
      toggleCordon: () =>
        setPendingAction({ kind: cordoned ? "uncordon" : "cordon", node: name, label: `${cordoned ? "Uncordon" : "Cordon"} node ${name}` }),
      drain: () => setPendingAction({ kind: "drain", node: name, destructive: true, label: `Drain node ${name}` }),
      viewYaml: () => viewYaml("node", name),
    };
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Nodes" subtitle="Cluster infrastructure" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search name, label, IP" className="w-56" />
        <PanelSelect value={groupBy} onValueChange={(v) => setGroupBy(v as GroupBy)} ariaLabel="Group by" className="max-w-44">
          <option value="health">Group: Health</option>
          <option value="role">Group: Role</option>
        </PanelSelect>
        <PanelSort options={sortOptions} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={NODE_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        sectionOf={groupBy === "role" ? (n) => ROLE_LABEL[role(n)] : undefined}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <NodeRow
            node={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            usage={usageOf(entry.item)}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <NodeDrawer
              key={selectedKey}
              node={selected}
              summary={summaries.get(selected)!}
              capacity={capacityOf(selected)}
              actions={actionsFor(selected)}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && allNodes.length === 0 && <LoadingState message="Loading nodes…" />}
        {allNodes.length === 0 &&
          (access && access.status !== "ok" ? (
            <KindAccessNotice kind="nodes" access={access} />
          ) : (
            !isLoading && <p className="px-4 py-4 text-sm text-muted-foreground">No nodes found</p>
          ))}
        {!isLoading && allNodes.length > 0 && shown.length === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No nodes match your filters</p>
        )}
      </HealthGroupedList>

      <ConfirmSheet action={pendingAction} open={!!pendingAction} onClose={() => setPendingAction(null)} />
    </div>
  );
}
