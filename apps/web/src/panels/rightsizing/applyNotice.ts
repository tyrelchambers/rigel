import type { RightSizingResult, WorkloadRightSizing } from "./types";

interface Hpa {
  metadata?: { namespace?: string };
  spec?: {
    scaleTargetRef?: { kind?: string; name?: string };
    targetCPUUtilizationPercentage?: number;
    metrics?: Array<{ type?: string; resource?: { name?: string; target?: { type?: string } } }>;
  };
}

const HPA_KIND: Record<WorkloadRightSizing["kind"], string> = {
  deployment: "Deployment",
  statefulset: "StatefulSet",
  daemonset: "DaemonSet",
};

/** Resources an autoscaler scales this workload on as a share of what it reserves. */
export function utilizationMetrics(w: Pick<WorkloadRightSizing, "kind" | "name" | "namespace">, hpas: Hpa[]): Set<"cpu" | "memory"> {
  const out = new Set<"cpu" | "memory">();
  for (const h of hpas) {
    const ref = h.spec?.scaleTargetRef;
    if ((h.metadata?.namespace ?? "default") !== w.namespace || ref?.kind !== HPA_KIND[w.kind] || ref.name !== w.name) continue;
    if (h.spec?.targetCPUUtilizationPercentage !== undefined) out.add("cpu");
    for (const m of h.spec?.metrics ?? []) {
      const name = m.resource?.name;
      if (m.type === "Resource" && m.resource?.target?.type === "Utilization" && (name === "cpu" || name === "memory")) out.add(name);
    }
  }
  return out;
}

/** What to tell the operator before they confirm a right-sizing change. */
export function applyNotice(w: WorkloadRightSizing, c: RightSizingResult, hpaSlice: Record<string, unknown> | undefined): string {
  const restart = w.linkedSource
    ? `Once the pull request is merged and synced, every pod in ${w.name} restarts with the new settings.`
    : `Every pod in ${w.name} restarts with the new settings.`;
  const scaled = [...utilizationMetrics(w, Object.values(hpaSlice ?? {}) as Hpa[])].filter(
    (r) => c.changes[r === "cpu" ? "cpuRequest" : "memRequest"] !== undefined,
  );
  if (scaled.length === 0) return restart;
  const what = scaled.map((r) => (r === "cpu" ? "CPU" : "memory")).join(" and ");
  return `${restart} ${w.name} scales on ${what} use compared with what it reserves, so changing that reservation changes when it adds or removes pods.`;
}
