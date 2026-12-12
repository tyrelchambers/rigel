import type { HealthSummary } from "@/panels/components/health/tones";
import type { Flow } from "./types";

export type FlowGroup = "visitors" | "inside" | "working";

export const FLOW_GROUPS: { value: FlowGroup; label: string }[] = [
  { value: "visitors", label: "Broken for visitors" },
  { value: "inside", label: "Broken inside the cluster" },
  { value: "working", label: "Working" },
];

/** A host for public flows, the service name for internal ones. */
export function flowName(f: Flow): string {
  if (f.hosts.length === 0) return f.isExternal ? `${f.serviceName} (no host)` : f.serviceName;
  return f.hosts.length > 1 ? `${f.hosts[0]} +${f.hosts.length - 1}` : f.hosts[0];
}

/** "3 of 3 ready" / "No pods" */
export function podsText(f: Flow): string {
  if (!f.serviceExists || f.totalPods === 0) return "No pods";
  return `${f.readyPods} of ${f.totalPods} ready`;
}

/** The service in the same namespace whose name is closest to a missing one. */
export function closestService(missing: string, names: string[]): string | undefined {
  let best: string | undefined;
  let bestLen = 2;
  for (const n of names) {
    let i = 0;
    while (i < n.length && i < missing.length && n[i] === missing[i]) i++;
    if (i > bestLen) {
      best = n;
      bestLen = i;
    }
  }
  return best;
}

export function summarizeFlow(f: Flow, siblings: string[] = []): HealthSummary<FlowGroup> {
  if (f.health === "ok") return { group: "working", tone: "ok", status: null, reason: null, problem: null };
  const external = f.isExternal;
  const group: FlowGroup = external ? "visitors" : "inside";
  const tone = external ? "failing" : "paused";

  if (!f.serviceExists) {
    const near = closestService(f.serviceName, siblings);
    return {
      group,
      tone,
      status: "Broken",
      reason: `Points to service ${f.serviceName}, which doesn't exist`,
      problem: {
        headline: "Visitors can't reach anything",
        detail: `The ingress sends traffic to service ${f.serviceName}, which doesn't exist in ${f.namespace}.${near ? ` The closest match is ${near}.` : ""}`,
      },
    };
  }
  if (f.totalPods === 0) {
    return {
      group,
      tone,
      status: "Broken",
      reason: "No pods match the service",
      problem: {
        headline: external ? "Visitors reach the service, but nothing answers" : "Nothing answers this service",
        detail: `Service ${f.serviceName} selects pods by label, and no pod in ${f.namespace} has those labels. A renamed label or a deleted workload usually causes this.`,
      },
    };
  }
  return {
    group,
    tone,
    status: "Broken",
    reason: `0 of ${f.totalPods} ${f.totalPods === 1 ? "pod" : "pods"} ready`,
    problem: {
      headline: external ? "Visitors get errors" : "Requests from other apps fail",
      detail: `Service ${f.serviceName} has ${f.totalPods} ${f.totalPods === 1 ? "pod" : "pods"} behind it, but none is ready to take traffic. Open a pod to see why it isn't ready.`,
    },
  };
}
