import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { Config } from "./config.js";
import { resetStateWriteCache, type AssistantState } from "./state.js";
import type { KubectlResult } from "./kubectl.js";

// Mock the IO boundaries so a single tick() can be driven end-to-end:
//  - kubectl: the only cluster IO (state read/write, detection, repo resolve).
//  - runWorker: the model call — proposes an `openFixPR` (or a kubectl action).
//  - runSupervisor: the fix-quality reviewer for an actionable openFixPR; defaults
//    to "approve" so the dispatch path is reached, overridden per-test for
//    reject/escalate. It must NEVER reach the kubectl executor for an openFixPR.
vi.mock("./kubectl.js", () => {
  const kubectl = vi.fn();
  return {
    kubectl,
    kubectlApply: (manifest: string) => kubectl(["apply", "-f", "-"], manifest),
    getManifestYaml: vi.fn(async () => null),
  };
});
vi.mock("./worker.js", () => ({ runWorker: vi.fn() }));
vi.mock("./supervisor.js", () => ({ runSupervisor: vi.fn() }));
// The digest/broadcast paths send to channels + compose an AI headline; stub the
// leaf send fns + sendToChannel so no real network/provider call is made, but keep
// the REAL notifyTargets (it's pure — no fetch) so allowlist filtering is exercised
// through the actual code path in tick(), not a test reimplementation of it.
vi.mock("./notify.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./notify.js")>();
  return {
    ...actual,
    notifyWebhook: vi.fn(), notifySignal: vi.fn(), receiveSignal: vi.fn(),
    notifyMatrix: vi.fn(), notifyDiscord: vi.fn(), markMatrixRead: vi.fn(),
    setMatrixTyping: vi.fn(), receiveMatrix: vi.fn(),
    sendToChannel: vi.fn(),
    deliver: vi.fn(async () => ({ delivered: ["webhook"], failed: [] })),
  };
});
vi.mock("./runModel.js", () => ({ runModel: vi.fn() }));

import { kubectl } from "./kubectl.js";
import { runWorker } from "./worker.js";
import { runSupervisor } from "./supervisor.js";
import { sendToChannel, receiveSignal, deliver } from "./notify.js";
import { runModel } from "./runModel.js";
import { tick, pollInbound, createLoopState, queue, type LoopState } from "./index.js";
import { CircuitBreaker } from "./guardrails.js";

const res = (stdout: string, code = 0): KubectlResult => ({ stdout, stderr: code === 0 ? "" : "err", code });

// A crashing pod owned by ReplicaSet "memos-7d9f" → owning Deployment "memos"
// (the pod→ReplicaSet→Deployment walk), so autofix eligibility resolves the
// Deployment, not the pod name.
const CRASH_POD = {
  metadata: { name: "memos-7d9f-abc", namespace: "default", ownerReferences: [{ kind: "ReplicaSet", name: "memos-7d9f" }] },
  status: { phase: "Running", containerStatuses: [{ restartCount: 5, state: { waiting: { reason: "CrashLoopBackOff" } } }] },
};
const CRASH_FP = "unhealthyPod|default|memos-7d9f-abc|CrashLoopBackOff";

const OPEN_FIX_PR = {
  label: "Open fix PR",
  kind: "openFixPR",
  source: "memos",
  filePath: "apps/memos/deployment.yaml",
  content: "kind: Deployment\n...",
  title: "Bump memos image to a healthy tag",
  body: "The pinned tag CrashLoops.",
};

// A kubectl remediation (restart) for the same crashing workload — used to prove
// the kubectl executor path runs verdict-INDEPENDENTLY for a status incident.
const RESTART = { label: "Restart memos", kind: "restart", deployment: "memos", namespace: "default" };

// A healthy, RUNNING pod the status checks won't flag, owned by ReplicaSet
// "logger-7d9f" → Deployment "logger" (project id "default/logger"). With autofix
// on + that project in scope its logs are tailed, so a panic surfaces as a
// `loggedError` incident.
const LOG_POD = {
  metadata: { name: "logger-7d9f-abc", namespace: "default", ownerReferences: [{ kind: "ReplicaSet", name: "logger-7d9f" }] },
  status: { phase: "Running", containerStatuses: [{ restartCount: 0 }] },
};
const LOG_TEXT = "panic: runtime error: nil pointer dereference";
// autofix on + project "default/logger" in scope → LOG_POD's logs are scanned.
const LOG_SCAN_CONFIG = {
  enabled: "true", confirmPolls: "1", autofixEnabled: "true",
  autofixScope: JSON.stringify({ projects: ["default/logger"] }),
};

/** A supervisor output (fix-quality verdict), defaulting to approve. */
function sup(decision: "approve" | "reject" | "escalate", reason = "ok", confidence = 0.9) {
  return { verdict: { decision, confidence, reason }, costUsd: 0 } as never;
}

const GIT_SOURCES = [
  { name: "infra", repoURL: "https://github.com/me/infra", branch: "main", deployments: [{ name: "memos", path: "apps/memos" }] },
];

// The owning Deployment "memos", provenance-stamped so resolveWorkloadRepo matches.
const DEPLOYMENT_JSON = JSON.stringify({
  kind: "Deployment",
  metadata: { name: "memos", annotations: { "rigel.dev/source-repo": "memos", "rigel.dev/source-path": "apps/memos" } },
});

function makeConfig(): Config {
  return {
    workerModel: "claude-sonnet-4-6",
    supervisorModel: "claude-opus-4-8",
    pollIntervalMs: 30_000,
    maxPerResourcePerHour: 3,
    maxPerNight: 20,
    maxAttemptsPerIncident: 3,
    windowMs: 24 * 3_600_000,
    namespaces: [],
    confirmPolls: 1,
    maxConcurrentDiagnoses: 3,
    stateConfigMap: "assistant-state",
    configConfigMap: "assistant-config",
    backupsConfigMap: "assistant-backups",
    stateNamespace: "default",
    auditMaxEntries: 200,
    maxBackups: 50,
    queueTtlMs: 48 * 3_600_000,
    fixRunnerImage: "ghcr.io/me/rigel-assistant:abc123",
    agentToken: "agent-tok",
    entitlementEndpoint: "https://api.rigel.run",
    entitlementCheckMs: 12 * 60 * 60 * 1000,
    entitlementGraceMs: 30 * 24 * 60 * 60 * 1000,
  };
}

/** Capture an applied state-ConfigMap, ignoring the fix-PR ConfigMap/Job applies
 *  (those carry no `state.json`). Returns the decoded state or undefined. */
function captureState(stdin: string | undefined): AssistantState | undefined {
  const parsed = JSON.parse(stdin ?? "{}") as { data?: Record<string, string> };
  const raw = parsed.data?.["state.json"];
  return raw ? (JSON.parse(raw) as AssistantState) : undefined;
}

/** Wire the kubectl mock to a fixed cluster snapshot, capturing the written state.
 *  `pods` defaults to the single crashing pod; `logText` (when set) is returned for
 *  `kubectl logs` so the log-error scan can surface a `loggedError` incident. */
function wireCluster(opts: {
  configData: Record<string, string>;
  deploymentJSON?: string;
  pods?: Record<string, unknown>[];
  logText?: string;
  /** Seed the persisted `assistant-state` (e.g. prior `pullRequests`); empty when unset. */
  stateSeed?: Record<string, unknown>;
  /** Items returned for `get jobs -l rigel.dev/fix=true` (the in-flight fix Jobs); [] when unset. */
  fixJobs?: unknown[];
  /** Force the `get jobs` list to FAIL: a non-zero exit, or a spawn-style throw. */
  failJobsList?: "nonzero" | "throw";
  nodes?: Record<string, unknown>[];
  deployments?: Record<string, unknown>[];
  clusters?: Record<string, unknown>[];
}): { captured: () => AssistantState | undefined } {
  const pods = opts.pods ?? [CRASH_POD];
  let captured: AssistantState | undefined;
  vi.mocked(kubectl).mockImplementation(async (args: string[], stdin?: string) => {
    const cm = args[0] === "get" && args[1] === "configmap" ? args[2] : null;
    if (cm === "assistant-state") {
      // Chat tests read back what the chat path just wrote, as a real cluster would.
      if (liveState && captured) return res(JSON.stringify({ data: { "state.json": JSON.stringify(captured) } }));
      return opts.stateSeed
        ? res(JSON.stringify({ data: { "state.json": JSON.stringify(opts.stateSeed) } }))
        : res("{}"); // empty → fresh state
    }
    if (cm === "assistant-config") return res(JSON.stringify({ data: opts.configData }));
    if (cm === "rigel-git-sources") return res(JSON.stringify({ data: { "sources.json": JSON.stringify(GIT_SOURCES) } }));
    if (args[0] === "get" && args[1] === "pods") return res(JSON.stringify({ items: pods }));
    if (args[0] === "get" && args[1] === "deployments") return res(JSON.stringify({ items: opts.deployments ?? [] }));
    if (args[0] === "get" && args[1] === "clusters.postgresql.cnpg.io") return opts.clusters ? res(JSON.stringify({ items: opts.clusters })) : res("", 1);
    if (args[0] === "patch") return res("cluster.postgresql.cnpg.io/postgres patched");
    if (args[0] === "get" && args[1] === "nodes") return res(JSON.stringify({ items: opts.nodes ?? [] }));
    if (args[0] === "get" && args[1] === "jobs") {
      if (opts.failJobsList === "throw") throw new Error("spawn kubectl ENOENT");
      if (opts.failJobsList === "nonzero") return res("", 1); // RBAC denial / 429 / timeout
      return res(JSON.stringify({ items: opts.fixJobs ?? [] }));
    }
    if (args[0] === "get" && args[1] === "deployment") return opts.deploymentJSON ? res(opts.deploymentJSON) : res("", 1);
    if (args[0] === "logs") return opts.logText !== undefined ? res(opts.logText) : res("", 1);
    if (args[0] === "rollout") return res("deployment.apps/memos restarted");
    if (args[0] === "uncordon" || args[0] === "annotate") return res("ok");
    if (args[0] === "apply") {
      captured = captureState(stdin) ?? captured;
      return res("");
    }
    return res("", 1);
  });
  return { captured: () => captured };
}

