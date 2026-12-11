import { formatDistanceStrict, formatDistanceToNowStrict } from "date-fns";
import { CronExpressionParser } from "cron-parser";
import cronstrue from "cronstrue";
import { selectorMatches } from "@/lib/relatedResources";
import type { HealthSummary, Tone } from "@/panels/components/health/tones";
import { podProblem, podReady, problemDetail, problemReason } from "@/panels/pods/podHealth";
import type { Pod } from "@/panels/pods/types";
import type { CronJob, DaemonSet, Job, StatefulSet, Workload, WorkloadKind } from "./types";
import { daemonSetDesired, daemonSetReady, jobPhase, statefulSetDesired, statefulSetReady } from "./workloadsDisplay";

export type WorkloadGroup = "attention" | "progress" | "healthy" | "finished" | "paused";

export const WORKLOAD_GROUPS: { value: WorkloadGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "progress", label: "In progress" },
  { value: "healthy", label: "Healthy" },
  { value: "finished", label: "Finished" },
  { value: "paused", label: "Paused or scaled to 0" },
];

export interface WorkloadSummary extends HealthSummary<WorkloadGroup> {
  pods: { pod: Pod; tone: Tone }[];
  runs: Job[];
}

const TONE_ORDER: Tone[] = ["failing", "progressing", "ok", "inactive"];

function sameNamespace(a: { metadata: { namespace?: string } }, b: { metadata: { namespace?: string } }): boolean {
  return (a.metadata.namespace ?? "default") === (b.metadata.namespace ?? "default");
}

export function workloadPods(w: Workload, kind: WorkloadKind, pods: Pod[]): Pod[] {
  if (kind === "cronjobs") return [];
  const selector = (w as StatefulSet | DaemonSet | Job).spec?.selector?.matchLabels;
  return pods.filter((p) => sameNamespace(p, w) && !p.metadata.deletionTimestamp && selectorMatches(selector, p.metadata.labels));
}

/** Jobs a CronJob created, newest first. */
export function cronJobRuns(c: CronJob, jobs: Job[]): Job[] {
  return jobs
    .filter((j) => sameNamespace(j, c) && (j.metadata.ownerReferences ?? []).some((o) => o.kind === "CronJob" && o.name === c.metadata.name))
    .sort((a, b) => (b.metadata.creationTimestamp ?? "").localeCompare(a.metadata.creationTimestamp ?? ""));
}

export function scheduleInWords(schedule: string | undefined): string {
  if (!schedule) return "No schedule";
  try {
    return cronstrue.toString(schedule, { verbose: false });
  } catch {
    return schedule;
  }
}

export function nextRun(c: CronJob, now: Date = new Date()): Date | null {
  if (!c.spec?.schedule || c.spec.suspend) return null;
  try {
    return CronExpressionParser.parse(c.spec.schedule, { currentDate: now, ...(c.spec.timeZone ? { tz: c.spec.timeZone } : {}) })
      .next()
      .toDate();
  } catch {
    return null;
  }
}

export function jobFailureMessage(j: Job): string | undefined {
  const failed = j.status?.conditions?.find((c) => c.type === "Failed" && c.status === "True");
  return failed?.message ?? failed?.reason;
}

export function jobOutcome(j: Job, now: Date = new Date()): { tone: Tone; text: string } {
  const phase = jobPhase(j);
  const start = j.status?.startTime;
  const end = j.status?.completionTime;
  if (phase === "Failed") return { tone: "failing", text: jobFailureMessage(j) ?? "Failed" };
  if (phase === "Complete" && start && end) return { tone: "ok", text: `Succeeded in ${formatDistanceStrict(end, start)}` };
  if (phase === "Complete") return { tone: "ok", text: "Succeeded" };
  if (phase === "Running" && start) return { tone: "progressing", text: `Running for ${formatDistanceStrict(now, start)}` };
  if (phase === "Suspended") return { tone: "inactive", text: "Suspended" };
  return { tone: "progressing", text: "Waiting to start" };
}

function sortPods(pods: Pod[], now: Date): { pod: Pod; tone: Tone }[] {
  return pods
    .map((pod) => {
      const problem = !podReady(pod) && pod.status?.phase !== "Succeeded" ? podProblem(pod, now) : null;
      const tone: Tone = problem ? "failing" : podReady(pod) ? "ok" : pod.status?.phase === "Succeeded" ? "inactive" : "progressing";
      return { pod, tone };
    })
    .sort((a, b) => TONE_ORDER.indexOf(a.tone) - TONE_ORDER.indexOf(b.tone) || a.pod.metadata.name.localeCompare(b.pod.metadata.name));
}

