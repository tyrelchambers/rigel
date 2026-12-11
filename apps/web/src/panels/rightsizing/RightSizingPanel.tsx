import { useMemo, useState } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faDatabase } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { useCluster } from "@/store/cluster";
import { handoffToChat } from "@/lib/chatHandoff";
import { editYaml, viewYaml } from "@/store/yamlViewer";
import { Button } from "@/components/ui/button";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import type { ActionBlock } from "@/lib/api";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry } from "@/panels/components/health/tones";
import { LoadingState } from "@/panels/components/LoadingState";
import { PanelHeader } from "@/panels/components/PanelHeader";
import { PanelSearch } from "@/panels/components/PanelSearch";
import { PanelSelect } from "@/panels/components/PanelSelect";
import { PanelSort, applySort } from "@/panels/components/PanelSort";
import { METRICS_SERVICE_NAME, type InstalledBackend } from "@rigel/k8s";
import { backendValue, choiceSelectValue } from "./backendChoice";
import { DataSourceMenu } from "./DataSourceMenu";
import { CPU_MARGIN_ANNOTATION, MEMORY_MARGIN_ANNOTATION } from "./aggregate";
import { applyNotice } from "./applyNotice";
import {
  MIN_HOURS,
  RIGHT_SIZING_SORT_OPTIONS,
  hasChanges,
  matchesSearch,
  suggestionChanges,
  suggestionQuantities,
} from "./displayHelper";
import { MarginsDialog, type MarginScope } from "./MarginsDialog";
import { MetricsInstallDialog } from "./MetricsInstallDialog";
import { MetricsRemoveDialog } from "./MetricsRemoveDialog";
import { RightSizingDrawer } from "./RightSizingDrawer";
import type { RightSizingActions } from "./rightSizingMenu";
import { RightSizingRow, freeText } from "./RightSizingRow";
import type { Margins, RightSizingResult, Verdict, WorkloadRightSizing } from "./types";
import { useRightSizing, type UsageBackend } from "./useRightSizing";
import { FIT_GROUPS, fitLabel, summarizeFit, type FitSummary } from "./workloadFit";

type GroupBy = "fit" | "namespace";

type Entry = HealthEntry<WorkloadRightSizing, FitSummary>;

function workloadKey(w: WorkloadRightSizing): string {
  return `${w.kind}/${w.namespace}/${w.name}`;
}

function namespaceOf(w: WorkloadRightSizing): string {
  return w.namespace;
}

