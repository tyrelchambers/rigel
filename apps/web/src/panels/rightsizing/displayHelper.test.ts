import { describe, test, expect } from "vitest";
import {
  analyzeContainer,
  reclaimablePerPod,
  suggestionChanges,
  hasChanges,
  summarizeWorkload,
  parseQuantity,
  formatCpuCores,
  formatMemBytes,
  cpuToString,
  memToString,
  quantityToString,
  suggestionYaml,
  suggestionQuantities,
  RIGHT_SIZING_SORT_OPTIONS,
  matchesSearch,
  worstVerdict,
} from "./displayHelper";
import type { ContainerResources, WindowStats, WorkloadRightSizing } from "./types";

const MiB = 1024 * 1024;
const GiB = 1024 * 1024 * 1024;

function stats(p: Partial<WindowStats>): WindowStats {
  return {
    container: "c",
    cpuPeak: 0,
    cpuTypical: 0,
    memPeak: 0,
    memTypical: 0,
    hoursCovered: 48,
    ...p,
  };
}
function res(p: Partial<ContainerResources>): ContainerResources {
  return { container: "c", ...p };
}

// --- Quantity parsing -------------------------------------------------------

describe("parseQuantity", () => {
  test("CPU strings → cores", () => {
    expect(parseQuantity("1500m", "cpu")).toBe(1.5);
    expect(parseQuantity("4", "cpu")).toBe(4);
    expect(parseQuantity("250m", "cpu")).toBe(0.25);
  });
  test("memory strings → bytes", () => {
    expect(parseQuantity("512Mi", "memory")).toBe(536870912);
    expect(parseQuantity("1Gi", "memory")).toBe(1073741824);
    expect(parseQuantity("512Ki", "memory")).toBe(524288);
  });
  test("malformed → 0", () => {
    expect(parseQuantity("", "cpu")).toBe(0);
    expect(parseQuantity("nonsense", "memory")).toBe(0);
  });
});

// --- Display formatting -----------------------------------------------------

describe("formatCpuCores", () => {
  test("<1 core → millicores", () => {
    expect(formatCpuCores(0.25)).toBe("250m");
    expect(formatCpuCores(0.05)).toBe("50m");
  });
  test("1..<10 → 2 decimals", () => {
    expect(formatCpuCores(2.5)).toBe("2.50");
    expect(formatCpuCores(1)).toBe("1.00");
  });
  test("≥10 → integer", () => {
    expect(formatCpuCores(12)).toBe("12");
    expect(formatCpuCores(40.4)).toBe("40");
  });
});

describe("formatMemBytes", () => {
  test("binary units, 1 decimal <10, 0 decimals ≥10", () => {
    expect(formatMemBytes(1.5 * GiB)).toBe("1.5 GiB");
    expect(formatMemBytes(256 * MiB)).toBe("256 MiB");
    expect(formatMemBytes(2 * GiB)).toBe("2.0 GiB");
    expect(formatMemBytes(12 * GiB)).toBe("12 GiB");
  });
});

// --- Quantity generation (kubectl strings) ----------------------------------

describe("cpuToString / memToString", () => {
  test("CPU rounds up to 10m, collapses whole cores", () => {
    expect(cpuToString(0.25)).toBe("250m");
    expect(cpuToString(2.0)).toBe("2");
    expect(cpuToString(0.251)).toBe("260m"); // round up to nearest 10m
    expect(cpuToString(1)).toBe("1");
  });
  test("memory rounds up to MiB, collapses GiB", () => {
    expect(memToString(320 * MiB)).toBe("320Mi");
    expect(memToString(2 * GiB)).toBe("2Gi");
    expect(memToString(320 * MiB + 1)).toBe("321Mi"); // round up
  });
  test("quantityToString dispatches", () => {
    expect(quantityToString(0.25, "cpu")).toBe("250m");
    expect(quantityToString(2 * GiB, "memory")).toBe("2Gi");
  });
});

// --- Verdict logic ----------------------------------------------------------

const OPTS = { margins: { cpu: 1.5, memory: 1.2 }, oomKilled: false };
const analyze = (r: ContainerResources, s: WindowStats, oomKilled = false) => analyzeContainer(r, s, { ...OPTS, oomKilled });
const WEEK = 7 * 24;
const sized = { cpuRequest: 0.25, cpuLimit: 0.5, memRequest: 256 * MiB, memLimit: 512 * MiB };

