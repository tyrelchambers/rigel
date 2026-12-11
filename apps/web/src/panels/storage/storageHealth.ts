import { differenceInMinutes, formatDistanceStrict } from "date-fns";
import type { HealthSummary } from "@/panels/components/health/tones";
import { parseBytes } from "@/panels/nodes/nodeDisplay";
import type { ClaimMountingPod, PersistentVolume, PersistentVolumeClaim, StorageClass } from "./types";
import { isDefaultStorageClass } from "./storageDisplay";

export type StorageGroup = "attention" | "used" | "unattached" | "volumes" | "classes";

export const STORAGE_GROUPS: { value: StorageGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "used", label: "In use" },
  { value: "unattached", label: "Not attached" },
  { value: "volumes", label: "Volumes" },
  { value: "classes", label: "Storage classes" },
];

export type StorageItem =
  | { kind: "pvc"; pvc: PersistentVolumeClaim }
  | { kind: "pv"; pv: PersistentVolume }
  | { kind: "class"; sc: StorageClass };

/** Where a pod mounts a claim. */
export interface ClaimMount {
  pod: string;
  uid?: string;
  path?: string;
  readOnly: boolean;
}

export interface ClaimUsage {
  usedBytes: number;
  capacityBytes: number;
}

export interface StorageContext {
  classes: StorageClass[];
  mounts: Map<string, ClaimMount[]>;
  usage: Map<string, ClaimUsage>;
}

export const FULL_AT = 0.9;
const STUCK_MINUTES = 5;

export const claimKey = (namespace: string | undefined, name: string) => `${namespace ?? "default"}/${name}`;

/** namespace/claim → every pod that mounts it, and where. */
export function claimMounts(pods: ClaimMountingPod[]): Map<string, ClaimMount[]> {
  const out = new Map<string, ClaimMount[]>();
  for (const pod of pods) {
    for (const vol of pod.spec?.volumes ?? []) {
      const claim = vol.persistentVolumeClaim?.claimName;
      if (!claim) continue;
      const mount = pod.spec?.containers?.flatMap((c) => c.volumeMounts ?? []).find((m) => m.name === vol.name);
      const key = claimKey(pod.metadata.namespace, claim);
      out.set(key, [
        ...(out.get(key) ?? []),
        { pod: pod.metadata.name, uid: pod.metadata.uid, path: mount?.mountPath, readOnly: Boolean(vol.persistentVolumeClaim?.readOnly || mount?.readOnly) },
      ]);
    }
  }
  return out;
}

/** Bytes the claim actually has: what was bound, else what it asked for. */
export function claimSize(pvc: PersistentVolumeClaim): number {
  return parseBytes(pvc.status?.capacity?.storage ?? pvc.spec?.resources?.requests?.storage);
}

/**
 * How full a claim is. The kubelet reports the filesystem size, which for
 * hostPath-style volumes (local-path) is the whole node disk, so the claim's own
 * size is the denominator whenever it's smaller.
 */
export function claimFill(pvc: PersistentVolumeClaim, usage: ClaimUsage | undefined): { used: number; size: number; fraction: number } | null {
  if (!usage) return null;
  const own = claimSize(pvc);
  const size = own > 0 && (usage.capacityBytes <= 0 || own < usage.capacityBytes) ? own : usage.capacityBytes;
  return size > 0 ? { used: usage.usedBytes, size, fraction: usage.usedBytes / size } : null;
}

export function classOf(pvc: PersistentVolumeClaim, classes: StorageClass[]): StorageClass | undefined {
  const name = pvc.spec?.storageClassName;
  return name ? classes.find((c) => c.metadata.name === name) : classes.find(isDefaultStorageClass);
}

