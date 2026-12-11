import { differenceInSeconds } from "date-fns";
import { runtimeRules } from "@rigel/k8s/src/issues/rules/runtime";
import type { Issue, RawObject } from "@rigel/k8s/src/issues/types";
import type { Deployment } from "./types";
import type { Pod } from "../pods/types";
import { podHasError, restartCount } from "../pods/podDisplay";
import { childPods, desiredReplicas } from "./deploymentDisplay";

export type HealthGroup = "attention" | "rolling" | "paused" | "healthy";

export const HEALTH_GROUPS: { value: HealthGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "rolling", label: "Rolling out" },
  { value: "paused", label: "Paused or scaled to 0" },
  { value: "healthy", label: "Healthy" },
];

export type PodTone = "failing" | "ready" | "starting";

export interface DeploymentProblem {
  title: string;
  headline: string;
  detail: string;
}

export interface DeploymentSummary {
  group: HealthGroup;
  status: string | null;
  reason: string | null;
  problem: DeploymentProblem | null;
  desired: number;
  ready: number;
  failing: number;
  deployedAt: string | undefined;
  pods: { pod: Pod; tone: PodTone; restarts: number }[];
}

const STARTUP_GRACE_SECONDS = 120;

const UNKNOWN_PROBLEM = { one: "can't start", many: "can't start" };

const POD_PHRASES: Partial<Record<Issue["rule"], { one: string; many: string }>> = {
  crashLoopBackOff: { one: "keeps crashing", many: "keep crashing" },
  imagePullBackOff: { one: "can't pull its image", many: "can't pull their image" },
  oomKilled: { one: "is running out of memory", many: "are running out of memory" },
  podUnschedulable: { one: "can't be scheduled", many: "can't be scheduled" },
  initContainerStuck: { one: "is stuck starting up", many: "are stuck starting up" },
  podEvicted: { one: "was evicted", many: "were evicted" },
  podFailed: { one: "failed", many: "failed" },
  restartStorm: { one: "keeps restarting", many: "keep restarting" },
};

const TONE_ORDER: Record<PodTone, number> = { failing: 0, starting: 1, ready: 2 };

function podReady(pod: Pod): boolean {
  const statuses = pod.status?.containerStatuses ?? [];
  return pod.status?.phase === "Running" && statuses.length > 0 && statuses.every((c) => c.ready);
}

function condition(d: Deployment, type: string) {
  return d.status?.conditions?.find((c) => c.type === type);
}

function waitingMessage(pod: Pod): string | undefined {
  return pod.status?.containerStatuses?.map((c) => c.state?.waiting?.message).find(Boolean);
}

function lastExit(pods: Pod[]): { reason: string; exitCode: number } | null {
  for (const pod of pods) {
    for (const c of pod.status?.containerStatuses ?? []) {
      const term = c.state?.terminated ?? c.lastState?.terminated;
      if (term?.exitCode) return { reason: term.reason ?? "Error", exitCode: term.exitCode };
    }
  }
  return null;
}

function sentence(text: string): string {
  return /[.!?]$/.test(text) ? text : `${text}.`;
}

export function summarizeDeployment(d: Deployment, allPods: Pod[], now: Date = new Date()): DeploymentSummary {
  const desired = desiredReplicas(d);
  const ready = d.status?.readyReplicas ?? 0;
  const updated = d.status?.updatedReplicas ?? 0;
  const settled = ready >= desired && updated >= desired;
  const live = childPods(d, allPods).filter((p) => !p.metadata.deletionTimestamp);
  const unready = live.filter((p) => !podReady(p) && p.status?.phase !== "Succeeded");
  const issues = runtimeRules({ pods: unready as RawObject[], deployments: [d as RawObject] }, now);
  const issueByPod = new Map(issues.filter((i) => i.subject.kind === "Pod").map((i) => [i.subject.name, i]));
  const failing = desired === 0 || settled ? [] : unready.filter((p) => issueByPod.has(p.metadata.name) || podHasError(p));
  const failingNames = new Set(failing.map((p) => p.metadata.name));

  const progressing = condition(d, "Progressing");
  const blocked =
    condition(d, "ReplicaFailure")?.status === "True"
      ? condition(d, "ReplicaFailure")
      : progressing?.reason === "ProgressDeadlineExceeded"
        ? progressing
        : undefined;
  const overdue =
    issues.some((i) => i.rule === "degradedDeployment") &&
    unready.some((p) => differenceInSeconds(now, p.metadata.creationTimestamp ?? now) > STARTUP_GRACE_SECONDS);
  const stalled = !settled && (blocked !== undefined || overdue);
  const paused = d.spec?.paused === true;

  const pods = live
    .map((pod) => {
      const tone: PodTone = failingNames.has(pod.metadata.name) ? "failing" : podReady(pod) ? "ready" : "starting";
      return { pod, tone, restarts: restartCount(pod) };
    })
    .sort((a, b) => TONE_ORDER[a.tone] - TONE_ORDER[b.tone] || a.pod.metadata.name.localeCompare(b.pod.metadata.name));

  const base = { desired, ready, failing: failing.length, deployedAt: progressing?.lastUpdateTime, pods, problem: null };

  if (desired === 0) return { ...base, group: "paused", status: "Scaled to 0", reason: "Scaled to 0" };

  if (failing.length > 0) {
    const issue = failing.map((p) => issueByPod.get(p.metadata.name)).find((i) => i !== undefined);
    const phrase = (issue && POD_PHRASES[issue.rule]) ?? UNKNOWN_PROBLEM;
    const headline = `${failing.length} of ${Math.max(desired, failing.length)} pods ${failing.length === 1 ? phrase.one : phrase.many}`;
    const exit = lastExit(failing);
    const restarts = failing.reduce((sum, p) => sum + restartCount(p), 0);
    const detail = [
      !exit && (issue?.cause ?? waitingMessage(failing[0])),
      exit && `Last exit was ${exit.reason} (code ${exit.exitCode})`,
      restarts > 0 && `${restarts} ${restarts === 1 ? "restart" : "restarts"} so far`,
      issue?.nextStep,
    ];
    return {
      ...base,
      group: "attention",
      status: issue?.title ?? "Can't start",
      reason: [headline, exit && `last exit ${exit.reason}`].filter(Boolean).join(", "),
      problem: {
        title: issue?.title ?? "Can't start",
        headline,
        detail: detail.filter((s): s is string => typeof s === "string" && s !== "").map(sentence).join(" "),
      },
    };
  }

  if (stalled) {
    const missing = Math.max(1, desired - ready);
    const headline = `${missing} of ${desired} pods ${missing === 1 ? "isn't" : "aren't"} ready`;
    return {
      ...base,
      group: "attention",
      status: "Not ready",
      reason: headline,
      problem: {
        title: "Not ready",
        headline,
        detail: sentence(blocked?.message ?? "They have been running for a while without becoming ready"),
      },
    };
  }

  if (paused) return { ...base, group: "paused", status: "Paused", reason: "Rollout paused, new changes won't apply" };

  if (!settled) {
    return {
      ...base,
      group: "rolling",
      status: "Rolling out",
      reason:
        updated < desired ? `${updated} of ${desired} pods on the new version` : `${ready} of ${desired} pods ready`,
    };
  }

  return { ...base, group: "healthy", status: null, reason: null };
}
