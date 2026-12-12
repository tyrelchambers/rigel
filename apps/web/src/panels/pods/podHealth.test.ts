import { describe, expect, test } from "vitest";
import type { ContainerStatus, Pod } from "./types";
import { summarizePod } from "./podHealth";

const NOW = new Date("2026-06-09T12:00:00Z");

function pod(container: Partial<ContainerStatus>, over: { metadata?: Partial<Pod["metadata"]>; phase?: string } = {}): Pod {
  return {
    metadata: { name: "web-1", namespace: "prod", uid: "u1", creationTimestamp: "2026-06-09T11:59:30Z", ...over.metadata },
    spec: { containers: [{ name: "web" }] },
    status: { phase: over.phase ?? "Running", containerStatuses: [{ name: "web", ready: false, restartCount: 0, ...container }] },
  };
}

const crashing: Partial<ContainerStatus> = {
  restartCount: 7,
  state: { waiting: { reason: "CrashLoopBackOff" } },
  lastState: { terminated: { reason: "OOMKilled", exitCode: 137 } },
};

describe("summarizePod", () => {
  test("ready pods are running", () => {
    expect(summarizePod(pod({ ready: true }), NOW)).toMatchObject({ group: "running", tone: "ok", status: null, problem: null });
  });

  test("a recovered pod is running despite its past crash", () => {
    expect(summarizePod(pod({ ...crashing, ready: true, state: { running: {} } }), NOW).group).toBe("running");
  });

  test("a crash loop explains itself", () => {
    const s = summarizePod(pod(crashing), NOW);
    expect(s).toMatchObject({ group: "attention", tone: "failing", reason: "Keeps crashing, last exit OOMKilled" });
    expect(s.problem?.headline).toBe("Keeps crashing");
    expect(s.problem?.detail).toContain("Last exit was OOMKilled (code 137). 7 restarts so far.");
  });

  test("an image that can't be pulled needs attention", () => {
    const s = summarizePod(pod({ state: { waiting: { reason: "ImagePullBackOff" } } }, { phase: "Pending" }), NOW);
    expect(s).toMatchObject({ group: "attention", reason: "Can't pull its image" });
  });

  test("a new pod is starting up", () => {
    const s = summarizePod(pod({ state: { waiting: { reason: "ContainerCreating" } } }, { phase: "Pending" }), NOW);
    expect(s).toMatchObject({ group: "changing", reason: "Starting up", problem: null });
  });

  test("a pod still not ready after the grace period needs attention", () => {
    const s = summarizePod(pod({}, { metadata: { creationTimestamp: "2026-06-09T11:00:00Z" } }), NOW);
    expect(s).toMatchObject({ group: "attention", status: "Not ready" });
  });

  test("a terminating pod is shutting down even if it is crashing", () => {
    const s = summarizePod(pod(crashing, { metadata: { deletionTimestamp: "2026-06-09T11:59:59Z" } }), NOW);
    expect(s).toMatchObject({ group: "changing", reason: "Shutting down", problem: null });
  });

  test("completed pods are finished", () => {
    expect(summarizePod(pod({}, { phase: "Succeeded" }), NOW)).toMatchObject({ group: "finished", tone: "inactive" });
  });
});
