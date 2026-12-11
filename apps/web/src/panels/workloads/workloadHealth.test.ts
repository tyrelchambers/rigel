import { describe, expect, test } from "vitest";
import type { Pod } from "../pods/types";
import type { CronJob, DaemonSet, Job, StatefulSet } from "./types";
import { cronJobRuns, nextRun, scheduleInWords, summarizeWorkload } from "./workloadHealth";

const NOW = new Date("2026-06-09T12:00:00Z");

const sts = (replicas: number, ready: number): StatefulSet => ({
  metadata: { name: "db", namespace: "data", uid: "s1" },
  spec: { replicas, selector: { matchLabels: { app: "db" } } },
  status: { replicas, readyReplicas: ready },
});

function pod(name: string, ready: boolean, crash = false): Pod {
  return {
    metadata: { name, namespace: "data", uid: name, labels: { app: "db" }, creationTimestamp: "2026-06-09T11:59:00Z" },
    spec: { containers: [] },
    status: {
      phase: "Running",
      containerStatuses: [{ name: "db", ready, restartCount: crash ? 4 : 0, ...(crash ? { state: { waiting: { reason: "CrashLoopBackOff" } } } : {}) }],
    },
  };
}

function job(name: string, over: Partial<Job> = {}, owner?: string): Job {
  return {
    metadata: {
      name,
      namespace: "data",
      uid: name,
      creationTimestamp: over.status?.startTime ?? "2026-06-09T02:00:00Z",
      ...(owner ? { ownerReferences: [{ kind: "CronJob", name: owner }] } : {}),
    },
    spec: { completions: 1, backoffLimit: 6, selector: { matchLabels: { job: name } } },
    ...over,
  };
}

const failed = (name: string, at: string, owner?: string) =>
  job(name, { status: { startTime: at, failed: 1, conditions: [{ type: "Failed", status: "True", message: "BackoffLimitExceeded" }] } }, owner);
const done = (name: string, at: string, owner?: string) =>
  job(name, { status: { startTime: at, completionTime: "2026-06-09T02:03:12Z", succeeded: 1, conditions: [{ type: "Complete", status: "True" }] } }, owner);

const cron = (over: Partial<CronJob["spec"]> = {}): CronJob => ({
  metadata: { name: "nightly", namespace: "data", uid: "c1" },
  spec: { schedule: "0 2 * * *", timeZone: "UTC", ...over },
});

describe("summarizeWorkload — StatefulSets and DaemonSets", () => {
  test("healthy when every replica is ready", () => {
    expect(summarizeWorkload(sts(2, 2), "statefulsets", [pod("db-0", true), pod("db-1", true)], [], NOW)).toMatchObject({ group: "healthy" });
  });

  test("a crashing pod needs attention", () => {
    const s = summarizeWorkload(sts(2, 1), "statefulsets", [pod("db-0", true), pod("db-1", false, true)], [], NOW);
    expect(s).toMatchObject({ group: "attention", reason: "1 of 2 pods keeps crashing" });
    expect(s.pods.map((p) => p.tone)).toEqual(["failing", "ok"]);
  });

  test("starting pods are in progress", () => {
    expect(summarizeWorkload(sts(2, 1), "statefulsets", [pod("db-0", true), pod("db-1", false)], [], NOW).reason).toBe("1 of 2 pods ready");
  });

  test("scaled to 0 is paused", () => {
    expect(summarizeWorkload(sts(0, 0), "statefulsets", [], [], NOW)).toMatchObject({ group: "paused", reason: "Scaled to 0" });
  });

  test("a DaemonSet counts nodes", () => {
    const ds: DaemonSet = { metadata: { name: "agent", namespace: "data" }, spec: { selector: { matchLabels: { app: "db" } } }, status: { desiredNumberScheduled: 3, numberReady: 2 } };
    expect(summarizeWorkload(ds, "daemonsets", [], [], NOW).reason).toBe("2 of 3 nodes ready");
  });
});

describe("summarizeWorkload — Jobs", () => {
  test("a failed job needs attention", () => {
    expect(summarizeWorkload(failed("migrate", "2026-06-09T02:00:00Z"), "jobs", [], [], NOW)).toMatchObject({ group: "attention", reason: "BackoffLimitExceeded" });
  });

  test("a completed job is finished, with how long it took", () => {
    expect(summarizeWorkload(done("migrate", "2026-06-09T02:00:00Z"), "jobs", [], [], NOW).reason).toMatch(/^Completed .* ago, succeeded in 3 minutes$/);
  });

  test("a running job is in progress", () => {
    const running = job("reindex", { status: { startTime: "2026-06-09T11:56:00Z", active: 1 } });
    expect(summarizeWorkload(running, "jobs", [], [], NOW)).toMatchObject({ group: "progress", reason: "Running for 4 minutes" });
  });
});

describe("summarizeWorkload — CronJobs", () => {
  test("judges by its latest finished run", () => {
    const jobs = [done("nightly-1", "2026-06-08T02:00:00Z", "nightly"), failed("nightly-2", "2026-06-09T02:00:00Z", "nightly")];
    const s = summarizeWorkload(cron(), "cronjobs", [], jobs, NOW);
    expect(s).toMatchObject({ group: "attention", status: "Last run failed" });
    expect(s.runs.map((r) => r.metadata.name)).toEqual(["nightly-2", "nightly-1"]);
  });

  test("healthy after a successful run", () => {
    expect(summarizeWorkload(cron(), "cronjobs", [], [done("nightly-1", "2026-06-09T02:00:00Z", "nightly")], NOW).group).toBe("healthy");
  });

  test("suspended is paused", () => {
    expect(summarizeWorkload(cron({ suspend: true }), "cronjobs", [], [], NOW)).toMatchObject({ group: "paused", reason: "Suspended" });
  });

  test("only counts its own runs", () => {
    expect(cronJobRuns(cron(), [done("other-1", "2026-06-09T02:00:00Z", "other")])).toEqual([]);
  });
});

describe("schedules", () => {
  test("in words", () => {
    expect(scheduleInWords("0 3 * * 1")).toBe("At 03:00 AM, only on Monday");
    expect(scheduleInWords("not a schedule")).toBe("not a schedule");
  });

  test("next run in its time zone", () => {
    expect(nextRun(cron(), NOW)?.toISOString()).toBe("2026-06-10T02:00:00.000Z");
    expect(nextRun(cron({ suspend: true }), NOW)).toBeNull();
  });
});
