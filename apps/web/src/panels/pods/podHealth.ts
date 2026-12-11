import { differenceInSeconds } from "date-fns";
import { runtimeRules } from "@rigel/k8s/src/issues/rules/runtime";
import type { Issue, RawObject } from "@rigel/k8s/src/issues/types";
import type { HealthSummary } from "@/panels/components/health/tones";
import type { Pod } from "./types";
import { podHasError, restartCount } from "./podDisplay";

export type PodGroup = "attention" | "changing" | "running" | "finished";

export type PodSummary = HealthSummary<PodGroup>;

export const POD_GROUPS: { value: PodGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "changing", label: "Starting or stopping" },
  { value: "running", label: "Running" },
  { value: "finished", label: "Finished" },
];

export interface PodProblem {
  title: string;
  one: string;
  many: string;
  cause?: string;
  nextStep?: string;
}

export const STARTUP_GRACE_SECONDS = 120;

const PHRASES: Partial<Record<Issue["rule"], { one: string; many: string }>> = {
  crashLoopBackOff: { one: "keeps crashing", many: "keep crashing" },
  imagePullBackOff: { one: "can't pull its image", many: "can't pull their image" },
  oomKilled: { one: "is running out of memory", many: "are running out of memory" },
  podUnschedulable: { one: "can't be scheduled", many: "can't be scheduled" },
  initContainerStuck: { one: "is stuck starting up", many: "are stuck starting up" },
  podEvicted: { one: "was evicted", many: "were evicted" },
  podFailed: { one: "failed", many: "failed" },
  restartStorm: { one: "keeps restarting", many: "keep restarting" },
};

const CANT_START = { one: "can't start", many: "can't start" };

export function podReady(pod: Pod): boolean {
  const statuses = pod.status?.containerStatuses ?? [];
  return pod.status?.phase === "Running" && statuses.length > 0 && statuses.every((c) => c.ready);
}

export function podProblem(pod: Pod, now: Date = new Date()): PodProblem | null {
  const [issue] = runtimeRules({ pods: [pod as RawObject] }, now);
  if (issue) {
    return { title: issue.title, ...(PHRASES[issue.rule] ?? CANT_START), cause: issue.cause, nextStep: issue.nextStep };
  }
  if (!podHasError(pod)) return null;
  const message = pod.status?.containerStatuses?.map((c) => c.state?.waiting?.message).find(Boolean);
  return { title: "Can't start", ...CANT_START, cause: message };
}

export function lastExit(pods: Pod[]): { reason: string; exitCode: number } | null {
  for (const pod of pods) {
    for (const c of pod.status?.containerStatuses ?? []) {
      const term = c.state?.terminated ?? c.lastState?.terminated;
      if (term?.exitCode) return { reason: term.reason ?? "Error", exitCode: term.exitCode };
    }
  }
  return null;
}

export function sentence(text: string): string {
  return /[.!?]$/.test(text) ? text : `${text}.`;
}

export function problemDetail(problem: PodProblem, pods: Pod[]): string {
  const exit = lastExit(pods);
  const restarts = pods.reduce((sum, p) => sum + restartCount(p), 0);
  return [
    !exit && problem.cause,
    exit && `Last exit was ${exit.reason} (code ${exit.exitCode})`,
    restarts > 0 && `${restarts} ${restarts === 1 ? "restart" : "restarts"} so far`,
    problem.nextStep,
  ]
    .filter((s): s is string => typeof s === "string" && s !== "")
    .map(sentence)
    .join(" ");
}

export function problemReason(headline: string, pods: Pod[]): string {
  const exit = lastExit(pods);
  return exit ? `${headline}, last exit ${exit.reason}` : headline;
}

export function pastStartupGrace(pod: Pod, now: Date): boolean {
  return differenceInSeconds(now, pod.metadata.creationTimestamp ?? now) > STARTUP_GRACE_SECONDS;
}

function capitalize(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export function summarizePod(pod: Pod, now: Date = new Date()): PodSummary {
  if (pod.metadata.deletionTimestamp) {
    return { group: "changing", tone: "progressing", status: "Shutting down", reason: "Shutting down", problem: null };
  }
  if (pod.status?.phase === "Succeeded") {
    return { group: "finished", tone: "inactive", status: "Completed", reason: "Completed", problem: null };
  }
  if (podReady(pod)) return { group: "running", tone: "ok", status: null, reason: null, problem: null };

  const problem = podProblem(pod, now);
  if (problem) {
    const headline = capitalize(problem.one);
    return {
      group: "attention",
      tone: "failing",
      status: problem.title,
      reason: problemReason(headline, [pod]),
      problem: { headline, detail: problemDetail(problem, [pod]) },
    };
  }
  if (pastStartupGrace(pod, now)) {
    return {
      group: "attention",
      tone: "failing",
      status: "Not ready",
      reason: "Not ready",
      problem: { headline: "Not ready", detail: "It has been up for a while without becoming ready." },
    };
  }
  return { group: "changing", tone: "progressing", status: "Starting up", reason: "Starting up", problem: null };
}
