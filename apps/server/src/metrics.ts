/**
 * Metrics collection + parsing for the Right-Sizing panel.
 *
 * Runs `kubectl top pods|nodes --no-headers` and parses the columnar output
 * into normalized rows. When metrics-server is absent (kubectl top exits
 * non-zero), the public helpers degrade gracefully to
 * `{ available: false, items: [] }` (HTTP 200, never 500).
 *
 * Mirrors the Swift `MetricsServerClient` parsing of `kubectl top` output.
 */

import { kubectl } from "@rigel/k8s/src/run";

export interface PodMetricRow {
  namespace: string;
  name: string;
  /** Millicores as a numeric string (e.g. "150"). */
  cpu: string;
  /** Mebibytes as a quantity string (e.g. "32Mi"). */
  memory: string;
}

export interface NodeMetricRow {
  name: string;
  /** Millicores as a numeric string. */
  cpu: string;
  /** Mebibytes as a quantity string (e.g. "4096Mi"). */
  memory: string;
}

export interface NodeDiskRow {
  name: string;
  /** Root filesystem total / used / available, in bytes. */
  capacityBytes: number;
  usedBytes: number;
  availableBytes: number;
  /** Space used on each PersistentVolumeClaim mounted by a pod on this node. */
  volumes: ClaimUsageRow[];
}

export interface ClaimUsageRow {
  namespace: string;
  claim: string;
  usedBytes: number;
  /** Filesystem size as the kubelet sees it; for hostPath-style volumes this is the whole node disk. */
  capacityBytes: number;
}

interface KubeletSummary {
  node?: { fs?: { capacityBytes?: number; usedBytes?: number; availableBytes?: number } };
  pods?: Array<{ volume?: Array<{ pvcRef?: { name?: string; namespace?: string }; usedBytes?: number; capacityBytes?: number }> }>;
}

/** One node's disk row from its kubelet Summary, or null when it has no root fs figures. */
export function nodeDiskFromSummary(name: string, summary: KubeletSummary): NodeDiskRow | null {
  const fs = summary.node?.fs;
  if (!fs || fs.capacityBytes == null || fs.usedBytes == null) return null;
  const volumes = new Map<string, ClaimUsageRow>();
  for (const pod of summary.pods ?? []) {
    for (const v of pod.volume ?? []) {
      const ref = v.pvcRef;
      if (!ref?.name || !ref.namespace || v.usedBytes == null) continue;
      volumes.set(`${ref.namespace}/${ref.name}`, {
        namespace: ref.namespace,
        claim: ref.name,
        usedBytes: v.usedBytes,
        capacityBytes: v.capacityBytes ?? 0,
      });
    }
  }
  return {
    name,
    capacityBytes: fs.capacityBytes,
    usedBytes: fs.usedBytes,
    availableBytes: fs.availableBytes ?? Math.max(0, fs.capacityBytes - fs.usedBytes),
    volumes: [...volumes.values()],
  };
}

export interface MetricsResult<T> {
  available: boolean;
  items: T[];
}

/**
 * Normalize a kubectl-top CPU/memory quantity to a number.
 *
 * - CPU → millicores. "150m" → 150, "1" → 1000, "1500m" → 1500, "0" → 0.
 * - Memory → bytes. "32Mi" → 33554432, "1Gi" → 1073741824, "512Ki" → 524288,
 *   "0" → 0. Accepts both binary (Ki/Mi/Gi/Ti) and (rare) decimal (k/M/G/T)
 *   suffixes that `kubectl top` may emit.
 */
export function normalizeQuantity(value: string, unit: "cpu" | "memory"): number {
  const v = value.trim();
  if (v === "" || v === "<unknown>") return 0;

  if (unit === "cpu") {
    if (v.endsWith("m")) {
      const n = Number(v.slice(0, -1));
      return Number.isFinite(n) ? n : 0;
    }
    if (v.endsWith("n")) {
      // nanocores (some clusters report CPU in n) → millicores
      const n = Number(v.slice(0, -1));
      return Number.isFinite(n) ? n / 1_000_000 : 0;
    }
    if (v.endsWith("u")) {
      // microcores → millicores
      const n = Number(v.slice(0, -1));
      return Number.isFinite(n) ? n / 1_000 : 0;
    }
    // whole cores
    const n = Number(v);
    return Number.isFinite(n) ? n * 1000 : 0;
  }

  // memory → bytes
  const binary: Record<string, number> = {
    Ki: 1024,
    Mi: 1024 ** 2,
    Gi: 1024 ** 3,
    Ti: 1024 ** 4,
    Pi: 1024 ** 5,
  };
  const decimal: Record<string, number> = {
    k: 1000,
    M: 1000 ** 2,
    G: 1000 ** 3,
    T: 1000 ** 4,
    P: 1000 ** 5,
  };
  const biMatch = v.match(/^(\d+(?:\.\d+)?)([KMGTP]i)$/);
  if (biMatch) {
    return Number(biMatch[1]) * binary[biMatch[2]];
  }
  const decMatch = v.match(/^(\d+(?:\.\d+)?)([kMGTP])$/);
  if (decMatch) {
    return Number(decMatch[1]) * decimal[decMatch[2]];
  }
  const plain = Number(v);
  return Number.isFinite(plain) ? plain : 0;
}

