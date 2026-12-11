import { describe, expect, test } from "vitest";
import type { Pod } from "../pods/types";
import type { Service } from "./types";
import { summarizeService, type ServiceContext } from "./serviceHealth";

const NOW = new Date("2026-06-09T12:00:00Z");

function service(spec: Service["spec"] = {}, created = "2026-01-01T00:00:00Z"): Service {
  return {
    metadata: { name: "web", namespace: "prod", uid: "u1", creationTimestamp: created },
    spec: { selector: { app: "web" }, ports: [{ port: 80 }], ...spec },
  };
}

function pod(name: string, ready: boolean, over: { crash?: boolean; created?: string } = {}): Pod {
  return {
    metadata: { name, namespace: "prod", uid: name, labels: { app: "web" }, creationTimestamp: over.created ?? "2026-06-09T11:59:30Z" },
    spec: { containers: [] },
    status: {
      phase: "Running",
      containerStatuses: [
        { name: "web", ready, restartCount: 0, ...(over.crash ? { state: { waiting: { reason: "CrashLoopBackOff" } } } : {}) },
      ],
    },
  };
}

const workload = (name: string, replicas?: number) => ({
  metadata: { name, namespace: "prod", uid: name },
  spec: { replicas, template: { metadata: { labels: { app: "web" } } } },
});

function run(svc: Service, context: Partial<ServiceContext>) {
  return summarizeService(svc, { pods: [], deployments: [], statefulsets: [], daemonsets: [], ...context }, NOW);
}

describe("summarizeService", () => {
  test("working with at least one ready pod", () => {
    const s = run(service(), { pods: [pod("a", true), pod("b", false, { crash: true })] });
    expect(s).toMatchObject({ group: "working", tone: "ok", ready: 1, problem: null });
    expect(s.pods?.map((p) => p.pod.metadata.name)).toEqual(["b", "a"]);
  });

  test("no ready pods needs attention and says why", () => {
    const s = run(service(), { pods: [pod("a", false, { crash: true }), pod("b", false, { crash: true })] });
    expect(s).toMatchObject({ group: "attention", reason: "None of its 2 pods are ready" });
    expect(s.problem?.detail).toBe("Requests to this service fail until a pod is ready. a: Keeps crashing.");
  });

  test("pods that are still coming up are starting", () => {
    expect(run(service(), { pods: [pod("a", false)] })).toMatchObject({ group: "starting", reason: "Its pods are starting up" });
  });

  test("scaled to 0 on purpose is not a problem", () => {
    const s = run(service(), { deployments: [workload("web", 0)] });
    expect(s).toMatchObject({ group: "idle", tone: "inactive", reason: "web is scaled to 0", problem: null });
  });

  test("no pods when there should be needs attention", () => {
    expect(run(service(), { deployments: [workload("web", 2)] })).toMatchObject({ group: "attention", reason: "web has no pods" });
    expect(run(service(), { daemonsets: [workload("agent")] }).group).toBe("attention");
  });

  test("a selector that matches nothing needs attention", () => {
    expect(run(service(), {}).reason).toBe("No pods match its selector");
  });

  test("owners in other namespaces don't count", () => {
    const elsewhere = { ...workload("web", 0), metadata: { name: "web", namespace: "dev", uid: "x" } };
    expect(run(service(), { deployments: [elsewhere] }).owners).toEqual([]);
  });

  test("a service without a selector isn't judged by pods", () => {
    expect(run(service({ selector: undefined }), {})).toMatchObject({ group: "working", pods: null });
  });

  test("nothing is reported before pods have loaded", () => {
    expect(run(service(), { pods: undefined })).toMatchObject({ group: "working", pods: null });
  });

  test("a load balancer waits briefly for its address, then needs attention", () => {
    const pods = [pod("a", true)];
    expect(run(service({ type: "LoadBalancer" }, "2026-06-09T11:58:00Z"), { pods })).toMatchObject({ group: "starting" });
    expect(run(service({ type: "LoadBalancer" }), { pods })).toMatchObject({ group: "attention", reason: "No external address" });
  });
});
