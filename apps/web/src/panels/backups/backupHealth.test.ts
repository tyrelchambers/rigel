import { describe, expect, it } from "vitest";
import type { CNPGCluster } from "@/panels/databases/types";
import type { BackupRow, SnapshotRow } from "./types";
import { failureText, keptUntil, restoreManifest, summarizeBackup, type BackupItem } from "./backupHealth";

const now = new Date("2026-12-11T12:00:00Z");
const cluster: CNPGCluster = {
  metadata: { name: "app-db", namespace: "data" },
  spec: { instances: 3, imageName: "ghcr.io/cloudnative-pg/postgresql:16.4", storage: { size: "50Gi" }, backup: { retentionPolicy: "30d" } },
};
const run = (over: Partial<BackupRow>): BackupItem => ({
  database: "app-db",
  cluster,
  event: {
    id: "b",
    kind: "cnpgBackup",
    name: "app-db-20261208010000",
    namespace: "data",
    cluster: "app-db",
    method: "objectStore",
    phase: "completed",
    status: "completed",
    startedAt: "2026-12-08T01:00:00Z",
    finishedAt: "2026-12-08T01:06:00Z",
    location: "s3://acme-backups/app-db/base/20261208T010000",
    scheduled: true,
    snapshots: [],
    ...over,
  },
});
const snap = (ready: boolean, createdAt: string): BackupItem => ({
  database: "data-pvc",
  event: { id: "s", kind: "volumeSnapshot", name: "snap", namespace: "data", ready, status: ready ? "ready" : "notReady", createdAt } as SnapshotRow,
});

describe("summarizeBackup", () => {
  it("groups by result and age", () => {
    expect(summarizeBackup(run({}), now).group).toBe("completed");
    expect(summarizeBackup(run({ startedAt: "2026-11-01T01:00:00Z", finishedAt: "2026-11-01T01:06:00Z" }), now).group).toBe("older");
    expect(summarizeBackup(run({ status: "running", startedAt: "2026-12-11T11:57:00Z" }), now).reason).toBe("Started 3 minutes ago");
  });

  it("says why a backup failed and where it was writing", () => {
    const s = summarizeBackup(run({ status: "failed", error: "AccessDenied: Access Denied status code: 403" }), now);
    expect(s.group).toBe("failed");
    expect(s.reason).toBe("Access denied writing to s3://acme-backups");
  });

  it("treats a snapshot stuck not-ready as failed", () => {
    expect(summarizeBackup(snap(false, "2026-12-11T11:50:00Z"), now).group).toBe("running");
    expect(summarizeBackup(snap(false, "2026-12-11T09:00:00Z"), now).group).toBe("failed");
  });
});

describe("restore and retention", () => {
  it("keeps a backup for the cluster's retention policy", () => {
    expect(keptUntil(run({}))?.toISOString()).toBe("2027-01-07T01:06:00.000Z");
  });

  it("drafts a new cluster bootstrapped from the backup", () => {
    expect(restoreManifest(run({}), now)).toBe(
      [
        "apiVersion: postgresql.cnpg.io/v1",
        "kind: Cluster",
        "metadata:",
        "  name: app-db-restore-20261211",
        "  namespace: data",
        "spec:",
        "  instances: 1",
        "  imageName: ghcr.io/cloudnative-pg/postgresql:16.4",
        "  storage:",
        "    size: 50Gi",
        "  bootstrap:",
        "    recovery:",
        "      backup:",
        "        name: app-db-20261208010000",
        "",
      ].join("\n"),
    );
  });

  it("doesn't offer a restore it can't do", () => {
    expect(restoreManifest(run({ status: "failed" }), now)).toBeNull();
    expect(restoreManifest(run({ method: "plugin" }), now)).toBeNull();
    expect(failureText(snap(false, "x").event)).toBe("The snapshot never became ready");
  });
});
