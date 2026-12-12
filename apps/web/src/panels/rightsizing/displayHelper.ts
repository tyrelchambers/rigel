// Pure analysis + formatting helpers for the Right-Sizing panel.
//
// Ports the Swift RightSizing engine verbatim (Sources/Rigel/RightSizing/
// RightSizing.swift + Quantity formatting). No I/O — fully testable.

import type { SortOption } from "@/panels/components/PanelSort";
import type { ResourceValues } from "@rigel/k8s/src/manifestEdit";
import type {
  ContainerResources,
  Margins,
  ResourceField,
  RightSizingResult,
  Verdict,
  WindowStats,
  WorkloadRightSizing,
} from "./types";

// --- Analysis constants ---------------------------------------------------

const MiB = 1024 * 1024;

export const MIN_HOURS = 24; // insufficient data below this
export const MIN_HOURS_TO_LOWER = 7 * 24; // a week before suggesting less
export const DEFAULT_MARGINS: Margins = { cpu: 1.5, memory: 1.2 };
const OOM_LIMIT_STEP = 1.5; // after an OOM kill, at least this × the old limit
const AT_RISK_MEM_FRACTION = 0.9; // peak ≥ 90% of mem limit → risk
const AT_RISK_CPU_FRACTION = 0.95; // peak ≥ 95% of cpu limit → throttling
const OVER_MEM_RATIO = 2.0; // request > 2× typical → wasteful
const OVER_CPU_RATIO = 3.0; // request > 3× typical → wasteful
const MIN_MEM_SLACK = 128 * MiB; // ignore < 128 MiB reclaimable
const MIN_CPU_SLACK = 0.1; // ignore < 100m reclaimable (cores)

const MIN_CPU_REQUEST = 0.01; // cores
const MIN_MEM_REQUEST = 1; // byte

// --- Verdict ordering (needs-attention / worst-of) -------------------------

/** Lower = more urgent. Used for "worst" verdict and needs-attention sort. */
const VERDICT_RANK: Record<Verdict, number> = {
  atRisk: 0,
  unset: 1,
  overProvisioned: 2,
  ok: 3,
  insufficientData: 4,
};

/** The more-urgent of two verdicts. */
export function worstVerdict(a: Verdict, b: Verdict): Verdict {
  return VERDICT_RANK[a] <= VERDICT_RANK[b] ? a : b;
}

// --- Analysis engine -------------------------------------------------------

export interface AnalyzeOptions {
  margins: Margins;
  /** A current pod of this container was killed for running out of memory. */
  oomKilled: boolean;
}

/**
 * Analyze one container's current resources against observed usage. Rules, in
 * order: an OOM kill, too little data, near a limit, missing values, reserving
 * too much, fine. Only the values a rule is about are changed.
 */
