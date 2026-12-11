// Glue layer: turn live workload specs (Zustand store) + backend usage history
// into per-container WindowStats and WorkloadRightSizing rows. Pure functions —
// no I/O. Usage comes from a Prometheus/VictoriaMetrics backend via the server
// (see windowStatsFromUsage); there is no in-browser sampler.

import { SOURCE_REPO_ANNOTATION } from "@/panels/gitops/linkSource";
import {
  DEFAULT_MARGINS,
  analyzeContainer,
  parseQuantity,
  summarizeWorkload,
} from "./displayHelper";
import type {
  ContainerResources,
  WindowStats,
  WorkloadKind,
  WorkloadRightSizing,
} from "./types";
import {
  podBelongsTo,
  windowStatsFromUsage,
  type UsageRow,
} from "@rigel/k8s/src/usage";

// Moved to @rigel/k8s (shared with the server's Prometheus route and the audit
// CLI's performance audit); re-exported here so existing right-sizing imports
// keep working unchanged.
export { podBelongsTo, windowStatsFromUsage, type UsageRow };

/** Minimal shape of a workload object from the store (deploy/sts/ds). */
export interface WorkloadObject {
  metadata: { name: string; namespace?: string; uid?: string; generation?: number; annotations?: Record<string, string> };
  spec?: {
    replicas?: number;
    template?: {
      spec?: {
        containers?: Array<{
          name: string;
          resources?: {
            requests?: Record<string, string>;
            limits?: Record<string, string>;
          };
        }>;
      };
    };
  };
  status?: { desiredNumberScheduled?: number };
}

/** The pod fields the OOM check reads. */
export interface PodObject {
  metadata: { name: string; namespace?: string };
  status?: {
    containerStatuses?: Array<{
      name: string;
      state?: { terminated?: { reason?: string } };
      lastState?: { terminated?: { reason?: string } };
    }>;
  };
}

interface NamespaceObject {
  metadata: { name: string; annotations?: Record<string, string> };
}

export const CPU_MARGIN_ANNOTATION = "rigel.dev/cpu-margin";
export const MEMORY_MARGIN_ANNOTATION = "rigel.dev/memory-margin";
const MAX_MARGIN = 10;

function marginOf(annotations: Record<string, string> | undefined, key: string): number | undefined {
  const value = Number(annotations?.[key]);
  return Number.isFinite(value) && value >= 1 && value <= MAX_MARGIN ? value : undefined;
}

/** Safety margins from the workload's annotations, then its namespace's, then the defaults. */
export function marginsFor(
  workload: Record<string, string> | undefined,
  namespace: Record<string, string> | undefined,
): Pick<WorkloadRightSizing, "margins" | "marginsSource"> {
  for (const [annotations, source] of [[workload, "workload"], [namespace, "namespace"]] as const) {
    const cpu = marginOf(annotations, CPU_MARGIN_ANNOTATION);
    const memory = marginOf(annotations, MEMORY_MARGIN_ANNOTATION);
    if (cpu !== undefined || memory !== undefined) {
      return { margins: { cpu: cpu ?? DEFAULT_MARGINS.cpu, memory: memory ?? DEFAULT_MARGINS.memory }, marginsSource: source };
    }
  }
  return { margins: DEFAULT_MARGINS, marginsSource: "default" };
}

function wasOomKilled(pods: PodObject[], container: string): boolean {
  return pods.some((p) =>
    (p.status?.containerStatuses ?? []).some(
      (c) =>
        c.name === container &&
        (c.state?.terminated?.reason === "OOMKilled" || c.lastState?.terminated?.reason === "OOMKilled"),
    ),
  );
}

/** Parse a container's spec resources into cores/bytes. */
export function containerResources(c: {
  name: string;
  resources?: { requests?: Record<string, string>; limits?: Record<string, string> };
}): ContainerResources {
  const req = c.resources?.requests ?? {};
  const lim = c.resources?.limits ?? {};
  const num = (m: Record<string, string>, k: string, t: "cpu" | "memory") =>
    m[k] != null ? parseQuantity(m[k], t) : undefined;
  return {
    container: c.name,
    cpuRequest: num(req, "cpu", "cpu"),
    cpuLimit: num(lim, "cpu", "cpu"),
    memRequest: num(req, "memory", "memory"),
    memLimit: num(lim, "memory", "memory"),
  };
}

// podBelongsTo, UsageRow, and windowStatsFromUsage moved to @rigel/k8s/src/usage
// (see the re-export above) so the CLI and server share the same implementation.

const KIND_MAP: Record<string, WorkloadKind> = {
  deployments: "deployment",
  statefulsets: "statefulset",
  daemonsets: "daemonset",
};

/** Resolves historical usage stats for a (namespace, kind, workload, container). */
export type WindowStatsProvider = (
  namespace: string,
  kind: WorkloadKind,
  workload: string,
  container: string,
) => WindowStats;

/**
 * Build WorkloadRightSizing rows from store workloads, reading usage stats from
 * `statsFor` (windowStatsFromUsage, backed by the Prometheus/VictoriaMetrics
 * backend). `store` holds the watched slices keyed by kind; pods feed the OOM
 * check and namespaces their safety margins.
 */
export function buildRightSizing(
  store: Record<string, Record<string, unknown>>,
  statsFor: WindowStatsProvider,
): WorkloadRightSizing[] {
  const pods = Object.values(store.pods ?? {}) as PodObject[];
  const namespaces = new Map(
    (Object.values(store.namespaces ?? {}) as NamespaceObject[]).map((n) => [n.metadata.name, n.metadata.annotations]),
  );
  const out: WorkloadRightSizing[] = [];
  for (const [watchKind, kind] of Object.entries(KIND_MAP)) {
    for (const obj of Object.values(store[watchKind] ?? {}) as WorkloadObject[]) {
      const ns = obj.metadata.namespace ?? "default";
      const name = obj.metadata.name;
      const containers = obj.spec?.template?.spec?.containers ?? [];
      if (containers.length === 0) continue;
      const own = pods.filter((p) => (p.metadata.namespace ?? "default") === ns && podBelongsTo(p.metadata.name, name, kind));
      const { margins, marginsSource } = marginsFor(obj.metadata.annotations, namespaces.get(ns));
      const results = containers.map((c) =>
        analyzeContainer(containerResources(c), statsFor(ns, kind, name, c.name), {
          margins,
          oomKilled: wasOomKilled(own, c.name),
        }),
      );
      out.push(
        summarizeWorkload(
          {
            kind,
            name,
            namespace: ns,
            uid: obj.metadata.uid,
            generation: obj.metadata.generation,
            replicas: kind === "daemonset" ? (obj.status?.desiredNumberScheduled ?? 1) : (obj.spec?.replicas ?? 1),
            margins,
            marginsSource,
            linkedSource: obj.metadata.annotations?.[SOURCE_REPO_ANNOTATION] ?? null,
          },
          results,
        ),
      );
    }
  }
  return out;
}
