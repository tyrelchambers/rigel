import { useEffect, useMemo, useState } from "react";
import { useCluster, filterByNamespace } from "@/store/cluster";
import { subscribe, unsubscribe } from "@/lib/ws";
import { handoffToChat } from "@/lib/chatHandoff";
import { buildHelmRollbackArgs, buildHelmUninstallArgs, type HelmRelease } from "@rigel/k8s/src/helm";
import { buildHandoffPrompt } from "@/panels/components/chatHandoffPrompts";
import { HealthGroupedList } from "@/panels/components/health/HealthGroupedList";
import type { HealthEntry, HealthSummary } from "@/panels/components/health/tones";
import { applySort } from "@/panels/components/PanelSort";
import { RELEASE_SORTS, matchesRelease, releasesFromSecrets } from "./releases";
import { useHelmRollback, useHelmUninstall } from "./helmApi";
import { HelmConfirmModal } from "./HelmConfirmModal";
import { RELEASE_GROUPS, latestRevision, rollbackTarget, summarizeRelease, type ReleaseGroup } from "./helmHealth";
import type { ReleaseActions } from "./releaseMenu";
import { ReleaseDrawer } from "./ReleaseDrawer";
import { ReleaseRow } from "./ReleaseRow";

type Pending = { op: "rollback"; release: HelmRelease; revision: number } | { op: "uninstall"; release: HelmRelease } | null;
type Entry = HealthEntry<HelmRelease, HealthSummary<ReleaseGroup>>;

const keyOf = (r: HelmRelease) => `${r.namespace}/${r.name}`;

export function ReleasesView({
  search,
  sortValue,
  sortDir,
  onUpgrade,
}: {
  search: string;
  sortValue: string;
  sortDir: "asc" | "desc";
  onUpgrade: (r: HelmRelease) => void;
}) {
  const secrets = useCluster((s) => s.resources["secrets"]);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);
  const [groupFilter, setGroupFilter] = useState<ReleaseGroup | "all">("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [pending, setPending] = useState<Pending>(null);
  const [error, setError] = useState<string | null>(null);
  const rollback = useHelmRollback();
  const uninstall = useHelmUninstall();

  useEffect(() => {
    subscribe("secrets", "*");
    return () => unsubscribe("secrets", "*");
  }, []);

  const releases = useMemo(() => releasesFromSecrets(filterByNamespace(secrets, namespaceFilter)), [secrets, namespaceFilter]);
  const summaries = useMemo(() => {
    const now = new Date();
    return new Map(releases.map((r) => [r, summarizeRelease(r, now)]));
  }, [releases]);

  const entries: Entry[] = applySort(
    releases.filter((r) => matchesRelease(r, search)),
    RELEASE_SORTS.find((o) => o.value === sortValue),
    sortDir,
  ).map((item) => ({ item, key: keyOf(item), summary: summaries.get(item)! }));
  const shown = groupFilter === "all" ? entries : entries.filter((e) => e.summary.group === groupFilter);
  const selected = releases.find((r) => keyOf(r) === selectedKey);

  const command = !pending
    ? []
    : pending.op === "rollback"
      ? buildHelmRollbackArgs(pending.release.name, pending.revision, pending.release.namespace, null)
      : buildHelmUninstallArgs(pending.release.name, pending.release.namespace, null);

  function runPending() {
    if (!pending) return;
    setError(null);
    const onErr = (e: Error) => setError(e.message);
    const onOk = (r: { code: number; stderr: string }) => (r.code === 0 ? setPending(null) : setError(r.stderr || `exit ${r.code}`));
    if (pending.op === "rollback") {
      rollback.mutate({ release: pending.release.name, revision: pending.revision, namespace: pending.release.namespace }, { onSuccess: onOk, onError: onErr });
    } else {
      uninstall.mutate({ release: pending.release.name, namespace: pending.release.namespace }, { onSuccess: onOk, onError: onErr });
    }
  }

  function actionsFor(r: HelmRelease): ReleaseActions {
    // After a failed change, roll back to the newest good revision (often the one
    // still running, which clears Helm's failed state); otherwise to the one before.
    const failed = summaries.get(r)?.group === "attention";
    const target = rollbackTarget(r, failed ? latestRevision(r).revision : r.currentRevision);
    return {
      ask: () => handoffToChat(buildHandoffPrompt("helm release", r.name, r.namespace, summaries.get(r)?.group === "attention" ? "Errors" : "Explain")),
      upgrade: () => onUpgrade(r),
      rollback: target ? () => (setPending({ op: "rollback", release: r, revision: target.revision }), setError(null)) : undefined,
      rollbackTo: target?.revision,
      uninstall: () => (setPending({ op: "uninstall", release: r }), setError(null)),
    };
  }

  return (
    <>
      <HealthGroupedList
        entries={entries}
        groups={RELEASE_GROUPS}
        filter={groupFilter}
        onFilterChange={setGroupFilter}
        collapsed={collapsed}
        onCollapsedChange={setCollapsed}
        renderRow={(entry) => (
          <ReleaseRow
            release={entry.item}
            rowKey={entry.key}
            summary={entry.summary}
            selected={entry.key === selectedKey}
            actions={actionsFor(entry.item)}
            onSelect={() => setSelectedKey(entry.key === selectedKey ? null : entry.key)}
          />
        )}
        drawer={
          selected && (
            <ReleaseDrawer
              key={selectedKey}
              release={selected}
              summary={summaries.get(selected)!}
              actions={actionsFor(selected)}
              onRollbackTo={(revision) => (setPending({ op: "rollback", release: selected, revision }), setError(null))}
              onClose={() => setSelectedKey(null)}
            />
          )
        }
      >
        {releases.length === 0 && <p className="px-4 py-4 text-sm text-muted-foreground">No Helm releases found.</p>}
        {releases.length > 0 && shown.length === 0 && <p className="px-5 py-4 text-sm text-muted-foreground">No releases match your filters</p>}
      </HealthGroupedList>

      <HelmConfirmModal
        open={pending != null}
        onOpenChange={(o) => {
          if (!o) {
            setPending(null);
            setError(null);
          }
        }}
        title={pending?.op === "uninstall" ? `Uninstall ${pending.release.name}?` : `Roll back ${pending?.release.name} to revision ${pending?.op === "rollback" ? pending.revision : ""}?`}
        destructive={pending?.op === "uninstall"}
        command={command}
        running={rollback.isPending || uninstall.isPending}
        error={error}
        onConfirm={runPending}
      />
    </>
  );
}