describe("analyzeContainer verdicts", () => {
  test("insufficient data when hoursCovered < 24", () => {
    const r = analyze(res({}), stats({ hoursCovered: 5 }));
    expect(r.verdict).toBe("insufficientData");
    expect(r.rationale).toContain("5h");
    expect(r.changes).toEqual({});
  });

  test("at-risk memory changes only the memory limit", () => {
    const r = analyze(
      res({ cpuRequest: 0.1, cpuLimit: 1, memRequest: 100 * MiB, memLimit: 100 * MiB }),
      stats({ memPeak: 95 * MiB, memTypical: 50 * MiB, cpuPeak: 0.2, cpuTypical: 0.01 }),
    );
    expect(r.verdict).toBe("atRisk");
    expect(r.rationale).toContain("OOM");
    expect(r.changes).toEqual({ memLimit: 120 * MiB });
  });

  test("at-risk cpu changes only the cpu limit", () => {
    const r = analyze(
      res({ cpuRequest: 0.1, cpuLimit: 1, memRequest: 100 * MiB, memLimit: 1 * GiB }),
      stats({ cpuPeak: 0.96, cpuTypical: 0.3, memPeak: 100 * MiB, memTypical: 50 * MiB }),
    );
    expect(r.verdict).toBe("atRisk");
    expect(r.rationale).toContain("throttling");
    expect(Object.keys(r.changes)).toEqual(["cpuLimit"]);
    expect(r.changes.cpuLimit).toBeCloseTo(1.5);
  });

  test("an OOM kill is a risk even without enough data, and raises the limit", () => {
    const r = analyze(res(sized), stats({ hoursCovered: 2, memPeak: 300 * MiB }), true);
    expect(r).toMatchObject({ verdict: "atRisk", resource: "memory", oomKilled: true });
    expect(r.changes).toEqual({ memLimit: 768 * MiB });
  });

  test("unset fills in only what is missing", () => {
    const r = analyze(
      res({ cpuRequest: 0.1, cpuLimit: 1, memRequest: 100 * MiB }),
      stats({ cpuPeak: 0.2, cpuTypical: 0.1, memPeak: 50 * MiB, memTypical: 30 * MiB }),
    );
    expect(r.verdict).toBe("unset");
    expect(r.changes).toEqual({ memLimit: 100 * MiB });
  });

  test("over-provisioned memory lowers only the memory request after a week", () => {
    const r = analyze(
      res({ cpuRequest: 0.2, cpuLimit: 1, memRequest: 1 * GiB, memLimit: 2 * GiB }),
      stats({ memPeak: 300 * MiB, memTypical: 200 * MiB, cpuPeak: 0.3, cpuTypical: 0.15, hoursCovered: WEEK }),
    );
    expect(r.verdict).toBe("overProvisioned");
    expect(r.changes).toEqual({ memRequest: 200 * MiB });
  });

  test("over-provisioned cpu lowers only the cpu request", () => {
    const r = analyze(
      res({ cpuRequest: 1, cpuLimit: 2, memRequest: 200 * MiB, memLimit: 400 * MiB }),
      stats({ cpuPeak: 0.4, cpuTypical: 0.2, memPeak: 150 * MiB, memTypical: 120 * MiB, hoursCovered: WEEK }),
    );
    expect(r.changes).toEqual({ cpuRequest: 0.2 });
  });

  test("waits for a week before suggesting less", () => {
    const r = analyze(
      res({ cpuRequest: 0.2, cpuLimit: 1, memRequest: 1 * GiB, memLimit: 2 * GiB }),
      stats({ memPeak: 300 * MiB, memTypical: 200 * MiB, cpuPeak: 0.3, cpuTypical: 0.15, hoursCovered: 48 }),
    );
    expect(r).toMatchObject({ verdict: "insufficientData", waitingToLower: true, changes: {} });
  });

  test("never lowers memory after an OOM kill without a limit", () => {
    const r = analyze(
      res({ cpuRequest: 0.2, cpuLimit: 1, memRequest: 1 * GiB }),
      stats({ memPeak: 300 * MiB, memTypical: 200 * MiB, cpuPeak: 0.3, cpuTypical: 0.15, hoursCovered: WEEK }),
      true,
    );
    expect(r.changes.memRequest).toBeUndefined();
  });

  test("ok: tracks usage, nothing to change", () => {
    const r = analyze(res(sized), stats({ cpuPeak: 0.3, cpuTypical: 0.2, memPeak: 300 * MiB, memTypical: 220 * MiB }));
    expect(r).toMatchObject({ verdict: "ok", changes: {} });
  });

  test("verdict precedence: at-risk wins over over-provisioned", () => {
    const r = analyze(
      res({ cpuRequest: 0.1, cpuLimit: 1, memRequest: 4 * GiB, memLimit: 8 * GiB }),
      stats({ cpuPeak: 0.99, cpuTypical: 0.1, memPeak: 200 * MiB, memTypical: 100 * MiB, hoursCovered: WEEK }),
    );
    expect(r.verdict).toBe("atRisk");
  });

  test("bigger margins leave more room", () => {
    const r = analyzeContainer(
      res({ ...sized, memLimit: undefined }),
      stats({ cpuPeak: 0.3, cpuTypical: 0.2, memPeak: 300 * MiB, memTypical: 220 * MiB }),
      { margins: { cpu: 1.5, memory: 2 }, oomKilled: false },
    );
    expect(r.changes.memLimit).toBe(600 * MiB);
  });
});

