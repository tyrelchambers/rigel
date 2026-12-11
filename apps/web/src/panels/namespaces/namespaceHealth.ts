import { differenceInMinutes, formatDistanceToNowStrict } from "date-fns";
import type { HealthSummary } from "@/panels/components/health/tones";
import { summarizeDeployment } from "@/panels/deployments/deploymentHealth";
import type { Deployment } from "@/panels/deployments/types";
import { summarizePod } from "@/panels/pods/podHealth";
import type { Pod } from "@/panels/pods/types";
import { formatBytesValue, formatCoresValue, parseBytes, parseCpuCores } from "@/panels/nodes/nodeDisplay";
import type { Namespace, ResourceQuota } from "./types";

export type NamespaceGroup = "attention" | "stuck" | "healthy" | "system";

export const NAMESPACE_GROUPS: { value: NamespaceGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "stuck", label: "Deleting" },
  { value: "healthy", label: "Healthy" },
  { value: "system", label: "System" },
];

export const SYSTEM_NAMESPACES = new Set(["kube-system", "kube-public", "kube-node-lease"]);

const STUCK_MINUTES = 10;

export interface NamespaceProblem {
  kind: "deployments" | "pods";
  name: string;
  uid?: string;
  reason: string;
}

export interface NamespaceSummary extends HealthSummary<NamespaceGroup> {
  problems: NamespaceProblem[];
}

function list(names: string[]): string {
  if (names.length <= 2) return names.join(" and ");
  return `${names.slice(0, 2).join(", ")} and ${names.length - 2} more`;
}

export function summarizeNamespace(ns: Namespace, deployments: Deployment[], pods: Pod[], now: Date = new Date()): NamespaceSummary {
  const deleting = ns.metadata.deletionTimestamp;
  if (deleting || ns.status?.phase === "Terminating") {
    const stuck = deleting ? differenceInMinutes(now, deleting) >= STUCK_MINUTES : false;
    const since = deleting ? formatDistanceToNowStrict(deleting) : "";
    const waits = ns.metadata.finalizers?.length ? `, waiting on ${ns.metadata.finalizers.join(", ")}` : "";
    return {
      group: "stuck",
      tone: stuck ? "paused" : "progressing",
      status: stuck ? "Stuck deleting" : "Deleting",
      reason: `${stuck ? "Stuck deleting" : "Deleting"}${since ? ` for ${since}` : ""}${waits}`,
      problem: stuck
        ? {
            headline: `Deleting for ${since}`,
            detail: "Something in it is still holding the delete open, usually a finalizer on a resource whose controller is gone. Ask Rigel to find what's left.",
          }
        : null,
      problems: [],
    };
  }

  const name = ns.metadata.name;
  const ownPods = pods.filter((p) => (p.metadata.namespace ?? "default") === name);
  const appProblems: NamespaceProblem[] = deployments
    .filter((d) => (d.metadata.namespace ?? "default") === name)
    .map((d) => ({ d, s: summarizeDeployment(d, ownPods, now) }))
    .filter(({ s }) => s.group === "attention")
    .map(({ d, s }) => ({ kind: "deployments", name: d.metadata.name, uid: d.metadata.uid, reason: s.reason ?? "Needs attention" }));
  const podProblems: NamespaceProblem[] = ownPods
    .map((p) => ({ p, s: summarizePod(p, now) }))
    .filter(({ s }) => s.group === "attention")
    .filter(({ p }) => !appProblems.some((a) => p.metadata.name.startsWith(`${a.name}-`)))
    .map(({ p, s }) => ({ kind: "pods", name: p.metadata.name, uid: p.metadata.uid, reason: s.reason ?? "Needs attention" }));
  const problems = [...appProblems, ...podProblems];

  if (problems.length > 0) {
    const headline = problems.length === 1 ? `${problems[0].name} needs attention` : `${problems.length} things in ${name} need attention`;
    return {
      group: "attention",
      tone: "failing",
      status: "Needs attention",
      reason: problems.length === 1 ? problems[0].reason : `${list(problems.map((p) => p.name))} need attention`,
      problem: {
        headline,
        detail:
          problems.length === 1
            ? `${problems[0].reason}. Open it below for the details, or ask Rigel to look into it.`
            : "Open one below for the details, or ask Rigel to look across all of them.",
      },
      problems,
    };
  }
  if (SYSTEM_NAMESPACES.has(name)) return { group: "system", tone: "inactive", status: null, reason: null, problem: null, problems };
  return { group: "healthy", tone: "ok", status: null, reason: null, problem: null, problems };
}

export interface QuotaLine {
  label: string;
  value: string;
  fraction: number;
}

const QUOTA_KEYS: { keys: string[]; label: string; parse: (v: string) => number; show: (n: number) => string }[] = [
  { keys: ["requests.memory", "memory"], label: "Memory reserved", parse: parseBytes, show: formatBytesValue },
  { keys: ["limits.memory"], label: "Memory limits", parse: parseBytes, show: formatBytesValue },
  { keys: ["requests.cpu", "cpu"], label: "CPU reserved", parse: parseCpuCores, show: formatCoresValue },
  { keys: ["limits.cpu"], label: "CPU limits", parse: parseCpuCores, show: formatCoresValue },
  { keys: ["pods"], label: "Pods", parse: Number, show: String },
];

/** Usage against every ResourceQuota in a namespace, tightest quota per resource. */
export function quotaLines(quotas: ResourceQuota[]): QuotaLine[] {
  const lines: QuotaLine[] = [];
  for (const q of QUOTA_KEYS) {
    let best: QuotaLine | null = null;
    for (const rq of quotas) {
      const key = q.keys.find((k) => rq.status?.hard?.[k] !== undefined);
      if (!key) continue;
      const hard = q.parse(rq.status!.hard![key]);
      const used = q.parse(rq.status?.used?.[key] ?? "0");
      if (!(hard > 0)) continue;
      const line = { label: q.label, value: `${q.show(used)} of ${q.show(hard)}`, fraction: used / hard };
      if (!best || line.fraction > best.fraction) best = line;
    }
    if (best) lines.push(best);
  }
  return lines;
}
