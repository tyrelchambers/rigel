import { describe, expect, test } from "vitest";
import type { Node, NodeCondition } from "./types";
import { conditionHealthy, summarizeNode } from "./nodeHealth";

function node(conditions: NodeCondition[], spec: Node["spec"] = {}): Node {
  return { metadata: { name: "n1" }, spec, status: { conditions } };
}

const ready: NodeCondition = { type: "Ready", status: "True" };

describe("summarizeNode", () => {
  test("ready nodes are fine", () => {
    expect(summarizeNode(node([ready]))).toMatchObject({ group: "ready", tone: "ok", status: null });
  });

  test("a node that isn't ready needs attention", () => {
    const s = summarizeNode(node([{ type: "Ready", status: "Unknown", message: "Kubelet stopped posting node status." }]));
    expect(s).toMatchObject({ group: "attention", status: "Not ready" });
    expect(s.problem?.detail).toContain("Kubelet stopped posting node status.");
  });

  test("pressure needs attention and says what it means", () => {
    const s = summarizeNode(node([ready, { type: "MemoryPressure", status: "True" }, { type: "DiskPressure", status: "True" }]));
    expect(s).toMatchObject({ group: "attention", status: "Memory pressure", reason: "Memory pressure, Disk pressure" });
    expect(s.problem?.detail).toContain("evicting pods");
  });

  test("a cordoned node isn't taking new pods, and says since when", () => {
    const s = summarizeNode(
      node([ready], { unschedulable: true, taints: [{ key: "node.kubernetes.io/unschedulable", effect: "NoSchedule", timeAdded: new Date(Date.now() - 3 * 86400_000).toISOString() }] }),
    );
    expect(s).toMatchObject({ group: "cordoned", tone: "paused", reason: "Cordoned 3 days ago" });
  });
});

describe("conditionHealthy", () => {
  test("Ready must be true; pressure must not be", () => {
    expect(conditionHealthy(ready)).toBe(true);
    expect(conditionHealthy({ type: "Ready", status: "False" })).toBe(false);
    expect(conditionHealthy({ type: "DiskPressure", status: "False" })).toBe(true);
    expect(conditionHealthy({ type: "DiskPressure", status: "True" })).toBe(false);
  });
});
