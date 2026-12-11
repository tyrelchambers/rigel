import { differenceInMinutes, format, formatDistanceStrict, isToday, isYesterday } from "date-fns";
import { CronExpressionParser } from "cron-parser";
import type { HealthSummary } from "@/panels/components/health/tones";
import type { BackupRow } from "@/panels/backups/types";
import type { DatabaseInstance, DatabaseKind } from "./types";

export type DatabaseGroup = "attention" | "changing" | "healthy" | "stopped";

export const DATABASE_GROUPS: { value: DatabaseGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "changing", label: "Changing" },
  { value: "healthy", label: "Healthy" },
  { value: "stopped", label: "Stopped" },
];

const ENGINE: Record<DatabaseKind, string> = {
  postgres: "PostgreSQL",
  mysql: "MySQL",
  mariadb: "MariaDB",
  mongo: "MongoDB",
  redis: "Redis",
  valkey: "Valkey",
  keydb: "KeyDB",
  clickhouse: "ClickHouse",
  elasticsearch: "Elasticsearch",
  opensearch: "OpenSearch",
  cassandra: "Cassandra",
  scylla: "ScyllaDB",
  dragonfly: "Dragonfly",
};

/** CNPG phases that mean it's mid-change rather than broken. */
const CHANGING_PHASE = /setting up|creating|upgrad|switchover|failover|waiting for|online upgrade|primary instance is being restarted/i;
const SETTLE_MINUTES = 15;

/** "PostgreSQL 16" from the engine and the image tag. */
export function engineName(inst: DatabaseInstance): string {
  const version = /:v?(\d+(?:\.\d+)?)/.exec(inst.image ?? "")?.[1];
  return [ENGINE[inst.kind], version].filter(Boolean).join(" ");
}

/** "PostgreSQL 16, CloudNativePG" */
export function engineLabel(inst: DatabaseInstance): string {
  return inst.source === "cnpg" ? `${engineName(inst)}, CloudNativePG` : engineName(inst);
}

/** "Today 1:00", "Yesterday 1:00", "Dec 8, 1:00" */
export function whenText(iso: string | undefined): string {
  if (!iso) return "—";
  if (isToday(iso)) return `Today ${format(iso, "H:mm")}`;
  if (isYesterday(iso)) return `Yesterday ${format(iso, "H:mm")}`;
  return format(iso, "MMM d, H:mm");
}

/** How often a cron schedule fires, in minutes, or null when it can't be read. */
export function scheduleIntervalMinutes(schedule: string | undefined, now: Date): number | null {
  if (!schedule) return null;
  try {
    // CNPG schedules have a leading seconds field.
    const fields = schedule.trim().split(/\s+/);
    const expr = CronExpressionParser.parse(fields.length === 6 ? schedule : `0 ${schedule}`, { currentDate: now });
    const a = expr.next().getTime();
    const b = expr.next().getTime();
    return Math.round((b - a) / 60000);
  } catch {
    return null;
  }
}

/** The plain-words cause behind a failed backup. */
export function backupError(b: BackupRow): string {
  const e = b.error ?? "";
  if (/access ?denied|403|forbidden/i.test(e)) return "access denied";
  if (/no ?such ?bucket|404/i.test(e)) return "the bucket doesn't exist";
  if (/credential|signature|InvalidAccessKeyId/i.test(e)) return "the storage credentials were rejected";
  if (/timeout|timed out/i.test(e)) return "it timed out";
  return e ? e.split("\n")[0].slice(0, 80) : "no reason given";
}

/** "Failed, access denied" / "Took 6 minutes" / "Running" */
export function backupResult(b: BackupRow): string {
  if (b.status === "failed") return `Failed, ${backupError(b)}`;
  if (b.status === "running") return "Running";
  if (b.status === "completed") return b.durationSec ? `Took ${formatDistanceStrict(0, b.durationSec * 1000)}` : "Completed";
  return b.phase || "Unknown";
}

export function summarizeDatabase(inst: DatabaseInstance, backups: BackupRow[], now: Date = new Date()): HealthSummary<DatabaseGroup> {
  if (inst.desiredReplicas === 0) {
    return { group: "stopped", tone: "paused", status: inst.source === "cnpg" ? "Hibernated" : "Stopped", reason: "Scaled to zero", problem: null };
  }

  if (inst.readyReplicas < inst.desiredReplicas) {
    const ready = `${inst.readyReplicas} of ${inst.desiredReplicas} ready`;
    const young = inst.creationTimestamp ? differenceInMinutes(now, inst.creationTimestamp) < SETTLE_MINUTES : false;
    if (inst.source === "cnpg" && CHANGING_PHASE.test(inst.phaseText) && (young || inst.readyReplicas > 0)) {
      return { group: "changing", tone: "progressing", status: "Changing", reason: inst.phaseText, problem: null };
    }
    return {
      group: "attention",
      tone: "failing",
      status: inst.readyReplicas === 0 ? "Down" : "Degraded",
      reason: inst.source === "cnpg" && inst.phaseText !== "Unknown" ? `${ready}, ${inst.phaseText.toLowerCase()}` : ready,
      problem: {
        headline: inst.readyReplicas === 0 ? "No instance is ready" : `Only ${ready}`,
        detail:
          inst.readyReplicas === 0
            ? "Apps can't reach the database. Check the instances below for the one that won't start."
            : "It's still serving, with less room to absorb a failure. Check the instance that isn't ready.",
      },
    };
  }

  if (inst.walArchiving === "failing") {
    return {
      group: "attention",
      tone: "failing",
      status: "Archiving failing",
      reason: "Changes aren't being archived, so point-in-time recovery is falling behind",
      problem: {
        headline: "Continuous archiving is failing",
        detail: "CloudNativePG can't ship write-ahead log files to backup storage. Until it can, you can only restore to the last full backup, and the log volume keeps growing.",
      },
    };
  }

  if (inst.source === "cnpg") {
    const latest = backups[0];
    const lastOk = backups.find((b) => b.status === "completed");
    const interval = scheduleIntervalMinutes(inst.scheduledBackup, now);
    const okAt = lastOk?.finishedAt ?? inst.lastBackup;
    const staleFor = okAt ? differenceInMinutes(now, okAt) : null;
    const stale = interval !== null && (staleFor === null || staleFor > interval * 2 + 60);
    const failed = latest?.status === "failed";
    if (stale || failed) {
      const since = okAt ? formatDistanceStrict(okAt, now) : null;
      const headline = stale ? (since ? `No backup in ${since}` : "Never backed up") : "The last backup failed";
      const failedRun = backups.filter((b) => b.status === "failed");
      const consecutive = backups.findIndex((b) => b.status !== "failed");
      const count = consecutive === -1 ? failedRun.length : consecutive;
      return {
        group: "attention",
        tone: "failing",
        status: stale ? "No recent backup" : "Backup failed",
        reason: [headline, failed && stale ? "the last one failed" : null].filter(Boolean).join(", "),
        problem: {
          headline,
          detail: failed
            ? `The last ${count > 1 ? `${count} backups` : "backup"} failed with "${backupError(latest)}"${latest.location ? ` writing to ${latest.location.split("/base/")[0]}` : ""}. Check the backup credentials and the storage it writes to.`
            : `Backups are scheduled ${inst.scheduledBackup ? `(${inst.scheduledBackup})` : ""} but none has completed recently.`,
        },
      };
    }
  }

  return { group: "healthy", tone: "ok", status: null, reason: null, problem: null };
}
