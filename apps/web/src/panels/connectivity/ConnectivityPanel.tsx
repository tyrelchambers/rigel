import { useEffect, useMemo, useState } from "react";
import { useNavigate } from "react-router";
import { useCluster, filterByNamespace } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { goToResource } from "@/lib/resourceNav";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry, HealthSummary } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import type { Ingress } from "../ingresses/types";
import type { Service } from "../services/types";
import type { Pod } from "../pods/types";
import { flattenRoutes } from "../ingresses/ingressesDisplay";
import type { Flow } from "./types";
import { computeFlows } from "./connectivityDisplay";
import { FLOW_GROUPS, flowName, summarizeFlow, type FlowGroup } from "./connectivityHealth";
import { FlowDrawer, type HostRoute } from "./FlowDrawer";
import { FlowRow } from "./FlowRow";

// Read-only: traces each host or service to the pods that answer it.

type Entry = HealthEntry<Flow, HealthSummary<FlowGroup>>;

export function matchesFlow(f: Flow, query: string): boolean {
  const q = query.trim().toLowerCase();
  return !q || [...f.hosts, f.serviceName, f.namespace, ...f.ingressNames, ...f.pods.map((p) => p.name)].some((s) => s.toLowerCase().includes(q));
}

export default function ConnectivityPanel() {
  const navigate = useNavigate();
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);

  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<FlowGroup | "all">("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());

  useEffect(() => {
    for (const k of ["ingresses", "services", "pods"]) subscribe(k, "*");
    return () => {
      for (const k of ["ingresses", "services", "pods"]) unsubscribe(k, "*");
    };
  }, []);

  const ingresses = useMemo(() => filterByNamespace(resources["ingresses"] as Record<string, Ingress> | undefined, namespaceFilter), [resources, namespaceFilter]);
  const services = useMemo(() => filterByNamespace(resources["services"] as Record<string, Service> | undefined, namespaceFilter), [resources, namespaceFilter]);
  const flows = useMemo(
    () => computeFlows(ingresses, services, filterByNamespace(resources["pods"] as Record<string, Pod> | undefined, namespaceFilter)),
    [ingresses, services, resources, namespaceFilter],
  );
  const summaries = useMemo(() => {
    const byNs = new Map<string, string[]>();
    for (const s of services) {
      const ns = s.metadata.namespace ?? "default";
      byNs.set(ns, [...(byNs.get(ns) ?? []), s.metadata.name]);
    }
    return new Map(flows.map((f) => [f, summarizeFlow(f, byNs.get(f.namespace) ?? [])]));
  }, [flows, services]);

  const sortOptions: SortOption<Flow>[] = [
    { value: "name", label: "Name", compare: (a, b) => flowName(a).localeCompare(flowName(b)) },
    { value: "namespace", label: "Namespace", compare: (a, b) => a.namespace.localeCompare(b.namespace) || flowName(a).localeCompare(flowName(b)) },
  ];

  const entries: Entry[] = applySort(
    flows.filter((f) => matchesFlow(f, search)),
    sortOptions.find((o) => o.value === sortValue),
    sortDir,
  ).map((item) => ({ item, key: item.id, summary: summaries.get(item)! }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = flows.find((f) => f.id === selectedKey);

  function ask(f: Flow) {
    handoffToChat(buildHandoffPrompt(f.isExternal ? "ingress host" : "service", f.isExternal && f.hosts[0] ? f.hosts[0] : f.serviceName, f.namespace, f.health === "ok" ? "Explain" : "Errors"));
  }

  /** Every route on the selected flow's hosts, split into its own and the others. */
  function routesFor(f: Flow): { mine: HostRoute[]; others: HostRoute[] } {
    const mine: HostRoute[] = [];
    const others: HostRoute[] = [];
    if (!f.hosts.length) return { mine, others };
    for (const ing of ingresses) {
      const ns = ing.metadata.namespace ?? "default";
      if (ns !== f.namespace) continue;
      for (const r of flattenRoutes(ing)) {
        if (!f.hosts.includes(r.host)) continue;
        const target = flows.find((o) => o.id === `${ns}/${r.service}`);
        if (!target) continue;
        (target.id === f.id ? mine : others).push({ host: r.host, path: r.path, port: r.port, flow: target });
      }
    }
    return { mine, others };
  }

  const routes = selected ? routesFor(selected) : { mine: [], others: [] };

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Connectivity" subtitle="How traffic reaches your pods" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search host, service, pod" className="w-56" />
        <PanelSort options={sortOptions} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={FLOW_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <FlowRow
            flow={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            selected={entry.key === selectedKey}
            onAsk={() => ask(entry.item)}
            onOpenService={() => goToResource(navigate, { kind: "services", name: entry.item.serviceName, namespace: entry.item.namespace })}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <FlowDrawer
              key={selectedKey}
              flow={selected}
              summary={summaries.get(selected)!}
              ingresses={ingresses.filter((i) => (i.metadata.namespace ?? "default") === selected.namespace && selected.ingressNames.includes(i.metadata.name))}
              routes={routes.mine}
              others={routes.others}
              onAsk={() => ask(selected)}
              onSelectFlow={setSelectedKey}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && flows.length === 0 && <LoadingState message="Tracing traffic…" />}
        {!isLoading && flows.length === 0 && <p className="px-4 py-4 text-sm text-muted-foreground">No services or ingresses</p>}
        {!isLoading && flows.length > 0 && shown.length === 0 && <p className="px-5 py-4 text-sm text-muted-foreground">Nothing matches your filters</p>}
      </HealthGroupedList>
    </div>
  );
}
