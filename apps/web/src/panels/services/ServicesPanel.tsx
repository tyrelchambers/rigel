import { useEffect, useMemo, useState } from "react";
import { useCluster, filterByNamespace } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { editYaml, viewYaml } from "@/store/yamlViewer";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { KindAccessNotice } from "@/components/KindAccessNotice";
import { useForwards, type ActionBlock } from "@/lib/api";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSelect } from "@/panels/components/PanelSelect";
import { PanelSort, applySort } from "@/panels/components/PanelSort";
import { useFocusRow } from "@/panels/components/useFocusRow";
import type { Service, ServicePort } from "./types";
import { ActiveForwardsList } from "./ActiveForwardsList";
import { forwardsTo } from "./portForward";
import { PortForwardDialog, type PortForwardTarget } from "./PortForwardDialog";
import { ServiceDrawer } from "./ServiceDrawer";
import { SERVICE_GROUPS, summarizeService, type ServiceContext, type ServiceGroup, type ServiceSummary } from "./serviceHealth";
import type { ServiceActions } from "./serviceMenu";
import { ServiceRow } from "./ServiceRow";
import { SERVICE_SORT_OPTIONS, canForward, matchesSearch, typeLabel } from "./servicesDisplay";

type GroupBy = "health" | "namespace" | "type";

type Entry = HealthEntry<Service, ServiceSummary>;

const SECTION_OF: Record<GroupBy, ((svc: Service) => string) | undefined> = {
  health: undefined,
  namespace: (svc) => svc.metadata.namespace ?? "default",
  type: typeLabel,
};

const WATCHED_KINDS = ["services", "pods", "deployments", "statefulsets", "daemonsets", "ingresses"];

const CONTEXT_KINDS = ["pods", "deployments", "statefulsets", "daemonsets"] as const;

function serviceKey(svc: Service): string {
  return svc.metadata.uid;
}

export default function ServicesPanel() {
  const resources = useCluster((s) => s.resources);
  const accessByKind = useCluster((s) => s.accessByKind);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const access = accessByKind["services"];

  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<ServiceGroup | "all">("all");
  const [groupBy, setGroupBy] = useState<GroupBy>("health");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [forwardTarget, setForwardTarget] = useState<PortForwardTarget | null>(null);
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);

  const { data: forwards = [] } = useForwards();

  useEffect(() => {
    for (const kind of WATCHED_KINDS) subscribe(kind, "*");
    return () => {
      for (const kind of WATCHED_KINDS) unsubscribe(kind, "*");
    };
  }, []);

  const allServices = useMemo(
    () => filterByNamespace(resources["services"], namespaceFilter) as Service[],
    [resources, namespaceFilter],
  );
  const summaries = useMemo(() => {
    const context = Object.fromEntries(
      CONTEXT_KINDS.map((kind) => {
        const readable = (accessByKind[kind]?.status ?? "ok") === "ok";
        const slice = resources[kind];
        return [kind, readable && slice ? Object.values(slice) : undefined];
      }),
    ) as unknown as ServiceContext;
    return new Map(allServices.map((svc) => [svc, summarizeService(svc, context)]));
  }, [allServices, resources, accessByKind]);
  const entries = useMemo<Entry[]>(() => {
    const matched = allServices.filter((svc) => matchesSearch(svc, search));
    const option = SERVICE_SORT_OPTIONS.find((o) => o.value === sortValue);
    return applySort(matched, option, sortDir).map((item) => ({ item, key: serviceKey(item), summary: summaries.get(item)! }));
  }, [allServices, summaries, search, sortValue, sortDir]);
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = allServices.find((svc) => serviceKey(svc) === selectedKey);

  useFocusRow("service", allServices, serviceKey, (k) => {
    setSelectedKey(k);
    setGroupFilter("all");
    setSearch("");
    setCollapsed(new Set());
  });

  function openForward(svc: Service, port: ServicePort) {
    setForwardTarget({
      service: svc.metadata.name,
      namespace: svc.metadata.namespace ?? "default",
      remotePort: port.port,
    });
  }

  function actionsFor(svc: Service): ServiceActions {
    const { name, namespace } = svc.metadata;
    const port = svc.spec?.ports?.find((p) => canForward(svc, p));
    const topic = summaries.get(svc)?.group === "attention" ? "Errors" : "Explain";
    return {
      ask: () => handoffToChat(buildHandoffPrompt("service", name, namespace, topic)),
      forward: port ? () => openForward(svc, port) : null,
      editYaml: () => editYaml("service", name, namespace),
      viewYaml: () => viewYaml("service", name, namespace),
      remove: () =>
        setPendingAction({
          kind: "deleteResource",
          resourceKind: "service",
          name,
          namespace,
          destructive: true,
          label: `Delete service ${name}`,
        }),
    };
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Services" subtitle="Stable addresses for your pods" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search name, port, selector" className="w-56" />
        <PanelSelect value={groupBy} onValueChange={(v) => setGroupBy(v as GroupBy)} ariaLabel="Group by" className="max-w-44">
          <option value="health">Group: Health</option>
          <option value="namespace">Group: Namespace</option>
          <option value="type">Group: Type</option>
        </PanelSelect>
        <PanelSort
          options={SERVICE_SORT_OPTIONS}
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
        groups={SERVICE_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        sectionOf={SECTION_OF[groupBy]}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        leading={forwards.length > 0 && <ActiveForwardsList forwards={forwards} />}
        renderRow={(entry) => (
          <ServiceRow
            service={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            forwarding={forwardsTo(entry.item, forwards).some((f) => f.status === "running")}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <ServiceDrawer
              key={selectedKey}
              service={selected}
              summary={summaries.get(selected)!}
              forwards={forwardsTo(selected, forwards)}
              actions={actionsFor(selected)}
              onForward={(port) => openForward(selected, port)}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && allServices.length === 0 && <LoadingState message="Loading services…" />}
        {allServices.length === 0 &&
          (access && access.status !== "ok" ? (
            <KindAccessNotice kind="services" access={access} />
          ) : (
            !isLoading && <p className="px-4 py-4 text-sm text-muted-foreground">No services found</p>
          ))}
        {!isLoading && allServices.length > 0 && shown.length === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No services match your filters</p>
        )}
      </HealthGroupedList>

      <PortForwardDialog target={forwardTarget} activeForwards={forwards} onClose={() => setForwardTarget(null)} />

      <ConfirmSheet action={pendingAction} open={!!pendingAction} onClose={() => setPendingAction(null)} />
    </div>
  );
}
