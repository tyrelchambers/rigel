import { describe, expect, test } from "vitest";
import { analyzeContainer, summarizeWorkload } from "./displayHelper";
import type { ContainerResources, WindowStats } from "./types";
import { resourceChange, summarizeFit } from "./workloadFit";

const MiB = 1024 ** 2;
const GiB = 1024 ** 3;

function container(name: string, current: Partial<ContainerResources>, stats: Partial<WindowStats>, oomKilled = false) {
  return analyzeContainer(
    { container: name, ...current },
    { container: name, cpuPeak: 0.1, cpuTypical: 0.05, memPeak: 100 * MiB, memTypical: 80 * MiB, hoursCovered: 720, ...stats },
    { margins: { cpu: 1.5, memory: 1.2 }, oomKilled },
  );
}

const sized = { cpuRequest: 0.05, cpuLimit: 0.5, memRequest: 100 * MiB, memLimit: 400 * MiB };
const workload = (...containers: ReturnType<typeof container>[]) =>
  summarizeWorkload(
    { kind: "deployment", name: "web", namespace: "prod", replicas: 1, margins: { cpu: 1.5, memory: 1.2 }, marginsSource: "default", linkedSource: null },
    containers,
  );

describe("summarizeFit", () => {
  test("right size has nothing to say", () => {
    expect(summarizeFit(workload(container("app", sized, {})))).toMatchObject({ group: "ok", tone: "ok", status: null, reason: null });
  });

  test("close to the memory limit is a problem with a way out", () => {
    const s = summarizeFit(workload(container("app", sized, { memPeak: 384 * MiB })));
    expect(s).toMatchObject({ group: "atRisk", tone: "failing", reason: "Memory peaks at 96% of its limit" });
    expect(s.problem?.detail).toContain("Raising the limit to 480 MiB");
  });

  test("at or over the limit says so instead of a percentage", () => {
    expect(summarizeFit(workload(container("app", sized, { cpuPeak: 0.5 }))).reason).toBe("CPU reaches its limit");
  });

  test("missing settings are named, and merged when both are missing", () => {
    const reason = (missing: Partial<ContainerResources>) => summarizeFit(workload(container("app", { ...sized, ...missing }, {}))).reason;
    expect(reason({ memLimit: undefined })).toBe("No memory limit set");
    expect(reason({ cpuRequest: undefined, memLimit: undefined })).toBe("No CPU request or memory limit set");
    expect(reason({ cpuRequest: undefined, memRequest: undefined, cpuLimit: undefined, memLimit: undefined })).toBe("No requests or limits set");
  });

  test("reserving too much names the resource it wastes", () => {
    const memory = container("app", { ...sized, memRequest: 2 * GiB, memLimit: 4 * GiB }, {});
    expect(summarizeFit(workload(memory)).reason).toBe("Uses 80 MiB of the 2.0 GiB it reserves");
    const cpu = container("app", { ...sized, cpuRequest: 1, cpuLimit: 2 }, {});
    expect(summarizeFit(workload(cpu)).reason).toBe("Uses 50m of the 1.00 CPU it reserves");
  });

  test("gathering data counts the hours", () => {
    expect(summarizeFit(workload(container("app", sized, { hoursCovered: 6 }))).reason).toBe("6 of 24 hours collected");
  });

  test("a possible saving waits for a week", () => {
    const early = container("app", { ...sized, memRequest: 2 * GiB, memLimit: 4 * GiB }, { hoursCovered: 50 });
    expect(summarizeFit(workload(early))).toMatchObject({ group: "insufficientData", reason: "Could reserve less, 2 of 7 days collected" });
  });

  test("an OOM kill says so", () => {
    const s = summarizeFit(workload(container("app", sized, {}, true)));
    expect(s).toMatchObject({ status: "Ran out of memory", reason: "Killed for running out of memory" });
    expect(s.problem?.detail).toContain("Kubernetes stopped it for going over its 400 MiB limit. Raising the limit to 600 MiB");
  });

  test("with several containers it names the one that matters", () => {
    const s = summarizeFit(workload(container("app", sized, {}), container("proxy", sized, { memPeak: 384 * MiB })));
    expect(s.reason).toBe("proxy: Memory peaks at 96% of its limit");
  });
});

describe("resourceChange", () => {
  test("shows the change for what is wasted", () => {
    const w = workload(container("app", { ...sized, memRequest: 2 * GiB, memLimit: 4 * GiB }, {}));
    expect(resourceChange(w, "memory")).toEqual({ label: "Memory", now: "2.0 GiB", suggested: "80 MiB" });
    expect(resourceChange(w, "cpu")).toEqual({ label: "CPU", now: "50m", suggested: null });
  });

  test("close to the limit shows the limit", () => {
    const w = workload(container("app", sized, { memPeak: 384 * MiB }));
    expect(resourceChange(w, "memory")).toEqual({ label: "Memory limit", now: "400 MiB", suggested: "480 MiB" });
  });

  test("missing values show as none", () => {
    const w = workload(container("app", { cpuLimit: 1, memLimit: 400 * MiB, cpuRequest: 0.1 }, {}));
    expect(resourceChange(w, "memory")).toEqual({ label: "Memory", now: "none", suggested: "80 MiB" });
  });

  test("a missing limit is shown as the limit", () => {
    const w = workload(container("app", { ...sized, memLimit: undefined }, {}));
    expect(resourceChange(w, "memory")).toEqual({ label: "Memory limit", now: "none", suggested: "120 MiB" });
  });

  test("right size suggests nothing", () => {
    expect(resourceChange(workload(container("app", sized, {})), "memory").suggested).toBeNull();
  });

  test("adds up containers", () => {
    const w = workload(container("a", sized, {}), container("b", sized, {}));
    expect(resourceChange(w, "memory").now).toBe("200 MiB");
  });
});
