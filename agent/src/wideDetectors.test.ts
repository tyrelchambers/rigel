import { describe, expect, test } from "vitest";
import {
  detectCertificates, detectDegradedWorkloads, detectFailedJobs, detectHelmReleases, detectNodeTrouble, detectStuckPods,
  firingAlerts, ingestAlertmanager, ALERT_MAX_AGE_MS, type PushedAlert,
} from "./wideDetectors.js";
import { fingerprint } from "./detector.js";

const NOW = Date.parse("2026-06-01T12:00:00Z");
const ago = (ms: number) => new Date(NOW - ms).toISOString();
const MIN = 60_000;

describe("detectStuckPods", () => {
  const pod = (name: string, over: Record<string, unknown>) => ({ metadata: { name, namespace: "web", creationTimestamp: ago(10 * MIN) }, status: { phase: "Pending" }, ...over });
  test("an unschedulable pod is reported with the scheduler's reason", () => {
    const p = pod("api-1", { status: { phase: "Pending", conditions: [{ type: "PodScheduled", status: "False", message: "0/3 nodes are available: 3 Insufficient memory." }] } });
    expect(detectStuckPods({ items: [p] }, NOW)).toEqual([{ incidentKind: "stuckPod", namespace: "web", name: "api-1", reason: "Unschedulable", detail: "0/3 nodes are available: 3 Insufficient memory." }]);
  });
  test("a pod stuck creating is reported; a young or running one is not", () => {
    const stuck = pod("db-0", { status: { phase: "Pending", containerStatuses: [{ state: { waiting: { reason: "ContainerCreating" } } }] } });
    const young = { ...pod("new", {}), metadata: { name: "new", namespace: "web", creationTimestamp: ago(MIN) } };
    const running = pod("ok", { status: { phase: "Running" } });
    const pulling = pod("img", { status: { phase: "Pending", containerStatuses: [{ state: { waiting: { reason: "ImagePullBackOff" } } }] } });
    expect(detectStuckPods({ items: [stuck, young, running, pulling] }, NOW).map((i) => `${i.name}:${i.reason}`)).toEqual(["db-0:StuckStarting"]);
  });
});

describe("detectNodeTrouble", () => {
  test("NotReady and pressure, but not a healthy node", () => {
    const node = (name: string, conds: unknown[]) => ({ metadata: { name }, status: { conditions: conds } });
    const out = detectNodeTrouble({ items: [
      node("n1", [{ type: "Ready", status: "Unknown", message: "Kubelet stopped posting node status." }]),
      node("n2", [{ type: "Ready", status: "True" }, { type: "DiskPressure", status: "True", message: "low on disk" }]),
      node("n3", [{ type: "Ready", status: "True" }, { type: "MemoryPressure", status: "False" }]),
    ] });
    expect(out.map(fingerprint)).toEqual(["nodeNotReady||n1|NotReady", "nodePressure||n2|DiskPressure"]);
  });
});

describe("detectDegradedWorkloads", () => {
  test("short StatefulSets and DaemonSets", () => {
    const out = detectDegradedWorkloads(
      { items: [{ metadata: { name: "redis", namespace: "cache" }, spec: { replicas: 3 }, status: { readyReplicas: 1 } }, { metadata: { name: "ok", namespace: "cache" }, spec: { replicas: 1 }, status: { readyReplicas: 1 } }, { metadata: { name: "zero", namespace: "cache" }, spec: { replicas: 0 }, status: {} }] },
      { items: [{ metadata: { name: "cni", namespace: "kube-system" }, status: { desiredNumberScheduled: 4, numberReady: 3 } }] },
    );
    expect(out).toEqual([
      { incidentKind: "degradedWorkload", namespace: "cache", name: "redis", reason: "StatefulSetDegraded", detail: "1/3 ready" },
      { incidentKind: "degradedWorkload", namespace: "kube-system", name: "cni", reason: "DaemonSetDegraded", detail: "3/4 ready" },
    ]);
  });
});