describe("reclaimable + summary", () => {
  const identity = { kind: "deployment" as const, name: "web", namespace: "default", replicas: 2, margins: OPTS.margins, marginsSource: "default" as const, linkedSource: null };
  const over = analyze(
    res({ container: "b", cpuRequest: 0.2, cpuLimit: 1, memRequest: 1 * GiB, memLimit: 2 * GiB }),
    stats({ container: "b", memPeak: 300 * MiB, memTypical: 200 * MiB, cpuPeak: 0.3, cpuTypical: 0.15, hoursCovered: WEEK }),
  );
  const ok = analyze(res({ container: "a", ...sized }), stats({ container: "a", cpuPeak: 0.3, cpuTypical: 0.2, memPeak: 300 * MiB, memTypical: 220 * MiB }));

  test("only requests being lowered count", () => {
    expect(reclaimablePerPod(over)).toEqual({ memory: 1 * GiB - 200 * MiB, cpu: 0 });
    expect(reclaimablePerPod(ok)).toEqual({ memory: 0, cpu: 0 });
  });

  test("summarizeWorkload picks the worst verdict and totals across pods", () => {
    const w = summarizeWorkload(identity, [ok, over]);
    expect(w.worst).toBe("overProvisioned");
    expect(w.reclaimableMemBytes).toBe(2 * (1 * GiB - 200 * MiB));
  });

  test("worstVerdict ordering", () => {
    expect(worstVerdict("ok", "atRisk")).toBe("atRisk");
    expect(worstVerdict("unset", "overProvisioned")).toBe("unset");
    expect(worstVerdict("ok", "insufficientData")).toBe("ok");
  });
});

// --- Sorting + search -------------------------------------------------------

function wl(p: Partial<WorkloadRightSizing>): WorkloadRightSizing {
  return {
    kind: "deployment",
    name: "x",
    namespace: "default",
    containers: [],
    worst: "ok",
    replicas: 1,
    reclaimableMemBytes: 0,
    reclaimableCpuCores: 0,
    margins: { cpu: 1.5, memory: 1.2 },
    marginsSource: "default",
    linkedSource: null,
    ...p,
  };
}

describe("RIGHT_SIZING_SORT_OPTIONS", () => {
  const a = wl({ name: "alpha", namespace: "ns-b", reclaimableMemBytes: 10 });
  const b = wl({ name: "bravo", namespace: "ns-a", reclaimableMemBytes: 500 });
  const sorted = (value: string) =>
    [a, b].sort(RIGHT_SIZING_SORT_OPTIONS.find((o) => o.value === value)!.compare).map((w) => w.name);

  test("most to free comes first", () => expect(sorted("reclaimable")).toEqual(["bravo", "alpha"]));
  test("name", () => expect(sorted("name")).toEqual(["alpha", "bravo"]));
  test("namespace", () => expect(sorted("namespace")).toEqual(["bravo", "alpha"]));
});

describe("matchesSearch", () => {
  const w = wl({ name: "postgres", namespace: "databases" });
  test("matches name or namespace, case-insensitive", () => {
    expect(matchesSearch(w, "POST")).toBe(true);
    expect(matchesSearch(w, "datab")).toBe(true);
    expect(matchesSearch(w, "")).toBe(true);
    expect(matchesSearch(w, "redis")).toBe(false);
  });
});

// --- YAML + quantities ------------------------------------------------------

describe("suggestion output", () => {
  const r = analyze(
    res({ cpuRequest: 0.25, cpuLimit: 0.5, memRequest: 1 * GiB }),
    stats({ cpuPeak: 0.4, cpuTypical: 0.2, memPeak: 300 * MiB, memTypical: 220 * MiB }),
  );

  test("quantities name only what changes", () => {
    expect(suggestionQuantities(r)).toEqual({ requests: "", limits: "memory=1Gi" });
    expect(suggestionChanges(r)).toEqual({ limits: { memory: "1Gi" } });
    expect(hasChanges(r)).toBe(true);
  });

  test("the YAML block is the full result after the change", () => {
    expect(suggestionYaml(r)).toBe(
      ["resources:", "  requests:", "    cpu: 250m", "    memory: 1Gi", "  limits:", "    cpu: 500m", "    memory: 1Gi"].join("\n"),
    );
  });
});
