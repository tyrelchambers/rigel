import type { HealthSummary, Tone } from "@/panels/components/health/tones";
import { MIN_HOURS, formatCpuCores, formatMemBytes } from "./displayHelper";
import type { RightSizingResult, Verdict, WorkloadRightSizing } from "./types";

export type FitSummary = HealthSummary<Verdict>;

export const FIT_GROUPS: { value: Verdict; label: string }[] = [
  { value: "atRisk", label: "Close to the limit" },
  { value: "unset", label: "Missing limits" },
  { value: "overProvisioned", label: "Reserving too much" },
  { value: "insufficientData", label: "Gathering data" },
  { value: "ok", label: "Right size" },
];

const FIT_TONE: Record<Verdict, Tone> = {
  atRisk: "failing",
  unset: "paused",
  overProvisioned: "paused",
  insufficientData: "progressing",
  ok: "ok",
};

export function fitLabel(verdict: Verdict): string {
  return FIT_GROUPS.find((g) => g.value === verdict)!.label;
}

function percentOfLimit(peak: number, limit: number | undefined): string {
  return limit && peak < limit ? `peaks at ${Math.round((peak / limit) * 100)}% of its limit` : "reaches its limit";
}

function missingSettings(c: RightSizingResult): string {
  const pair = (cpu: number | undefined, mem: number | undefined, noun: string) => {
    if (cpu == null && mem == null) return [`${noun}s`];
    return [...(cpu == null ? [`CPU ${noun}`] : []), ...(mem == null ? [`memory ${noun}`] : [])];
  };
  const missing = [...pair(c.cpuRequest, c.memRequest, "request"), ...pair(c.cpuLimit, c.memLimit, "limit")];
  return `No ${missing.join(" or ")} set`;
}

function reasonFor(c: RightSizingResult): string | null {
  switch (c.verdict) {
    case "atRisk":
      return c.resource === "memory" ? `Memory ${percentOfLimit(c.memPeak, c.memLimit)}` : `CPU ${percentOfLimit(c.cpuPeak, c.cpuLimit)}`;
    case "unset":
      return missingSettings(c);
    case "overProvisioned":
      return c.resource === "memory"
        ? `Uses ${formatMemBytes(c.memTypical)} of the ${formatMemBytes(c.memRequest ?? 0)} it reserves`
        : `Uses ${formatCpuCores(c.cpuTypical)} of the ${formatCpuCores(c.cpuRequest ?? 0)} CPU it reserves`;
    case "insufficientData":
      return `${c.hoursCovered} of ${MIN_HOURS} hours collected`;
    case "ok":
      return null;
  }
}

function riskDetail(c: RightSizingResult): string {
  return c.resource === "memory"
    ? `If it goes over, Kubernetes kills the container. Raising the limit to ${formatMemBytes(c.suggestedMemLimit ?? 0)} gives it room.`
    : `At its limit, Kubernetes slows the container down. Raising the limit to ${formatCpuCores(c.suggestedCpuLimit ?? 0)} gives it room.`;
}

export function summarizeFit(w: WorkloadRightSizing): FitSummary {
  const group = w.worst;
  const lead = w.containers.find((c) => c.verdict === group);
  const text = lead ? reasonFor(lead) : null;
  const reason = text && lead && w.containers.length > 1 ? `${lead.container}: ${text}` : text;
  return {
    group,
    tone: FIT_TONE[group],
    status: group === "ok" ? null : fitLabel(group),
    reason,
    problem: group === "atRisk" && lead && reason ? { headline: reason, detail: riskDetail(lead) } : null,
  };
}

export interface ResourceChange {
  label: string;
  now: string;
  suggested: string | null;
}

function total(values: (number | undefined)[]): number | undefined {
  const set = values.filter((v): v is number => v !== undefined);
  return set.length > 0 ? set.reduce((sum, v) => sum + v, 0) : undefined;
}

export function resourceChange(w: WorkloadRightSizing, resource: "cpu" | "memory"): ResourceChange {
  const atRisk = w.worst === "atRisk";
  const format = resource === "cpu" ? formatCpuCores : formatMemBytes;
  const pick = (c: RightSizingResult) =>
    resource === "cpu"
      ? atRisk
        ? { now: c.cpuLimit, suggested: c.suggestedCpuLimit }
        : { now: c.cpuRequest, suggested: c.suggestedCpuRequest }
      : atRisk
        ? { now: c.memLimit, suggested: c.suggestedMemLimit }
        : { now: c.memRequest, suggested: c.suggestedMemRequest };
  const now = total(w.containers.map((c) => pick(c).now));
  const suggested = total(w.containers.map((c) => pick(c).suggested));
  const worthChanging =
    suggested !== undefined &&
    ((w.worst === "unset" && now === undefined) ||
      (w.worst === "overProvisioned" && now !== undefined && suggested < now) ||
      (atRisk && now !== undefined && suggested > now));
  const nowText = now === undefined ? "none" : format(now);
  const suggestedText = worthChanging ? format(suggested) : null;
  return {
    label: `${resource === "cpu" ? "CPU" : "Memory"}${atRisk ? " limit" : ""}`,
    now: nowText,
    suggested: suggestedText === nowText ? null : suggestedText,
  };
}