/** A recorded, opened PR for the budget tests. `at` defaults to now (in-window). */
function openPr(over: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    at: new Date().toISOString(), fingerprint: "old", filePath: "a.yaml", incident: "i",
    app: "memos", repo: "https://github.com/me/infra", title: "t", summary: "",
    status: "open", kind: "config", ...over,
  };
}

/** An autofix-on, in-scope config with a per-day fix-PR cap. */
function budgetConfig(maxPerDay: string): Record<string, string> {
  return {
    enabled: "true", confirmPolls: "1", mode: "auto", autofixEnabled: "true",
    autofixScope: JSON.stringify({ projects: ["default/memos"] }),
    autofixMaxPerDay: maxPerDay,
  };
}

/** Whether any applied manifest was a `rigel-fix-*` resource (a dispatched fix). */
function dispatchedAFix(): boolean {
  return vi.mocked(kubectl).mock.calls
    .filter((c) => c[0]?.[0] === "apply")
    .map((c) => JSON.parse(c[1] as string) as { metadata?: { name?: string } })
    .some((m) => (m.metadata?.name ?? "").startsWith("rigel-fix-"));
}

function newCb(): CircuitBreaker {
  return new CircuitBreaker({ maxPerResourcePerHour: 3, maxPerNight: 20, maxAttemptsPerIncident: 3, windowMs: 24 * 3_600_000 });
}

/** A worker output with the triage contract, defaulting to actionable+openFixPR. */
function workerOut(over: Partial<{ actions: unknown[]; analysis: string; verdict: string; verdictReason: string; failed: boolean }> = {}) {
  return {
    actions: [OPEN_FIX_PR], analysis: "the image tag is wrong", costUsd: 0,
    verdict: "actionable", verdictReason: "bad image tag", failed: false,
    ...over,
  } as never;
}

/** When set, a state read returns the last state written instead of the seed. */
let liveState = false;

beforeEach(() => {
  // Each test is a fresh agent: no memory of an earlier test's write.
  resetStateWriteCache();
  liveState = false;
  vi.mocked(runWorker).mockResolvedValue(workerOut());
  // An actionable, dispatchable openFixPR now clears the fix-quality supervisor
  // before dispatch — default it to approve; reject/escalate tests override.
  vi.mocked(runSupervisor).mockResolvedValue(sup("approve"));
  // The digest AI headline — default to a deterministic line so composeDigestMessage
  // never makes a real provider call.
  vi.mocked(runModel).mockResolvedValue({ isError: false, text: "Quiet night." } as never);
});
afterEach(() => {
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

describe("tick() — openFixPR routing (I1 landmine)", () => {
  test("a stray openFixPR (autofix disabled) is recorded and never throws out of tick()", async () => {
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto" } });

    await expect(tick(makeConfig(), newCb(), createLoopState())).resolves.toBeUndefined();

    const state = captured();
    expect(state).toBeDefined();
    expect(state!.audit[0]).toMatchObject({ proposal: "Open fix PR", outcome: "skipped" });
    expect(state!.audit[0]?.detail).toMatch(/autofix is disabled or this workload is outside/);
    // Out of scope ⇒ undispatchable ⇒ no fix-quality review is spent, and it never
    // reached the kubectl preview/executor path.
    expect(state!.queue).toHaveLength(0);
    expect(vi.mocked(runSupervisor)).not.toHaveBeenCalled();
  });

  test("an in-scope, GitOps-tracked openFixPR is queued pending the fix-runner (no throw)", async () => {
    const { captured } = wireCluster({
      configData: {
        enabled: "true",
        confirmPolls: "1",
        mode: "auto",
        autofixEnabled: "true",
        autofixScope: JSON.stringify({ projects: ["default/memos"] }),
      },
      deploymentJSON: DEPLOYMENT_JSON,
    });

    await expect(tick(makeConfig(), newCb(), createLoopState())).resolves.toBeUndefined();

    const state = captured();
    expect(state).toBeDefined();
    // The fix-quality supervisor cleared the change before it was dispatched.
    expect(vi.mocked(runSupervisor)).toHaveBeenCalledTimes(1);
    expect(state!.audit[0]).toMatchObject({ proposal: OPEN_FIX_PR.title, outcome: "queued", tier: "review", actor: "pr" });
    expect(state!.audit[0]?.detail).toContain("fix-runner");
    expect(state!.queue[0]).toMatchObject({ suggestion: OPEN_FIX_PR.title, action: { kind: "openFixPR" } });
  });

  test("an in-scope openFixPR for a pod incident resolves via the pod→Deployment walk (2b)", async () => {
    // The proposal carries NO deployment field; eligibility must walk the pod to
    // Deployment "memos" (not treat the pod name as the Deployment) to find the source.
    const { captured } = wireCluster({
      configData: {
        enabled: "true", confirmPolls: "1", mode: "auto", autofixEnabled: "true",
        autofixScope: JSON.stringify({ projects: ["default/memos"] }),
      },
      deploymentJSON: DEPLOYMENT_JSON,
    });

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(state!.audit[0]).toMatchObject({ outcome: "queued", tier: "review" });
    expect(state!.audit[0]?.detail).toContain("github.com/me/infra@main");
  });

  test("broadcast honors the notify allowlist — only the allowed channel fires", async () => {
    wireCluster({
      configData: {
        enabled: "true", confirmPolls: "1", autofixEnabled: "true",
        autofixScope: JSON.stringify({ projects: ["default/memos"] }),
        webhookUrl: "http://hook", signalApiUrl: "http://sig", signalNumber: "+15550001111",
        notifyChannels: "webhook",
      },
      deploymentJSON: DEPLOYMENT_JSON,
    });

    await tick(makeConfig(), newCb(), createLoopState());

    expect(vi.mocked(deliver)).toHaveBeenCalledWith(expect.objectContaining({ notifyAllowlist: ["webhook"] }), expect.any(String));
  });
});

describe("tick() — triage verdict handling", () => {
  // The verdict's silence/queue SUPPRESSION applies ONLY to loggedError incidents.
  test("loggedError acceptable → recorded skipped and the fingerprint is auto-silenced (no action)", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [], verdict: "acceptable", verdictReason: "handled error, benign" }));
    const { captured } = wireCluster({ configData: LOG_SCAN_CONFIG, pods: [LOG_POD], logText: LOG_TEXT });

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(state!.audit[0]).toMatchObject({ incident: expect.stringContaining("logger-7d9f-abc"), outcome: "skipped", actor: "autonomous" });
    expect(state!.audit[0]?.detail).toMatch(/acceptable — auto-silenced/);
    expect(state!.autoSilenced).toHaveLength(1);
    expect(state!.autoSilenced![0]).toMatch(/^loggedError\|default\|logger-7d9f-abc\|/);
    expect(state!.queue).toHaveLength(0);
  });

  test("loggedError uncertain → queues a low-noise note, no action, no openFixPR dispatch", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [OPEN_FIX_PR], verdict: "uncertain", verdictReason: "cannot tell if real" }));
    const { captured } = wireCluster({ configData: LOG_SCAN_CONFIG, pods: [LOG_POD], logText: LOG_TEXT });

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(state!.audit[0]).toMatchObject({ outcome: "queued", tier: "low" });
    expect(state!.audit[0]?.detail).toMatch(/uncertain/);
    expect(state!.queue[0]).toMatchObject({ suggestion: "cannot tell if real" });
    // It must NOT have been routed to the fix-runner queue (no openFixPR action carried).
    expect(state!.queue[0]?.action).toBeUndefined();
    expect(vi.mocked(runSupervisor)).not.toHaveBeenCalled();
  });

  // A STATUS incident is NEVER silenced/queued by the verdict: its kubectl action
  // executes regardless (pre-triage behavior restored).
  test.each(["acceptable", "uncertain", undefined])(
    "a status incident with a kubectl action executes regardless of verdict=%s (pre-triage restored)",
    async (verdict) => {
      vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART], verdict, verdictReason: "x" }));
      const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto" } });

      await tick(makeConfig(), newCb(), createLoopState());

      const calls = vi.mocked(kubectl).mock.calls.map((c) => c[0]);
      expect(calls).toContainEqual(["rollout", "restart", "deployment/memos", "-n", "default"]);
      const state = captured();
      // Not silenced (acceptable) and not queued (uncertain) by the verdict.
      expect(state!.autoSilenced ?? []).toHaveLength(0);
      expect(state!.queue).toHaveLength(0);
      expect(state!.audit[0]).toMatchObject({ proposal: "Restart memos", outcome: "success", actor: "autonomous" });
    },
  );

  test("a previously auto-silenced incident is dropped before detection confirms (doesn't re-fire)", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [], verdict: "actionable" }));
    let captured: AssistantState | undefined;
    vi.mocked(kubectl).mockImplementation(async (args: string[], stdin?: string) => {
      const cm = args[0] === "get" && args[1] === "configmap" ? args[2] : null;
      // assistant-state already carries the auto-silenced fingerprint from a prior tick.
      if (cm === "assistant-state") return res(JSON.stringify({ data: { "state.json": JSON.stringify({ updatedAt: "", audit: [], queue: [], report: "", autoSilenced: [CRASH_FP] }) } }));
      if (cm === "assistant-config") return res(JSON.stringify({ data: { enabled: "true", confirmPolls: "1", mode: "auto" } }));
      if (args[0] === "get" && args[1] === "pods") return res(JSON.stringify({ items: [CRASH_POD] }));
      if (args[0] === "get" && args[1] === "deployments") return res(JSON.stringify({ items: [] }));
      if (args[0] === "apply") {
        captured = captureState(stdin) ?? captured;
        return res("");
      }
      return res("", 1);
    });

    await tick(makeConfig(), newCb(), createLoopState());

    // The silenced incident never reached the worker → no new audit entry for it.
    expect(vi.mocked(runWorker)).not.toHaveBeenCalled();
    expect(captured!.audit).toHaveLength(0);
  });
});

