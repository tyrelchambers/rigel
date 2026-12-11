import { describe, expect, test } from "vitest";
import type { Deployment } from "./types";
import type { ContainerStatus, Pod } from "../pods/types";
import { summarizeDeployment } from "./deploymentHealth";

const NOW = new Date("2026-06-09T12:00:00Z");

function dep(spec: Deployment["spec"], status: Deployment["status"]): Deployment {
  return {
    metadata: { name: "web", namespace: "prod", uid: "u1" },
    spec: { selector: { matchLabels: { app: "web" } }, ...spec },
    status,
  };
}

function pod(name: string, container: Partial<ContainerStatus>, over: Partial<Pod["metadata"]> = {}): Pod {
  return {
    metadata: { name, namespace: "prod", uid: name, labels: { app: "web" }, creationTimestamp: "2026-06-09T11:59:30Z", ...over },
    spec: { containers: [{ name: "web" }] },
    status: { phase: "Running", containerStatuses: [{ name: "web", ready: false, restartCount: 0, ...container }] },
  };
}

const ok = (name: string) => pod(name, { ready: true });
const crashing = (name: string) =>
  pod(name, {
    restartCount: 7,
    state: { waiting: { reason: "CrashLoopBackOff" } },
    lastState: { terminated: { reason: "OOMKilled", exitCode: 137 } },
  });

describe("summarizeDeployment", () => {
  test("healthy when every replica is updated and ready", () => {
    const s = summarizeDeployment(dep({ replicas: 1 }, { readyReplicas: 1, updatedReplicas: 1 }), [ok("a")], NOW);
    expect(s).toMatchObject({ group: "healthy", tone: "ok", status: null, reason: null, problem: null, failing: 0 });
  });

  test("crashing pods need attention and explain themselves", () => {
    const s = summarizeDeployment(
      dep({ replicas: 3 }, { readyReplicas: 1, updatedReplicas: 3 }),
      [ok("m"), crashing("x"), crashing("p")],
      NOW,
    );
    expect(s.group).toBe("attention");
    expect(s.reason).toBe("2 of 3 pods keep crashing, last exit OOMKilled");
    expect(s.problem?.headline).toBe("2 of 3 pods keep crashing");
    expect(s.problem?.detail).toContain("Last exit was OOMKilled (code 137). 14 restarts so far.");
    expect(s.pods.map((p) => [p.pod.metadata.name, p.tone])).toEqual([["p", "failing"], ["x", "failing"], ["m", "ok"]]);
  });

  test("one crashing pod reads in the singular", () => {
    const s = summarizeDeployment(dep({ replicas: 2 }, { readyReplicas: 1, updatedReplicas: 2 }), [ok("a"), crashing("b")], NOW);
    expect(s.problem?.headline).toBe("1 of 2 pods keeps crashing");
  });

  test("leftover failed pods do not flag a fully ready deployment", () => {
    const s = summarizeDeployment(dep({ replicas: 1 }, { readyReplicas: 1, updatedReplicas: 1 }), [ok("a"), crashing("b")], NOW);
    expect(s.group).toBe("healthy");
  });

  test("terminating pods are ignored", () => {
    const gone = { ...crashing("b"), metadata: { ...crashing("b").metadata, deletionTimestamp: "2026-06-09T11:59:59Z" } };
    const s = summarizeDeployment(dep({ replicas: 2 }, { readyReplicas: 1, updatedReplicas: 2 }), [ok("a"), gone], NOW);
    expect(s.group).toBe("rolling");
    expect(s.pods).toHaveLength(1);
  });

  test("an error the issue rules don't cover still needs attention", () => {
    const bad = pod("a", { state: { waiting: { reason: "CreateContainerConfigError", message: 'secret "db" not found' } } });
    const s = summarizeDeployment(dep({ replicas: 1 }, { readyReplicas: 0, updatedReplicas: 1 }), [bad], NOW);
    expect(s.problem?.headline).toBe("1 of 1 pods can't start");
    expect(s.problem?.detail).toBe('secret "db" not found.');
  });

  test("a rollout with no errors is rolling out", () => {
    const s = summarizeDeployment(dep({ replicas: 4 }, { readyReplicas: 4, updatedReplicas: 2 }), [], NOW);
    expect(s).toMatchObject({ group: "rolling", reason: "2 of 4 pods on the new version" });
  });

  test("freshly scaled pods are rolling out, not a problem", () => {
    const conditions = [{ type: "Progressing", status: "True", reason: "NewReplicaSetAvailable" }];
    const s = summarizeDeployment(
      dep({ replicas: 2 }, { readyReplicas: 1, updatedReplicas: 2, conditions }),
      [ok("a"), pod("b", {})],
      NOW,
    );
    expect(s).toMatchObject({ group: "rolling", reason: "1 of 2 pods ready" });
  });

  test("a pod unready past the grace period needs attention", () => {
    const conditions = [{ type: "Progressing", status: "True", reason: "NewReplicaSetAvailable" }];
    const s = summarizeDeployment(
      dep({ replicas: 2 }, { readyReplicas: 1, updatedReplicas: 2, conditions }),
      [ok("a"), pod("b", {}, { creationTimestamp: "2026-06-09T11:00:00Z" })],
      NOW,
    );
    expect(s.group).toBe("attention");
    expect(s.problem?.headline).toBe("1 of 2 pods isn't ready");
  });

  test("an exceeded progress deadline needs attention", () => {
    const conditions = [{ type: "Progressing", status: "False", reason: "ProgressDeadlineExceeded", message: "timed out" }];
    const s = summarizeDeployment(dep({ replicas: 2 }, { readyReplicas: 0, updatedReplicas: 2, conditions }), [], NOW);
    expect(s.group).toBe("attention");
    expect(s.problem?.detail).toBe("timed out.");
  });

  test("paused and scaled to 0 share a group", () => {
    expect(summarizeDeployment(dep({ replicas: 1, paused: true }, { readyReplicas: 1, updatedReplicas: 1 }), [], NOW)).toMatchObject({
      group: "paused",
      status: "Paused",
    });
    expect(summarizeDeployment(dep({ replicas: 0 }, {}), [crashing("a")], NOW)).toMatchObject({ group: "paused", status: "Scaled to 0" });
  });

  test("a paused deployment with crashing pods still needs attention", () => {
    const s = summarizeDeployment(dep({ replicas: 1, paused: true }, { readyReplicas: 0, updatedReplicas: 1 }), [crashing("a")], NOW);
    expect(s.group).toBe("attention");
  });
});