describe("detectFailedJobs", () => {
  const job = (name: string, type: "Failed" | "Complete", at: string, cron?: string, labels?: Record<string, string>) => ({
    metadata: { name, namespace: "data", labels, ownerReferences: cron ? [{ kind: "CronJob", name: cron }] : [] },
    status: { conditions: [{ type, status: "True", lastTransitionTime: at, message: type === "Failed" ? "BackoffLimitExceeded" : "" }] },
  });
  test("a recent failure is reported; an old one is not", () => {
    const out = detectFailedJobs({ items: [job("migrate", "Failed", ago(30 * MIN)), job("old", "Failed", ago(24 * 60 * MIN))] }, NOW);
    expect(out).toEqual([{ incidentKind: "failedJob", namespace: "data", name: "migrate", reason: "JobFailed", detail: "BackoffLimitExceeded" }]);
  });
  test("a CronJob's runs share one incident that clears when a later run succeeds", () => {
    const failing = [job("backup-1", "Complete", ago(120 * MIN), "backup"), job("backup-2", "Failed", ago(60 * MIN), "backup")];
    expect(detectFailedJobs({ items: failing }, NOW).map((i) => i.name)).toEqual(["backup"]);
    expect(detectFailedJobs({ items: [...failing, job("backup-3", "Complete", ago(5 * MIN), "backup")] }, NOW)).toEqual([]);
  });
  test("the assistant's own fix runners are never reported", () => {
    expect(detectFailedJobs({ items: [job("rigel-fix-x", "Failed", ago(MIN), undefined, { "rigel.dev/fix": "true" })] }, NOW)).toEqual([]);
  });
});

describe("detectCertificates", () => {
  const cert = (name: string, status: Record<string, unknown>) => ({ metadata: { name, namespace: "web", creationTimestamp: ago(60 * MIN) }, status });
  test("a certificate that won't issue, after a grace period", () => {
    const stuck = cert("site-tls", { conditions: [{ type: "Ready", status: "False", lastTransitionTime: ago(30 * MIN), message: "Issuing certificate as Secret does not exist" }] });
    const issuing = cert("new-tls", { conditions: [{ type: "Ready", status: "False", lastTransitionTime: ago(2 * MIN) }] });
    expect(detectCertificates({ items: [stuck, issuing] }, NOW).map(fingerprint)).toEqual(["certificateNotReady|web|site-tls|NotIssued"]);
  });
  test("a ready certificate close to expiry", () => {
    const soon = cert("api-tls", { conditions: [{ type: "Ready", status: "True" }], notAfter: new Date(NOW + 2 * 24 * 3_600_000).toISOString() });
    const fine = cert("ok-tls", { conditions: [{ type: "Ready", status: "True" }], notAfter: new Date(NOW + 60 * 24 * 3_600_000).toISOString() });
    expect(detectCertificates({ items: [soon, fine] }, NOW).map(fingerprint)).toEqual(["certificateNotReady|web|api-tls|ExpiringSoon"]);
  });
});

describe("detectHelmReleases", () => {
  test("a failed release and one stuck pending, but not an operation in progress", () => {
    const out = detectHelmReleases([
      { name: "api", namespace: "web", status: "failed", chart: "api-1.2.0", revision: "7", updated: "2026-06-01 11:00:00.1 +0000 UTC" },
      { name: "db", namespace: "data", status: "pending-upgrade", chart: "pg-3.0.0", updated: "2026-06-01 11:00:00.1 +0000 UTC" },
      { name: "new", namespace: "web", status: "pending-install", chart: "x-1", updated: "2026-06-01 11:58:00.1 +0000 UTC" },
    ], NOW);
    expect(out.map(fingerprint)).toEqual(["helmRelease|web|api|Failed", "helmRelease|data|db|StuckPending"]);
    expect(detectHelmReleases(null, NOW)).toEqual([]);
  });
});

describe("Alertmanager", () => {
  const payload = (status: string, name = "KubePodCrashLooping") => ({ alerts: [{ status, labels: { alertname: name, namespace: "web", pod: "api-1", severity: "warning" }, annotations: { summary: "Pod is crash looping." } }] });
  test("a firing alert becomes an incident and a resolved one clears it", () => {
    const store = new Map<string, PushedAlert>();
    expect(ingestAlertmanager(store, payload("firing"), NOW)).toBe(1);
    expect(firingAlerts(store, NOW)).toEqual([{ incidentKind: "alert", namespace: "web", name: "KubePodCrashLooping", reason: "KubePodCrashLooping:api-1", detail: "warning: Pod is crash looping." }]);
    ingestAlertmanager(store, payload("resolved"), NOW + 1000);
    expect(firingAlerts(store, NOW + 1000)).toEqual([]);
  });
  test("pipeline heartbeats are ignored, stale alerts expire, junk is harmless", () => {
    const store = new Map<string, PushedAlert>();
    expect(ingestAlertmanager(store, payload("firing", "Watchdog"), NOW)).toBe(0);
    expect(ingestAlertmanager(store, "nonsense", NOW)).toBe(0);
    ingestAlertmanager(store, payload("firing"), NOW);
    expect(firingAlerts(store, NOW + ALERT_MAX_AGE_MS + 1)).toEqual([]);
  });
});