describe("tick() — openFixPR fix-quality supervisor", () => {
  // An in-scope, GitOps-tracked, actionable openFixPR (CRASH_POD → Deployment memos).
  const tracked = () =>
    wireCluster({
      configData: {
        enabled: "true", confirmPolls: "1", mode: "auto", autofixEnabled: "true",
        autofixScope: JSON.stringify({ projects: ["default/memos"] }),
      },
      deploymentJSON: DEPLOYMENT_JSON,
    });

  test("approve → dispatched (queued pending the fix-runner)", async () => {
    vi.mocked(runSupervisor).mockResolvedValue(sup("approve", "minimal and correct"));
    const { captured } = tracked();

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(vi.mocked(runSupervisor)).toHaveBeenCalledTimes(1);
    // The supervisor judged FIX QUALITY (empty command, not a kubectl preview).
    expect(vi.mocked(runSupervisor).mock.calls[0]![4]).toBe("");
    expect(state!.audit[0]).toMatchObject({ outcome: "queued", tier: "review" });
    expect(state!.queue[0]).toMatchObject({ action: { kind: "openFixPR" } });
    // The dispatch actually created the per-fix ConfigMap + one-shot Job.
    const applied = vi.mocked(kubectl).mock.calls
      .filter((c) => c[0]?.[0] === "apply")
      .map((c) => JSON.parse(c[1] as string) as { kind: string; metadata: { name: string } });
    expect(applied.some((m) => m.kind === "ConfigMap" && m.metadata.name.startsWith("rigel-fix-"))).toBe(true);
    expect(applied.some((m) => m.kind === "Job" && m.metadata.name.startsWith("rigel-fix-"))).toBe(true);
  });

  test("reject → recorded skipped, NOT dispatched (no fix-runner queue entry)", async () => {
    vi.mocked(runSupervisor).mockResolvedValue(sup("reject", "wrong file"));
    const { captured } = tracked();

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(state!.audit[0]).toMatchObject({ outcome: "skipped", verdict: "rejected", tier: "review" });
    expect(state!.audit[0]?.detail).toMatch(/Opus rejected the fix/);
    expect(state!.queue).toHaveLength(0);
  });

  test("escalate → queued for a human (no dispatch)", async () => {
    vi.mocked(runSupervisor).mockResolvedValue(sup("escalate", "not confident"));
    const { captured } = tracked();

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(state!.audit[0]).toMatchObject({ outcome: "queued", verdict: "escalated", tier: "review" });
    expect(state!.audit[0]?.detail).toMatch(/Opus escalated the fix/);
    expect(state!.queue[0]).toMatchObject({ action: { kind: "openFixPR" } });
    expect(state!.queue[0]?.reason).toBe("fix PR, set to Review: Opus escalated: not confident");
  });

  test("supervisor THROW → fail-closed, queued for a human (never opens a PR)", async () => {
    vi.mocked(runSupervisor).mockRejectedValue(new Error("supervisor unreachable"));
    const { captured } = tracked();

    await expect(tick(makeConfig(), newCb(), createLoopState())).resolves.toBeUndefined();

    const state = captured();
    expect(state!.audit[0]).toMatchObject({ outcome: "queued", verdict: "escalated", tier: "review" });
    expect(state!.audit[0]?.detail).toMatch(/fail-closed/);
    expect(state!.queue[0]?.reason).toBe("fix PR, set to Review: supervisor error (fail-closed)");
  });

  test("a non-actionable verdict for an in-scope openFixPR → no PR, no supervisor call", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [OPEN_FIX_PR], verdict: "acceptable", verdictReason: "benign" }));
    const { captured } = tracked();

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    // CRASH_POD is a STATUS incident, so an acceptable verdict does NOT silence it;
    // the openFixPR is simply skipped for being non-actionable.
    expect(vi.mocked(runSupervisor)).not.toHaveBeenCalled();
    expect(state!.audit[0]).toMatchObject({ proposal: OPEN_FIX_PR.label, outcome: "skipped", tier: "review" });
    expect(state!.audit[0]?.detail).toMatch(/not actionable/);
    expect(state!.queue).toHaveLength(0);
    expect(state!.autoSilenced ?? []).toHaveLength(0);
  });

  test("an approved openFixPR NEVER reaches the kubectl executor (no mutating kubectl)", async () => {
    vi.mocked(runSupervisor).mockResolvedValue(sup("approve"));
    tracked();

    await tick(makeConfig(), newCb(), createLoopState());

    // No mutating verbs ran — only reads (get) and the state write (apply). In
    // particular toKubectlInvocations(openFixPR) THROWS, so any leak to the executor
    // would have aborted the tick.
    const verbs = vi.mocked(kubectl).mock.calls.map((c) => c[0]?.[0]);
    for (const v of ["rollout", "scale", "set", "delete", "cordon", "uncordon"]) {
      expect(verbs).not.toContain(v);
    }
  });
});

describe("tick() — fix-Job reconcile (Phase 4 loop close)", () => {
  // A finished fix Job, stamped with the provenance annotations the reconcile reads.
  const FIX_JOB_NAME = "rigel-fix-memos-abc123";
  const fixJob = {
    metadata: {
      name: FIX_JOB_NAME,
      annotations: {
        "rigel.dev/fingerprint": CRASH_FP,
        "rigel.dev/file-path": "apps/memos/deployment.yaml",
        "rigel.dev/incident": "default/memos-7d9f-abc: CrashLoopBackOff",
        "rigel.dev/repo-url": "https://github.com/me/infra",
        "rigel.dev/branch": "main",
        "rigel.dev/source": "memos",
        "rigel.dev/title": "Bump memos image",
      },
    },
    status: { succeeded: 1 },
  };
  const TERM = JSON.stringify({ ok: true, prUrl: "https://github.com/me/infra/pull/7", branch: "rigel/fix-memos" });

  test("records the opened PR, then GCs the Job + ConfigMap AFTER the durable state write", async () => {
    let captured: AssistantState | undefined;
    // Track call order to prove GC runs AFTER the state write (apply) — losing an
    // opened PR by deleting before persisting would be the bug.
    const order: string[] = [];
    vi.mocked(kubectl).mockImplementation(async (args: string[], stdin?: string) => {
      const cm = args[0] === "get" && args[1] === "configmap" ? args[2] : null;
      if (cm === "assistant-state") return res("{}");
      if (cm === "assistant-config") return res(JSON.stringify({ data: { enabled: "true", confirmPolls: "1", mode: "auto" } }));
      if (args[0] === "get" && args[1] === "pods") return res(JSON.stringify({ items: [] }));
      if (args[0] === "get" && args[1] === "deployments") return res(JSON.stringify({ items: [] }));
      if (args[0] === "get" && args[1] === "jobs") return res(JSON.stringify({ items: [fixJob] }));
      if (args[0] === "get" && args[1] === "pod") return res(TERM); // jsonpath term message
      if (args[0] === "apply") { order.push("apply"); captured = captureState(stdin) ?? captured; return res(""); }
      if (args[0] === "delete") { order.push(`delete ${args[1]}`); return res(""); }
      return res("", 1);
    });

    await expect(tick(makeConfig(), newCb(), createLoopState())).resolves.toBeUndefined();

    expect(captured!.pullRequests).toHaveLength(1);
    expect(captured!.audit[0]).toMatchObject({ outcome: "success", tier: "review", actor: "pr" });
    expect(captured!.pullRequests![0]).toMatchObject({
      status: "open", prUrl: "https://github.com/me/infra/pull/7", app: "memos", kind: "config",
    });
    // The Job + its same-named ConfigMap were both GC'd, and only AFTER the state write.
    expect(order).toEqual(["apply", "delete job", "delete configmap"]);
  });
});

