import { runtimeRules } from "@rigel/k8s/src/issues/rules/runtime";
import type { RawObject } from "@rigel/k8s/src/issues/types";
import type { HealthSummary, Tone } from "@/panels/components/health/tones";
import type { Deployment } from "./types";
import type { Pod } from "../pods/types";
import { restartCount } from "../pods/podDisplay";
import { pastStartupGrace, podProblem, podReady, problemDetail, problemReason, sentence } from "../pods/podHealth";
import { childPods, desiredReplicas } from "./deploymentDisplay";

export type HealthGroup = "attention" | "rolling" | "paused" | "healthy";

export const HEALTH_GROUPS: { value: HealthGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "rolling", label: "Rolling out" },
  { value: "paused", label: "Paused or scaled to 0" },
  { value: "healthy", label: "Healthy" },
];

export interface DeploymentSummary extends HealthSummary<HealthGroup> {
  desired: number;
  ready: number;
  failing: number;
  deployedAt: string | undefined;
  pods: { pod: Pod; tone: Tone; restarts: number }[];
}

const TONE_ORDER: Tone[] = ["failing", "progressing", "ok"];

function condition(d: Deployment, type: string) {
  return d.status?.conditions?.find((c) => c.type === type);
}

export function summarizeDeployment(d: Deployment, allPods: Pod[], now: Date = new Date()): DeploymentSummary {
  const desired = desiredReplicas(d);
  const ready = d.status?.readyReplicas ?? 0;
  const updated = d.status?.updatedReplicas ?? 0;
  const settled = ready >= desired && updated >= desired;
  const live = childPods(d, allPods).filter((p) => !p.metadata.deletionTimestamp);
  const unready = live.filter((p) => !podReady(p) && p.status?.phase !== "Succeeded");
  const problems =
    desired === 0 || settled
      ? []
      : unready.flatMap((pod) => {
          const problem = podProblem(pod, now);
          return problem ? [{ pod, problem }] : [];
        });
  const failing = problems.map((p) => p.pod);

  const progressing = condition(d, "Progressing");
  const blocked =
    condition(d, "ReplicaFailure")?.status === "True"
      ? condition(d, "ReplicaFailure")
      : progressing?.reason === "ProgressDeadlineExceeded"
        ? progressing
        : undefined;
  const degraded = runtimeRules({ deployments: [d as RawObject] }, now).some((i) => i.rule === "degradedDeployment");
  const overdue = degraded && unready.some((p) => pastStartupGrace(p, now));
  const stalled = !settled && (blocked !== undefined || overdue);

  const pods = live
    .map((pod) => {
      const tone: Tone = failing.includes(pod) ? "failing" : podReady(pod) ? "ok" : "progressing";
      return { pod, tone, restarts: restartCount(pod) };
    })
    .sort(
      (a, b) =>
        TONE_ORDER.indexOf(a.tone) - TONE_ORDER.indexOf(b.tone) ||
        a.pod.metadata.name.localeCompare(b.pod.metadata.name),
    );

  const base = { desired, ready, failing: failing.length, deployedAt: progressing?.lastUpdateTime, pods, problem: null };

  if (desired === 0) return { ...base, group: "paused", tone: "inactive", status: "Scaled to 0", reason: "Scaled to 0" };

  if (problems.length > 0) {
    const { problem } = problems[0];
    const phrase = problems.length === 1 ? problem.one : problem.many;
    const headline = `${problems.length} of ${Math.max(desired, problems.length)} pods ${phrase}`;
    return {
      ...base,
      group: "attention",
      tone: "failing",
      status: problem.title,
      reason: problemReason(headline, failing),
      problem: { headline, detail: problemDetail(problem, failing) },
    };
  }

  if (stalled) {
    const missing = Math.max(1, desired - ready);
    const headline = `${missing} of ${desired} pods ${missing === 1 ? "isn't" : "aren't"} ready`;
    return {
      ...base,
      group: "attention",
      tone: "failing",
      status: "Not ready",
      reason: headline,
      problem: {
        headline,
        detail: sentence(blocked?.message ?? "They have been running for a while without becoming ready"),
      },
    };
  }

  if (d.spec?.paused === true) {
    return { ...base, group: "paused", tone: "paused", status: "Paused", reason: "Rollout paused, new changes won't apply" };
  }

  if (!settled) {
    return {
      ...base,
      group: "rolling",
      tone: "progressing",
      status: "Rolling out",
      reason:
        updated < desired ? `${updated} of ${desired} pods on the new version` : `${ready} of ${desired} pods ready`,
    };
  }

  return { ...base, group: "healthy", tone: "ok", status: null, reason: null };
}