/** Bytes → a "<n>Mi" quantity string (rounded to the nearest mebibyte). */
function bytesToMi(bytes: number): string {
  return `${Math.round(bytes / (1024 * 1024))}Mi`;
}

/**
 * Parse one line of `kubectl top pods --all-namespaces --no-headers`.
 *
 * With `--all-namespaces` the columns are: NAMESPACE NAME CPU MEMORY.
 * Without it (single-namespace): NAME CPU MEMORY (namespace defaulted by caller
 * via the `defaultNamespace` arg). Returns `null` for blank/malformed lines.
 */
export function parseKubectlTopLine(
  line: string,
  defaultNamespace?: string,
): PodMetricRow | null {
  const cols = line.trim().split(/\s+/).filter((c) => c !== "");
  if (cols.length === 4) {
    const [namespace, name, cpu, memory] = cols;
    return {
      namespace,
      name,
      cpu: String(normalizeQuantity(cpu, "cpu")),
      memory: bytesToMi(normalizeQuantity(memory, "memory")),
    };
  }
  if (cols.length === 3 && defaultNamespace) {
    const [name, cpu, memory] = cols;
    return {
      namespace: defaultNamespace,
      name,
      cpu: String(normalizeQuantity(cpu, "cpu")),
      memory: bytesToMi(normalizeQuantity(memory, "memory")),
    };
  }
  return null;
}

/** Parse one line of `kubectl top nodes --no-headers`: NAME CPU CPU% MEM MEM%. */
export function parseKubectlTopNodeLine(line: string): NodeMetricRow | null {
  const cols = line.trim().split(/\s+/).filter((c) => c !== "");
  // NAME  CPU(cores)  CPU%  MEMORY(bytes)  MEMORY%
  if (cols.length < 4) return null;
  const name = cols[0];
  const cpu = cols[1];
  // memory is the column before the trailing percentage; with 5 columns it's [3]
  const memory = cols.length >= 5 ? cols[3] : cols[2];
  return {
    name,
    cpu: String(normalizeQuantity(cpu, "cpu")),
    memory: bytesToMi(normalizeQuantity(memory, "memory")),
  };
}

/** Parse full `kubectl top pods` stdout into rows. */
export function parseKubectlTopPods(
  stdout: string,
  defaultNamespace?: string,
): PodMetricRow[] {
  return stdout
    .split("\n")
    .map((l) => parseKubectlTopLine(l, defaultNamespace))
    .filter((r): r is PodMetricRow => r !== null);
}

/** Parse full `kubectl top nodes` stdout into rows. */
export function parseKubectlTopNodes(stdout: string): NodeMetricRow[] {
  return stdout
    .split("\n")
    .map((l) => parseKubectlTopNodeLine(l))
    .filter((r): r is NodeMetricRow => r !== null);
}

// ---------------------------------------------------------------------------
// `kubectl top` availability cache
// ---------------------------------------------------------------------------
//
// The client polls /api/metrics/{pods,nodes} every 5s. On a cluster with no
// metrics-server (every fresh kind/k3d cluster) each poll would spawn a doomed
// `kubectl top` and log a warning, flooding the log. We remember, per cluster +
// kind, that `top` came back unavailable and short-circuit further calls for a
// TTL: no spawn, no log. After the TTL we probe once more so it self-heals if
// metrics-server gets installed. The warning is logged only on the transition
// to unavailable (plus a recovery line when it comes back).

const UNAVAILABLE_TTL_MS = 60_000;

interface ProbeState {
  unavailable: boolean;
  lastProbeAt: number;
}

const probeState = new Map<string, ProbeState>();

/** Reset the `kubectl top` availability cache (for test isolation). */
export function resetMetricsCache(): void {
  probeState.clear();
}