describe("tick() — eligibility hardening", () => {
  test("a kubectl spawn-reject during eligibility resolution does NOT abort the tick", async () => {
    // CRASH_POD is in autofix scope, so eligibility calls resolveRepo → kubectl
    // `get deployment` — make THAT call REJECT (a spawn error, not a non-zero exit).
    // The tick must still complete and remediate the proposed kubectl action.
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART], verdict: "actionable" }));
    let captured: AssistantState | undefined;
    vi.mocked(kubectl).mockImplementation(async (args: string[], stdin?: string) => {
      const cm = args[0] === "get" && args[1] === "configmap" ? args[2] : null;
      if (cm === "assistant-state") return res("{}");
      if (cm === "assistant-config") {
        return res(JSON.stringify({ data: { enabled: "true", confirmPolls: "1", mode: "auto", autofixEnabled: "true", autofixScope: JSON.stringify({ projects: ["default/memos"] }) } }));
      }
      if (args[0] === "get" && args[1] === "pods") return res(JSON.stringify({ items: [CRASH_POD] }));
      if (args[0] === "get" && args[1] === "deployments") return res(JSON.stringify({ items: [] }));
      if (args[0] === "get" && args[1] === "deployment") throw new Error("spawn kubectl ENOENT");
      if (args[0] === "rollout") return res("restarted");
      if (args[0] === "apply") {
        captured = captureState(stdin) ?? captured;
        return res("");
      }
      return res("", 1);
    });

    await expect(tick(makeConfig(), newCb(), createLoopState())).resolves.toBeUndefined();

    // The proposed kubectl remediation still ran (eligibility downgraded to not-eligible).
    const calls = vi.mocked(kubectl).mock.calls.map((c) => c[0]);
    expect(calls).toContainEqual(["rollout", "restart", "deployment/memos", "-n", "default"]);
    expect(captured!.audit[0]).toMatchObject({ proposal: "Restart memos", outcome: "success" });
  });
});

describe("tick() — per-day fix-PR budget", () => {
  test("at the budget (recorded open PRs) → skipped before the supervisor, no Job created", async () => {
    // cap 2, with 2 recorded OPEN PRs inside the 24h window ⇒ budget exhausted.
    const seed = {
      updatedAt: "", audit: [], queue: [], report: "",
      pullRequests: [openPr({ fingerprint: "p1", filePath: "a.yaml" }), openPr({ fingerprint: "p2", filePath: "b.yaml" })],
    };
    const { captured } = wireCluster({ configData: budgetConfig("2"), deploymentJSON: DEPLOYMENT_JSON, stateSeed: seed });

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    // Skipped BEFORE spending an Opus fix-quality review, and no fix Job was created.
    expect(vi.mocked(runSupervisor)).not.toHaveBeenCalled();
    expect(state!.audit[0]).toMatchObject({ proposal: OPEN_FIX_PR.label, outcome: "skipped", tier: "review" });
    expect(state!.audit[0]?.detail).toMatch(/daily fix-PR budget reached \(2\/2\)/);
    expect(dispatchedAFix()).toBe(false);
  });

  test("under the budget → the fix is dispatched (Job created)", async () => {
    // cap 2, only 1 recorded open PR ⇒ a slot remains.
    const seed = { updatedAt: "", audit: [], queue: [], report: "", pullRequests: [openPr({ fingerprint: "p1" })] };
    const { captured } = wireCluster({ configData: budgetConfig("2"), deploymentJSON: DEPLOYMENT_JSON, stateSeed: seed });

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(vi.mocked(runSupervisor)).toHaveBeenCalledTimes(1);
    expect(state!.audit[0]).toMatchObject({ outcome: "queued", tier: "review" });
    expect(dispatchedAFix()).toBe(true);
  });

  test("an IN-FLIGHT fix Job counts toward the budget (recorded 1 + in-flight 1 = cap 2 → skip)", async () => {
    const seed = { updatedAt: "", audit: [], queue: [], report: "", pullRequests: [openPr({ fingerprint: "p1" })] };
    // A still-RUNNING fix Job (no succeeded/failed/conditions) — counts as in-flight,
    // and the reconcile leaves it untouched (not complete) so it stays a pure count.
    const inflight = { metadata: { name: "rigel-fix-inflight", annotations: {} }, status: {} };
    const { captured } = wireCluster({
      configData: budgetConfig("2"), deploymentJSON: DEPLOYMENT_JSON, stateSeed: seed, fixJobs: [inflight],
    });

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(vi.mocked(runSupervisor)).not.toHaveBeenCalled();
    expect(state!.audit[0]?.detail).toMatch(/daily fix-PR budget reached \(2\/2\)/);
    expect(dispatchedAFix()).toBe(false);
  });

  test("a recorded PR aged past 24h frees its slot (dispatch proceeds)", async () => {
    // cap 1, with the only recorded PR opened 25h ago ⇒ out of window ⇒ 0 counts.
    const oldIso = new Date(Date.now() - 25 * 3_600_000).toISOString();
    const seed = { updatedAt: "", audit: [], queue: [], report: "", pullRequests: [openPr({ fingerprint: "p1", at: oldIso })] };
    const { captured } = wireCluster({ configData: budgetConfig("1"), deploymentJSON: DEPLOYMENT_JSON, stateSeed: seed });

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(vi.mocked(runSupervisor)).toHaveBeenCalledTimes(1);
    expect(state!.audit[0]).toMatchObject({ outcome: "queued", tier: "review" });
    expect(dispatchedAFix()).toBe(true);
  });

  test("a fresh recorded PR at cap 1 → skip (proves the 24h-window edge is live, not always-free)", async () => {
    const seed = { updatedAt: "", audit: [], queue: [], report: "", pullRequests: [openPr({ fingerprint: "p1" })] };
    const { captured } = wireCluster({ configData: budgetConfig("1"), deploymentJSON: DEPLOYMENT_JSON, stateSeed: seed });

    await tick(makeConfig(), newCb(), createLoopState());

    expect(dispatchedAFix()).toBe(false);
    expect(captured()!.audit[0]?.detail).toMatch(/daily fix-PR budget reached \(1\/1\)/);
  });

  // I1 fail-closed: an UNREADABLE in-flight Job list must NOT read as 0 in-flight
  // (which would let up to ~2x-cap PRs open in one tick). Both failure modes — a
  // non-zero `get jobs` exit (RBAC / 429 / timeout) AND a spawn throw — must defer
  // ALL fix-PR dispatch this tick. cap is generous (5) and there are 0 recorded
  // PRs, so ONLY a fail-closed budget can explain the skip.
  test.each(["nonzero", "throw"] as const)(
    "an unreadable in-flight Job list (%s) defers ALL fix-PR dispatch (cap unbreachable)",
    async (mode) => {
      const { captured } = wireCluster({
        configData: budgetConfig("5"), deploymentJSON: DEPLOYMENT_JSON, failJobsList: mode,
      });

      await expect(tick(makeConfig(), newCb(), createLoopState())).resolves.toBeUndefined();

      const state = captured();
      // No fix Job/ConfigMap applied, and the Opus fix-quality review was never spent.
      expect(dispatchedAFix()).toBe(false);
      expect(vi.mocked(runSupervisor)).not.toHaveBeenCalled();
      expect(state!.audit[0]).toMatchObject({ proposal: OPEN_FIX_PR.label, outcome: "skipped", tier: "review" });
      expect(state!.audit[0]?.detail).toMatch(/budget unverifiable .*unreadable/);
    },
  );
});

describe("tick() — auto-silence report visibility", () => {
  test("a benign auto-silenced issue is surfaced in state.report", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [], verdict: "acceptable", verdictReason: "handled error, benign" }));
    const { captured } = wireCluster({ configData: LOG_SCAN_CONFIG, pods: [LOG_POD], logText: LOG_TEXT });

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(state!.autoSilenced).toHaveLength(1);
    expect(state!.report).toMatch(/Auto-silenced 1 benign issue\(s\): default\/logger-7d9f-abc/);
  });
});

