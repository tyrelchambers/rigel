import { useEffect, useMemo, useState } from "react";
import { useNavigate } from "react-router";
import { useCluster, filterByNamespace } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { goToLogs } from "@/lib/resourceNav";
import { viewYaml } from "@/store/yamlViewer";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { KindAccessNotice } from "@/components/KindAccessNotice";
import type { ActionBlock } from "@/lib/api";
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
import type { CronJob, Job, StatefulSet, Workload, WorkloadKind } from "./types";
import { WorkloadDrawer } from "./WorkloadDrawer";
import { WORKLOAD_GROUPS, summarizeWorkload, type WorkloadGroup, type WorkloadSummary } from "./workloadHealth";
import type { WorkloadActions } from "./workloadMenu";
import { KIND_SINGULAR, WorkloadRow } from "./WorkloadRow";
import { WorkloadScaleDialog } from "./WorkloadScaleDialog";
import { generateTriggerJobName, matchesSearch, statefulSetDesired, workloadContainers } from "./workloadsDisplay";

const KINDS: WorkloadKind[] = ["statefulsets", "daemonsets", "jobs", "cronjobs"];

const FOCUS_KIND: Record<WorkloadKind, string> = {
  statefulsets: "statefulset",
  daemonsets: "daemonset",
  jobs: "job",
  cronjobs: "cronjob",
};

type GroupBy = "health" | "namespace" | "kind";

interface Item {
  workload: Workload;
  kind: WorkloadKind;
}

type Entry = HealthEntry<Item, WorkloadSummary>;

const byName = (a: Item, b: Item) => a.workload.metadata.name.localeCompare(b.workload.metadata.name);

const SORT_OPTIONS: SortOption<Item>[] = [
  { value: "name", label: "Name", compare: byName },
  {
    value: "namespace",
    label: "Namespace",
    compare: (a, b) => (a.workload.metadata.namespace ?? "").localeCompare(b.workload.metadata.namespace ?? "") || byName(a, b),
  },
  { value: "kind", label: "Kind", compare: (a, b) => KINDS.indexOf(a.kind) - KINDS.indexOf(b.kind) || byName(a, b) },
  {
    value: "age",
    label: "Age",
    compare: (a, b) => (a.workload.metadata.creationTimestamp ?? "").localeCompare(b.workload.metadata.creationTimestamp ?? "") || byName(a, b),
  },
];

const SECTION_OF: Record<GroupBy, ((i: Item) => string) | undefined> = {
  health: undefined,
  namespace: (i) => i.workload.metadata.namespace ?? "default",
  kind: (i) => `${KIND_SINGULAR[i.kind]}s`,
};

function itemKey({ workload, kind }: Item): string {
  return workload.metadata.uid ?? `${kind}/${workload.metadata.namespace}/${workload.metadata.name}`;
}

function ownedByCronJob(j: Job): boolean {
  return (j.metadata.ownerReferences ?? []).some((o) => o.kind === "CronJob");
}

