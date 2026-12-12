import { useEffect, useMemo, useState } from "react";
import { useCluster, filterByNamespace } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { editYaml, viewYaml } from "@/store/yamlViewer";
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
import { PanelSort, applySort } from "@/panels/components/PanelSort";
import { useFocusRow } from "@/panels/components/useFocusRow";
import { buildIssueInput } from "@/panels/issues/useIssues";
import type { Ingress } from "./types";
import { IngressDrawer } from "./IngressDrawer";
import { IngressEditor } from "./IngressEditor";
import { INGRESS_GROUPS, summarizeIngress, type IngressGroup, type IngressSummary } from "./ingressHealth";
import type { IngressActions } from "./ingressMenu";
import { IngressRow } from "./IngressRow";
import { INGRESS_SORT_OPTIONS, className, matchesSearch, siteUrl } from "./ingressesDisplay";

type GroupBy = "health" | "namespace" | "class";

type Entry = HealthEntry<Ingress, IngressSummary>;

const SECTION_OF: Record<GroupBy, ((ing: Ingress) => string) | undefined> = {
  health: undefined,
  namespace: (ing) => ing.metadata.namespace ?? "default",
  class: (ing) => (className(ing) === "—" ? "Cluster default" : className(ing)),
};

const WATCHED_KINDS = ["ingresses", "services", "pods", "secrets", "certificates.cert-manager.io"];

function ingressKey(ing: Ingress): string {
  return ing.metadata.uid;
}

export default function IngressesPanel() {
  const resources = useCluster((s) => s.resources);
  const accessByKind = useCluster((s) => s.accessByKind);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const access = accessByKind["ingresses"];

  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<IngressGroup | "all">("all");
  const [groupBy, setGroupBy] = useState<GroupBy>("health");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [editTarget, setEditTarget] = useState<Ingress | null>(null);
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);

  useEffect(() => {
    for (const kind of WATCHED_KINDS) subscribe(kind, "*");
    return () => {
      for (const kind of WATCHED_KINDS) unsubscribe(kind, "*");
    };
  }, []);

  const allIngresses = useMemo(
    () => filterByNamespace(resources["ingresses"], namespaceFilter) as Ingress[],
    [resources, namespaceFilter],
  );
  const summaries = useMemo(() => {
    const input = buildIssueInput(resources, accessByKind);
    return new Map(allIngresses.map((ing) => [ing, summarizeIngress(ing, input)]));
  }, [allIngresses, resources, accessByKind]);
  const entries = useMemo<Entry[]>(() => {
    const matched = allIngresses.filter((ing) => matchesSearch(ing, search));
    const option = INGRESS_SORT_OPTIONS.find((o) => o.value === sortValue);
    return applySort(matched, option, sortDir).map((item) => ({ item, key: ingressKey(item), summary: summaries.get(item)! }));
  }, [allIngresses, summaries, search, sortValue, sortDir]);
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = allIngresses.find((ing) => ingressKey(ing) === selectedKey);

  useFocusRow(
    "ingress",
    allIngresses,
    ingressKey,
    (k) => {
      setSelectedKey(k);
      setGroupFilter("all");
      setSearch("");
      setCollapsed(new Set());
    },
  );

  function actionsFor(ing: Ingress): IngressActions {
    const { name, namespace } = ing.metadata;
    const url = siteUrl(ing);
    const topic = summaries.get(ing)?.group === "attention" ? "Errors" : "Explain";
    return {
      ask: () => handoffToChat(buildHandoffPrompt("ingress", name, namespace, topic)),
      openSite: url ? () => window.open(url, "_blank", "noreferrer") : null,
      edit: () => setEditTarget(ing),
      editYaml: () => editYaml("ingress", name, namespace),
      viewYaml: () => viewYaml("ingress", name, namespace),
      remove: () =>
        setPendingAction({
          kind: "deleteResource",
          resourceKind: "ingress",
          name,
          namespace,
          destructive: true,
          label: `Delete ingress ${name}`,
        }),
    };
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Ingresses" subtitle="HTTP routing & TLS" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search name, host, service" className="w-56" />
        <PanelSelect value={groupBy} onValueChange={(v) => setGroupBy(v as GroupBy)} ariaLabel="Group by" className="max-w-44">
          <option value="health">Group: Health</option>
          <option value="namespace">Group: Namespace</option>
          <option value="class">Group: Class</option>
        </PanelSelect>
        <PanelSort
          options={INGRESS_SORT_OPTIONS}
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
        groups={INGRESS_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        sectionOf={SECTION_OF[groupBy]}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <IngressRow
            ingress={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <IngressDrawer
              key={selectedKey}
              ingress={selected}
              summary={summaries.get(selected)!}
              actions={actionsFor(selected)}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && allIngresses.length === 0 && <LoadingState message="Loading ingresses…" />}
        {allIngresses.length === 0 &&
          (access && access.status !== "ok" ? (
            <KindAccessNotice kind="ingresses" access={access} />
          ) : (
            !isLoading && <p className="px-4 py-4 text-sm text-muted-foreground">No ingresses found</p>
          ))}
        {!isLoading && allIngresses.length > 0 && shown.length === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No ingresses match your filters</p>
        )}
      </HealthGroupedList>

      <IngressEditor
        target={editTarget}
        open={editTarget != null}
        onClose={() => setEditTarget(null)}
        onApplied={() => setEditTarget(null)}
      />

      <ConfirmSheet action={pendingAction} open={!!pendingAction} onClose={() => setPendingAction(null)} />
    </div>
  );
}