describe("tick() — two-phase split: incident history + scheduled digests", () => {
  // A daily digest at 00:00 UTC: today's slot is always ≤ now (the UTC day has
  // already started), so an armed-yesterday subscription is unconditionally due.
  const SIGNAL_DIGEST = {
    id: "a", enabled: true, label: "Morning", channel: "signal",
    days: [0, 1, 2, 3, 4, 5, 6], time: "00:00", timezone: "UTC",
    lookback: { mode: "sinceLast" }, createdAt: "2026-06-30T00:00:00.000Z",
  };

  test("records a confirmed incident to history even while paused (enabled=false)", async () => {
    const { captured } = wireCluster({ configData: { enabled: "false", confirmPolls: "1" } });

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(state).toBeDefined();
    // The observe phase ran despite the kill-switch — the incident is in the history.
    expect(state!.incidents).toHaveLength(1);
    expect(state!.incidents![0]).toMatchObject({ fingerprint: CRASH_FP, disposition: "flagged" });
    // Paused: remediation (the worker) never ran.
    expect(vi.mocked(runWorker)).not.toHaveBeenCalled();
  });

  test("a confirmed incident the remediate phase fixes is recorded as autoFixed (single record)", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART], verdict: "actionable" }));
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto" } });

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    // touchIncident created it "flagged" in observe; record() UPGRADED it via the
    // success outcome — one record, not two.
    expect(state!.incidents).toHaveLength(1);
    expect(state!.incidents![0]).toMatchObject({ fingerprint: CRASH_FP, disposition: "autoFixed" });
    expect(state!.audit[0]).toMatchObject({ proposal: "Restart memos", outcome: "success" });
  });

  test("a recovered incident is marked resolved in the history", async () => {
    // A prior tick saw + flagged CRASH_FP (seed it + prime the debounce streak); now
    // the pod is gone, so the observe phase must resolve the open record.
    const loop = createLoopState();
    loop.streaks.set(CRASH_FP, 1);
    loop.handled.add(CRASH_FP);
    const seed = {
      updatedAt: "", audit: [], queue: [], report: "",
      incidents: [{
        at: "2026-06-30T00:00:00.000Z", lastSeenAt: "2026-06-30T00:05:00.000Z",
        fingerprint: CRASH_FP, location: "default/memos-7d9f-abc",
        reason: "CrashLoopBackOff", disposition: "flagged",
      }],
    };
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1" }, pods: [], stateSeed: seed });

    await tick(makeConfig(), newCb(), loop);

    const state = captured();
    expect(state!.incidents).toHaveLength(1);
    expect(state!.incidents![0]).toMatchObject({ fingerprint: CRASH_FP, disposition: "resolved" });
    expect(state!.incidents![0]?.resolvedAt).toBeTruthy();
  });

  test("a due digest sends to its channel and stamps lastSentAt before writeState", async () => {
    const { captured } = wireCluster({
      configData: {
        enabled: "true", confirmPolls: "1",
        signalApiUrl: "http://sig", signalNumber: "+15550001111",
        digests: JSON.stringify([SIGNAL_DIGEST]),
      },
      pods: [],
      stateSeed: { updatedAt: "", audit: [], queue: [], report: "", digestState: { lastSentAt: { a: "2020-01-01T00:00:00.000Z" } } },
    });

    const before = Date.now();
    await tick(makeConfig(), newCb(), createLoopState());
    const after = Date.now();

    // Went out via the SIGNAL channel exactly once (not flushNotifications — there
    // were no incidents this tick)...
    expect(vi.mocked(sendToChannel)).toHaveBeenCalledTimes(1);
    expect(vi.mocked(sendToChannel)).toHaveBeenCalledWith(expect.anything(), "signal", expect.any(String));
    // ...and the persisted send-state advanced from the armed-yesterday seed to ~now.
    const stamped = captured()!.digestState!.lastSentAt.a!;
    expect(stamped).not.toBe("2020-01-01T00:00:00.000Z");
    const t = Date.parse(stamped);
    expect(t).toBeGreaterThanOrEqual(before);
    expect(t).toBeLessThanOrEqual(after);
  });

  test("a stale run-now token does NOT re-send", async () => {
    // lastSentAt is in the FUTURE so the schedule isn't due either — the only thing
    // that could send is the run-now trigger, whose token was already processed.
    const future = new Date(Date.now() + 3_600_000).toISOString();
    const { captured } = wireCluster({
      configData: {
        enabled: "true", confirmPolls: "1",
        signalApiUrl: "http://sig", signalNumber: "+15550001111",
        digests: JSON.stringify([SIGNAL_DIGEST]),
        digestRunNow: JSON.stringify({ id: "a", mode: "send", token: "tok-1" }),
      },
      pods: [],
      stateSeed: { updatedAt: "", audit: [], queue: [], report: "", digestState: { lastSentAt: { a: future }, lastRunNowToken: "tok-1" } },
    });

    await tick(makeConfig(), newCb(), createLoopState());

    expect(vi.mocked(sendToChannel)).not.toHaveBeenCalled();
    expect(captured()!.digestState!.lastSentAt.a).toBe(future);
  });
});

const READY_LONG_AGO = new Date(Date.now() - 10 * 60_000).toISOString();
const OUR_CORDONED_NODE = {
  metadata: { name: "k3s-slave", annotations: { "rigel.run/cordoned-by": "assistant" } },
  spec: { unschedulable: true },
  status: { conditions: [{ type: "Ready", status: "True", lastTransitionTime: READY_LONG_AGO }] },
};
const mutated = (verb: string) => vi.mocked(kubectl).mock.calls.some((c) => c[0]?.[0] === verb);

describe("tick() — action levels", () => {
  test.each([
    ["auto", "success", true, undefined],
    ["ask", "queued", false, "restart"],
    ["off", "skipped", false, undefined],
  ] as const)("restart at %s → %s", async (level, outcome, ran, queuedKind) => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART] }));
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto", actionLevels: JSON.stringify({ restart: level }) } });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(captured()!.audit[0]).toMatchObject({ proposal: "Restart memos", outcome, tier: level });
    expect(captured()!.queue[0]?.action?.kind).toBe(queuedKind);
    expect(mutated("rollout")).toBe(ran);
  });

  test("restart at review goes to the supervisor and runs on approve", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART] }));
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto", actionLevels: JSON.stringify({ restart: "review" }) } });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(runSupervisor)).toHaveBeenCalled();
    expect(captured()!.audit[0]).toMatchObject({ outcome: "success", verdict: "approved", tier: "review" });
  });

  test("restart at review queues with a Review reason when Opus escalates", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART] }));
    vi.mocked(runSupervisor).mockResolvedValue(sup("escalate", "not sure"));
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto", actionLevels: JSON.stringify({ restart: "review" }) } });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(captured()!.queue[0]).toMatchObject({ reason: "set to Review: Opus escalated: not sure", action: { kind: "restart" } });
    expect(mutated("rollout")).toBe(false);
  });

  test("restart at review queues with a Review reason when the supervisor fails", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART] }));
    vi.mocked(runSupervisor).mockRejectedValue(new Error("unreachable"));
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto", actionLevels: JSON.stringify({ restart: "review" }) } });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(captured()!.queue[0]).toMatchObject({ reason: "set to Review: supervisor error (fail-closed)", action: { kind: "restart" } });
    expect(mutated("rollout")).toBe(false);
  });

  test("an Ask notification says why it is waiting", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART] }));
    wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto", webhookUrl: "http://hook", notifyChannels: "webhook", actionLevels: JSON.stringify({ restart: "ask" }) } });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(runModel)).toHaveBeenCalledWith(expect.objectContaining({ prompt: expect.stringContaining("Waiting on your OK: Restart memos (set to Ask me in Action levels)") }));
    expect(vi.mocked(deliver)).toHaveBeenCalledWith(expect.anything(), "Quiet night.");
  });

  test("off records a skip with no notification", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART] }));
    const { captured } = wireCluster({
      configData: { enabled: "true", confirmPolls: "1", mode: "auto", webhookUrl: "http://hook", notifyChannels: "webhook", actionLevels: JSON.stringify({ restart: "off" }) },
    });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(captured()!.audit[0]!.detail).toBe("turned off in Action levels");
    expect(captured()!.queue).toHaveLength(0);
    expect(vi.mocked(sendToChannel)).not.toHaveBeenCalled();
  });

  test("a node the assistant cordoned is uncordoned at Balanced (auto), without the worker", async () => {
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto" }, pods: [], nodes: [OUR_CORDONED_NODE] });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(runWorker)).not.toHaveBeenCalled();
    expect(mutated("uncordon")).toBe(true);
    expect(captured()!.audit[0]).toMatchObject({ outcome: "success", tier: "auto", fingerprint: "cordonedNode||k3s-slave|ReadyAgain" });
    expect(captured()!.incidents![0]!.location).toBe("k3s-slave");
  });

  test("own-cordon undo follows the Uncordon level (ask → queued, no uncordon)", async () => {
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto", actionLevels: JSON.stringify({ uncordon: "ask" }) }, pods: [], nodes: [OUR_CORDONED_NODE] });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(mutated("uncordon")).toBe(false);
    expect(captured()!.queue).toHaveLength(1);
    expect(captured()!.queue[0]!.action!.kind).toBe("uncordon");
  });

  test("own-cordon undo respects advisory mode like every other action", async () => {
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "advisory" }, pods: [], nodes: [OUR_CORDONED_NODE] });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(mutated("uncordon")).toBe(false);
    expect(captured()!.queue[0]).toMatchObject({ reason: "advisory mode — suggestion only", action: { kind: "uncordon", node: "k3s-slave" } });
  });

  test("own-cordon undo at review goes to the supervisor and uncordons on approve", async () => {
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto", actionLevels: JSON.stringify({ uncordon: "review" }) }, pods: [], nodes: [OUR_CORDONED_NODE] });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(runSupervisor)).toHaveBeenCalledTimes(1);
    expect(vi.mocked(runSupervisor).mock.calls[0]![1]).toMatchObject({ incidentKind: "cordonedNode", name: "k3s-slave" });
    expect(mutated("uncordon")).toBe(true);
    expect(captured()!.audit[0]).toMatchObject({ outcome: "success", verdict: "approved", tier: "review" });
  });

  test("own-cordon undo at off is skipped and never uncordons", async () => {
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto", actionLevels: JSON.stringify({ uncordon: "off" }) }, pods: [], nodes: [OUR_CORDONED_NODE] });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(mutated("uncordon")).toBe(false);
    expect(captured()!.audit[0]).toMatchObject({ outcome: "skipped", tier: "off" });
    expect(captured()!.queue).toHaveLength(0);
  });

  test("own-cordon undo outside the quiet-hours window is queued, not run", async () => {
    const start = (new Date().getHours() + 2) % 24;
    const hh = (h: number) => `${String(h).padStart(2, "0")}:00`;
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "window", window: `${hh(start)}-${hh((start + 1) % 24)}` }, pods: [], nodes: [OUR_CORDONED_NODE] });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(mutated("uncordon")).toBe(false);
    expect(captured()!.queue[0]).toMatchObject({ reason: "outside quiet-hours window — queued for approval", action: { kind: "uncordon" } });
  });

  test("own-cordon undo vetoed by the breaker is queued for approval, not run", async () => {
    const cb = newCb();
    cb.record("earlier", "node/k3s-slave", Date.now());
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto", maxPerResourcePerHour: "1" }, pods: [], nodes: [OUR_CORDONED_NODE] });
    await tick(makeConfig(), cb, createLoopState());
    expect(mutated("uncordon")).toBe(false);
    expect(captured()!.queue[0]).toMatchObject({ action: { kind: "uncordon" } });
    expect(captured()!.queue[0]!.reason).toMatch(/^hit the action limit: /);
    expect(captured()!.audit[0]).toMatchObject({ outcome: "queued", tier: "auto" });
  });

  test("openFixPR at auto dispatches without the fix-quality supervisor", async () => {
    wireCluster({ configData: { ...budgetConfig("5"), actionLevels: JSON.stringify({ openFixPR: "auto" }) }, deploymentJSON: DEPLOYMENT_JSON });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(runSupervisor)).not.toHaveBeenCalled();
    expect(dispatchedAFix()).toBe(true);
  });

  test("openFixPR at auto in advisory mode is queued with its action, not dispatched", async () => {
    const { captured } = wireCluster({ configData: { ...budgetConfig("5"), mode: "advisory", actionLevels: JSON.stringify({ openFixPR: "auto" }) }, deploymentJSON: DEPLOYMENT_JSON });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(runSupervisor)).not.toHaveBeenCalled();
    expect(dispatchedAFix()).toBe(false);
    expect(captured()!.queue[0]).toMatchObject({ action: { kind: "openFixPR" }, reason: "advisory mode — suggestion only" });
    expect(captured()!.audit[0]).toMatchObject({ outcome: "queued", tier: "auto", detail: "advisory mode — suggestion only" });
  });

  test("openFixPR approved at review in advisory mode is queued, not dispatched", async () => {
    const { captured } = wireCluster({ configData: { ...budgetConfig("5"), mode: "advisory" }, deploymentJSON: DEPLOYMENT_JSON });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(runSupervisor)).toHaveBeenCalledTimes(1);
    expect(dispatchedAFix()).toBe(false);
    expect(captured()!.queue[0]).toMatchObject({ action: { kind: "openFixPR" } });
    expect(captured()!.audit[0]).toMatchObject({ outcome: "queued", tier: "review" });
  });

  test("a dispatched fix PR is recorded at the openFixPR level", async () => {
    const { captured } = wireCluster({ configData: { ...budgetConfig("5"), actionLevels: JSON.stringify({ openFixPR: "auto" }) }, deploymentJSON: DEPLOYMENT_JSON });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(dispatchedAFix()).toBe(true);
    expect(captured()!.audit[0]).toMatchObject({ outcome: "queued", tier: "auto", actor: "pr" });
  });

  test("an Ask fix PR notifies in the same format as an Ask kubectl action", async () => {
    wireCluster({ configData: { ...budgetConfig("5"), webhookUrl: "http://hook", notifyChannels: "webhook", actionLevels: JSON.stringify({ openFixPR: "ask" }) }, deploymentJSON: DEPLOYMENT_JSON });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(runModel)).toHaveBeenCalledWith(expect.objectContaining({ prompt: expect.stringContaining("▸ Waiting on your OK: Open fix PR (set to Ask me in Action levels)") }));
    expect(vi.mocked(deliver)).toHaveBeenCalledWith(expect.anything(), "Quiet night.");
  });

  test("openFixPR at off skips the repo resolve entirely", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART] }));
    wireCluster({ configData: { ...budgetConfig("5"), actionLevels: JSON.stringify({ openFixPR: "off" }) }, deploymentJSON: DEPLOYMENT_JSON });
    await tick(makeConfig(), newCb(), createLoopState());
    const calls = vi.mocked(kubectl).mock.calls.map((c) => c[0]);
    expect(calls.some((a) => a[0] === "get" && a[1] === "deployment")).toBe(false);
    expect(calls.some((a) => a[0] === "get" && a[1] === "configmap" && a[2] === "rigel-git-sources")).toBe(false);
    expect(vi.mocked(runWorker).mock.calls[0]![2]).toBeNull();
  });

  test("openFixPR at ask queues it, no dispatch", async () => {
    const { captured } = wireCluster({ configData: { ...budgetConfig("5"), actionLevels: JSON.stringify({ openFixPR: "ask" }) }, deploymentJSON: DEPLOYMENT_JSON });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(dispatchedAFix()).toBe(false);
    expect(captured()!.queue).toHaveLength(1);
    expect(captured()!.queue[0]!.action!.kind).toBe("openFixPR");
  });

  test.each([
    { label: "Drain k3s-slave", kind: "drain", node: "k3s-slave" },
    { label: "Delete the stuck PVC", kind: "command", args: ["delete", "pvc", "data-0", "-n", "default"] },
  ])("a $kind proposal is queued as a note with no runnable action", async (proposal) => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [proposal] }));
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto" } });
    await expect(tick(makeConfig(), newCb(), createLoopState())).resolves.toBeUndefined();
    const state = captured()!;
    expect(state.queue).toHaveLength(1);
    expect(state.queue[0]!.action).toBeUndefined();
    expect(state.queue[0]!.reason).toBe("not an action the agent can take; run it yourself in Rigel");
    expect(state.audit[0]).toMatchObject({ proposal: proposal.label, tier: "ask", outcome: "queued" });
    expect(state.audit[0]!.command).toBeUndefined();
    for (const v of ["drain", "delete", "rollout", "scale", "set", "cordon", "uncordon"]) expect(mutated(v)).toBe(false);
  });

  test("a malformed proposal of a known kind is recorded as skipped without aborting the tick", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [{ label: "Restart it", kind: "restart" }] }));
    const { captured } = wireCluster({ configData: { enabled: "true", confirmPolls: "1", mode: "auto" } });
    await expect(tick(makeConfig(), newCb(), createLoopState())).resolves.toBeUndefined();
    expect(captured()!.audit[0]).toMatchObject({ proposal: "Restart it", outcome: "skipped", tier: "auto" });
    expect(captured()!.audit[0]!.detail).toBe("malformed proposal: action is missing required field: deployment");
    expect(mutated("rollout")).toBe(false);
  });
});