export default function WorkloadsPanel() {
  const navigate = useNavigate();
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const accessByKind = useCluster((s) => s.accessByKind);

  const [search, setSearch] = useState("");
  const [kindFilter, setKindFilter] = useState<WorkloadKind | "all">("all");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<WorkloadGroup | "all">("all");
  const [groupBy, setGroupBy] = useState<GroupBy>("health");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [scaleTarget, setScaleTarget] = useState<StatefulSet | null>(null);
  const [scaleValue, setScaleValue] = useState("1");

  useEffect(() => {
    for (const kind of [...KINDS, "pods"]) subscribe(kind, "*");
    return () => {
      for (const kind of [...KINDS, "pods"]) unsubscribe(kind, "*");
    };
  }, []);

  const byKind = useMemo(
    () =>
      Object.fromEntries(KINDS.map((k) => [k, filterByNamespace(resources[k], namespaceFilter) as Workload[]])) as Record<
        WorkloadKind,
        Workload[]
      >,
    [resources, namespaceFilter],
  );
  const items = useMemo<Item[]>(
    () =>
      KINDS.flatMap((kind) =>
        byKind[kind].filter((w) => kind !== "jobs" || !ownedByCronJob(w as Job)).map((workload) => ({ workload, kind })),
      ),
    [byKind],
  );
  const summaries = useMemo(() => {
    const pods = Object.values(resources["pods"] ?? {}) as Pod[];
    const jobs = Object.values(resources["jobs"] ?? {}) as Job[];
    return new Map(items.map((i) => [i.workload, summarizeWorkload(i.workload, i.kind, pods, jobs)]));
  }, [items, resources]);
  const entries = useMemo<Entry[]>(() => {
    const matched = items.filter(
      ({ workload, kind }) =>
        (kindFilter === "all" || kind === kindFilter) &&
        matchesSearch(workload.metadata.name, workload.metadata.namespace, [
          KIND_SINGULAR[kind],
          (workload as CronJob).spec?.schedule,
          ...workloadContainers(workload, kind).map((c) => c.image),
        ], search),
    );
    return applySort(matched, SORT_OPTIONS.find((o) => o.value === sortValue), sortDir).map((item) => ({
      item,
      key: itemKey(item),
      summary: summaries.get(item.workload)!,
    }));
  }, [items, summaries, kindFilter, search, sortValue, sortDir]);
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = items.find((i) => itemKey(i) === selectedKey);

  for (const kind of KINDS) {
    useFocusRow(FOCUS_KIND[kind], byKind[kind], (w) => itemKey({ workload: w, kind }), (k) => {
      setSelectedKey(k);
      setGroupFilter("all");
      setKindFilter("all");
      setSearch("");
      setCollapsed(new Set());
    });
  }

  function actionsFor({ workload, kind }: Item): WorkloadActions {
    const { name } = workload.metadata;
    const namespace = workload.metadata.namespace ?? "default";
    const resourceKind = FOCUS_KIND[kind];
    const topic = summaries.get(workload)?.group === "attention" ? "Errors" : "Explain";
    const paused = (workload as CronJob).spec?.suspend === true;
    return {
      ask: () => handoffToChat(buildHandoffPrompt(resourceKind, name, namespace, topic)),
      viewYaml: () => viewYaml(resourceKind, name, namespace),
      remove: () =>
        setPendingAction({ kind: "deleteWorkload", name, namespace, resourceKind, destructive: true, label: `Delete ${resourceKind} ${name}` }),
      logs:
        kind === "statefulsets" || kind === "daemonsets"
          ? () => goToLogs(navigate, { kind: resourceKind as "statefulset" | "daemonset", namespace, name })
          : null,
      restart:
        kind === "statefulsets" || kind === "daemonsets"
          ? () => setPendingAction({ kind: "restart", name, namespace, resourceKind, label: `Restart ${resourceKind} ${name}` })
          : null,
      scale:
        kind === "statefulsets"
          ? () => {
              setScaleValue(String(statefulSetDesired(workload as StatefulSet)));
              setScaleTarget(workload as StatefulSet);
            }
          : null,
      run:
        kind === "cronjobs"
          ? () => setPendingAction({ kind: "triggerCronJob", name, namespace, pod: generateTriggerJobName(name), label: `Run ${name} now` })
          : null,
      togglePause:
        kind === "cronjobs"
          ? () =>
              setPendingAction({
                kind: paused ? "resumeCronJob" : "suspendCronJob",
                name,
                namespace,
                label: `${paused ? "Resume" : "Suspend"} cronjob ${name}`,
              })
          : null,
      paused,
    };
  }

  function confirmScale() {
    if (!scaleTarget) return;
    const n = Math.max(0, Math.min(50, Math.floor(Number(scaleValue) || 0)));
    setPendingAction({
      kind: "scale",
      name: scaleTarget.metadata.name,
      namespace: scaleTarget.metadata.namespace ?? "default",
      resourceKind: "statefulset",
      replicas: n,
      label: `Scale ${scaleTarget.metadata.name} to ${n} replicas`,
    });
    setScaleTarget(null);
  }

  const denied = KINDS.map((k) => accessByKind[k]).find((a) => a && a.status !== "ok");
  const deniedKind = KINDS.find((k) => accessByKind[k]?.status && accessByKind[k]?.status !== "ok");

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Workloads" subtitle="StatefulSets · DaemonSets · Jobs · CronJobs" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search name, namespace, image" className="w-56" />
        <PanelSelect value={kindFilter} onValueChange={(v) => setKindFilter(v as WorkloadKind | "all")} ariaLabel="Filter by kind" className="max-w-44">
          <option value="all">All kinds</option>
          {KINDS.map((k) => (
            <option key={k} value={k}>
              {KIND_SINGULAR[k]}s
            </option>
          ))}
        </PanelSelect>
        <PanelSelect value={groupBy} onValueChange={(v) => setGroupBy(v as GroupBy)} ariaLabel="Group by" className="max-w-44">
          <option value="health">Group: Health</option>
          <option value="namespace">Group: Namespace</option>
          <option value="kind">Group: Kind</option>
        </PanelSelect>
        <PanelSort options={SORT_OPTIONS} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={WORKLOAD_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        sectionOf={SECTION_OF[groupBy]}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <WorkloadRow
            workload={entry.item.workload}
            kind={entry.item.kind}
            rowKey={entry.key}
            summary={entry.summary}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <WorkloadDrawer
              key={selectedKey}
              workload={selected.workload}
              kind={selected.kind}
              summary={summaries.get(selected.workload)!}
              actions={actionsFor(selected)}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && items.length === 0 && <LoadingState message="Loading workloads…" />}
        {items.length === 0 &&
          (denied && deniedKind ? (
            <KindAccessNotice kind={deniedKind} access={denied} />
          ) : (
            !isLoading && <p className="px-4 py-4 text-sm text-muted-foreground">No workloads found</p>
          ))}
        {!isLoading && items.length > 0 && shown.length === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No workloads match your filters</p>
        )}
      </HealthGroupedList>

      <WorkloadScaleDialog
        target={scaleTarget}
        value={scaleValue}
        onValueChange={setScaleValue}
        onConfirm={confirmScale}
        onClose={() => setScaleTarget(null)}
        scaleN={Math.max(0, Math.min(50, Math.floor(Number(scaleValue) || 0)))}
      />

      <ConfirmSheet action={pendingAction} open={!!pendingAction} onClose={() => setPendingAction(null)} />
    </div>
  );
}