/**
 * Run `kubectl top <args>` behind the negative-availability cache + transition
 * logging. `parse` turns stdout into rows on success. Never throws, never 500.
 */
async function topWithCache<T>(
  context: string | null,
  kind: "pods" | "nodes",
  args: string[],
  parse: (stdout: string) => T[],
): Promise<MetricsResult<T>> {
  const cacheKey = `${context ?? ""}:${kind}`;
  const prev = probeState.get(cacheKey);

  // Negative-cache hit: known unavailable and probed within the TTL → skip the
  // doomed spawn and the log entirely.
  if (prev?.unavailable && Date.now() - prev.lastProbeAt < UNAVAILABLE_TTL_MS) {
    return { available: false, items: [] };
  }

  try {
    const res = await kubectl(context, ["top", ...args, "--no-headers"]);
    if (res.code !== 0) {
      if (!prev?.unavailable) {
        console.warn(`[metrics] kubectl top ${kind} unavailable: ${res.stderr.trim()} (suppressing repeats for ${UNAVAILABLE_TTL_MS / 1000}s)`);
      }
      probeState.set(cacheKey, { unavailable: true, lastProbeAt: Date.now() });
      return { available: false, items: [] };
    }
    if (prev?.unavailable) console.info(`[metrics] kubectl top ${kind} recovered`);
    probeState.set(cacheKey, { unavailable: false, lastProbeAt: Date.now() });
    return { available: true, items: parse(res.stdout) };
  } catch (err) {
    if (!prev?.unavailable) {
      console.warn(`[metrics] kubectl top ${kind} failed: ${String(err)} (suppressing repeats for ${UNAVAILABLE_TTL_MS / 1000}s)`);
    }
    probeState.set(cacheKey, { unavailable: true, lastProbeAt: Date.now() });
    return { available: false, items: [] };
  }
}

/**
 * Run `kubectl top pods` for a namespace (or all). Returns gracefully when
 * metrics-server is unavailable (never throws, never 500), and skips the probe
 * for a short TTL once it's known unavailable.
 *
 * @param namespace  `"*"` (or undefined) → all namespaces; otherwise a single ns.
 */
export async function getPodMetrics(
  context: string | null,
  namespace: string | undefined,
): Promise<MetricsResult<PodMetricRow>> {
  const all = !namespace || namespace === "*";
  const nsArgs = all ? ["--all-namespaces"] : ["-n", namespace];
  return topWithCache(context, "pods", ["pods", ...nsArgs], (stdout) =>
    parseKubectlTopPods(stdout, all ? undefined : namespace),
  );
}

/**
 * Run `kubectl top nodes`. Returns gracefully when metrics-server is unavailable
 * (never throws, never 500), and skips the probe for a short TTL once it's known
 * unavailable.
 */
export async function getNodeMetrics(
  context: string | null,
): Promise<MetricsResult<NodeMetricRow>> {
  return topWithCache(context, "nodes", ["nodes"], parseKubectlTopNodes);
}

/**
 * Per-node root-filesystem usage from the kubelet Summary API
 * (`/api/v1/nodes/<name>/proxy/stats/summary` → `node.fs`), plus the space
 * used on each mounted PersistentVolumeClaim (`pods[].volume[].pvcRef`). One node whose
 * kubelet proxy is blocked is simply omitted (not a hard failure), so the panel
 * can still show disk capacity from `ephemeral-storage`. Never throws / 500s.
 */
export async function getNodeDisk(
  context: string | null,
): Promise<MetricsResult<NodeDiskRow>> {
  try {
    const list = await kubectl(context, [
      "get",
      "nodes",
      "-o",
      "jsonpath={.items[*].metadata.name}",
    ]);
    if (list.code !== 0) {
      console.warn(`[metrics] node list for disk failed: ${list.stderr.trim()}`);
      return { available: false, items: [] };
    }
    const names = list.stdout.trim().split(/\s+/).filter((n) => n !== "");
    const rows = await Promise.all(
      names.map(async (name): Promise<NodeDiskRow | null> => {
        try {
          const res = await kubectl(context, [
            "get",
            "--raw",
            `/api/v1/nodes/${name}/proxy/stats/summary`,
          ]);
          if (res.code !== 0) return null;
          return nodeDiskFromSummary(name, JSON.parse(res.stdout) as KubeletSummary);
        } catch {
          return null;
        }
      }),
    );
    const items = rows.filter((r): r is NodeDiskRow => r !== null);
    return { available: items.length > 0, items };
  } catch (err) {
    console.warn(`[metrics] node disk failed: ${String(err)}`);
    return { available: false, items: [] };
  }
}