describe("tick() — circuit breaker", () => {
  test("a cordon and a later uncordon of the same node share one breaker key", async () => {
    const cb = newCb();
    const limits = { enabled: "true", confirmPolls: "1", mode: "auto", maxPerResourcePerHour: "1" };
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [{ label: "Cordon k3s-slave", kind: "cordon", node: "k3s-slave" }] }));
    wireCluster({ configData: limits });
    await tick(makeConfig(), cb, createLoopState());
    expect(mutated("cordon")).toBe(true);

    const { captured } = wireCluster({ configData: limits, pods: [], nodes: [OUR_CORDONED_NODE] });
    await tick(makeConfig(), cb, createLoopState());
    expect(mutated("uncordon")).toBe(false);
    expect(captured()!.queue[0]!.reason).toBe("hit the action limit: resource node/k3s-slave hit its hourly cap (1)");
  });

  test("a breaker veto queues the action for approval with the breaker reason", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART] }));
    const { captured } = wireCluster({
      configData: { enabled: "true", confirmPolls: "1", mode: "auto", webhookUrl: "http://hook", notifyChannels: "webhook", maxPerNight: "0" },
    });
    await tick(makeConfig(), newCb(), createLoopState());
    const why = "hit the action limit: nightly total cap reached (0)";
    expect(mutated("rollout")).toBe(false);
    expect(captured()!.queue[0]).toMatchObject({ reason: why, action: { kind: "restart" } });
    expect(captured()!.audit[0]).toMatchObject({ outcome: "queued", tier: "auto", detail: "circuit-breaker: nightly total cap reached (0)" });
    expect(vi.mocked(runModel)).toHaveBeenCalledWith(expect.objectContaining({ prompt: expect.stringContaining(`Waiting on your OK: Restart memos (${why})`) }));
    expect(vi.mocked(deliver)).toHaveBeenCalledWith(expect.anything(), "Quiet night.");
  });
});

describe("tick() — circuit breaker on fix PRs", () => {
  test("a breaker veto queues an Auto fix PR for approval instead of dispatching it", async () => {
    const cb = newCb();
    for (let i = 0; i < 3; i++) cb.record("earlier", "default/memos", Date.now());
    const { captured } = wireCluster({ configData: { ...budgetConfig("5"), actionLevels: JSON.stringify({ openFixPR: "auto" }) }, deploymentJSON: DEPLOYMENT_JSON });
    await tick(makeConfig(), cb, createLoopState());
    expect(dispatchedAFix()).toBe(false);
    expect(captured()!.queue[0]).toMatchObject({ action: { kind: "openFixPR" } });
    expect(captured()!.queue[0]!.reason).toMatch(/^hit the action limit: /);
    expect(captured()!.audit[0]).toMatchObject({ outcome: "queued", tier: "auto" });
  });

  test("a dispatched fix PR counts toward the breaker", async () => {
    const cb = newCb();
    const record = vi.spyOn(cb, "record");
    wireCluster({ configData: { ...budgetConfig("5"), actionLevels: JSON.stringify({ openFixPR: "auto" }) }, deploymentJSON: DEPLOYMENT_JSON });
    await tick(makeConfig(), cb, createLoopState());
    expect(dispatchedAFix()).toBe(true);
    expect(record).toHaveBeenCalledWith(CRASH_FP, "default/memos", expect.any(Number));
  });
});

/** One inbound chat poll run to completion: the reply sent and the chat state
 *  written. Chat no longer rides on tick(), so no tick runs here. */
async function chatTick(cfg: Config, cb: CircuitBreaker, loop: LoopState): Promise<void> {
  liveState = true;
  await pollInbound(cfg, cb, loop);
  await loop.threads.idle();
  await loop.stateLock.run(async () => {});
}

const CHAT_CONFIG = { enabled: "true", confirmPolls: "1", mode: "auto", signalApiUrl: "http://sig", signalNumber: "+15550001111", signalRecipients: "+15550002222" };
const UNCORDON = { label: "Uncordon k3s-slave", kind: "uncordon", node: "k3s-slave" };
const QUEUED_UNCORDON = { at: "2026-10-11T00:00:00.000Z", fingerprint: "cordonedNode||k3s-slave|ReadyAgain", incident: "k3s-slave: ReadyAgain", suggestion: UNCORDON.label, reason: "set to Ask me in Action levels", action: UNCORDON };