function replicated(desired: number, ready: number, pods: Pod[], unit: string, now: Date): Omit<WorkloadSummary, "runs"> {
  const listed = sortPods(pods, now);
  const base = { pods: listed, problem: null };
  if (desired === 0) return { ...base, group: "paused", tone: "inactive", status: "Scaled to 0", reason: "Scaled to 0" };
  const failing = ready < desired ? listed.filter((p) => p.tone === "failing").map((p) => p.pod) : [];
  if (failing.length > 0) {
    const problem = podProblem(failing[0], now)!;
    const headline = `${failing.length} of ${desired} ${unit} ${failing.length === 1 ? problem.one : problem.many}`;
    return {
      ...base,
      group: "attention",
      tone: "failing",
      status: problem.title,
      reason: problemReason(headline, failing),
      problem: { headline, detail: problemDetail(problem, failing) },
    };
  }
  if (ready < desired) {
    return { ...base, group: "progress", tone: "progressing", status: "Starting", reason: `${ready} of ${desired} ${unit} ready` };
  }
  return { ...base, group: "healthy", tone: "ok", status: null, reason: null };
}

export function summarizeWorkload(w: Workload, kind: WorkloadKind, pods: Pod[], jobs: Job[], now: Date = new Date()): WorkloadSummary {
  const own = workloadPods(w, kind, pods);
  if (kind === "statefulsets") {
    const s = w as StatefulSet;
    return { ...replicated(statefulSetDesired(s), statefulSetReady(s), own, "pods", now), runs: [] };
  }
  if (kind === "daemonsets") {
    const d = w as DaemonSet;
    return { ...replicated(daemonSetDesired(d), daemonSetReady(d), own, "nodes", now), runs: [] };
  }
  if (kind === "jobs") {
    const j = w as Job;
    const outcome = jobOutcome(j, now);
    const listed = sortPods(own, now);
    const base = { pods: listed, runs: [], problem: null };
    const phase = jobPhase(j);
    if (phase === "Failed") {
      return {
        ...base,
        group: "attention",
        tone: "failing",
        status: "Failed",
        reason: outcome.text,
        problem: { headline: "The job failed", detail: `${outcome.text}. It tried ${j.status?.failed ?? 0} times.` },
      };
    }
    if (phase === "Complete") {
      const end = j.status?.completionTime;
      const when = end ? `Completed ${formatDistanceToNowStrict(end, { addSuffix: true })}` : "Completed";
      return { ...base, group: "finished", tone: "inactive", status: "Completed", reason: outcome.text === "Succeeded" ? when : `${when}, ${outcome.text.toLowerCase()}` };
    }
    if (phase === "Suspended") return { ...base, group: "paused", tone: "inactive", status: "Suspended", reason: "Suspended" };
    return { ...base, group: "progress", tone: "progressing", status: "Running", reason: outcome.text };
  }
  const c = w as CronJob;
  const runs = cronJobRuns(c, jobs);
  const base = { pods: [], runs, problem: null };
  if (c.spec?.suspend) return { ...base, group: "paused", tone: "inactive", status: "Suspended", reason: "Suspended" };
  const latest = runs.find((r) => jobPhase(r) !== "Running") ?? runs[0];
  if ((c.status?.active?.length ?? 0) > 0) {
    return { ...base, group: "progress", tone: "progressing", status: "Running", reason: "Running now" };
  }
  if (latest && jobPhase(latest) === "Failed") {
    const when = latest.metadata.creationTimestamp ? formatDistanceToNowStrict(latest.metadata.creationTimestamp, { addSuffix: true }) : "";
    const message = jobFailureMessage(latest);
    const headline = "The last run failed";
    return {
      ...base,
      group: "attention",
      tone: "failing",
      status: "Last run failed",
      reason: `Last run failed ${when}`.trim(),
      problem: { headline, detail: [message, `It started ${when}.`].filter(Boolean).join(". ") },
    };
  }
  return { ...base, group: "healthy", tone: "ok", status: null, reason: null };
}
