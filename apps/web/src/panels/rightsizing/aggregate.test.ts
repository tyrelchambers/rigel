import { describe, test, expect } from "vitest";
import {
  containerResources,
  windowStatsFromUsage,
  buildRightSizing,
  type UsageRow,
  type WorkloadObject,
} from "./aggregate";

const MiB = 1024 * 1024;

describe("containerResources", () => {
  test("parses requests/limits into cores/bytes", () => {
    const r = containerResources({
      name: "web",
      resources: {
        requests: { cpu: "250m", memory: "256Mi" },
        limits: { cpu: "1", memory: "1Gi" },
      },
    });
    expect(r).toEqual({
      container: "web",
      cpuRequest: 0.25,
      cpuLimit: 1,
      memRequest: 256 * MiB,
      memLimit: 1024 * MiB,
    });
  });
  test("missing values → undefined", () => {
    const r = containerResources({ name: "web" });
    expect(r.cpuRequest).toBeUndefined();
    expect(r.memLimit).toBeUndefined();
  });
});

const MiB2 = MiB;

function deployment(name: string, over: Partial<WorkloadObject["metadata"]> = {}, replicas?: number): WorkloadObject {
  return {
    metadata: { name, namespace: "default", ...over },
    spec: {
      replicas,
      template: {
        spec: {
          containers: [
            { name: "web", resources: { requests: { cpu: "250m", memory: "1Gi" }, limits: { cpu: "1", memory: "2Gi" } } },
          ],
        },
      },
    },
  };
}

const usage = (pod: string, memTypical = 100 * MiB2): UsageRow => ({
  namespace: "default",
  pod,
  container: "web",
  cpuPeak: 0.2,
  cpuTypical: 0.05,
  memPeak: 200 * MiB2,
  memTypical,
  hoursCovered: 720,
});

const stats = (rows: UsageRow[]) => (ns: string, kind: Parameters<typeof windowStatsFromUsage>[2], w: string, c: string) =>
  windowStatsFromUsage(rows, ns, kind, w, c);

describe("buildRightSizing", () => {
  test("builds one row per workload with verdicts", () => {
    const rows = buildRightSizing({ deployments: { web: deployment("web") } }, stats([]));
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ kind: "deployment", name: "web", worst: "insufficientData", replicas: 1 });
  });

  test("skips workloads with no containers", () => {
    const store = { deployments: { empty: { metadata: { name: "empty", namespace: "default" } } } };
    expect(buildRightSizing(store, stats([]))).toHaveLength(0);
  });

  test("does not mix up workloads whose names share a prefix", () => {
    const store = { deployments: { api: deployment("api"), gw: deployment("api-gateway") } };
    const rows = buildRightSizing(store, stats([usage("api-gateway-7c9fd8b6-x2kqz", 900 * MiB2)]));
    expect(rows.find((r) => r.name === "api")!.containers[0].hoursCovered).toBe(0);
    expect(rows.find((r) => r.name === "api-gateway")!.containers[0].memTypical).toBe(900 * MiB2);
  });

  test("multiplies what could be freed by the replica count", () => {
    const rows = buildRightSizing({ deployments: { web: deployment("web", {}, 3) } }, stats([usage("web-7c9fd8b6-x2kqz")]));
    expect(rows[0].reclaimableMemBytes).toBe(3 * (1024 - 100) * MiB2);
    expect(rows[0].reclaimableCpuCores).toBeCloseTo(3 * 0.2);
  });

  test("never lowers memory for a container that was killed for running out", () => {
    const store = {
      deployments: { web: deployment("web") },
      pods: {
        p: {
          metadata: { name: "web-7c9fd8b6-x2kqz", namespace: "default" },
          status: { containerStatuses: [{ name: "web", lastState: { terminated: { reason: "OOMKilled" } } }] },
        },
      },
    };
    const [row] = buildRightSizing(store, stats([usage("web-7c9fd8b6-x2kqz")]));
    expect(row.worst).toBe("atRisk");
    expect(row.containers[0].changes).toEqual({ memLimit: 3 * 1024 * MiB2 });
  });

  test("reads safety margins from the workload, then its namespace", () => {
    const store = {
      deployments: {
        a: deployment("a", { annotations: { "rigel.dev/memory-margin": "2" } }),
        b: deployment("b"),
      },
      namespaces: { default: { metadata: { name: "default", annotations: { "rigel.dev/cpu-margin": "3" } } } },
    };
    const rows = buildRightSizing(store, stats([]));
    expect(rows.find((r) => r.name === "a")).toMatchObject({ margins: { cpu: 1.5, memory: 2 }, marginsSource: "workload" });
    expect(rows.find((r) => r.name === "b")).toMatchObject({ margins: { cpu: 3, memory: 1.2 }, marginsSource: "namespace" });
  });

  test("ignores margins outside 1 to 10", () => {
    const store = { deployments: { a: deployment("a", { annotations: { "rigel.dev/cpu-margin": "0.5" } }) } };
    expect(buildRightSizing(store, stats([]))[0].marginsSource).toBe("default");
  });

  test("notes the GitOps source a workload is linked to", () => {
    const store = { deployments: { a: deployment("a", { annotations: { "rigel.dev/source-repo": "infra" } }) } };
    expect(buildRightSizing(store, stats([]))[0].linkedSource).toBe("infra");
  });
});