export function analyzeContainer(
  current: ContainerResources,
  stats: WindowStats,
  { margins, oomKilled }: AnalyzeOptions,
): RightSizingResult {
  const { cpuRequest, cpuLimit, memRequest, memLimit } = current;
  const { cpuPeak, cpuTypical, memPeak, memTypical, hoursCovered } = stats;

  const base = {
    container: current.container,
    hoursCovered,
    cpuPeak,
    cpuTypical,
    memPeak,
    memTypical,
    cpuRequest,
    cpuLimit,
    memRequest,
    memLimit,
    oomKilled,
    waitingToLower: false,
    changes: {},
  };

  const cpuNeed = Math.max(cpuTypical, MIN_CPU_REQUEST);
  const memNeed = Math.max(memTypical, MIN_MEM_REQUEST);
  const cpuRoom = (floor: number) => Math.max(cpuPeak * margins.cpu, floor);
  const memRoom = (floor: number) => Math.max(memPeak * margins.memory, floor);

  // 1. Killed for running out of memory — the samples can't show how high it went.
  if (oomKilled && memLimit != null) {
    return {
      ...base,
      verdict: "atRisk",
      resource: "memory",
      changes: { memLimit: memRoom(memLimit * OOM_LIMIT_STEP) },
      rationale: "It was killed for running out of memory, so its real peak is higher than Rigel could record.",
    };
  }

  // 2. Insufficient data — no suggestion shown.
  if (hoursCovered < MIN_HOURS) {
    return {
      ...base,
      verdict: "insufficientData",
      rationale: `Only ${hoursCovered}h of history (need ${MIN_HOURS}h).`,
    };
  }

  // 3. At risk — peak near a limit. Only that limit changes.
  const memAtRisk = memLimit != null && memLimit > 0 && memPeak >= memLimit * AT_RISK_MEM_FRACTION;
  const cpuAtRisk = cpuLimit != null && cpuLimit > 0 && cpuPeak >= cpuLimit * AT_RISK_CPU_FRACTION;
  if (memAtRisk || cpuAtRisk) {
    return {
      ...base,
      verdict: "atRisk",
      resource: memAtRisk ? "memory" : "cpu",
      changes: {
        ...(memAtRisk ? { memLimit: memRoom(memLimit! * margins.memory) } : {}),
        ...(cpuAtRisk ? { cpuLimit: cpuRoom(cpuLimit! * margins.cpu) } : {}),
      },
      rationale: memAtRisk
        ? "Peak memory is within 10% of the limit, so it could be killed for running out (OOM)."
        : "Peak CPU is at the limit, so it is probably being slowed down (throttling).",
    };
  }

  // 4. Unset — fill in only what is missing.
  if (cpuRequest == null || cpuLimit == null || memRequest == null || memLimit == null) {
    return {
      ...base,
      verdict: "unset",
      changes: {
        ...(cpuRequest == null ? { cpuRequest: cpuNeed } : {}),
        ...(memRequest == null ? { memRequest: oomKilled ? Math.max(memNeed, memPeak) : memNeed } : {}),
        ...(cpuLimit == null ? { cpuLimit: cpuRoom(cpuRequest ?? cpuNeed) } : {}),
        ...(memLimit == null ? { memLimit: memRoom(memRequest ?? memNeed) } : {}),
      },
      rationale: "Some requests or limits aren't set, so Kubernetes can't plan around this container or protect it.",
    };
  }

  // 5. Over-provisioned — lower only the requests that are well above real use.
  const memOver = !oomKilled && memRequest > memTypical * OVER_MEM_RATIO && memRequest - memTypical > MIN_MEM_SLACK;
  const cpuOver = cpuRequest > cpuTypical * OVER_CPU_RATIO && cpuRequest - cpuTypical > MIN_CPU_SLACK;
  if (memOver || cpuOver) {
    if (hoursCovered < MIN_HOURS_TO_LOWER) {
      return {
        ...base,
        verdict: "insufficientData",
        resource: memOver ? "memory" : "cpu",
        waitingToLower: true,
        rationale: "It may reserve more than it needs. Rigel waits for a week of usage before suggesting less, so weekly peaks are counted.",
      };
    }
    return {
      ...base,
      verdict: "overProvisioned",
      resource: memOver ? "memory" : "cpu",
      changes: {
        ...(memOver ? { memRequest: memNeed } : {}),
        ...(cpuOver ? { cpuRequest: cpuNeed } : {}),
      },
      rationale: "It reserves far more than it uses, so that capacity goes to waste.",
    };
  }

  // 6. OK.
  return { ...base, verdict: "ok", rationale: "Requests and limits match what it uses." };
}

/** Memory and CPU one pod could give back: only requests that are being lowered. */
export function reclaimablePerPod(r: RightSizingResult): { memory: number; cpu: number } {
  const lowered = (now: number | undefined, next: number | undefined) =>
    now != null && next != null && next < now ? now - next : 0;
  return { memory: lowered(r.memRequest, r.changes.memRequest), cpu: lowered(r.cpuRequest, r.changes.cpuRequest) };
}

export interface WorkloadIdentity {
  kind: WorkloadRightSizing["kind"];
  name: string;
  namespace: string;
  uid?: string;
  generation?: number;
  replicas: number;
  margins: Margins;
  marginsSource: WorkloadRightSizing["marginsSource"];
  linkedSource: string | null;
}

/** Roll up per-container results into a workload-level summary. */
export function summarizeWorkload(identity: WorkloadIdentity, containers: RightSizingResult[]): WorkloadRightSizing {
  const worst = containers.reduce<Verdict>((acc, c) => worstVerdict(acc, c.verdict), "insufficientData");
  const perPod = containers.map(reclaimablePerPod);
  return {
    ...identity,
    containers,
    worst,
    reclaimableMemBytes: perPod.reduce((sum, r) => sum + r.memory, 0) * identity.replicas,
    reclaimableCpuCores: perPod.reduce((sum, r) => sum + r.cpu, 0) * identity.replicas,
  };
}

// --- Quantity parsing (k8s manifest strings → numbers) ---------------------
// Moved to @rigel/k8s (shared with the audit detection adapter); re-exported
// here so existing right-sizing imports keep working unchanged.
export { parseQuantity } from "@rigel/k8s";

// --- Display formatting ----------------------------------------------------

/**
 * CPU cores → display string.
 * <1 core → "Xm" (millicores), ≥1 & <10 → 2 decimals, ≥10 → integer.
 */
export function formatCpuCores(cores: number): string {
  if (cores < 1) {
    return `${Math.round(cores * 1000)}m`;
  }
  if (cores < 10) {
    return cores.toFixed(2);
  }
  return String(Math.round(cores));
}

/**
 * Memory bytes → binary-suffix display string. 1 decimal if < 10 units,
 * 0 decimals if ≥ 10 units. "1.5 GiB", "256 MiB".
 */
