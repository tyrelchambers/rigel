import { useEffect, useMemo, useState } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faPlus } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { useCluster } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { viewYaml } from "@/store/yamlViewer";
import { Button } from "@/components/ui/button";
import { Dialog, DialogBody, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { KindAccessNotice } from "@/components/KindAccessNotice";
import type { ActionBlock } from "@/lib/api";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import { useFocusRow } from "@/panels/components/useFocusRow";
import type { Deployment } from "@/panels/deployments/types";
import type { Pod } from "@/panels/pods/types";
import type { Namespace, ResourceQuota } from "./types";
import { NamespaceDrawer, type ContentCount } from "./NamespaceDrawer";
import { NAMESPACE_GROUPS, quotaLines, summarizeNamespace, type NamespaceGroup, type NamespaceSummary } from "./namespaceHealth";
import type { NamespaceActions } from "./namespaceMenu";
import { NamespaceRow, type NamespaceCounts } from "./NamespaceRow";
import { isValidNamespaceName, matchesSearch } from "./namespaceDisplay";

type Entry = HealthEntry<Namespace, NamespaceSummary>;

// Everything the drawer counts, in display order. Namespaces are cluster-scoped,
// so every kind is watched cluster-wide regardless of the namespace filter.
const CONTENT_KINDS: { kind: string; label: string }[] = [
  { kind: "deployments", label: "Deployments" },
  { kind: "statefulsets", label: "StatefulSets" },
  { kind: "daemonsets", label: "DaemonSets" },
  { kind: "pods", label: "Pods" },
  { kind: "services", label: "Services" },
  { kind: "ingresses", label: "Ingresses" },
  { kind: "configmaps", label: "ConfigMaps" },
  { kind: "secrets", label: "Secrets" },
];
const WATCHED = ["namespaces", "resourcequotas", ...CONTENT_KINDS.map((c) => c.kind)];
const APP_KINDS = ["deployments", "statefulsets", "daemonsets"];

type Namespaced = { metadata: { namespace?: string } };

function nsKey(ns: Namespace): string {
  return ns.metadata.uid || ns.metadata.name;
}

export default function NamespacesPanel() {
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const access = useCluster((s) => s.accessByKind["namespaces"]);
  const setNamespaceFilter = useCluster((s) => s.setNamespaceFilter);

  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<NamespaceGroup | "all">("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set(["system"]));
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [newName, setNewName] = useState("");

  useEffect(() => {
    for (const k of WATCHED) subscribe(k, "*");
    return () => {
      for (const k of WATCHED) unsubscribe(k, "*");
    };
  }, []);

  // Cmd+N / Ctrl+N opens the create dialog.
  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "n") {
        e.preventDefault();
        openCreate();
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const allNamespaces = useMemo(() => Object.values((resources["namespaces"] ?? {}) as Record<string, Namespace>), [resources]);

  // kind → namespace → items
  const byNamespace = useMemo(() => {
    const out = new Map<string, Map<string, Namespaced[]>>();
    for (const kind of [...WATCHED.slice(1)]) {
      const m = new Map<string, Namespaced[]>();
      for (const item of Object.values((resources[kind] ?? {}) as Record<string, Namespaced>)) {
        const ns = item.metadata.namespace ?? "default";
        m.set(ns, [...(m.get(ns) ?? []), item]);
      }
      out.set(kind, m);
    }
    return out;
  }, [resources]);
  const itemsIn = <T,>(kind: string, ns: string) => (byNamespace.get(kind)?.get(ns) ?? []) as T[];

  const summaries = useMemo(() => {
    const now = new Date();
    return new Map(
      allNamespaces.map((ns) => {
        const name = ns.metadata.name;
        return [ns, summarizeNamespace(ns, itemsIn<Deployment>("deployments", name), itemsIn<Pod>("pods", name), now)];
      }),
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [allNamespaces, byNamespace]);

  function countsOf(ns: Namespace): NamespaceCounts {
    const name = ns.metadata.name;
    const quota = quotaLines(itemsIn<ResourceQuota>("resourcequotas", name));
    return {
      apps: APP_KINDS.reduce((s, k) => s + itemsIn(k, name).length, 0),
      pods: itemsIn("pods", name).length,
      quota: quota.length ? Math.max(...quota.map((q) => q.fraction)) : null,
    };
  }

  const sortOptions: SortOption<Namespace>[] = [
    { value: "name", label: "Name", compare: (a, b) => a.metadata.name.localeCompare(b.metadata.name) },
    { value: "pods", label: "Most pods", compare: (a, b) => countsOf(b).pods - countsOf(a).pods },
    { value: "quota", label: "Closest to quota", compare: (a, b) => (countsOf(b).quota ?? -1) - (countsOf(a).quota ?? -1) },
    {
      value: "age",
      label: "Newest",
      compare: (a, b) => (b.metadata.creationTimestamp ?? "").localeCompare(a.metadata.creationTimestamp ?? ""),
    },
  ];

  const entries: Entry[] = applySort(
    allNamespaces.filter((ns) => matchesSearch(ns, search)),
    sortOptions.find((o) => o.value === sortValue),
    sortDir,
  ).map((item) => ({ item, key: nsKey(item), summary: summaries.get(item)! }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = allNamespaces.find((ns) => nsKey(ns) === selectedKey);

  useFocusRow("namespace", allNamespaces, nsKey, (k) => {
    setSelectedKey(k);
    setGroupFilter("all");
    setSearch("");
    setCollapsed(new Set());
  });

  const trimmedName = newName.trim();
  const nameValid = isValidNamespaceName(trimmedName);

  function openCreate() {
    setNewName("");
    setCreateOpen(true);
  }

  function confirmCreate() {
    if (!nameValid) return;
    setPendingAction({ kind: "createNamespace", name: trimmedName, label: `Create namespace ${trimmedName}` });
    setCreateOpen(false);
  }

  function actionsFor(ns: Namespace): NamespaceActions {
    const name = ns.metadata.name;
    return {
      ask: () => handoffToChat(buildHandoffPrompt("namespace", name, undefined, summaries.get(ns)?.group === "healthy" ? "Explain" : "Errors")),
      focus: () => setNamespaceFilter(name),
      viewYaml: () => viewYaml("namespace", name),
      remove: () => setPendingAction({ kind: "deleteNamespace", name, destructive: true, label: `Delete namespace ${name}` }),
    };
  }

  function contentsOf(ns: Namespace): ContentCount[] {
    return CONTENT_KINDS.map((c) => ({ ...c, count: itemsIn(c.kind, ns.metadata.name).length }));
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Namespaces" subtitle="Cluster isolation" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search namespaces…" className="w-56" />
        <PanelSort options={sortOptions} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
        <Button size="sm" onClick={openCreate}>
          <FontAwesomeIcon icon={faPlus} className="size-3" />
          New
        </Button>
      </PanelHeader>

      {error && (
        <pre className="shrink-0 bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">{error}</pre>
      )}

      <HealthGroupedList
        entries={entries}
        groups={NAMESPACE_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <NamespaceRow
            namespace={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            counts={countsOf(entry.item)}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <NamespaceDrawer
              key={selectedKey}
              namespace={selected}
              summary={summaries.get(selected)!}
              quota={quotaLines(itemsIn<ResourceQuota>("resourcequotas", selected.metadata.name))}
              contents={contentsOf(selected)}
              actions={actionsFor(selected)}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && allNamespaces.length === 0 && <LoadingState message="Loading namespaces…" />}
        {allNamespaces.length === 0 &&
          (access && access.status !== "ok" ? (
            <KindAccessNotice kind="namespaces" access={access} />
          ) : (
            !isLoading && <p className="px-4 py-4 text-sm text-muted-foreground">No namespaces found</p>
          ))}
        {!isLoading && allNamespaces.length > 0 && shown.length === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No namespaces match your filters</p>
        )}
      </HealthGroupedList>

      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>New Namespace</DialogTitle>
          </DialogHeader>
          <DialogBody className="space-y-3">
            <DialogDescription>Names use lowercase letters, digits, and hyphens (DNS-1123).</DialogDescription>
            <input
              type="text"
              autoFocus
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && nameValid) confirmCreate();
              }}
              placeholder="namespace name"
              aria-label="namespace name"
              className="w-full rounded-md border bg-background px-3 py-1.5 text-sm font-mono outline-none focus:ring-2 focus:ring-ring"
            />
          </DialogBody>
          <DialogFooter>
            <Button variant="outline" onClick={() => setCreateOpen(false)}>
              Cancel
            </Button>
            <Button onClick={confirmCreate} disabled={!nameValid}>
              Create
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <ConfirmSheet action={pendingAction} open={!!pendingAction} onClose={() => setPendingAction(null)} />
    </div>
  );
}
