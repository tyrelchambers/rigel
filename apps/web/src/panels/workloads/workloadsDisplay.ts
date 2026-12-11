import type { StatefulSet, DaemonSet, Job, CronJob, Workload, WorkloadKind } from "./types";
import type { RawContainer } from "@/panels/components/ContainerCards";

// --- StatefulSet / DaemonSet ready fraction --------------------------------

/** StatefulSet ready count: `status.readyReplicas ?? 0`. */
export function statefulSetReady(sts: StatefulSet): number {
  return sts.status?.readyReplicas ?? 0;
}

/** StatefulSet desired count: `spec.replicas ?? status.replicas ?? 0`. */
export function statefulSetDesired(sts: StatefulSet): number {
  return sts.spec?.replicas ?? sts.status?.replicas ?? 0;
}

/** DaemonSet ready count: `status.numberReady ?? 0`. */
export function daemonSetReady(ds: DaemonSet): number {
  return ds.status?.numberReady ?? 0;
}

/** DaemonSet desired count: `status.desiredNumberScheduled ?? 0`. */
export function daemonSetDesired(ds: DaemonSet): number {
  return ds.status?.desiredNumberScheduled ?? 0;
}

// --- Job -------------------------------------------------------------------

/**
 * Job phase. Mirrors `Sources/Rigel/Cluster/WorkloadTypes.swift` `Job.phase`:
 * - Suspended if spec.suspend === true
 * - Failed if any condition type=Failed status=True
 * - Complete if any condition type=Complete status=True
 * - Running if status.active > 0
 * - else Pending
 */
export function jobPhase(job: Job): string {
  if (job.spec?.suspend === true) return "Suspended";
  const conditions = job.status?.conditions ?? [];
  if (conditions.some((c) => c.type === "Failed" && c.status === "True")) return "Failed";
  if (conditions.some((c) => c.type === "Complete" && c.status === "True")) return "Complete";
  if ((job.status?.active ?? 0) > 0) return "Running";
  return "Pending";
}

/** "X/Y" completions: `status.succeeded ?? 0` / `spec.completions ?? 1`. */
export function jobCompletionsLabel(job: Job): string {
  const succeeded = job.status?.succeeded ?? 0;
  const desired = job.spec?.completions ?? 1;
  return `${succeeded}/${desired}`;
}

// --- CronJob ---------------------------------------------------------------

/**
 * Generate a unique name for a manually triggered cronjob run. Mirrors
 * `Sources/Rigel/Cluster/WorkloadTypes.swift` `CronJob.manualRunName`.
 * Takes `now` (ms) as a parameter for test determinism.
 */
export function generateTriggerJobName(cronName: string, now: number = Date.now()): string {
  const stamp = Math.floor(now / 1000) % 100000; // last 5 digits of Unix seconds
  const base = cronName.length > 40 ? cronName.substring(0, 40) : cronName;
  return `${base}-manual-${stamp}`;
}

// --- Search & sort ---------------------------------------------------------

/**
 * Case-insensitive substring match. Joins name + namespace + the supplied
 * per-kind extra fields with spaces and searches across the concatenation.
 * Empty/blank query matches everything.
 */
export function matchesSearch(
  name: string,
  namespace: string | undefined,
  fields: Array<string | undefined> = [],
  searchTerm: string,
): boolean {
  if (!searchTerm.trim()) return true;
  const all = [name, namespace, ...fields].filter(Boolean).join(" ");
  return all.toLowerCase().includes(searchTerm.toLowerCase());
}

// --- Detail helpers --------------------------------------------------------

/** "app=web,tier=frontend" from matchLabels sorted by key. "—" when empty. */
export function formatSelector(matchLabels: Record<string, string> | undefined): string {
  const keys = Object.keys(matchLabels ?? {}).sort();
  if (keys.length === 0) return "—";
  return keys.map((k) => `${k}=${matchLabels![k]}`).join(",");
}

/** Update-strategy type for a StatefulSet/DaemonSet, defaulting to RollingUpdate. */
export function workloadUpdateStrategy(workload: StatefulSet | DaemonSet): string {
  return workload.spec?.updateStrategy?.type ?? "RollingUpdate";
}

/** The pod-template containers for a workload (jobTemplate path for cronjobs). */
export function workloadContainers(workload: Workload, kind: WorkloadKind): RawContainer[] {
  if (kind === "cronjobs") {
    return (workload as CronJob).spec?.jobTemplate?.spec?.template?.spec?.containers ?? [];
  }
  return (workload as StatefulSet | DaemonSet | Job).spec?.template?.spec?.containers ?? [];
}

export interface VolumeClaimSummary {
  name: string;
  storage: string;
  storageClass: string;
}

/** Summaries of a StatefulSet's volumeClaimTemplates. */
export function volumeClaimTemplateSummaries(sts: StatefulSet): VolumeClaimSummary[] {
  return (sts.spec?.volumeClaimTemplates ?? []).map((v) => ({
    name: v.metadata?.name ?? "—",
    storage: v.spec?.resources?.requests?.storage ?? "—",
    storageClass: v.spec?.storageClassName ?? "—",
  }));
}

