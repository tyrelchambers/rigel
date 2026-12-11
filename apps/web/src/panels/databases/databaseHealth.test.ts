import { describe, expect, it } from "vitest";
import type { BackupRow } from "@/panels/backups/types";
import type { DatabaseInstance } from "./types";
import { backupResult, engineLabel, scheduleIntervalMinutes, summarizeDatabase } from "./databaseHealth";

const now = new Date("2026-12-11T12:00:00Z");
const inst = (over: Partial<DatabaseInstance> = {}): DatabaseInstance => ({
  id: "db",
  name: "app-db",
  namespace: "data",
  kind: "postgres",
  source: "cnpg",
  image: "ghcr.io/cloudnative-pg/postgresql:16.4",
  desiredReplicas: 3,
  readyReplicas: 3,
  phaseText: "Cluster in healthy state",
  isHealthy: true,
  labelSelector: { "cnpg.io/cluster": "app-db" },
  scheduledBackup: "0 0 1 * * *",
  walArchiving: "healthy",
  creationTimestamp: "2026-01-01T00:00:00Z",
  ...over,
});
const backup = (startedAt: string, status: BackupRow["status"], error?: string): BackupRow => ({
  id: startedAt,
  kind: "cnpgBackup",
  name: `app-db-${startedAt}`,
  namespace: "data",
  cluster: "app-db",
  method: "objectStore",
  phase: status,
  status,
  error,
  location: "s3://acme-backups/app-db/base/x",
  startedAt,
  finishedAt: startedAt,
  durationSec: status === "completed" ? 360 : undefined,
  scheduled: true,
  snapshots: [],
});

describe("summarizeDatabase", () => {
  it("is healthy with all instances ready and a recent backup", () => {
    expect(summarizeDatabase(inst(), [backup("2026-12-11T01:00:00Z", "completed")], now).group).toBe("healthy");
  });

  it("flags stale backups whose last run failed", () => {
    const s = summarizeDatabase(
      inst(),
      [backup("2026-12-11T01:00:00Z", "failed", "AccessDenied: Access Denied (403)"), backup("2026-12-10T01:00:00Z", "failed", "403"), backup("2026-12-08T01:00:00Z", "completed")],
      now,
    );
    expect(s.reason).toBe("No backup in 3 days, the last one failed");
    expect(s.problem?.detail).toBe('The last 2 backups failed with "access denied" writing to s3://acme-backups/app-db. Check the backup credentials and the storage it writes to.');
  });

  it("flags missing instances and failing archiving", () => {
    expect(summarizeDatabase(inst({ readyReplicas: 1, phaseText: "Unknown" }), [], now).reason).toBe("1 of 3 ready");
    expect(summarizeDatabase(inst({ walArchiving: "failing" }), [backup("2026-12-11T01:00:00Z", "completed")], now).status).toBe("Archiving failing");
  });

  it("treats a switchover as a change in progress and zero replicas as stopped", () => {
    expect(summarizeDatabase(inst({ readyReplicas: 2, phaseText: "Switchover in progress" }), [], now).group).toBe("changing");
    expect(summarizeDatabase(inst({ desiredReplicas: 0, readyReplicas: 0 }), [], now).group).toBe("stopped");
  });

  it("doesn't judge backups for image-detected databases", () => {
    expect(summarizeDatabase(inst({ source: "statefulset", kind: "redis", image: "redis:7.4-alpine", scheduledBackup: undefined }), [], now).group).toBe("healthy");
  });
});

describe("helpers", () => {
  it("names the engine and version", () => {
    expect(engineLabel(inst())).toBe("PostgreSQL 16.4, CloudNativePG");
    expect(engineLabel(inst({ source: "statefulset", kind: "redis", image: "redis:7.4-alpine" }))).toBe("Redis 7.4");
  });

  it("reads CNPG six-field schedules", () => {
    expect(scheduleIntervalMinutes("0 0 1 * * *", now)).toBe(1440);
    expect(scheduleIntervalMinutes("0 */6 * * *", now)).toBe(360);
  });

  it("describes a backup's result", () => {
    expect(backupResult(backup("x", "completed"))).toBe("Took 6 minutes");
    expect(backupResult(backup("x", "failed", "AccessDenied"))).toBe("Failed, access denied");
  });
});