/** Drive one chat message through chatTick(): the operator texts, and the chat
 *  model replies with an action block for `action`. */
function chatSays(action: Record<string, unknown>): void {
  vi.mocked(receiveSignal).mockResolvedValue([{ envelope: { sourceNumber: "+15550002222", dataMessage: { message: "yes, do it", timestamp: 42 } } }] as never);
  vi.mocked(runModel).mockResolvedValue({ isError: false, text: "On it.\n```action\n" + JSON.stringify(action) + "\n```", sessionId: "s1", costUsd: 0 } as never);
}

describe("pollInbound() — chat approvals", () => {
  test("approving a queued uncordon is recorded at the Uncordon level and keyed on the node", async () => {
    const cb = newCb();
    const record = vi.spyOn(cb, "record");
    chatSays(UNCORDON);
    const { captured } = wireCluster({ configData: { ...CHAT_CONFIG, actionLevels: JSON.stringify({ uncordon: "ask" }) }, pods: [], stateSeed: { updatedAt: "", audit: [], queue: [QUEUED_UNCORDON], report: "" } });
    await chatTick(makeConfig(), cb, createLoopState());
    expect(mutated("uncordon")).toBe(true);
    expect(captured()!.audit[0]).toMatchObject({ actor: "chat", tier: "ask", verdict: "approved", outcome: "success", fingerprint: QUEUED_UNCORDON.fingerprint });
    expect(record).toHaveBeenCalledWith(QUEUED_UNCORDON.fingerprint, "node/k3s-slave", expect.any(Number));
    expect(captured()!.queue).toHaveLength(0);
  });

  test("a typed uncordon approval copied from the chat context runs both commands and drops the item", async () => {
    chatSays(UNCORDON);
    const { captured } = wireCluster({ configData: CHAT_CONFIG, pods: [], stateSeed: { updatedAt: "", audit: [], queue: [QUEUED_UNCORDON], report: "" } });
    await chatTick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(runModel).mock.calls.some((c) => c[0].prompt.includes(`to approve, emit: ${JSON.stringify(UNCORDON)}`))).toBe(true);
    const calls = vi.mocked(kubectl).mock.calls.map((c) => c[0]);
    expect(calls).toContainEqual(["uncordon", "k3s-slave"]);
    expect(calls).toContainEqual(["annotate", "node", "k3s-slave", "rigel.run/cordoned-by-"]);
    expect(captured()!.audit[0]).toMatchObject({ actor: "chat", verdict: "approved", outcome: "success", command: "kubectl uncordon k3s-slave && kubectl annotate node k3s-slave rigel.run/cordoned-by-" });
    expect(captured()!.queue).toHaveLength(0);
  });

  test("a typed approval of a queued restart runs it and drops the item", async () => {
    const queued = { at: "2026-10-11T00:00:00.000Z", fingerprint: CRASH_FP, incident: "default/memos-7d9f-abc: CrashLoopBackOff", suggestion: RESTART.label, reason: "set to Ask me in Action levels", action: RESTART };
    chatSays(RESTART);
    const { captured } = wireCluster({ configData: CHAT_CONFIG, pods: [], stateSeed: { updatedAt: "", audit: [], queue: [queued], report: "" } });
    await chatTick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(kubectl).mock.calls.map((c) => c[0])).toContainEqual(["rollout", "restart", "deployment/memos", "-n", "default"]);
    expect(captured()!.audit[0]).toMatchObject({ actor: "chat", verdict: "approved", outcome: "success", fingerprint: CRASH_FP });
    expect(captured()!.queue).toHaveLength(0);
  });

  test("a command-form approval of a queued restart takes the Restart level and the deployment key", async () => {
    const cb = newCb();
    const record = vi.spyOn(cb, "record");
    const queued = { at: "2026-10-11T00:00:00.000Z", fingerprint: CRASH_FP, incident: "default/memos-7d9f-abc: CrashLoopBackOff", suggestion: RESTART.label, reason: "set to Ask me in Action levels", action: RESTART };
    chatSays({ kind: "command", label: "Restart memos", args: ["rollout", "restart", "deployment/memos", "-n", "default"] });
    const { captured } = wireCluster({ configData: { ...CHAT_CONFIG, actionLevels: JSON.stringify({ restart: "review" }) }, pods: [], stateSeed: { updatedAt: "", audit: [], queue: [queued], report: "" } });
    await chatTick(makeConfig(), cb, createLoopState());
    expect(captured()!.audit[0]).toMatchObject({ actor: "chat", tier: "review", outcome: "success", fingerprint: CRASH_FP });
    expect(record).toHaveBeenCalledWith(CRASH_FP, "default/memos", expect.any(Number));
  });

  test("approving a queued item runs even when the breaker would veto it", async () => {
    const cb = newCb();
    for (let i = 0; i < 3; i++) cb.record("earlier", "node/k3s-slave", Date.now());
    chatSays(UNCORDON);
    wireCluster({ configData: CHAT_CONFIG, pods: [], stateSeed: { updatedAt: "", audit: [], queue: [QUEUED_UNCORDON], report: "" } });
    await chatTick(makeConfig(), cb, createLoopState());
    expect(mutated("uncordon")).toBe(true);
  });

  test("a chat action that matches nothing queued is still held by the breaker", async () => {
    const cb = newCb();
    for (let i = 0; i < 3; i++) cb.record("earlier", "node/k3s-slave", Date.now());
    chatSays(UNCORDON);
    wireCluster({ configData: CHAT_CONFIG, pods: [] });
    await chatTick(makeConfig(), cb, createLoopState());
    expect(mutated("uncordon")).toBe(false);
  });
});

describe("pollInbound() — threads", () => {
  const texts = (text: string, ts: number): void => {
    vi.mocked(receiveSignal).mockResolvedValue([{ envelope: { sourceNumber: "+15550002222", dataMessage: { message: text, timestamp: ts } } }] as never);
  };

  test("a thread survives a restart: the transcript is saved and primes the next fresh session", async () => {
    vi.mocked(runModel).mockResolvedValue({ isError: false, text: "api was OOMKilled; I raised its limit.", sessionId: "s1", costUsd: 0 } as never);
    texts("why is api down?", 1);
    const first = wireCluster({ configData: CHAT_CONFIG, pods: [] });
    await chatTick(makeConfig(), newCb(), createLoopState());
    const saved = first.captured()!;
    expect(saved.threadHistory!["signal:+15550002222"]![0]).toMatchObject({ q: "why is api down?", a: "api was OOMKilled; I raised its limit." });
    expect(vi.mocked(runModel).mock.calls[0]![0]).toMatchObject({ role: "chat", prompt: "why is api down?" });

    // A new pod: no in-memory session, only what the state ConfigMap holds.
    vi.mocked(runModel).mockClear();
    texts("is it still healthy?", 2);
    wireCluster({ configData: CHAT_CONFIG, pods: [], stateSeed: saved as never });
    await chatTick(makeConfig(), newCb(), createLoopState());
    const call = vi.mocked(runModel).mock.calls[0]![0];
    expect(call.resumeSessionId).toBeUndefined();
    expect(call.prompt).toContain("Operator: why is api down?");
    expect(call.prompt).toContain("You: api was OOMKilled; I raised its limit.");
    expect(call.prompt.endsWith("is it still healthy?")).toBe(true);
  });

  test("a follow-up in the same pod resumes the session without repeating the transcript", async () => {
    vi.mocked(runModel).mockResolvedValue({ isError: false, text: "Looks fine.", sessionId: "s1", costUsd: 0 } as never);
    wireCluster({ configData: CHAT_CONFIG, pods: [] });
    const loop = createLoopState();
    texts("how is the cluster?", 1);
    await chatTick(makeConfig(), newCb(), loop);
    texts("and the database?", 2);
    await chatTick(makeConfig(), newCb(), loop);
    expect(vi.mocked(runModel).mock.calls[1]![0]).toMatchObject({ resumeSessionId: "s1", prompt: "and the database?" });
  });

  test("the kill-switch pauses chat", async () => {
    texts("hello", 1);
    wireCluster({ configData: { ...CHAT_CONFIG, enabled: "false" }, pods: [] });
    await chatTick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(receiveSignal)).not.toHaveBeenCalled();
  });
});

const QUEUED_FIX = { at: "2026-10-11T00:00:00.000Z", fingerprint: CRASH_FP, incident: "default/memos-7d9f-abc: CrashLoopBackOff", suggestion: OPEN_FIX_PR.label, reason: "fix PR, set to Ask me in Action levels", action: OPEN_FIX_PR };
const FIX_APPROVAL = { id: `${QUEUED_FIX.at}|${QUEUED_FIX.incident}|${QUEUED_FIX.suggestion}`, fingerprint: CRASH_FP, token: "tok-1", at: 1 };

/** A loop that already handled the crash, so only the approval path acts. */
function handledLoop() {
  const loop = createLoopState();
  loop.handled.add(CRASH_FP);
  loop.streaks.set(CRASH_FP, 5);
  return loop;
}

