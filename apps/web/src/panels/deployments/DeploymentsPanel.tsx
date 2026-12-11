import { useEffect, useMemo, useState } from "react";
import { useNavigate } from "react-router";
import { useCluster } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { useFocusRow } from "@/panels/components/useFocusRow";
import { handoffToChat } from "@/lib/chatHandoff";
import { goToLogs } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { KindAccessNotice } from "@/components/KindAccessNotice";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSort, applySort } from "@/panels/components/PanelSort";
import { PanelSelect } from "@/panels/components/PanelSelect";
import { LoadingState } from "@/panels/components/LoadingState";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import type { ActionBlock } from "@/lib/api";
import { editYaml, viewYaml } from "@/store/yamlViewer";
import { useGitSources } from "@/panels/gitops/gitApi";
import { buildLinkAction, buildUnlinkAction, linkedSourceName, type WorkloadRef } from "@/panels/gitops/linkSource";
import { DeploymentEditor } from "./DeploymentEditor";
import type { Deployment } from "./types";
import type { Pod } from "../pods/types";
import { desiredReplicas, matchesSearch, deploymentSortOptions, namespaceOptions } from "./deploymentDisplay";
import { HEALTH_GROUPS, summarizeDeployment, type DeploymentSummary, type HealthGroup } from "./deploymentHealth";
import { DeploymentDrawer } from "./DeploymentDrawer";
import type { DeploymentActions } from "./DeploymentMenuItems";
import { DeploymentRow } from "./DeploymentRow";
import { DeploymentScaleDialog } from "./DeploymentScaleDialog";
import { DeploymentSection } from "./DeploymentSection";
import { MoveToNamespaceDialog } from "./MoveToNamespaceDialog";

type GroupBy = "health" | "namespace";

interface Entry {
  d: Deployment;
  key: string;
  summary: DeploymentSummary;
}

function workloadRef(d: Deployment): WorkloadRef {
  return { name: d.metadata.name, namespace: d.metadata.namespace ?? "default", kind: "deployment" };
}