export default function RightSizingPanel() {
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const resources = useCluster((s) => s.resources);

  const [search, setSearch] = useState("");
  const [sortValue, setSortValue] = useState("reclaimable");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const [fitFilter, setFitFilter] = useState<Verdict | "all">("all");
  const [groupBy, setGroupBy] = useState<GroupBy>("fit");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [pendingNotice, setPendingNotice] = useState<string | null>(null);
  const [marginsTarget, setMarginsTarget] = useState<WorkloadRightSizing | null>(null);
  const [installOpen, setInstallOpen] = useState(false);
  const [removeOpen, setRemoveOpen] = useState(false);

  // Shared right-sizing pipeline (also feeds the Overview "Reclaimable" card).
  const { workloads, usage, detecting, usingBackend, noBackend, backends, choice, setChoice, reload } = useRightSizing();

  // Source picker options: detected backends ∪ the current explicit choice (so a
  // just-installed backend not yet in the detected list still appears).
  const sourceOptions = useMemo<UsageBackend[]>(() => {
    const out = [...backends];
    if (
      choice.kind === "prometheus" &&
      !out.some((b) => b.namespace === choice.namespace && b.service === choice.service && b.port === choice.port)
    ) {
      out.push({ flavor: choice.flavor, namespace: choice.namespace, service: choice.service, port: choice.port });
    }
    return out;
  }, [backends, choice]);

  const selectValue = choiceSelectValue(choice, usage?.backend ?? null);

  // The backend the picker points at, and whether Rigel installed it. Only our
  // own install (Service "rigel-metrics") is removable — we never delete a
  // user's pre-existing Prometheus/VictoriaMetrics.
  const selectedBackend = sourceOptions.find((o) => backendValue(o) === selectValue) ?? usage?.backend ?? null;
  const removable = selectedBackend?.service === METRICS_SERVICE_NAME ? selectedBackend : null;

  function handleRemoved() {
    // Backend is gone — drop any pinned choice and re-detect (→ no backend).
    setChoice({ kind: "auto" });
    reload();
  }

  function pickSource(b: UsageBackend) {
    setChoice({ kind: "prometheus", namespace: b.namespace, service: b.service, port: b.port, flavor: b.flavor });
  }

  function handleInstall(backend: InstalledBackend, yaml: string) {
    // Route the apply through ConfirmSheet. Do NOT persist a backend choice
    // here: that would pin the source even if the user cancels the apply. The
    // ConfirmSheet's onClose runs reload(), so a real apply is picked up by
    // auto-detect; nothing is persisted unless the user explicitly picks a
    // source from the picker.
    setInstallOpen(false);
    setPendingAction({
      kind: "applyManifest",
      manifest: yaml,
      label: `Install ${backend.flavor} metrics backend`,
      name: backend.service,
      namespace: backend.namespace,
    });
  }

  // Scope to the selected namespace. The shared store also holds cross-namespace
  // workloads (e.g. the chat pane keeps a deployments "*" watch alive), so we
  // filter here as a safeguard — matching the Swift panel's `filtered`.
  const inNamespace = useMemo(
    () => workloads.filter((w) => namespaceFilter == null || w.namespace === namespaceFilter),
    [workloads, namespaceFilter],
  );

  const entries = useMemo<Entry[]>(() => {
    const matched = inNamespace.filter((w) => matchesSearch(w, search));
    const option = RIGHT_SIZING_SORT_OPTIONS.find((o) => o.value === sortValue);
    return applySort(matched, option, sortDir).map((item) => ({ item, key: workloadKey(item), summary: summarizeFit(item) }));
  }, [inNamespace, search, sortValue, sortDir]);
  const shown = fitFilter === "all" ? entries : entries.filter((e) => e.summary.group === fitFilter);
  const selected = inNamespace.find((w) => workloadKey(w) === selectedKey);
  const reclaimableText = freeText({
    reclaimableMemBytes: inNamespace.reduce((sum, w) => sum + w.reclaimableMemBytes, 0),
    reclaimableCpuCores: inNamespace.reduce((sum, w) => sum + w.reclaimableCpuCores, 0),
  })?.replace(/^/, "About ");

  // A backend is connected but hasn't scraped ~24h yet → every row reads
  // "Gathering data"; show a banner explaining the wait.
  const isWarmingUp =
    usingBackend &&
    inNamespace.length > 0 &&
    inNamespace.every((w) =>
      w.containers.every((c) => c.hoursCovered < MIN_HOURS),
    );
  const maxHours = inNamespace.reduce(
    (m, w) => Math.max(m, ...w.containers.map((c) => c.hoursCovered), 0),
    0,
  );
  // --- Container actions ----------------------------------------------------

  function apply(w: WorkloadRightSizing, c: RightSizingResult) {
    const changes = suggestionChanges(c);
    const summary = Object.entries(changes)
      .flatMap(([group, values]) => Object.entries(values).map(([k, v]) => `${k} ${group} ${v}`))
      .join(", ");
    setPendingNotice(applyNotice(w, c, resources["horizontalpodautoscalers"]));
    if (w.linkedSource) {
      setPendingAction({
        kind: "proposeRepoFix",
        source: w.linkedSource,
        name: w.name,
        namespace: w.namespace,
        resourceKind: w.kind,
        edit: { op: "setResources", container: c.container, ...changes },
        title: `Right-size ${w.name} (${c.container})`,
        body: `${c.rationale}\n\nChanges ${summary} for container ${c.container}, from Rigel's right-sizing.`,
        label: `Open a pull request to right-size ${w.name}`,
      });
      return;
    }
    const { requests, limits } = suggestionQuantities(c);
    setPendingAction({
      kind: "setResources",
      name: w.name,
      namespace: w.namespace,
      container: c.container,
      resourceKind: w.kind,
      ...(requests ? { requests } : {}),
      ...(limits ? { limits } : {}),
      label: `Right-size ${w.name}/${c.container}`,
    });
  }

  function saveMargins(w: WorkloadRightSizing, margins: Margins, scope: MarginScope) {
    const annotations = { [CPU_MARGIN_ANNOTATION]: String(margins.cpu), [MEMORY_MARGIN_ANNOTATION]: String(margins.memory) };
    setMarginsTarget(null);
    setPendingNotice(null);
    setPendingAction(
      scope === "namespace"
        ? { kind: "annotate", resourceKind: "namespace", name: w.namespace, namespace: w.namespace, annotations, label: `Set safety margins for ${w.namespace}` }
        : { kind: "annotate", resourceKind: w.kind, name: w.name, namespace: w.namespace, annotations, label: `Set safety margins for ${w.name}` },
    );
  }

  function actionsFor(w: WorkloadRightSizing): RightSizingActions {
    const sole = w.containers.length === 1 ? w.containers[0] : null;
    const canApply = sole !== null && hasChanges(sole);
    const findings = w.containers.map((c) => `container ${c.container}: ${fitLabel(c.verdict).toLowerCase()}. ${c.rationale}`);
    return {
      ask: () =>
        handoffToChat(`Review right-sizing for ${w.kind} ${w.name} in namespace ${w.namespace}. Findings: ${findings.join(" ")}`),
      apply: (c) => apply(w, c),
      applySole: canApply ? () => apply(w, sole) : null,
      applyLabel: w.linkedSource ? "Open pull request" : "Apply suggestion",
      editMargins: () => setMarginsTarget(w),
      editYaml: () => editYaml(w.kind, w.name, w.namespace),
      viewYaml: () => viewYaml(w.kind, w.name, w.namespace),
    };
  }

  return (
    <div className="flex h-full flex-col">
      <PanelHeader title="Right-sizing" subtitle="Resource recommendations" count={shown.length} loading={detecting}>
        <PanelSearch value={search} onValueChange={setSearch} placeholder="Search name or namespace" className="w-56" />
        <DataSourceMenu
          options={sourceOptions}
          selected={selectedBackend}
          onPick={pickSource}
          onSetUp={() => setInstallOpen(true)}
          onRemove={removable ? () => setRemoveOpen(true) : null}
        />
        <PanelSelect value={groupBy} onValueChange={(v) => setGroupBy(v as GroupBy)} ariaLabel="Group by" className="max-w-44">
          <option value="fit">Group: Fit</option>
          <option value="namespace">Group: Namespace</option>
        </PanelSelect>
        <PanelSort
          options={RIGHT_SIZING_SORT_OPTIONS}
          value={sortValue}
          onValueChange={setSortValue}
          direction={sortDir}
          onDirectionChange={setSortDir}
        />
      </PanelHeader>

      {detecting && <LoadingState message="Loading usage history…" />}

      {noBackend && (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
          <FontAwesomeIcon icon={faDatabase} className="size-8 text-[var(--accent-primary)]" />
          <div>
            <p className="text-sm font-semibold">No usage data yet</p>
            <p className="mx-auto mt-1 max-w-md text-xs leading-normal text-muted-foreground">
              Right-sizing needs a record of what your apps use. Set up a small metrics store and Rigel can start making
              suggestions after a day.
            </p>
          </div>
          <Button onClick={() => setInstallOpen(true)}>
            <FontAwesomeIcon icon={faDatabase} />
            Set up a data source
          </Button>
        </div>
      )}

      {usingBackend && (
        <HealthGroupedList
          entries={entries}
          groups={FIT_GROUPS}
          filter={fitFilter}
          onFilterChange={setFitFilter}
          sectionOf={groupBy === "namespace" ? namespaceOf : undefined}
          collapsed={collapsed}
          onCollapsedChange={setCollapsed}
          trailing={reclaimableText}
          leading={
            isWarmingUp && (
              <div className="rounded-xl border border-[color-mix(in_oklab,var(--accent-primary)_25%,transparent)] bg-[var(--accent-dim)] px-4 py-3">
                <p className="text-sm font-semibold">Suggestions need {MIN_HOURS} hours of usage</p>
                <p className="mt-0.5 text-xs text-muted-foreground">
                  {maxHours} collected so far{usage?.backend && ` from ${usage.backend.flavor}`}. They appear here on their own.
                </p>
              </div>
            )
          }
          renderRow={(entry) => (
            <RightSizingRow
              workload={entry.item}
              rowKey={entry.key}
              summary={entry.summary}
              selected={entry.key === selectedKey}
              actions={actionsFor(entry.item)}
              onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
            />
          )}
          drawer={
            selected && (
              <RightSizingDrawer
                key={selectedKey}
                workload={selected}
                summary={summarizeFit(selected)}
                actions={actionsFor(selected)}
                onClose={() => setSelectedKey(null)}
              />
            )
          }
        >
          {shown.length === 0 && (
            <p className="px-5 py-4 text-sm text-muted-foreground">
              {inNamespace.length === 0 ? "No workloads to look at here" : "No workloads match your filters"}
            </p>
          )}
        </HealthGroupedList>
      )}

      <ConfirmSheet
        action={pendingAction}
        notice={pendingNotice}
        open={!!pendingAction}
        onClose={() => {
          if (pendingAction?.kind === "applyManifest") reload();
          setPendingAction(null);
          setPendingNotice(null);
        }}
      />
      {marginsTarget && (
        <MarginsDialog
          open
          workload={marginsTarget.name}
          namespace={marginsTarget.namespace}
          margins={marginsTarget.margins}
          onClose={() => setMarginsTarget(null)}
          onSave={(margins, scope) => saveMargins(marginsTarget, margins, scope)}
        />
      )}
      <MetricsInstallDialog open={installOpen} onOpenChange={setInstallOpen} onInstall={handleInstall} />
      {removable && (
        <MetricsRemoveDialog
          open={removeOpen}
          onOpenChange={setRemoveOpen}
          backend={removable}
          onRemoved={handleRemoved}
        />
      )}
    </div>
  );
}