describe("tick() — approving a queued fix PR", () => {
  test("a desktop approval opens the queued fix PR once", async () => {
    const configData = { ...budgetConfig("5"), actionLevels: JSON.stringify({ openFixPR: "ask" }), approvedFixes: JSON.stringify([FIX_APPROVAL]) };
    const { captured } = wireCluster({ configData, deploymentJSON: DEPLOYMENT_JSON, stateSeed: { updatedAt: "", audit: [], queue: [QUEUED_FIX], report: "" } });
    await tick(makeConfig(), newCb(), handledLoop());
    expect(dispatchedAFix()).toBe(true);
    const after = captured()!;
    expect(after.approvedFixTokens).toEqual(["tok-1"]);
    expect(after.audit[0]).toMatchObject({ outcome: "queued", verdict: "approved", actor: "desktop", tier: "ask" });
    expect(after.queue).toHaveLength(1);
    expect(after.queue[0]!.reason).toBe("fix PR pending the fix-runner");

    vi.mocked(kubectl).mockClear();
    wireCluster({ configData, deploymentJSON: DEPLOYMENT_JSON, stateSeed: { ...after, queue: [QUEUED_FIX] } as never });
    await tick(makeConfig(), newCb(), handledLoop());
    expect(dispatchedAFix()).toBe(false);
  });

  test("a chat approval opens the queued fix PR and replies", async () => {
    const { label, source, filePath } = OPEN_FIX_PR;
    chatSays({ kind: "openFixPR", label, source, filePath });
    const { captured } = wireCluster({
      configData: { ...budgetConfig("5"), ...CHAT_CONFIG, actionLevels: JSON.stringify({ openFixPR: "ask" }) },
      deploymentJSON: DEPLOYMENT_JSON, stateSeed: { updatedAt: "", audit: [], queue: [QUEUED_FIX], report: "" },
    });
    await chatTick(makeConfig(), newCb(), handledLoop());
    expect(dispatchedAFix()).toBe(true);
    expect(captured()!.audit[0]).toMatchObject({ outcome: "queued", verdict: "approved", actor: "chat" });
    const { notifySignal } = await import("./notify.js");
    expect(vi.mocked(notifySignal)).toHaveBeenCalledWith("http://sig", "+15550001111", ["+15550002222"], expect.stringContaining("✓ Fix PR pending: Bump memos image to a healthy tag"));
  });

  test("a chat fix PR that matches only a pending item is not dispatched again", async () => {
    const { label, source, filePath } = OPEN_FIX_PR;
    chatSays({ kind: "openFixPR", label, source, filePath });
    wireCluster({
      configData: { ...budgetConfig("5"), ...CHAT_CONFIG }, deploymentJSON: DEPLOYMENT_JSON,
      stateSeed: { updatedAt: "", audit: [], queue: [{ ...QUEUED_FIX, reason: "fix PR pending the fix-runner", pending: true }], report: "" },
    });
    await chatTick(makeConfig(), newCb(), handledLoop());
    expect(dispatchedAFix()).toBe(false);
  });

  test("a chat fix PR that matches nothing queued is refused", async () => {
    const { label, source, filePath } = OPEN_FIX_PR;
    chatSays({ kind: "openFixPR", label, source, filePath });
    wireCluster({ configData: { ...budgetConfig("5"), ...CHAT_CONFIG }, deploymentJSON: DEPLOYMENT_JSON });
    await chatTick(makeConfig(), newCb(), handledLoop());
    expect(dispatchedAFix()).toBe(false);
  });
});

describe("queue — dedup by incident + label + action args", () => {
  const emptyState = (): AssistantState => ({ updatedAt: "", audit: [], queue: [], report: "" });

  test("an identical re-detected suggestion is deduped (unchanged behavior)", () => {
    const cfg = makeConfig();
    const restart = { label: "restart api", kind: "restart", deployment: "api", namespace: "default" };
    let state = queue(emptyState(), cfg, "t1", "fp1", "default/api: crash", "restart api", "auto", restart as any);
    state = queue(state, cfg, "t2", "fp1", "default/api: crash", "restart api", "auto", restart as any);
    expect(state.queue).toHaveLength(1);
  });

  test("two DIFFERENT chat command actions sharing a label both queue (not deduped)", () => {
    const cfg = makeConfig();
    const deletePvcA = { label: "delete orphaned PVC", kind: "command", args: ["delete", "pvc", "data-0", "-n", "payments"], destructive: true };
    const deletePvcB = { label: "delete orphaned PVC", kind: "command", args: ["delete", "pvc", "data-1", "-n", "payments"], destructive: true };
    let state = queue(emptyState(), cfg, "t1", "chat|+1555", "chat request", "delete orphaned PVC", "destructive — reply yes to run", deletePvcA as any);
    state = queue(state, cfg, "t2", "chat|+1555", "chat request", "delete orphaned PVC", "destructive — reply yes to run", deletePvcB as any);
    expect(state.queue).toHaveLength(2);
  });

  test("the exact same chat command action re-sent is still deduped", () => {
    const cfg = makeConfig();
    const deletePvc = { label: "delete orphaned PVC", kind: "command", args: ["delete", "pvc", "data-0", "-n", "payments"], destructive: true };
    let state = queue(emptyState(), cfg, "t1", "chat|+1555", "chat request", "delete orphaned PVC", "destructive — reply yes to run", deletePvc as any);
    state = queue(state, cfg, "t2", "chat|+1555", "chat request", "delete orphaned PVC", "destructive — reply yes to run", { ...deletePvc } as any);
    expect(state.queue).toHaveLength(1);
  });
});

describe("tick() — keeping the database up", () => {
  const ON = { enabled: "true", confirmPolls: "1", mode: "auto", webhookUrl: "http://hook" };
  const replica = (name: string) => ({
    metadata: { name, namespace: "default", labels: { "cnpg.io/cluster": "postgres", "cnpg.io/instanceName": name }, ownerReferences: [{ apiVersion: "postgresql.cnpg.io/v1", kind: "Cluster", name: "postgres", controller: true, uid: "c1" }] },
    status: { phase: "Running", conditions: [{ type: "Ready", status: "False" }], containerStatuses: [] },
  });
  const STUCK = {
    metadata: { name: "postgres", namespace: "default" },
    spec: { instances: 3, failoverDelay: 0, probes: { readiness: { type: "streaming" } } },
    status: { currentPrimary: "postgres-25", phase: "Cluster in healthy state" },
  };
  const FP = "databaseNotReady|default|postgres|NoPrimary";
  const patched = () => vi.mocked(kubectl).mock.calls.some((c) => c[0][0] === "patch" && c[0][1] === "clusters.postgresql.cnpg.io");

  test("repairs a database stuck without a primary once the operator had its chance", async () => {
    const { captured } = wireCluster({ configData: ON, pods: [replica("postgres-24"), replica("postgres-26")], clusters: [STUCK] });
    const loop = createLoopState();
    loop.firstSeen.set(FP, Date.now() - 6 * 60_000);
    await tick(makeConfig(), newCb(), loop);
    expect(patched()).toBe(true);
    expect(vi.mocked(runWorker)).not.toHaveBeenCalled();
    expect(captured()!.verifications).toEqual([expect.objectContaining({ fingerprint: FP, action: expect.objectContaining({ kind: "repairDatabase" }) })]);
  });

  test("gives the operator time first, without diagnosing or acting", async () => {
    wireCluster({ configData: ON, pods: [replica("postgres-24"), replica("postgres-26")], clusters: [STUCK] });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(patched()).toBe(false);
    expect(vi.mocked(runWorker)).not.toHaveBeenCalled();
  });

  test("an outage it can't fix reaches the operator", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [], verdict: "uncertain", verdictReason: "both replicas are stuck in recovery" }));
    wireCluster({ configData: ON, pods: [replica("postgres-24")], clusters: [{ ...STUCK, spec: { instances: 3 } }] });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(runModel)).toHaveBeenCalledWith(expect.objectContaining({ prompt: expect.stringContaining("The postgres database is down and I don't have a safe fix, so it needs you") }));
  });

  test("a fix that didn't work is reported and remembered for the next diagnosis", async () => {
    const atMs = Date.now() - 11 * 60_000;
    const { captured } = wireCluster({
      configData: ON, pods: [],
      deployments: [{ metadata: { name: "memos", namespace: "default" }, spec: { replicas: 1 }, status: { readyReplicas: 0 } }],
      stateSeed: { audit: [], queue: [], report: "", verifications: [{ atMs, fingerprint: "fp", incident: "memos", label: "Restart memos", action: RESTART, databasesDownBefore: [] }] },
    });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(captured()!.verifications).toEqual([]);
    expect(captured()!.failedFixes).toEqual([expect.objectContaining({ label: "Restart memos", why: "memos has 0 of 1 copies running" })]);
    expect(vi.mocked(runModel)).toHaveBeenCalledWith(expect.objectContaining({ prompt: expect.stringContaining("That didn't fix it") }));
  });

  test("when no channel gets through, the update is held and shown in the app", async () => {
    vi.mocked(runWorker).mockResolvedValue(workerOut({ actions: [RESTART] }));
    vi.mocked(deliver).mockResolvedValueOnce({ delivered: [], failed: ["matrix"] });
    const { captured } = wireCluster({ configData: ON });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(captured()!.delivery).toMatchObject({ channels: ["matrix"], missed: ["Quiet night."] });
    expect(captured()!.report).toContain("I can't reach you on matrix");
  });

  test("the first update that lands carries what was missed", async () => {
    const { captured } = wireCluster({
      configData: ON, pods: [],
      stateSeed: { audit: [], queue: [], report: "⚠️ I can't reach you on matrix. What you missed: x", delivery: { since: "t", channels: ["matrix"], missed: ["The API went down; I restarted it."] } },
    });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(deliver)).toHaveBeenCalledWith(expect.anything(), expect.stringContaining("The API went down; I restarted it."));
    expect(captured()!.delivery).toBeUndefined();
    expect(captured()!.report).not.toContain("can't reach you");
  });
});