export function formatMemBytes(bytes: number): string {
  const units: Array<[string, number]> = [
    ["TiB", 1024 ** 4],
    ["GiB", 1024 ** 3],
    ["MiB", 1024 ** 2],
    ["KiB", 1024],
  ];
  for (const [suffix, scale] of units) {
    if (bytes >= scale) {
      const v = bytes / scale;
      return `${v < 10 ? v.toFixed(1) : String(Math.round(v))} ${suffix}`;
    }
  }
  return `${Math.round(bytes)} B`;
}

// --- Quantity generation (numbers → kubectl-valid strings) -----------------

/**
 * CPU cores → kubectl quantity. Round up to the nearest 10m; collapse whole
 * cores. 0.25 → "250m", 2.0 → "2", 0.255 → "260m".
 */
export function cpuToString(cores: number): string {
  const milli = Math.ceil((cores * 1000) / 10) * 10; // round up to 10m
  if (milli > 0 && milli % 1000 === 0) {
    return String(milli / 1000); // whole cores
  }
  return `${milli}m`;
}

/**
 * Memory bytes → kubectl quantity. Round up to the nearest MiB; collapse GiB.
 * 320 MiB → "320Mi", 2 GiB → "2Gi".
 */
export function memToString(bytes: number): string {
  const mib = Math.ceil(bytes / MiB);
  if (mib > 0 && mib % 1024 === 0) {
    return `${mib / 1024}Gi`; // whole GiB
  }
  return `${mib}Mi`;
}

/** Unified entry point matching the spec's `quantityToString`. */
export function quantityToString(value: number, type: "cpu" | "memory"): string {
  return type === "cpu" ? cpuToString(value) : memToString(value);
}

function quantities(values: { cpu?: number; memory?: number }): ResourceValues | undefined {
  const out: ResourceValues = {
    ...(values.cpu != null ? { cpu: cpuToString(values.cpu) } : {}),
    ...(values.memory != null ? { memory: memToString(values.memory) } : {}),
  };
  return Object.keys(out).length > 0 ? out : undefined;
}

/** Only the changed requests and limits, as kubectl quantities. */
export function suggestionChanges(r: RightSizingResult): { requests?: ResourceValues; limits?: ResourceValues } {
  const requests = quantities({ cpu: r.changes.cpuRequest, memory: r.changes.memRequest });
  const limits = quantities({ cpu: r.changes.cpuLimit, memory: r.changes.memLimit });
  return { ...(requests ? { requests } : {}), ...(limits ? { limits } : {}) };
}

/** `--requests` / `--limits` values for the changed fields; empty when untouched. */
export function suggestionQuantities(r: RightSizingResult): { requests: string; limits: string } {
  const flag = (v?: ResourceValues) => Object.entries(v ?? {}).map(([k, q]) => `${k}=${q}`).join(",");
  const { requests, limits } = suggestionChanges(r);
  return { requests: flag(requests), limits: flag(limits) };
}

export function hasChanges(r: RightSizingResult): boolean {
  return Object.keys(r.changes).length > 0;
}

/** The container's resources block after the suggestion, for copying. */
export function suggestionYaml(r: RightSizingResult): string {
  const after = (field: ResourceField) => r.changes[field] ?? r[field];
  const block = (label: string, cpu?: number, memory?: number) =>
    cpu == null && memory == null
      ? []
      : [
          `  ${label}:`,
          ...(cpu != null ? [`    cpu: ${cpuToString(cpu)}`] : []),
          ...(memory != null ? [`    memory: ${memToString(memory)}`] : []),
        ];
  return [
    "resources:",
    ...block("requests", after("cpuRequest"), after("memRequest")),
    ...block("limits", after("cpuLimit"), after("memLimit")),
  ].join("\n");
}

// --- Sorting ---------------------------------------------------------------

const byName = (a: WorkloadRightSizing, b: WorkloadRightSizing) =>
  a.name.localeCompare(b.name) || a.namespace.localeCompare(b.namespace);

export const RIGHT_SIZING_SORT_OPTIONS: SortOption<WorkloadRightSizing>[] = [
  { value: "reclaimable", label: "Most to free", compare: (a, b) => b.reclaimableMemBytes - a.reclaimableMemBytes || byName(a, b) },
  { value: "name", label: "Name", compare: byName },
  { value: "namespace", label: "Namespace", compare: (a, b) => a.namespace.localeCompare(b.namespace) || byName(a, b) },
];

/** Case-insensitive substring match on workload name or namespace. */
export function matchesSearch(w: WorkloadRightSizing, search: string): boolean {
  const q = search.trim().toLowerCase();
  if (q === "") return true;
  return (
    w.name.toLowerCase().includes(q) || w.namespace.toLowerCase().includes(q)
  );
}
