import { differenceInMinutes } from "date-fns";
import { selectorMatches } from "@/lib/relatedResources";
import type { RelatedRef } from "@/lib/relatedResources";
import type { HealthSummary, Tone } from "@/panels/components/health/tones";
import { podReady, sentence, summarizePod } from "@/panels/pods/podHealth";
import type { Pod } from "@/panels/pods/types";
import type { Service } from "./types";
import { externalAddress, servicePods, typeLabel } from "./servicesDisplay";

export type ServiceGroup = "attention" | "starting" | "idle" | "working";

export const SERVICE_GROUPS: { value: ServiceGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "starting", label: "Starting up" },
  { value: "idle", label: "Nothing running" },
  { value: "working", label: "Working" },
];

interface Workload {
  metadata: { name: string; namespace?: string; uid?: string };
  spec?: { replicas?: number; template?: { metadata?: { labels?: Record<string, string> } } };
}

export interface ServiceOwner extends RelatedRef {
  label: string;
  scaledToZero: boolean;
}

export interface ServiceContext {
  pods: Pod[] | undefined;
  deployments: Workload[] | undefined;
  statefulsets: Workload[] | undefined;
  daemonsets: Workload[] | undefined;
}

export interface ServiceSummary extends HealthSummary<ServiceGroup> {
  pods: { pod: Pod; tone: Tone }[] | null;
  ready: number;
  owners: ServiceOwner[];
}

const ADDRESS_GRACE_MINUTES = 5;

const TONE_ORDER: Tone[] = ["failing", "progressing", "ok"];

const OWNER_KINDS = [
  { kind: "deployments", label: "Deployment" },
  { kind: "statefulsets", label: "StatefulSet" },
  { kind: "daemonsets", label: "DaemonSet" },
] as const;

function ownersOf(service: Service, context: ServiceContext): ServiceOwner[] {
  const namespace = service.metadata.namespace ?? "default";
  return OWNER_KINDS.flatMap(({ kind, label }) =>
    (context[kind] ?? [])
      .filter(
        (w) =>
          (w.metadata.namespace ?? "default") === namespace &&
          selectorMatches(service.spec?.selector, w.spec?.template?.metadata?.labels),
      )
      .map((w) => ({
        kind,
        label,
        name: w.metadata.name,
        namespace,
        key: `${namespace}/${w.metadata.name}`,
        uid: w.metadata.uid,
        status: "ok" as const,
        scaledToZero: w.spec?.replicas === 0,
      })),
  );
}

function names(owners: ServiceOwner[]): string {
  return owners.map((o) => o.name).join(", ");
}

export function summarizeService(service: Service, context: ServiceContext, now: Date = new Date()): ServiceSummary {
  const owners = ownersOf(service, context);
  const backing = context.pods ? servicePods(service, context.pods) : null;
  const pods =
    backing &&
    backing
      .map((pod) => ({ pod, tone: summarizePod(pod, now).tone }))
      .sort(
        (a, b) =>
          TONE_ORDER.indexOf(a.tone) - TONE_ORDER.indexOf(b.tone) ||
          a.pod.metadata.name.localeCompare(b.pod.metadata.name),
      );
  const ready = (backing ?? []).filter(podReady).length;
  const base = { pods, ready, owners };

  if (pods && pods.length === 0) {
    if (owners.length > 0 && owners.every((o) => o.scaledToZero)) {
      const reason = `${names(owners)} ${owners.length === 1 ? "is" : "are"} scaled to 0`;
      return { ...base, group: "idle", tone: "inactive", status: "Nothing running", reason, problem: null };
    }
    const headline = owners.length > 0 ? `${names(owners)} has no pods` : "No pods match its selector";
    return {
      ...base,
      group: "attention",
      tone: "failing",
      status: "No pods",
      reason: headline,
      problem: {
        headline,
        detail:
          owners.length > 0
            ? `Requests to this service fail until ${names(owners)} has a pod running.`
            : "Requests to this service fail because nothing has the labels it looks for. Check its selector against your pods' labels.",
      },
    };
  }

  if (pods && ready === 0) {
    const failing = pods.filter((p) => p.tone === "failing");
    if (failing.length === 0) {
      return { ...base, group: "starting", tone: "progressing", status: "Starting up", reason: "Its pods are starting up", problem: null };
    }
    const headline = pods.length === 1 ? "Its only pod isn't ready" : `None of its ${pods.length} pods are ready`;
    const cause = summarizePod(failing[0].pod, now).reason;
    return {
      ...base,
      group: "attention",
      tone: "failing",
      status: "No ready pods",
      reason: headline,
      problem: {
        headline,
        detail: ["Requests to this service fail until a pod is ready", cause && `${failing[0].pod.metadata.name}: ${cause}`]
          .filter((s): s is string => !!s)
          .map(sentence)
          .join(" "),
      },
    };
  }

  if (typeLabel(service) === "LoadBalancer" && externalAddress(service) === null) {
    const waited = differenceInMinutes(now, service.metadata.creationTimestamp ?? now);
    if (waited < ADDRESS_GRACE_MINUTES) {
      return { ...base, group: "starting", tone: "progressing", status: "Starting up", reason: "Waiting for an external address", problem: null };
    }
    return {
      ...base,
      group: "attention",
      tone: "failing",
      status: "No address",
      reason: "No external address",
      problem: {
        headline: "No external address",
        detail: "Nothing outside the cluster can reach this service yet. Check that your cluster has a load balancer set up.",
      },
    };
  }

  return { ...base, group: "working", tone: "ok", status: null, reason: null, problem: null };
}
