import { formatDistanceToNowStrict } from "date-fns";
import type { HealthSummary } from "@/panels/components/health/tones";
import type { Node, NodeCondition } from "./types";
import { isCordoned, isReady, pressureConditions } from "./nodeDisplay";

export type NodeGroup = "attention" | "cordoned" | "ready";

export const NODE_GROUPS: { value: NodeGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "cordoned", label: "Not taking new pods" },
  { value: "ready", label: "Ready" },
];

export type NodeSummary = HealthSummary<NodeGroup>;

const PRESSURE: Record<string, { name: string; effect: string }> = {
  MemoryPressure: { name: "Memory pressure", effect: "Kubernetes may start evicting pods to free memory." },
  DiskPressure: { name: "Disk pressure", effect: "Kubernetes may evict pods and clean up images to free disk." },
  PIDPressure: { name: "Running out of process IDs", effect: "New processes may fail to start." },
  NetworkUnavailable: { name: "Network unavailable", effect: "Pods on this node can't reach the network." },
};

export const CONDITION_TEXT: Record<string, { label: string; ok: string; bad: string }> = {
  Ready: { label: "Ready", ok: "Kubelet is healthy", bad: "Kubelet isn't reporting as healthy" },
  MemoryPressure: { label: "Memory", ok: "Enough memory", bad: "Under memory pressure" },
  DiskPressure: { label: "Disk", ok: "Enough disk space", bad: "Under disk pressure" },
  PIDPressure: { label: "Process IDs", ok: "Enough available", bad: "Running low" },
  NetworkUnavailable: { label: "Network", ok: "Configured", bad: "Not configured" },
};

export function conditionHealthy(c: NodeCondition): boolean {
  return c.type === "Ready" ? c.status === "True" : c.status !== "True";
}

export function cordonedSince(node: Node): string | null {
  const taint = node.spec?.taints?.find((t) => t.key === "node.kubernetes.io/unschedulable");
  return taint?.timeAdded ? formatDistanceToNowStrict(taint.timeAdded, { addSuffix: true }) : null;
}

export function summarizeNode(node: Node): NodeSummary {
  if (!isReady(node)) {
    const ready = node.status?.conditions?.find((c) => c.type === "Ready");
    const since = ready?.lastTransitionTime ? ` for ${formatDistanceToNowStrict(ready.lastTransitionTime)}` : "";
    return {
      group: "attention",
      tone: "failing",
      status: "Not ready",
      reason: `Not ready${since}`,
      problem: {
        headline: `The node hasn't been ready${since}`,
        detail: `${ready?.message ?? "The kubelet stopped reporting."} Pods on it may not be running, and nothing new will be scheduled here.`,
      },
    };
  }
  const pressure = pressureConditions(node).filter((c) => PRESSURE[c.type]);
  if (pressure.length > 0) {
    const [first] = pressure;
    const meta = PRESSURE[first.type];
    return {
      group: "attention",
      tone: "failing",
      status: meta.name,
      reason: pressure.map((c) => PRESSURE[c.type].name).join(", "),
      problem: { headline: meta.name, detail: [first.message, meta.effect].filter(Boolean).join(". ").replace(/\.\./g, ".") },
    };
  }
  if (isCordoned(node)) {
    const since = cordonedSince(node);
    return { group: "cordoned", tone: "paused", status: "Cordoned", reason: since ? `Cordoned ${since}` : "Cordoned", problem: null };
  }
  return { group: "ready", tone: "ok", status: null, reason: null, problem: null };
}
