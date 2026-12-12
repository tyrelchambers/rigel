import type { HealthSummary } from "@/panels/components/health/tones";
import type { K8sEvent } from "./types";

export type EventGroup = "warnings" | "changes" | "normal";

export const EVENT_GROUPS: { value: EventGroup; label: string }[] = [
  { value: "warnings", label: "Warnings" },
  { value: "changes", label: "Changes" },
  { value: "normal", label: "Normal" },
];

/** Normal events that record something being changed, rather than routine progress. */
const CHANGE_REASONS = new Set([
  "ScalingReplicaSet",
  "SuccessfulCreate",
  "SuccessfulDelete",
  "SuccessfulRescale",
  "Killing",
  "Preempted",
  "SawCompletedJob",
  "Completed",
  "SuccessfulRollback",
  "DeploymentRollback",
  "RegisteredNode",
  "RemovingNode",
  "NodeNotSchedulable",
  "NodeSchedulable",
  "Resized",
  "FileSystemResizeSuccessful",
  "UpgradeSucceeded",
  "InstallSucceeded",
]);

/** The message's first clause, as a title: drops "rpc error: …" tails and pod uid suffixes. */
export function eventTitle(e: K8sEvent): string {
  const msg = (e.message ?? "").trim();
  if (!msg) return e.reason ?? "Event";
  const first = msg.split(/:\s(?=[a-z]|rpc error)/)[0].replace(/\s+in pod\s+\S+$/, "").replace(/_[a-z0-9-]+\([0-9a-f-]+\)$/, "");
  return first.length > 100 ? `${first.slice(0, 97)}…` : first;
}

/** "api-gateway-7c9fd8b6-x2kq, 14 times" */
export function eventSubline(e: K8sEvent): string {
  const name = e.involvedObject?.name ?? "";
  const n = e.count ?? 1;
  return [name, n > 1 ? `${n} times` : null].filter(Boolean).join(", ");
}

export function eventGroup(e: K8sEvent): EventGroup {
  if (e.type === "Warning") return "warnings";
  return CHANGE_REASONS.has(e.reason ?? "") ? "changes" : "normal";
}

export function summarizeEvent(e: K8sEvent): HealthSummary<EventGroup> {
  const group = eventGroup(e);
  return {
    group,
    tone: group === "warnings" ? "failing" : group === "changes" ? "progressing" : "inactive",
    status: group === "warnings" ? "Warning" : null,
    reason: eventSubline(e) || null,
    problem: null,
  };
}

/** Who reported it: "kubelet on node-a". */
export function reporter(e: K8sEvent): string | null {
  const who = e.source?.component || e.reportingComponent;
  const where = e.source?.host || e.reportingInstance;
  if (!who) return null;
  return where && where !== who ? `${who} on ${where}` : who;
}
