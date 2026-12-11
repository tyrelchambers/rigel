import { differenceInDays, differenceInMinutes, formatDistanceStrict } from "date-fns";
import type { HealthSummary } from "@/panels/components/health/tones";
import { backupError } from "@/panels/databases/databaseHealth";
import type { CNPGCluster } from "@/panels/databases/types";
import type { BackupEvent } from "./types";

export type BackupResultGroup = "failed" | "running" | "completed" | "older";

export const BACKUP_GROUPS: { value: BackupResultGroup; label: string }[] = [
  { value: "failed", label: "Failed" },
  { value: "running", label: "Running" },
  { value: "completed", label: "Completed" },
  { value: "older", label: "Older than a week" },
];

const SNAPSHOT_STUCK_MINUTES = 30;

/** One backup run or snapshot, with the database it belongs to. */
export interface BackupItem {
  event: BackupEvent;
  database: string;
  cluster?: CNPGCluster;
}

export function eventTime(e: BackupEvent): string | undefined {
  return e.kind === "cnpgBackup" ? (e.startedAt ?? e.finishedAt) : e.createdAt;
}

/** "Access denied writing to s3://acme-backups" */
export function failureText(e: BackupEvent): string {
  if (e.kind !== "cnpgBackup") return "The snapshot never became ready";
  const cause = backupError(e);
  const where = e.location?.split("/base/")[0]?.replace(/\/[^/]+$/, "");
  return `${cause[0].toUpperCase()}${cause.slice(1)}${where ? ` writing to ${where}` : ""}`;
}

export function summarizeBackup(item: BackupItem, now: Date = new Date()): HealthSummary<BackupResultGroup> {
  const e = item.event;
  const at = eventTime(e);
  const done = e.kind === "cnpgBackup" ? e.status === "completed" : e.ready;
  const running = e.kind === "cnpgBackup" ? e.status === "running" : !e.ready && (at ? differenceInMinutes(now, at) < SNAPSHOT_STUCK_MINUTES : true);
  const failed = e.kind === "cnpgBackup" ? e.status === "failed" : !e.ready && !running;

  if (failed) {
    return {
      group: "failed",
      tone: "failing",
      status: "Failed",
      reason: failureText(e),
      problem: {
        headline: e.kind === "cnpgBackup" ? "This backup failed" : "This snapshot never became ready",
        detail:
          e.kind === "cnpgBackup"
            ? `${e.error || "CloudNativePG didn't record why."} Fix the cause and run a new backup; a failed one can't be resumed.`
            : "The storage driver didn't finish the snapshot. Check that the snapshot class's driver is running.",
      },
    };
  }
  if (running) {
    return { group: "running", tone: "progressing", status: "Running", reason: at ? `Started ${formatDistanceStrict(at, now, { addSuffix: true })}` : "Running", problem: null };
  }
  const old = at ? differenceInDays(now, at) >= 7 : false;
  return { group: old ? "older" : "completed", tone: done ? "ok" : "inactive", status: null, reason: null, problem: null };
}

/** When a backup stops being kept, from the cluster's retention policy ("30d", "4w", "3m"). */
export function keptUntil(item: BackupItem): Date | null {
  const policy = item.cluster?.spec?.backup?.retentionPolicy;
  const at = item.event.kind === "cnpgBackup" ? item.event.finishedAt : undefined;
  const m = policy && /^(\d+)([dwm])$/.exec(policy);
  if (!m || !at) return null;
  const days = Number(m[1]) * (m[2] === "w" ? 7 : m[2] === "m" ? 30 : 1);
  return new Date(Date.parse(at) + days * 86400_000);
}

/** A new Cluster bootstrapped from this backup, for the user to review before applying. */
export function restoreManifest(item: BackupItem, now: Date = new Date()): string | null {
  const e = item.event;
  const c = item.cluster;
  if (e.kind !== "cnpgBackup" || e.status !== "completed" || !c) return null;
  if (e.method !== "objectStore" && e.method !== "volumeSnapshot") return null;
  const stamp = now.toISOString().slice(0, 10).replace(/-/g, "");
  const lines = [
    "apiVersion: postgresql.cnpg.io/v1",
    "kind: Cluster",
    "metadata:",
    `  name: ${c.metadata.name}-restore-${stamp}`,
    `  namespace: ${e.namespace}`,
    "spec:",
    "  instances: 1",
    ...(c.spec?.imageName ? [`  imageName: ${c.spec.imageName}`] : []),
    "  storage:",
    `    size: ${c.spec?.storage?.size ?? "10Gi"}`,
    ...(c.spec?.storage?.storageClass ? [`    storageClass: ${c.spec.storage.storageClass}`] : []),
    "  bootstrap:",
    "    recovery:",
    "      backup:",
    `        name: ${e.name}`,
  ];
  return `${lines.join("\n")}\n`;
}
