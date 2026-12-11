import { useEffect, useMemo, useState } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faTrashCan } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { useCluster } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { viewYaml } from "@/store/yamlViewer";
import { Button } from "@/components/ui/button";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry, HealthSummary } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSelect } from "@/panels/components/PanelSelect";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import type { K8sEvent } from "./types";
import { EventDrawer } from "./EventDrawer";
import { EventRow } from "./EventRow";
import { EVENT_GROUPS, summarizeEvent, type EventGroup } from "./eventHealth";
import { matchesSearch, when } from "./eventsDisplay";

// Read-only: events are Kubernetes' own record and expire after about an hour.

type Entry = HealthEntry<K8sEvent, HealthSummary<EventGroup>>;
type OwnedPod = { metadata: { name: string; namespace?: string; ownerReferences?: { kind: string; name: string }[] } };

const WINDOWS: { value: string; label: string; minutes: number | null }[] = [
  { value: "15m", label: "Last 15 minutes", minutes: 15 },
  { value: "1h", label: "Last hour", minutes: 60 },
  { value: "all", label: "Everything kept", minutes: null },
];

const keyOf = (e: K8sEvent) => e.metadata.uid || `${e.metadata.namespace}/${e.metadata.name}`;

/** The workload behind a pod: its owner, or a ReplicaSet's Deployment. */
function ownerOf(pod: OwnedPod | undefined): { kind: string; name: string } | undefined {
  const ref = pod?.metadata.ownerReferences?.[0];
  if (!ref) return undefined;
  if (ref.kind === "ReplicaSet") {
    const m = /^(.*)-[a-z0-9]{6,10}$/.exec(ref.name);
    return m ? { kind: "Deployment", name: m[1] } : { kind: ref.kind, name: ref.name };
  }
  return { kind: ref.kind, name: ref.name };
}

export default function EventsPanel() {
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const clearKind = useCluster((s) => s.clearKind);

  const [search, setSearch] = useState("");
  const [windowValue, setWindowValue] = useState("1h");
  const [sortValue, setSortValue] = useState("newest");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<EventGroup | "all">("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set(["normal"]));

  useEffect(() => {
    subscribe("events", "*");
    return () => unsubscribe("events", "*");
  }, []);

  const scoped = useMemo(() => {
    const all = Object.values((resources["events"] ?? {}) as Record<string, K8sEvent>);
    return namespaceFilter == null ? all : all.filter((e) => e.involvedObject?.namespace === namespaceFilter);
  }, [resources, namespaceFilter]);
  const summaries = useMemo(() => new Map(scoped.map((e) => [e, summarizeEvent(e)])), [scoped]);

  const minutes = WINDOWS.find((w) => w.value === windowValue)?.minutes ?? null;
  const since = minutes === null ? null : Date.now() - minutes * 60_000;
  const time = (e: K8sEvent) => when(e) ?? "";
  const sortOptions: SortOption<K8sEvent>[] = [
    { value: "newest", label: "Newest", compare: (a, b) => time(b).localeCompare(time(a)) },
    { value: "count", label: "Most repeated", compare: (a, b) => (b.count ?? 1) - (a.count ?? 1) },
  ];

  const entries: Entry[] = applySort(
    scoped.filter((e) => matchesSearch(e, search) && (since === null || Date.parse(time(e)) >= since)),
    sortOptions.find((o) => o.value === sortValue),
    sortDir,
  ).map((item) => ({ item, key: keyOf(item), summary: summaries.get(item)! }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = scoped.find((e) => keyOf(e) === selectedKey);

  function ask(e: K8sEvent) {
    const obj = e.involvedObject;
    handoffToChat(buildHandoffPrompt(obj?.kind?.toLowerCase() ?? "event", obj?.name ?? e.metadata.name, obj?.namespace ?? undefined, e.type === "Warning" ? "Errors" : "Explain"));
  }

  function relatedTo(e: K8sEvent) {
    const uid = e.involvedObject?.uid;
    const name = e.involvedObject?.name;
    return scoped
      .filter((o) => o !== e && (uid ? o.involvedObject?.uid === uid : o.involvedObject?.name === name && o.involvedObject?.kind === e.involvedObject?.kind))
      .sort((a, b) => time(b).localeCompare(time(a)))
      .map((event) => ({ key: keyOf(event), event }));
  }

  const selectedOwner =
    selected?.involvedObject?.kind === "Pod"
      ? ownerOf(
          Object.values((resources["pods"] ?? {}) as Record<string, OwnedPod>).find(
            (p) => p.metadata.name === selected.involvedObject?.name && p.metadata.namespace === selected.involvedObject?.namespace,
          ),
        )
      : undefined;

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Events" subtitle="What Kubernetes reported" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search reason, object, message" className="w-56" />
        <PanelSelect value={windowValue} onValueChange={setWindowValue} ariaLabel="Time window" className="max-w-44">
          {WINDOWS.map((w) => (
            <option key={w.value} value={w.value}>
              {w.label}
            </option>
          ))}
        </PanelSelect>
        <PanelSort options={sortOptions} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
        {/* Clears the local view only; the watch re-streams whatever Kubernetes still has. */}
        <Button variant="ghost" size="sm" className="gap-1.5" disabled={scoped.length === 0} onClick={() => clearKind("events")}>
          <FontAwesomeIcon icon={faTrashCan} className="size-3.5" /> Clear
        </Button>
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={EVENT_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        trailing="Kubernetes keeps events for about an hour"
        renderRow={(entry) => (
          <EventRow
            event={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            selected={entry.key === selectedKey}
            onAsk={() => ask(entry.item)}
            onViewYaml={() => viewYaml("event", entry.item.metadata.name, entry.item.metadata.namespace)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <EventDrawer
              key={selectedKey}
              event={selected}
              summary={summaries.get(selected)!}
              owner={selectedOwner}
              related={relatedTo(selected)}
              onAsk={() => ask(selected)}
              onSelect={setSelectedKey}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && scoped.length === 0 && <LoadingState message="Loading events…" />}
        {!isLoading && scoped.length === 0 && <p className="px-4 py-4 text-sm text-muted-foreground">No events</p>}
        {!isLoading && scoped.length > 0 && shown.length === 0 && <p className="px-5 py-4 text-sm text-muted-foreground">No events match your filters</p>}
      </HealthGroupedList>
    </div>
  );
}
