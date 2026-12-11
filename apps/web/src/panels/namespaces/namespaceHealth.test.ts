import { describe, expect, it } from "vitest";
import type { Pod } from "@/panels/pods/types";
import type { Namespace, ResourceQuota } from "./types";
import { quotaLines, summarizeNamespace } from "./namespaceHealth";

const now = new Date("2026-06-09T12:00:00Z");

function ns(name: string, metadata: Partial<Namespace["metadata"]> = {}, phase?: string): Namespace {
  return { metadata: { name, uid: name, ...metadata }, status: phase ? { phase } : undefined };
}

function crashingPod(name: string, namespace: string): Pod {
  return {
    metadata: { name, namespace, uid: name, creationTimestamp: "2026-06-09T10:00:00Z" },
    spec: { containers: [{ name: "c" }] },
    status: {
      phase: "Running",
      containerStatuses: [{ name: "c", ready: false, restartCount: 7, state: { waiting: { reason: "CrashLoopBackOff" } } }],
    },
  } as Pod;
}

describe("summarizeNamespace", () => {
  it("is healthy with nothing wrong inside", () => {
    expect(summarizeNamespace(ns("prod"), [], [], now).group).toBe("healthy");
  });

  it("puts kube-system in the system group", () => {
    expect(summarizeNamespace(ns("kube-system"), [], [], now).group).toBe("system");
  });

  it("needs attention when a pod inside is failing, and names it", () => {
    const s = summarizeNamespace(ns("prod"), [], [crashingPod("api-1", "prod"), crashingPod("other", "dev")], now);
    expect(s.group).toBe("attention");
    expect(s.problems.map((p) => p.name)).toEqual(["api-1"]);
    expect(s.problem?.headline).toBe("api-1 needs attention");
  });

  it("flags a namespace stuck deleting with its finalizers", () => {
    const s = summarizeNamespace(
      ns("old", { deletionTimestamp: "2026-06-09T11:00:00Z", finalizers: ["kubernetes"] }, "Terminating"),
      [],
      [],
      now,
    );
    expect(s.group).toBe("stuck");
    expect(s.status).toBe("Stuck deleting");
    expect(s.reason).toContain("waiting on kubernetes");
  });

  it("treats a fresh delete as in progress", () => {
    const s = summarizeNamespace(ns("old", { deletionTimestamp: "2026-06-09T11:58:00Z" }, "Terminating"), [], [], now);
    expect(s.status).toBe("Deleting");
    expect(s.tone).toBe("progressing");
    expect(s.problem).toBeNull();
  });
});

describe("quotaLines", () => {
  const quota = (hard: Record<string, string>, used: Record<string, string>): ResourceQuota => ({
    metadata: { name: "q" },
    status: { hard, used },
  });

  it("reports usage against the quota", () => {
    const lines = quotaLines([quota({ "requests.memory": "8Gi", pods: "20" }, { "requests.memory": "6Gi", pods: "5" })]);
    expect(lines).toEqual([
      { label: "Memory reserved", value: "6.0 GiB of 8.0 GiB", fraction: 0.75 },
      { label: "Pods", value: "5 of 20", fraction: 0.25 },
    ]);
  });

  it("keeps the tightest of several quotas", () => {
    const lines = quotaLines([quota({ pods: "20" }, { pods: "5" }), quota({ pods: "10" }, { pods: "5" })]);
    expect(lines).toEqual([{ label: "Pods", value: "5 of 10", fraction: 0.5 }]);
  });

  it("is empty without quotas", () => {
    expect(quotaLines([])).toEqual([]);
  });
});