function summarizeClaim(pvc: PersistentVolumeClaim, ctx: StorageContext, now: Date): HealthSummary<StorageGroup> {
  const key = claimKey(pvc.metadata.namespace, pvc.metadata.name);
  const mounts = ctx.mounts.get(key) ?? [];
  const phase = pvc.status?.phase ?? "Pending";

  if (phase === "Lost") {
    return {
      group: "attention",
      tone: "failing",
      status: "Lost",
      reason: "Its volume is gone",
      problem: {
        headline: "The volume behind this claim is gone",
        detail: `${pvc.spec?.volumeName ?? "Its volume"} was deleted or can't be found, so anything that mounts this claim can't start. The data may be unrecoverable.`,
      },
    };
  }

  if (phase === "Pending") {
    const sc = classOf(pvc, ctx.classes);
    const named = pvc.spec?.storageClassName;
    const since = pvc.metadata.creationTimestamp;
    const waited = since ? formatDistanceStrict(since, now) : null;
    if (!sc) {
      const why = named ? `no storage class named ${named}` : "the cluster has no default storage class";
      return {
        group: "attention",
        tone: "failing",
        status: "Pending",
        reason: `Waiting${waited ? ` ${waited}` : ""} for a volume, ${why}`,
        problem: {
          headline: "Nothing can make a volume for this claim",
          detail: named
            ? `It asks for storage class ${named}, which doesn't exist. Point it at one of the classes below, or create ${named}.`
            : "It doesn't name a storage class and none is marked as the default, so no provisioner picks it up.",
        },
      };
    }
    if (sc.volumeBindingMode === "WaitForFirstConsumer" && mounts.length === 0) {
      return { group: "unattached", tone: "inactive", status: null, reason: "Gets a volume when a pod first uses it", problem: null };
    }
    const stuck = since ? differenceInMinutes(now, since) >= STUCK_MINUTES : false;
    if (stuck) {
      return {
        group: "attention",
        tone: "failing",
        status: "Pending",
        reason: `Waiting ${waited} for a volume from ${sc.metadata.name}`,
        problem: {
          headline: `Waiting ${waited} for a volume`,
          detail: `${sc.provisioner ?? sc.metadata.name} hasn't made a volume yet${mounts.length ? `, so ${mounts.map((m) => m.pod).join(", ")} can't start` : ""}. Its events usually say why: out of space, quota, or a provisioner that isn't running.`,
        },
      };
    }
    return { group: "used", tone: "progressing", status: "Pending", reason: "Getting a volume", problem: null };
  }

  const fill = claimFill(pvc, ctx.usage.get(key));
  if (fill && fill.fraction >= FULL_AT) {
    const pct = Math.round(fill.fraction * 100);
    const users = mounts.map((m) => m.pod).join(", ");
    const sc = classOf(pvc, ctx.classes);
    const fix = sc?.allowVolumeExpansion
      ? "Expand it, or clear out old data."
      : `${sc?.metadata.name ?? "Its storage class"} can't grow claims, so clear out old data or move it to a bigger claim.`;
    return {
      group: "attention",
      tone: "failing",
      status: "Almost full",
      reason: `${pct}% full`,
      problem: {
        headline: `${pct}% full`,
        detail: `When it fills, ${users || "whatever mounts it"} can't write any more data. ${fix}`,
      },
    };
  }

  if (mounts.length === 0) return { group: "unattached", tone: "inactive", status: null, reason: null, problem: null };
  return { group: "used", tone: "ok", status: null, reason: null, problem: null };
}

function summarizeVolume(pv: PersistentVolume): HealthSummary<StorageGroup> {
  const phase = pv.status?.phase ?? "Available";
  if (phase === "Failed") {
    return {
      group: "volumes",
      tone: "failing",
      status: "Failed",
      reason: pv.status?.message ?? "Couldn't be reclaimed",
      problem: { headline: "This volume couldn't be cleaned up", detail: pv.status?.message ?? "Kubernetes failed to reclaim it after its claim was deleted." },
    };
  }
  if (phase === "Released") return { group: "volumes", tone: "paused", status: "Released", reason: "Its claim was deleted; the data is kept", problem: null };
  if (phase === "Available") return { group: "volumes", tone: "inactive", status: null, reason: "Free for a new claim", problem: null };
  return { group: "volumes", tone: "ok", status: null, reason: null, problem: null };
}

export function summarizeStorage(item: StorageItem, ctx: StorageContext, now: Date = new Date()): HealthSummary<StorageGroup> {
  if (item.kind === "pvc") return summarizeClaim(item.pvc, ctx, now);
  if (item.kind === "pv") return summarizeVolume(item.pv);
  return {
    group: "classes",
    tone: "ok",
    status: isDefaultStorageClass(item.sc) ? "Default" : null,
    reason: null,
    problem: null,
  };
}

const ACCESS_TEXT: Record<string, string> = {
  ReadWriteOnce: "One node at a time, read and write",
  ReadOnlyMany: "Many nodes, read only",
  ReadWriteMany: "Many nodes, read and write",
  ReadWriteOncePod: "One pod at a time, read and write",
};

export function accessInWords(modes: string[] | undefined): string {
  return (modes ?? []).map((m) => ACCESS_TEXT[m] ?? m).join("; ") || "—";
}

/** The node a local volume is pinned to, from its node affinity. */
export function volumeNode(pv: PersistentVolume | undefined): string | undefined {
  for (const term of pv?.spec?.nodeAffinity?.required?.nodeSelectorTerms ?? []) {
    const host = term.matchExpressions?.find((e) => e.key === "kubernetes.io/hostname");
    if (host?.values?.length) return host.values.join(", ");
  }
  return undefined;
}
