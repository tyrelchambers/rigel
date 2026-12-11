import type { HealthSummary, Tone } from "@/panels/components/health/tones";
import { MIN_HOURS, MIN_HOURS_TO_LOWER, formatCpuCores, formatMemBytes } from "./displayHelper";
import type { ResourceField, RightSizingResult, Verdict, WorkloadRightSizing } from "./types";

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
      if (c.oomKilled) return "Killed for running out of memory";
      return c.resource === "memory" ? `Memory ${percentOfLimit(c.memPeak, c.memLimit)}` : `CPU ${percentOfLimit(c.cpuPeak, c.cpuLimit)}`;
    case "unset":
      return missingSettings(c);
    case "overProvisioned":
      return c.resource === "memory"
        ? `Uses ${formatMemBytes(c.memTypical)} of the ${formatMemBytes(c.memRequest ?? 0)} it reserves`
        : `Uses ${formatCpuCores(c.cpuTypical)} of the ${formatCpuCores(c.cpuRequest ?? 0)} CPU it reserves`;
    case "insufficientData":
      return c.waitingToLower
        ? `Could reserve less, ${Math.floor(c.hoursCovered / 24)} of ${MIN_HOURS_TO_LOWER / 24} days collected`
        : `${c.hoursCovered} of ${MIN_HOURS} hours collected`;
    case "ok":
      return null;
  }
}

function riskDetail(c: RightSizingResult): string {
  if (c.resource === "memory") {
    const room = `Raising the limit to ${formatMemBytes(c.changes.memLimit ?? 0)} gives it room.`;
    return c.oomKilled
      ? `Kubernetes stopped it for going over its ${formatMemBytes(c.memLimit ?? 0)} limit. ${room}`
      : `If it goes over, Kubernetes kills the container. ${room}`;
  }
  return `At its limit, Kubernetes slows the container down. Raising the limit to ${formatCpuCores(c.changes.cpuLimit ?? 0)} gives it room.`;
}

export function summarizeFit(w: WorkloadRightSizing): FitSummary {
  const group = w.worst;
  const lead = w.containers.find((c) => c.verdict === group);
  const text = lead ? reasonFor(lead) : null;
  const reason = text && lead && w.containers.length > 1 ? `${lead.container}: ${text}` : text;
  return {
    group,
    tone: FIT_TONE[group],
    status: group === "ok" ? null : lead?.oomKilled ? "Ran out of memory" : fitLabel(group),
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

const FIELDS: Record<"cpu" | "memory", { request: ResourceField; limit: ResourceField; label: string }> = {
  cpu: { request: "cpuRequest", limit: "cpuLimit", label: "CPU" },
  memory: { request: "memRequest", limit: "memLimit", label: "Memory" },
};

/** The row's summary of one resource: the value being changed (request first), or the request as it is. */
export function resourceChange(w: WorkloadRightSizing, resource: "cpu" | "memory"): ResourceChange {
  const { request, limit, label } = FIELDS[resource];
  const changed = (field: ResourceField) => w.containers.some((c) => c.changes[field] !== undefined);
  const field = !changed(request) && changed(limit) ? limit : request;
  const format = resource === "cpu" ? formatCpuCores : formatMemBytes;
  const now = total(w.containers.map((c) => c[field]));
  const nowText = now === undefined ? "none" : format(now);
  const after = changed(field) ? total(w.containers.map((c) => c.changes[field] ?? c[field])) : undefined;
  const suggested = after === undefined ? null : format(after);
  return {
    label: field === limit ? `${label} limit` : label,
    now: nowText,
    suggested: suggested === nowText ? null : suggested,
  };
}