export default function DeploymentsPanel() {
  const navigate = useNavigate();
  const resources = useCluster((s) => s.resources);
  const isLoading = useCluster((s) => s.isLoading);
  const error = useCluster((s) => s.error);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const access = useCluster((s) => s.accessByKind["deployments"]);
  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("name");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [groupFilter, setGroupFilter] = useState<HealthGroup | "all">("all");
  const [groupBy, setGroupBy] = useState<GroupBy>("health");
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [scaleTarget, setScaleTarget] = useState<Deployment | null>(null);
  const [editTarget, setEditTarget] = useState<Deployment | null>(null);
  const [moveTarget, setMoveTarget] = useState<Deployment | null>(null);
  // Registered GitOps deployments (flattened across repos), for the per-deployment
  // "Link to GitHub" control.
  const { data: gitSources } = useGitSources();
  const linkTargets = useMemo(
    () => (gitSources ?? []).flatMap((r) => r.deployments.map((dep) => ({ repo: r.name, dep }))),
    [gitSources],
  );
  const [scaleValue, setScaleValue] = useState("1");

  useEffect(() => {
    subscribe("deployments", "*");
    subscribe("pods", "*");
    return () => {
      unsubscribe("deployments", "*");
      unsubscribe("pods", "*");
    };
  }, []);

  const allDeployments = useMemo(
    () => Object.values((resources["deployments"] ?? {}) as Record<string, Deployment>),
    [resources],
  );
  const allPods = useMemo(
    () => Object.values((resources["pods"] ?? {}) as Record<string, Pod>),
    [resources],
  );
  const sortOptions = useMemo(() => deploymentSortOptions(allPods), [allPods]);
  // Known namespaces (for the Move-to-namespace suggestions) — from loaded
  // deployments + any namespaces in the store.
  const nsOptions = useMemo(
    () => namespaceOptions(allDeployments, resources["namespaces"] ?? {}),
    [allDeployments, resources],
  );
  const entries = useMemo<Entry[]>(
    () => allDeployments.map((d) => ({ d, key: key(d), summary: summarizeDeployment(d, allPods) })),
    [allDeployments, allPods],
  );
  // Namespace is a client-side view filter: the watch is cluster-wide, so the
  // store holds all namespaces and we scope to the selected one here.
  const inScope = useMemo(
    () =>
      entries.filter(
        ({ d }) => (!namespaceFilter || d.metadata.namespace === namespaceFilter) && matchesSearch(d, search),
      ),
    [entries, search, namespaceFilter],
  );
  const filtered = useMemo(() => {
    const matched = groupFilter === "all" ? inScope : inScope.filter((e) => e.summary.group === groupFilter);
    const byDeployment = new Map(matched.map((e) => [e.d, e]));
    const option = sortOptions.find((o) => o.value === sortValue);
    return applySort([...byDeployment.keys()], option, sortDir).map((d) => byDeployment.get(d)!);
  }, [inScope, groupFilter, sortOptions, sortValue, sortDir]);
  const sections = useMemo(() => {
    const groups =
      groupBy === "health"
        ? HEALTH_GROUPS.map((g) => ({ id: g.value as string, title: g.label }))
        : [...new Set(filtered.map((e) => e.d.metadata.namespace ?? "default"))].sort().map((ns) => ({ id: ns, title: ns }));
    return groups
      .map((g) => ({
        ...g,
        items: filtered.filter((e) => (groupBy === "health" ? e.summary.group : (e.d.metadata.namespace ?? "default")) === g.id),
      }))
      .filter((g) => g.items.length > 0);
  }, [filtered, groupBy]);
  const selected = entries.find((e) => e.key === selectedKey);

  // Cmd-K / related-resources focus: open + scroll to a deployment.
  useFocusRow(
    "deployment",
    allDeployments,
    key,
    (k) => {
      setSelectedKey(k);
      setGroupFilter("all");
      setCollapsed(new Set());
    },
    setSearch,
  );

  // Drop a stale deployment focus request if we leave before it resolves.
  useEffect(() => {
    return () => {
      if (useCluster.getState().focusRequest?.kind === "deployment") {
        useCluster.getState().setFocusRequest(null);
      }
    };
  }, []);

  function key(d: Deployment): string {
    return d.metadata.uid || `${d.metadata.namespace}/${d.metadata.name}`;
  }

  function setSectionOpen(id: string, open: boolean) {
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (open) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  // --- Mutation action builders --------------------------------------------

  function restart(d: Deployment) {
    setPendingAction({
      kind: "restart",
      name: d.metadata.name,
      namespace: d.metadata.namespace ?? "default",
      label: `Rollout deployment ${d.metadata.name}`,
    });
  }

  function rollback(d: Deployment) {
    setPendingAction({
      kind: "rollback",
      name: d.metadata.name,
      namespace: d.metadata.namespace ?? "default",
      label: `Rollback ${d.metadata.name} to previous version`,
    });
  }

  function togglePause(d: Deployment) {
    const paused = d.spec?.paused === true;
    setPendingAction({
      kind: paused ? "resume" : "pause",
      name: d.metadata.name,
      namespace: d.metadata.namespace ?? "default",
      label: paused
        ? `Resume rollout of ${d.metadata.name}`
        : `Pause rollout of ${d.metadata.name}`,
    });
  }

  function openScale(d: Deployment) {
    setScaleValue(String(desiredReplicas(d)));
    setScaleTarget(d);
  }

  function remove(d: Deployment) {
    setPendingAction({
      kind: "deleteWorkload",
      name: d.metadata.name,
      namespace: d.metadata.namespace ?? "default",
      resourceKind: "deployment",
      destructive: true,
      label: `Delete deployment ${d.metadata.name}`,
    });
  }

  function confirmScale() {
    if (!scaleTarget) return;
    const n = Math.max(0, Math.min(50, Math.floor(Number(scaleValue) || 0)));
    setPendingAction({
      kind: "scale",
      name: scaleTarget.metadata.name,
      namespace: scaleTarget.metadata.namespace ?? "default",
      replicas: n,
      label: `Scale ${scaleTarget.metadata.name} to ${n} replicas`,
    });
    setScaleTarget(null);
  }

  function actionsFor({ d, summary }: Entry): DeploymentActions {
    const { name, namespace } = d.metadata;
    return {
      paused: d.spec?.paused === true,
      linkedSource: linkedSourceName(d),
      ask: () =>
        handoffToChat(buildHandoffPrompt("deployment", name, namespace, summary.group === "attention" ? "Errors" : "Explain")),
      logs: () => goToLogs(navigate, { kind: "deployment", namespace, name }),
      restart: () => restart(d),
      scale: () => openScale(d),
      rollback: () => rollback(d),
      togglePause: () => togglePause(d),
      edit: () => setEditTarget(d),
      editYaml: () => editYaml("deployment", name, namespace),
      viewYaml: () => viewYaml("deployment", name, namespace),
      move: () => setMoveTarget(d),
      unlink: () => setPendingAction(buildUnlinkAction(workloadRef(d))),
      remove: () => remove(d),
    };
  }

  const scaleN = Math.max(0, Math.min(50, Math.floor(Number(scaleValue) || 0)));

  return (
    <div className="flex h-full flex-col">
      <PanelHeader
        title="Deployments"
        subtitle="Rollouts & replicas"
        count={filtered.length}
        loading={isLoading}
      >
        <PanelSearch
          value={search}
          onValueChange={setSearch}
          placeholder="Search name, image, namespace"
          className="w-56"
        />
        <PanelSelect value={groupBy} onValueChange={(v) => setGroupBy(v as GroupBy)} ariaLabel="Group by" className="max-w-44">
          <option value="health">Group: Health</option>
          <option value="namespace">Group: Namespace</option>
        </PanelSelect>
        <PanelSort
          options={sortOptions}
          value={sortValue}
          onValueChange={setSortValue}
          direction={sortDir}
          onDirectionChange={setSortDir}
        />
      </PanelHeader>

      <div role="group" aria-label="Filter by health" className="flex shrink-0 flex-wrap gap-1 border-b border-[var(--border-subtle)] px-5 py-2.5">
        {[{ value: "all" as const, label: "All" }, ...HEALTH_GROUPS].map((g) => {
          const active = groupFilter === g.value;
          return (
            <button
              key={g.value}
              type="button"
              aria-pressed={active}
              onClick={() => setGroupFilter(g.value)}
              className={cn(
                "flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring/50",
                active
                  ? "border-[var(--border-strong)] bg-card font-semibold text-foreground"
                  : "border-transparent text-muted-foreground hover:text-foreground",
              )}
            >
              {g.label}
              {g.value !== "all" && (
                <span className="tabular-nums">{inScope.filter((e) => e.summary.group === g.value).length}</span>
              )}
            </button>
          );
        })}
      </div>

      <div className="@container relative flex min-h-0 flex-1">
        <div className="@container min-w-0 flex-1 overflow-auto">
          {error && (
            <pre className="bg-destructive/10 px-4 py-2 text-xs font-mono text-destructive whitespace-pre-wrap break-all">
              {error}
            </pre>
          )}

          {isLoading && allDeployments.length === 0 && <LoadingState message="Loading deployments…" />}

          <div className="flex flex-col gap-3.5 p-5">
            {sections.map((section) => (
              <DeploymentSection
                key={section.id}
                title={section.title}
                count={section.items.length}
                open={!collapsed.has(section.id)}
                onOpenChange={(open) => setSectionOpen(section.id, open)}
              >
                {section.items.map((entry) => (
                  <DeploymentRow
                    key={entry.key}
                    d={entry.d}
                    rowKey={entry.key}
                    summary={entry.summary}
                    selected={entry.key === selectedKey}
                    actions={actionsFor(entry)}
                    onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
                  />
                ))}
              </DeploymentSection>
            ))}
          </div>

          {allDeployments.length === 0 &&
            (access && access.status !== "ok" ? (
              <KindAccessNotice kind="deployments" access={access} />
            ) : (
              !isLoading && <p className="px-4 py-4 text-sm text-muted-foreground">No deployments found</p>
            ))}
          {!isLoading && allDeployments.length > 0 && filtered.length === 0 && (
            <p className="px-5 text-sm text-muted-foreground">No deployments match your filters</p>
          )}
        </div>

        {selected && (
          <DeploymentDrawer
            key={selected.key}
            d={selected.d}
            summary={selected.summary}
            actions={actionsFor(selected)}
            linkTargets={linkTargets}
            onLink={(dep) => setPendingAction(buildLinkAction(workloadRef(selected.d), dep))}
            onClose={() => setSelectedKey(null)}
          />
        )}
      </div>

      {/* Scale prompt */}
      <DeploymentScaleDialog
        target={scaleTarget}
        value={scaleValue}
        onValueChange={setScaleValue}
        onConfirm={confirmScale}
        onClose={() => setScaleTarget(null)}
        scaleN={scaleN}
      />

      <ConfirmSheet
        action={pendingAction}
        open={!!pendingAction}
        onClose={() => setPendingAction(null)}
      />

      <DeploymentEditor
        target={editTarget}
        open={!!editTarget}
        onClose={() => setEditTarget(null)}
      />

      {moveTarget && (
        <MoveToNamespaceDialog
          deployment={moveTarget}
          namespaces={nsOptions}
          onClose={() => setMoveTarget(null)}
        />
      )}
    </div>
  );
}
