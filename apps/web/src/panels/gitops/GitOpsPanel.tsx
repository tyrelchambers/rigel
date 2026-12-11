// GitOps — deploy manifests from a GitHub repo. A source is ONE repo that owns a
// shared token/branch and a list of independently-syncable folders. Each folder
// has its own "Sync now": the server clones the repo, shows a kubectl diff
// preview, and applies on confirm. The GitHub PAT is managed in the Accounts
// panel. Manual-trigger only (no polling/webhooks).
import { useEffect, useMemo, useState } from "react";
import { useNavigate } from "react-router";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faPlus } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import type { ActionBlock } from "@/lib/api";
import { handoffToChat } from "@/lib/chatHandoff";
import { goToResource } from "@/lib/resourceNav";
import { subscribe, unsubscribe } from "@/lib/ws";
import { useCluster, filterByNamespace } from "@/store/cluster";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry, HealthSummary } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSort, applySort, type SortOption } from "@/panels/components/PanelSort";
import { summarizeDeployment } from "@/panels/deployments/deploymentHealth";
import type { Deployment } from "@/panels/deployments/types";
import type { Pod } from "@/panels/pods/types";
import { useDeleteDeployment, useDeleteSource, useGitSources, type GitSource } from "./gitApi";
import { buildLinkAction, buildUnlinkAction, linkedSourceName } from "./linkSource";
import { groupLinkedByDeployment, type DeploymentRef } from "./gitopsLogic";
import { SYNC_GROUPS, itemKey, itemName, summarizeGitOps, type GitOpsItem, type SyncGroup } from "./gitopsHealth";
import type { GitOpsActions } from "./gitopsMenu";
import { GitOpsDrawer } from "./GitOpsDrawer";
import { GitOpsRow } from "./GitOpsRow";
import { AddSourceDialog } from "./AddSourceDialog";
import { AddDeploymentDialog } from "./AddDeploymentDialog";
import { SyncDialog } from "./SyncDialog";
import { LinkWorkloadDialog } from "./GitOpsLinkWorkloadDialog";
import { GitOpsFileEditDialog } from "./GitOpsFileEditDialog";

type Entry = HealthEntry<GitOpsItem, HealthSummary<SyncGroup>>;

export function matchesGitOps(i: GitOpsItem, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  const fields = i.kind === "unlinked" ? [i.workload.metadata.name, i.workload.metadata.namespace ?? ""] : [i.source.name, i.source.repoURL, ...(i.kind === "folder" ? [i.dep.name, i.dep.path] : [])];
  return fields.some((f) => f.toLowerCase().includes(q));
}

export default function GitOpsPanel() {
  const navigate = useNavigate();
  const { data: sources, isLoading } = useGitSources();
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const resources = useCluster((s) => s.resources);

  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<SyncGroup | "all">("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set(["unlinked"]));
  const [addOpen, setAddOpen] = useState(false);
  const [addingTo, setAddingTo] = useState<GitSource | null>(null);
  const [syncing, setSyncing] = useState<DeploymentRef | null>(null);
  const [linking, setLinking] = useState<DeploymentRef | null>(null);
  const [editing, setEditing] = useState<DeploymentRef | null>(null);
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const delSource = useDeleteSource();
  const delFolder = useDeleteDeployment();

  useEffect(() => {
    subscribe("deployments", "*");
    subscribe("pods", "*");
    return () => {
      unsubscribe("deployments", "*");
      unsubscribe("pods", "*");
    };
  }, []);

  const workloads = useMemo(() => filterByNamespace(resources["deployments"], namespaceFilter) as Deployment[], [resources, namespaceFilter]);
  const pods = useMemo(() => Object.values((resources["pods"] ?? {}) as Record<string, Pod>), [resources]);
  /** folder name → linked workloads (provenance annotation = folder name). */
  const linkedByFolder = useMemo(() => groupLinkedByDeployment(workloads), [workloads]);

  const folders = useMemo(() => (sources ?? []).flatMap((source) => source.deployments.map((dep) => ({ source, dep }))), [sources]);
  const items = useMemo<GitOpsItem[]>(
    () => [
      ...folders.map((f) => ({ kind: "folder" as const, ...f })),
      ...(sources ?? []).filter((s) => s.deployments.length === 0).map((source) => ({ kind: "repo" as const, source })),
      ...workloads.filter((w) => !linkedSourceName(w)).map((workload) => ({ kind: "unlinked" as const, workload })),
    ],
    [folders, sources, workloads],
  );
  const summaries = useMemo(() => new Map(items.map((i) => [i, summarizeGitOps(i)])), [items]);

  const synced = (i: GitOpsItem) => (i.kind === "folder" ? (i.dep.lastSyncedAt ?? "") : "");
  const sortOptions: SortOption<GitOpsItem>[] = [
    { value: "name", label: "Name", compare: (a, b) => itemName(a).localeCompare(itemName(b)) },
    { value: "synced", label: "Recently synced", compare: (a, b) => synced(b).localeCompare(synced(a)) },
  ];

  const entries: Entry[] = applySort(items.filter((i) => matchesGitOps(i, search)), sortOptions.find((o) => o.value === sortValue), sortDir).map((item) => ({
    item,
    key: itemKey(item),
    summary: summaries.get(item)!,
  }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = items.find((i) => itemKey(i) === selectedKey);

  function actionsFor(i: GitOpsItem): GitOpsActions {
    if (i.kind === "unlinked") {
      const w = i.workload;
      return {
        ask: () => handoffToChat(buildHandoffPrompt("deployment", w.metadata.name, w.metadata.namespace, "Explain")),
        openDeployment: () => goToResource(navigate, { kind: "deployments", name: w.metadata.name, namespace: w.metadata.namespace, uid: w.metadata.uid }),
      };
    }
    const source = i.source;
    const base: GitOpsActions = {
      ask: () => handoffToChat(buildHandoffPrompt("gitops repo", itemName(i), undefined, summaries.get(i)?.group === "failed" ? "Errors" : "Explain")),
      addFolder: () => setAddingTo(source),
      removeRepo: () => delSource.mutate(source.name),
    };
    if (i.kind === "repo") return base;
    const ref = { repo: source, dep: i.dep };
    return {
      ...base,
      sync: () => setSyncing(ref),
      editFiles: () => setEditing(ref),
      linkWorkload: () => setLinking(ref),
      removeFolder: () => delFolder.mutate({ repo: source.name, name: i.dep.name }),
    };
  }

  const managed =
    selected?.kind === "folder"
      ? (linkedByFolder.get(selected.dep.name) ?? []).map((workload) => ({ workload, summary: summarizeDeployment(workload, pods) }))
      : [];

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="GitOps" subtitle="Deploy manifests from a Git repo" count={shown.length} loading={isLoading}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search repo or app" className="w-56" />
        <PanelSort options={sortOptions} value={sortValue} onValueChange={setSortValue} direction={sortDir} onDirectionChange={setSortDir} />
        <Button size="sm" className="gap-1.5" onClick={() => setAddOpen(true)}>
          <FontAwesomeIcon icon={faPlus} className="size-3" /> Add repo
        </Button>
      </PanelHeader>

      <HealthGroupedList
        entries={entries}
        groups={SYNC_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <GitOpsRow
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
            <GitOpsDrawer
              key={selectedKey}
              item={selected}
              summary={summaries.get(selected)!}
              managed={managed}
              folders={folders}
              actions={actionsFor(selected)}
              onUnlink={(w) => setPendingAction(buildUnlinkAction(w))}
              onLinkTo={(f) =>
                selected.kind === "unlinked" &&
                setPendingAction(
                  buildLinkAction({ name: selected.workload.metadata.name, namespace: selected.workload.metadata.namespace ?? "default", kind: "deployment" }, f.dep),
                )
              }
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {isLoading && items.length === 0 && <LoadingState message="Loading repos…" />}
        {!isLoading && (sources?.length ?? 0) === 0 && (
          <p className="px-5 py-4 text-sm text-muted-foreground">No Git repos yet. Add a repo to deploy its manifests.</p>
        )}
        {items.length > 0 && shown.length === 0 && <p className="px-5 py-4 text-sm text-muted-foreground">Nothing matches your filters</p>}
      </HealthGroupedList>

      {addOpen && <AddSourceDialog onClose={() => setAddOpen(false)} />}
      {addingTo && <AddDeploymentDialog repo={addingTo} onClose={() => setAddingTo(null)} />}
      {syncing && <SyncDialog target={syncing} onClose={() => setSyncing(null)} />}
      {editing && <GitOpsFileEditDialog repo={editing.repo} dep={editing.dep} onClose={() => setEditing(null)} />}
      {linking && (
        <LinkWorkloadDialog
          target={linking}
          workloads={workloads}
          onPick={(a) => {
            setPendingAction(a);
            setLinking(null);
          }}
          onClose={() => setLinking(null)}
        />
      )}
      <ConfirmSheet action={pendingAction} open={!!pendingAction} onClose={() => setPendingAction(null)} />
    </div>
  );
}
