import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { Config } from "./config.js";
import { resetStateWriteCache, type AssistantState } from "./state.js";
import type { KubectlResult } from "./kubectl.js";

// Mock the IO boundaries so a single tick() can be driven end-to-end:
//  - kubectl: the only cluster IO (state read/write, detection, repo resolve).
//  - runModel: every model call. A case turn is recognised by its RIGEL_ORIGIN
//    (the case id); anything else (update wording, digests, chat) gets a stock line.
vi.mock("./kubectl.js", () => {
  const kubectl = vi.fn();
  return {
    kubectl,
    kubectlApply: (manifest: string) => kubectl(["apply", "-f", "-"], manifest),
    getManifestYaml: vi.fn(async () => null),
  };
});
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
vi.mock("./helm.js", () => ({ helmJson: vi.fn(async () => null) }));

import { kubectl } from "./kubectl.js";
import { sendToChannel, receiveSignal, deliver } from "./notify.js";
import { runModel } from "./runModel.js";
import { tick, pollInbound, createLoopState, casesIdle, queue, type LoopState } from "./index.js";
import { appendFloorAsk, appendJournal, writeSnapshot } from "./journal.js";
import { CASE_SETTLE_MS } from "./cases.js";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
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
  enabled: "true", autofixEnabled: "true",
  autofixRepos: JSON.stringify({ "default/logger": "https://github.com/me/logger" }),
};

const GIT_SOURCES = [
  { name: "infra", repoURL: "https://github.com/me/infra", branch: "main", deployments: [{ name: "memos", path: "apps/memos" }] },
];
const deployment = (name: string) => ({ metadata: { name, namespace: "default" } });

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
    modelEnv: [],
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
  pods?: Record<string, unknown>[];
  logText?: string;
  /** Seed the persisted `assistant-state` (e.g. prior `pullRequests`); empty when unset. */
  stateSeed?: Record<string, unknown>;
  /** Items returned for `get jobs -l rigel.dev/fix=true` (the in-flight fix Jobs); [] when unset. */
  fixJobs?: unknown[];
  /** Force the `get jobs` list to FAIL: a non-zero exit, or a spawn-style throw. */
  failJobsList?: "nonzero" | "throw";
  /** Where the app keeps the GitHub token. */
  tokenNamespace?: string;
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
    const named = args.find((a) => a.startsWith("metadata.name="))?.slice("metadata.name=".length);
    if (named === "rigel-git-sources") return res(JSON.stringify({ items: [{ metadata: { namespace: "default" }, data: { "sources.json": JSON.stringify(GIT_SOURCES) } }] }));
    if (named === "rigel-github") return res(JSON.stringify({ items: [{ metadata: { namespace: opts.tokenNamespace ?? "default" }, data: { token: "Z2hw" } }] }));
    if (args[0] === "get" && args[1] === "pods") return res(JSON.stringify({ items: pods }));
    if (args[0] === "get" && args[1] === "deployments") return res(JSON.stringify({ items: opts.deployments ?? [deployment("memos"), deployment("logger")] }));
    if (args[0] === "get" && args[1] === "clusters.postgresql.cnpg.io") return opts.clusters ? res(JSON.stringify({ items: opts.clusters })) : res("", 1);
    if (args[0] === "patch") return res("cluster.postgresql.cnpg.io/postgres patched");
    if (args[0] === "get" && args[1] === "nodes") return res(JSON.stringify({ items: opts.nodes ?? [] }));
    if (args[0] === "get" && args[1] === "jobs") {
      if (opts.failJobsList === "throw") throw new Error("spawn kubectl ENOENT");
      if (opts.failJobsList === "nonzero") return res("", 1); // RBAC denial / 429 / timeout
      return res(JSON.stringify({ items: opts.fixJobs ?? [] }));
    }
    if (args[0] === "logs") return opts.logText !== undefined ? res(opts.logText) : res("", 1);
    if (args[0] === "rollout") return res("deployment.apps/memos restarted");
    if (args[0] === "delete") return res("deleted");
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
    app: "default/memos", repo: "https://github.com/me/infra", title: "t", summary: "",
    status: "open", kind: "config", ...over,
  };
}

/** An autofix-on, in-scope config. */
const AUTOFIX_ON: Record<string, string> = {
  enabled: "true", autofixEnabled: "true",
  autofixRepos: JSON.stringify({ "default/memos": "https://github.com/me/memos" }),
};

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

/** Script the case turns: each call whose RIGEL_ORIGIN is a case id gets the
 *  next reply (the last one repeats); every other model call gets a stock line. */
function caseSays(...replies: (string | { error: string })[]): void {
  let n = 0;
  vi.mocked(runModel).mockImplementation(async (opts: any) => {
    if (!String(opts.env?.RIGEL_ORIGIN ?? "").startsWith("c-")) return { isError: false, text: "Quiet night.", costUsd: 0 } as never;
    const r = replies[Math.min(n++, replies.length - 1)]!;
    return (typeof r === "string" ? { isError: false, text: r, sessionId: "case-s1", costUsd: 0 } : { isError: true, text: "", errorMessage: r.error, costUsd: 0 }) as never;
  });
}
const caseCalls = () => vi.mocked(runModel).mock.calls.map((c) => c[0] as any).filter((o) => String(o.env?.RIGEL_ORIGIN ?? "").startsWith("c-"));

/** One tick, then every case turn it started, run to completion. */
async function tickAndSettle(cfg: Config, cb: CircuitBreaker, loop: LoopState): Promise<void> {
  liveState = true;
  await tick(cfg, cb, loop);
  await casesIdle(loop);
}

/** When set, a state read returns the last state written instead of the seed. */
let liveState = false;
let spool = "";

beforeEach(() => {
  // Each test is a fresh agent: no memory of an earlier test's write.
  resetStateWriteCache();
  liveState = false;
  spool = mkdtempSync(join(tmpdir(), "rigel-spool-test-"));
  process.env.RIGEL_SPOOL = spool;
  // The digest AI headline — default to a deterministic line so composeDigestMessage
  // never makes a real provider call.
  vi.mocked(runModel).mockResolvedValue({ isError: false, text: "Quiet night." } as never);
});
afterEach(() => {
  rmSync(spool, { recursive: true, force: true });
  vi.useRealTimers();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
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
      if (cm === "assistant-config") return res(JSON.stringify({ data: { enabled: "true" } }));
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
    expect(captured!.audit[0]).toMatchObject({ outcome: "success", tier: "auto", actor: "pr" });
    expect(captured!.pullRequests![0]).toMatchObject({
      status: "open", prUrl: "https://github.com/me/infra/pull/7", app: "memos", kind: "code",
    });
    // The Job, its same-named ConfigMap and its token copy were all GC'd, and only AFTER the state write.
    expect(order).toEqual(["apply", "delete job", "delete configmap", "delete secret"]);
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
    const { captured } = wireCluster({ configData: { enabled: "false" } });

    await tick(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(state).toBeDefined();
    // The observe phase ran despite the kill-switch — the incident is in the history.
    expect(state!.incidents).toHaveLength(1);
    expect(state!.incidents![0]).toMatchObject({ fingerprint: CRASH_FP, disposition: "flagged" });
    // Paused: no case was opened and no turn ran.
    expect(state!.cases ?? []).toEqual([]);
    expect(caseCalls()).toHaveLength(0);
  });

  test("an incident a case dealt with is recorded as autoFixed (single record)", async () => {
    caseSays("memos was crash-looping on a bad flag. I rolled it back and it is serving.");
    const { captured } = wireCluster({ configData: { enabled: "true" } });

    await tickAndSettle(makeConfig(), newCb(), createLoopState());

    const state = captured();
    expect(state!.incidents).toHaveLength(1);
    expect(state!.incidents![0]).toMatchObject({ fingerprint: CRASH_FP, disposition: "autoFixed" });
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
    const { captured } = wireCluster({ configData: { enabled: "true" }, pods: [], stateSeed: seed });

    await tick(makeConfig(), newCb(), loop);

    const state = captured();
    expect(state!.incidents).toHaveLength(1);
    expect(state!.incidents![0]).toMatchObject({ fingerprint: CRASH_FP, disposition: "resolved" });
    expect(state!.incidents![0]?.resolvedAt).toBeTruthy();
  });

  test("a due digest sends to its channel and stamps lastSentAt before writeState", async () => {
    const { captured } = wireCluster({
      configData: {
        enabled: "true",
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
        enabled: "true",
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

const ON = { enabled: "true", webhookUrl: "http://hook" };
/** A case reply that interrupts the operator with `message`. */
const urgent = (message: string, findings = "Findings."): string => findings + "\n```tell\n" + JSON.stringify({ level: "urgent", message }) + "\n```";

describe("tick() — cases", () => {
  test("confirmed trouble opens a case, runs a turn beside the loop and sends its message as written", async () => {
    caseSays(urgent("memos was down. I rolled it back and it is serving again.", "Bad flag in the last rollout."));
    const { captured } = wireCluster({ configData: ON });
    const loop = createLoopState();
    await tickAndSettle(makeConfig(), newCb(), loop);

    const turn = caseCalls()[0]!;
    expect(turn.prompt).toContain("default/memos-7d9f-abc: CrashLoopBackOff");
    expect(turn.systemPrompt).toMatch(/YOU ARE WORKING A CASE ON YOUR OWN/);
    expect(turn.systemPrompt).toMatch(/THE FIXED FLOOR/);
    expect(JSON.parse(turn.settingsJson).hooks.PreToolUse[0].matcher).toBe("Bash");
    expect(vi.mocked(deliver)).toHaveBeenCalledWith(expect.anything(), "memos was down. I rolled it back and it is serving again.");
    const c = captured()!.cases![0]!;
    expect(c).toMatchObject({ status: "watching", turns: 1, sessionId: "case-s1", scope: "ns:default", fingerprints: [CRASH_FP], report: "Bad flag in the last rollout." });
    expect(c.id).toBe(turn.env.RIGEL_ORIGIN);
    expect(captured()!.audit[0]).toMatchObject({ outcome: "success", fingerprint: CRASH_FP, actor: "autonomous" });
    expect(loop.caseRuns.size).toBe(0);
  });

  test("the tick does not wait for a turn, and never starts a second one for the same case", async () => {
    let release!: () => void;
    const gate = new Promise<void>((r) => { release = r; });
    vi.mocked(runModel).mockImplementation(async (opts: any) => {
      if (!String(opts.env?.RIGEL_ORIGIN ?? "").startsWith("c-")) return { isError: false, text: "Quiet night." } as never;
      await gate;
      return { isError: false, text: "Fixed.", sessionId: "s" } as never;
    });
    const { captured } = wireCluster({ configData: ON });
    const loop = createLoopState();
    liveState = true;
    await tick(makeConfig(), newCb(), loop);
    expect(captured()!.cases![0]!.status).toBe("working");
    expect(loop.caseRuns.size).toBe(1);
    await tick(makeConfig(), newCb(), loop);
    expect(caseCalls()).toHaveLength(1);
    release();
    await casesIdle(loop);
    expect(captured()!.cases![0]!.status).toBe("watching");
  });

  test("a question waits on the operator and carries a runnable command", async () => {
    caseSays('The data volume is full and the old claim is unused.\n```ask\n{"question":"Delete the unused claim memos-old?","command":["delete","pvc","memos-old","-n","default"],"label":"Delete memos-old claim"}\n```');
    const { captured } = wireCluster({ configData: ON });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    const s = captured()!;
    expect(s.cases![0]).toMatchObject({ status: "waiting", ask: "Delete the unused claim memos-old?" });
    expect(s.queue[0]).toMatchObject({
      suggestion: "Delete memos-old claim", caseId: s.cases![0]!.id, fingerprint: CRASH_FP,
      action: { kind: "command", args: ["delete", "pvc", "memos-old", "-n", "default"] },
    });
    expect(mutated("delete")).toBe(false);
    expect(s.audit[0]).toMatchObject({ outcome: "queued" });
    expect(vi.mocked(deliver)).not.toHaveBeenCalled();
    expect(s.outbox).toEqual([expect.objectContaining({ caseId: s.cases![0]!.id, text: "The data volume is full and the old claim is unused." })]);
  });

  test("a harmless finding is silenced without a message", async () => {
    caseSays('```silence\n{"reason":"restarts during the nightly backup window"}\n```\nNOTHING_TO_REPORT');
    const { captured } = wireCluster({ configData: ON });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    const s = captured()!;
    expect(s.autoSilenced).toEqual([CRASH_FP]);
    expect(s.cases![0]!.status).toBe("resolved");
    expect(s.report).toContain("Auto-silenced");
    expect(vi.mocked(deliver)).not.toHaveBeenCalled();
  });

  test("a turn that fails to run is retried later and a credential failure is shown in the app", async () => {
    caseSays({ error: "401 OAuth token has expired" });
    const { captured } = wireCluster({ configData: ON });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    const s = captured()!;
    expect(s.cases![0]).toMatchObject({ status: "watching", turns: 1, lastError: "401 OAuth token has expired" });
    expect(s.cases![0]!.nextCheckAt).toBeGreaterThan(Date.now());
    expect(s.report).toMatch(/can.t sign in/);
    expect(vi.mocked(deliver)).not.toHaveBeenCalled();
  });

  test("called back when the fix did not hold, in the same session, then stuck after the turn limit", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    caseSays("Restarted memos.");
    const { captured } = wireCluster({ configData: ON });
    const loop = createLoopState();
    const cb = newCb();
    for (let turn = 1; turn <= 4; turn++) {
      await tickAndSettle(makeConfig(), cb, loop);
      expect(captured()!.cases![0]).toMatchObject({ status: "watching", turns: turn });
      vi.setSystemTime(Date.now() + CASE_SETTLE_MS + 1000);
    }
    const calls = caseCalls();
    expect(calls).toHaveLength(4);
    expect(calls[1]).toMatchObject({ resumeSessionId: "case-s1" });
    expect(calls[1].prompt).toMatch(/has not held/);
    await tickAndSettle(makeConfig(), cb, loop);
    expect(caseCalls()).toHaveLength(4);
    expect(captured()!.cases![0]!.status).toBe("stuck");
    expect(vi.mocked(runModel).mock.calls.some((c) => String((c[0] as any).prompt).includes("I'm stuck on this after 4 attempts"))).toBe(true);
  });

  test("an outage the operator was told about is closed out once it has stayed gone", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    caseSays(urgent("memos is down."));
    const first = wireCluster({ configData: ON });
    const loop = createLoopState();
    await tickAndSettle(makeConfig(), newCb(), loop);
    const seed = first.captured()!;
    const healthy = wireCluster({ configData: ON, pods: [], stateSeed: seed as never });
    liveState = false;
    await tick(makeConfig(), newCb(), loop);
    expect(healthy.captured()!.cases![0]!.status).toBe("watching");
    vi.setSystemTime(Date.now() + CASE_SETTLE_MS + 1000);
    const later = wireCluster({ configData: ON, pods: [], stateSeed: healthy.captured() as never });
    await tick(makeConfig(), newCb(), loop);
    expect(later.captured()!.cases![0]!.status).toBe("resolved");
    expect(vi.mocked(runModel).mock.calls.some((c) => String((c[0] as any).prompt).includes("nothing was changed, so it could happen again"))).toBe(true);
    expect(caseCalls()).toHaveLength(1);
  });

  test("a fix that belongs in the repo is opened as a pull request, once", async () => {
    const reply = "The pinned image tag crash-loops. I rolled back live and opened a PR for the manifest.\n```action\n" + JSON.stringify(OPEN_FIX_PR) + "\n```";
    caseSays(reply);
    const { captured } = wireCluster({ configData: AUTOFIX_ON });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    expect(caseCalls()[0]!.prompt).toContain("https://github.com/me/memos");
    expect(dispatchedAFix()).toBe(true);
    expect(captured()!.queue[0]).toMatchObject({ pending: true });

    vi.mocked(kubectl).mockClear();
    caseSays(reply);
    const capped = wireCluster({ configData: AUTOFIX_ON, stateSeed: { updatedAt: "", audit: [], queue: [], report: "", pullRequests: [openPr({ fingerprint: "unhealthyPod|default|memos-abc|CrashLoopBackOff" })] } });
    liveState = false;
    await tick(makeConfig(), newCb(), createLoopState());
    expect(dispatchedAFix()).toBe(false);
  });

  test("a fix that is handed over leaves the case watching, and a second pod's error doesn't start another", async () => {
    caseSays("It's a bug in the app.\n```action\n" + JSON.stringify(OPEN_FIX_PR) + "\n```");
    const { captured } = wireCluster({ configData: AUTOFIX_ON, tokenNamespace: "other" });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    expect(captured()!.cases![0]).toMatchObject({ status: "watching" });
    expect(captured()!.cases![0]!.nextCheckAt! - Date.now()).toBeGreaterThan(60 * 60_000);
    // The app keeps the token in another namespace, so the Job gets a copy of its own.
    const applied = vi.mocked(kubectl).mock.calls.filter((c) => c[0]?.[0] === "apply").map((c) => JSON.parse(c[1]!));
    const copy = applied.find((m) => m.kind === "Secret");
    const job = applied.find((m) => m.kind === "Job");
    expect(copy).toMatchObject({ metadata: { name: job.metadata.name, namespace: "default" }, data: { token: "Z2hw" } });
    expect(JSON.stringify(job.spec.template.spec.initContainers[0].env)).toContain(copy.metadata.name);
  });

  test("an app that is switched off isn't handed over", async () => {
    caseSays("Bug.\n```action\n" + JSON.stringify(OPEN_FIX_PR) + "\n```");
    wireCluster({ configData: { ...AUTOFIX_ON, autofixOff: JSON.stringify(["default/memos"]) } });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    expect(caseCalls()[0]!.prompt).not.toContain("github.com/me/memos");
    expect(dispatchedAFix()).toBe(false);
  });

  test("a pull request for a workload with no connected repo is not opened, and the operator is told", async () => {
    caseSays("Needs a manifest change.\n```action\n" + JSON.stringify(OPEN_FIX_PR) + "\n```");
    const { captured } = wireCluster({ configData: ON });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    expect(dispatchedAFix()).toBe(false);
    expect(captured()!.outbox![0]!.text).toContain("I don't know which repository");
  });

  test("changes the assistant made are drained from the journal into the audit log with their snapshot", async () => {
    const { captured } = wireCluster({ configData: ON });
    const loop = createLoopState();
    vi.mocked(runModel).mockImplementation(async (opts: any) => {
      const origin = String(opts.env?.RIGEL_ORIGIN ?? "");
      if (!origin.startsWith("c-")) return { isError: false, text: "Quiet night." } as never;
      // What the hook would have written while the turn ran.
      const file = writeSnapshot(spool, 5, 0, "kind: Deployment\nmetadata:\n  name: memos\n");
      appendJournal(spool, { at: Date.now(), command: "kubectl rollout restart deployment/memos -n default", key: "k", origin, snapshots: [{ kind: "deployment", name: "memos", namespace: "default", file }] });
      return { isError: false, text: "Restarted memos.", sessionId: "s" } as never;
    });
    await tickAndSettle(makeConfig(), newCb(), loop);
    const s = captured()!;
    const change = s.audit.find((a) => a.command === "kubectl rollout restart deployment/memos -n default")!;
    expect(change).toMatchObject({ outcome: "success", actor: "autonomous", incident: s.cases![0]!.title });
    expect(change.backupRef).toMatch(/deployment_default_memos/);
    expect(s.cases![0]!.changes).toBe(1);
    const backups = vi.mocked(kubectl).mock.calls.filter((c) => c[0]?.[0] === "apply").map((c) => JSON.parse(c[1] as string)).filter((m) => m.metadata?.name === "assistant-backups");
    expect(JSON.stringify(backups)).toContain("kind: Deployment");
  });

  test("a node the assistant cordoned is uncordoned without a model once it is healthy", async () => {
    const { captured } = wireCluster({ configData: ON, pods: [], nodes: [OUR_CORDONED_NODE] });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    expect(caseCalls()).toHaveLength(0);
    expect(mutated("uncordon")).toBe(true);
    expect(captured()!.audit[0]).toMatchObject({ outcome: "success", tier: "auto", fingerprint: "cordonedNode||k3s-slave|ReadyAgain" });
    expect(captured()!.cases ?? []).toEqual([]);
  });

  test("when that known fix has hit the breaker, the node becomes a case instead of being retried blindly", async () => {
    const cb = newCb();
    for (let i = 0; i < 3; i++) cb.record("earlier", "node/k3s-slave", Date.now());
    caseSays("k3s-slave keeps getting re-cordoned; it needs you.");
    const { captured } = wireCluster({ configData: ON, pods: [], nodes: [OUR_CORDONED_NODE] });
    await tickAndSettle(makeConfig(), cb, createLoopState());
    expect(mutated("uncordon")).toBe(false);
    expect(caseCalls()).toHaveLength(1);
    expect(captured()!.cases![0]).toMatchObject({ scope: "node:k3s-slave" });
  });

  test("broadcast honors the notify allowlist", async () => {
    caseSays(urgent("Restarted memos."));
    wireCluster({ configData: { ...ON, signalApiUrl: "http://sig", signalNumber: "+15550000000", signalRecipients: "+15551112222", notifyChannels: "webhook" } });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(deliver)).toHaveBeenCalledWith(expect.objectContaining({ notifyAllowlist: ["webhook"] }), expect.any(String));
  });
});

describe("tick() — what the operator hears", () => {
  const CONFIG = { ...ON, window: "22:00-07:00", timezone: "America/Toronto" };
  const webhook = (ready: number) => ({ metadata: { name: "cert-manager-webhook", namespace: "cert-manager" }, spec: { replicas: 1 }, status: { readyReplicas: ready, replicas: 1 } });
  const ASK = `The CPU limit is far too low, so it fails its health checks.
\`\`\`tell
{"level":"brief","message":"cert-manager keeps restarting because its CPU limit is too low. Your sites are fine."}
\`\`\`
\`\`\`ask
{"question":"Shall I raise the limit?","command":["set","resources","deploy/cert-manager-webhook","-n","cert-manager","--limits=cpu=200m"],"label":"Raise the limit"}
\`\`\``;

  test("a component that flaps all day is one question in one brief", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    caseSays(ASK);
    const loop = createLoopState();
    let state: AssistantState | undefined;
    const at = async (time: string, ready: number): Promise<void> => {
      vi.setSystemTime(Date.parse(time));
      const { captured } = wireCluster({ configData: CONFIG, pods: [], deployments: [webhook(ready)], stateSeed: state as never });
      liveState = true;
      resetStateWriteCache();
      await tick(makeConfig(), newCb(), loop);
      await casesIdle(loop);
      state = captured() ?? state;
    };
    const flap = async (day: string, hour: string): Promise<void> => {
      await at(`${day}T${hour}:01:00Z`, 0);
      await at(`${day}T${hour}:05:00Z`, 1);
      await at(`${day}T${hour}:09:00Z`, 1);
    };
    await flap("2026-12-24", "04");
    expect(vi.mocked(deliver)).not.toHaveBeenCalled();
    await at("2026-12-24T12:00:30Z", 1);
    expect(vi.mocked(deliver)).toHaveBeenCalledTimes(1);
    const brief = vi.mocked(runModel).mock.calls.map((c) => String((c[0] as any).prompt)).find((p) => p.includes("Write the brief"))!;
    expect(brief).toContain("Shall I raise the limit?");
    expect(brief).toContain("7:00 AM");
    for (const hour of ["15", "17", "19", "20"]) await flap("2026-12-24", hour);
    await at("2026-12-25T12:00:30Z", 1);

    expect(vi.mocked(deliver)).toHaveBeenCalledTimes(1);
    expect(caseCalls()).toHaveLength(1);
    expect(state!.cases).toHaveLength(1);
    expect(state!.cases![0]).toMatchObject({ status: "waiting", ask: "Shall I raise the limit?" });
    // Whenever they answer, there is still something to say yes to.
    expect(state!.queue).toHaveLength(1);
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

const CHAT_CONFIG = { enabled: "true", signalApiUrl: "http://sig", signalNumber: "+15550001111", signalRecipients: "+15550002222" };
const UNCORDON = { label: "Uncordon k3s-slave", kind: "uncordon", node: "k3s-slave" };
const QUEUED_UNCORDON = { at: "2026-10-11T00:00:00.000Z", fingerprint: "cordonedNode||k3s-slave|ReadyAgain", incident: "k3s-slave: ReadyAgain", suggestion: UNCORDON.label, reason: "set to Ask me in Action levels", action: UNCORDON };

/** Drive one chat message through chatTick(): the operator texts, and the chat
 *  model replies with an action block for `action`. */
function chatSays(action: Record<string, unknown>): void {
  vi.mocked(receiveSignal).mockResolvedValue([{ envelope: { sourceNumber: "+15550002222", dataMessage: { message: "yes, do it", timestamp: 42 } } }] as never);
  vi.mocked(runModel).mockResolvedValue({ isError: false, text: "On it.\n```action\n" + JSON.stringify(action) + "\n```", sessionId: "s1", costUsd: 0 } as never);
}

describe("pollInbound() — chat approvals", () => {
  test("approving a queued uncordon is recorded as the operator's call and keyed on the node", async () => {
    const cb = newCb();
    const record = vi.spyOn(cb, "record");
    chatSays(UNCORDON);
    const { captured } = wireCluster({ configData: CHAT_CONFIG, pods: [], stateSeed: { updatedAt: "", audit: [], queue: [QUEUED_UNCORDON], report: "" } });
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

  test("a command-form approval of a queued restart inherits its incident and the deployment key", async () => {
    const cb = newCb();
    const record = vi.spyOn(cb, "record");
    const queued = { at: "2026-10-11T00:00:00.000Z", fingerprint: CRASH_FP, incident: "default/memos-7d9f-abc: CrashLoopBackOff", suggestion: RESTART.label, reason: "needs your yes", action: RESTART };
    chatSays({ kind: "command", label: "Restart memos", args: ["rollout", "restart", "deployment/memos", "-n", "default"] });
    const { captured } = wireCluster({ configData: CHAT_CONFIG, pods: [], stateSeed: { updatedAt: "", audit: [], queue: [queued], report: "" } });
    await chatTick(makeConfig(), cb, createLoopState());
    expect(captured()!.audit[0]).toMatchObject({ actor: "chat", tier: "ask", outcome: "success", fingerprint: CRASH_FP });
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

  test("the operator asking in chat is the decision: the unattended-action breaker does not hold it", async () => {
    const cb = newCb();
    for (let i = 0; i < 3; i++) cb.record("earlier", "node/k3s-slave", Date.now());
    chatSays(UNCORDON);
    wireCluster({ configData: CHAT_CONFIG, pods: [] });
    await chatTick(makeConfig(), cb, createLoopState());
    expect(mutated("uncordon")).toBe(true);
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
    expect(vi.mocked(runModel).mock.calls[0]![0]).toMatchObject({ prompt: expect.stringMatching(/^\[It is .*\]\n\nwhy is api down\?$/) });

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
    expect(vi.mocked(runModel).mock.calls[1]![0]).toMatchObject({ resumeSessionId: "s1", prompt: expect.stringMatching(/^\[It is .*\]\n\nand the database\?$/) });
  });

  test("the kill-switch pauses chat", async () => {
    texts("hello", 1);
    wireCluster({ configData: { ...CHAT_CONFIG, enabled: "false" }, pods: [] });
    await chatTick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(receiveSignal)).not.toHaveBeenCalled();
  });
});

describe("pollInbound() — the fixed floor and cases in chat", () => {
  const DELETE_PVC = { kind: "command", label: "Delete old claim", args: ["delete", "pvc", "memos-old", "-n", "default"] };
  const say = (text: string, ts: number, reply: string) => {
    vi.mocked(receiveSignal).mockResolvedValue([{ envelope: { sourceNumber: "+15550002222", dataMessage: { message: text, timestamp: ts } } }] as never);
    vi.mocked(runModel).mockResolvedValue({ isError: false, text: reply, sessionId: "s1", costUsd: 0 } as never);
  };
  const block = (a: unknown) => "```action\n" + JSON.stringify(a) + "\n```";

  test("a floor command in the same reply that first raises it is held, and runs once they say yes", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const loop = createLoopState();
    wireCluster({ configData: CHAT_CONFIG, pods: [] });
    say("clean up the old volume", 1, "Deleting it.\n" + block(DELETE_PVC));
    await chatTick(makeConfig(), newCb(), loop);
    expect(mutated("delete")).toBe(false);
    const { notifySignal } = await import("./notify.js");
    expect(vi.mocked(notifySignal)).toHaveBeenCalledWith("http://sig", "+15550001111", ["+15550002222"], expect.stringContaining("needs your yes first"));

    vi.setSystemTime(Date.now() + 5000);
    say("yes", 2, "Done.\n" + block(DELETE_PVC));
    await chatTick(makeConfig(), newCb(), loop);
    expect(vi.mocked(kubectl).mock.calls.map((c) => c[0])).toContainEqual(["delete", "pvc", "memos-old", "-n", "default"]);
  });

  test("a floor command the tool refused last turn runs when they agree this turn", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const loop = createLoopState();
    const { captured } = wireCluster({ configData: CHAT_CONFIG, pods: [] });
    vi.mocked(receiveSignal).mockResolvedValue([{ envelope: { sourceNumber: "+15550002222", dataMessage: { message: "clean up the old volume", timestamp: 1 } } }] as never);
    vi.mocked(runModel).mockImplementation(async (opts: any) => {
      // The hook refuses the delete during this turn and notes it.
      appendFloorAsk(spool, { at: Date.now(), key: "delete default pvc memos-old", origin: opts.env.RIGEL_ORIGIN });
      return { isError: false, text: "That would delete the claim memos-old and its data. OK to go ahead?", sessionId: "s1" } as never;
    });
    await chatTick(makeConfig(), newCb(), loop);
    expect(mutated("delete")).toBe(false);

    vi.setSystemTime(Date.now() + 5000);
    say("yes go ahead", 2, "Deleted.\n" + block(DELETE_PVC));
    await chatTick(makeConfig(), newCb(), loop);
    expect(mutated("delete")).toBe(true);
    expect(captured()!.audit[0]).toMatchObject({ actor: "chat", verdict: "approved", outcome: "success" });
  });

  test("a yes to what a case asked earlier runs it and clears it", async () => {
    const queued = { at: "2026-10-11T00:00:00.000Z", fingerprint: CRASH_FP, incident: "default/memos", suggestion: DELETE_PVC.label, reason: "Delete it?", action: DELETE_PVC, caseId: "c-1" };
    say("yes delete it", 1, block(DELETE_PVC));
    const { captured } = wireCluster({ configData: CHAT_CONFIG, pods: [], stateSeed: { updatedAt: "", audit: [], queue: [queued], report: "" } });
    await chatTick(makeConfig(), newCb(), createLoopState());
    expect(mutated("delete")).toBe(true);
    expect(captured()!.queue).toHaveLength(0);
  });

  test("the chat sees open cases, and a case note parks the case and clears its question", async () => {
    const openCase = { id: "c-1", title: "default/memos: CrashLoopBackOff", scope: "ns:default", status: "waiting", openedAt: "t", updatedAt: "t", fingerprints: [CRASH_FP], turns: 1, changes: 0, ask: "Roll it back?" };
    const queued = { at: "2026-10-11T00:00:00.000Z", fingerprint: CRASH_FP, incident: "x", suggestion: "Roll back", reason: "Roll it back?", caseId: "c-1" };
    const { captured } = wireCluster({ configData: CHAT_CONFIG, pods: [], stateSeed: { updatedAt: "", audit: [], queue: [queued], report: "", cases: [openCase] } });
    say("leave memos alone, I'm working on it", 1, 'Understood, I\'ll leave it.\n```case\n{"id":"c-1","note":"operator is working on memos themselves","leave":true}\n```');
    await chatTick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(runModel).mock.calls[0]![0].prompt).toMatch(/c-1 \[waiting\][\s\S]*Roll it back\?/);
    expect(captured()!.cases![0]).toMatchObject({ status: "parked", notes: ["operator is working on memos themselves"] });
    expect(captured()!.queue).toHaveLength(0);
    const { notifySignal } = await import("./notify.js");
    expect(vi.mocked(notifySignal)).toHaveBeenCalledWith("http://sig", "+15550001111", ["+15550002222"], "Understood, I'll leave it.");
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
    const configData = { ...AUTOFIX_ON, approvedFixes: JSON.stringify([FIX_APPROVAL]) };
    const { captured } = wireCluster({ configData, stateSeed: { updatedAt: "", audit: [], queue: [QUEUED_FIX], report: "" } });
    await tick(makeConfig(), newCb(), handledLoop());
    expect(dispatchedAFix()).toBe(true);
    const after = captured()!;
    expect(after.approvedFixTokens).toEqual(["tok-1"]);
    expect(after.audit[0]).toMatchObject({ outcome: "queued", verdict: "approved", actor: "desktop", tier: "ask" });
    expect(after.queue).toHaveLength(1);
    expect(after.queue[0]!.reason).toBe("Working on a fix in the source code");

    vi.mocked(kubectl).mockClear();
    wireCluster({ configData, stateSeed: { ...after, queue: [QUEUED_FIX] } as never });
    await tick(makeConfig(), newCb(), handledLoop());
    expect(dispatchedAFix()).toBe(false);
  });

  test("a chat approval opens the queued fix PR and replies", async () => {
    const { label, title } = OPEN_FIX_PR;
    chatSays({ kind: "openFixPR", label, title });
    const { captured } = wireCluster({
      configData: { ...AUTOFIX_ON, ...CHAT_CONFIG },
      stateSeed: { updatedAt: "", audit: [], queue: [QUEUED_FIX], report: "" },
    });
    await chatTick(makeConfig(), newCb(), handledLoop());
    expect(dispatchedAFix()).toBe(true);
    expect(captured()!.audit[0]).toMatchObject({ outcome: "queued", verdict: "approved", actor: "chat" });
    const { notifySignal } = await import("./notify.js");
    expect(vi.mocked(notifySignal)).toHaveBeenCalledWith("http://sig", "+15550001111", ["+15550002222"], expect.stringContaining("✓ Working on a fix in default/memos's source: Bump memos image to a healthy tag"));
  });

  test("a chat fix PR that matches only a pending item is not dispatched again", async () => {
    const { label, title } = OPEN_FIX_PR;
    chatSays({ kind: "openFixPR", label, title });
    wireCluster({
      configData: { ...AUTOFIX_ON, ...CHAT_CONFIG },
      stateSeed: { updatedAt: "", audit: [], queue: [{ ...QUEUED_FIX, reason: "fix PR pending the fix-runner", pending: true }], report: "" },
    });
    await chatTick(makeConfig(), newCb(), handledLoop());
    expect(dispatchedAFix()).toBe(false);
  });

  test("a chat fix PR that matches nothing queued is refused", async () => {
    const { label, title } = OPEN_FIX_PR;
    chatSays({ kind: "openFixPR", label, title });
    wireCluster({ configData: { ...AUTOFIX_ON, ...CHAT_CONFIG } });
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
    expect(caseCalls()).toHaveLength(0);
    expect(captured()!.verifications).toEqual([expect.objectContaining({ fingerprint: FP, action: expect.objectContaining({ kind: "repairDatabase" }) })]);
  });

  test("gives the operator time first, without diagnosing or acting", async () => {
    wireCluster({ configData: ON, pods: [replica("postgres-24"), replica("postgres-26")], clusters: [STUCK] });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(patched()).toBe(false);
    expect(caseCalls()).toHaveLength(0);
  });

  test("an outage with no known fix becomes a case and its report reaches the operator", async () => {
    caseSays(urgent("The postgres database is down: both replicas are stuck in recovery. I have not changed anything.") + "\n```ask\n{\"question\":\"Restore from last night's backup?\"}\n```");
    const { captured } = wireCluster({ configData: ON, pods: [replica("postgres-24")], clusters: [{ ...STUCK, spec: { instances: 3 } }] });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    expect(patched()).toBe(false);
    expect(vi.mocked(deliver)).toHaveBeenCalledWith(expect.anything(), expect.stringContaining("both replicas are stuck in recovery"));
    expect(captured()!.cases![0]).toMatchObject({ status: "waiting", scope: "ns:default" });
  });

  test("a known fix that didn't work is remembered and left to the case", async () => {
    const atMs = Date.now() - 11 * 60_000;
    const { captured } = wireCluster({
      configData: ON, pods: [],
      deployments: [{ metadata: { name: "memos", namespace: "default" }, spec: { replicas: 1 }, status: { readyReplicas: 0 } }],
      stateSeed: { audit: [], queue: [], report: "", verifications: [{ atMs, fingerprint: "fp", incident: "memos", label: "Restart memos", action: RESTART, databasesDownBefore: [] }] },
    });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(captured()!.verifications).toEqual([]);
    expect(captured()!.failedFixes).toEqual([expect.objectContaining({ label: "Restart memos", why: "memos has 0 of 1 copies running" })]);
    expect(vi.mocked(deliver)).not.toHaveBeenCalled();
  });

  test("when no channel gets through, the update is held and shown in the app", async () => {
    caseSays(urgent("memos was down; I restarted it."));
    vi.mocked(deliver).mockResolvedValueOnce({ delivered: [], failed: ["matrix"] });
    const { captured } = wireCluster({ configData: ON });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    expect(captured()!.delivery).toMatchObject({ channels: ["matrix"], missed: ["memos was down; I restarted it."] });
    expect(captured()!.report).toContain("I can't reach you on matrix");
  });

  test("the first update that lands carries what was missed, and waits for the morning", async () => {
    vi.useFakeTimers({ toFake: ["Date"], now: Date.parse("2026-01-01T03:00:00Z") });
    const { captured } = wireCluster({
      configData: ON, pods: [],
      stateSeed: { audit: [], queue: [], report: "⚠️ I can't reach you on matrix. What you missed: x", delivery: { since: "t", channels: ["matrix"], missed: ["The API went down; I restarted it."] } },
    });
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(deliver)).not.toHaveBeenCalled();
    vi.setSystemTime(Date.parse("2026-01-01T09:00:00Z"));
    await tick(makeConfig(), newCb(), createLoopState());
    expect(vi.mocked(deliver)).toHaveBeenCalledWith(expect.anything(), expect.stringContaining("The API went down; I restarted it."));
    expect(captured()!.delivery).toBeUndefined();
    expect(captured()!.report).not.toContain("can't reach you");
  });
});

describe("wider senses and the app", () => {
  test("a node that stops reporting opens a case of its own", async () => {
    caseSays("worker-2 stopped reporting; its kubelet is down. It needs a look on the host.");
    const node = { metadata: { name: "worker-2" }, status: { conditions: [{ type: "Ready", status: "Unknown", message: "Kubelet stopped posting node status." }] } };
    const { captured } = wireCluster({ configData: ON, pods: [], nodes: [node] });
    await tickAndSettle(makeConfig(), newCb(), createLoopState());
    expect(captured()!.cases![0]).toMatchObject({ scope: "node:worker-2", fingerprints: ["nodeNotReady||worker-2|NotReady"] });
    expect(caseCalls()[0]!.prompt).toContain("Kubelet stopped posting node status.");
  });

  test("an alert pushed by Alertmanager becomes a case and clears when it resolves", async () => {
    const { ingestAlertmanager } = await import("./wideDetectors.js");
    caseSays("Disk on the metrics volume is at 91%; I trimmed retention to 7 days.");
    const loop = createLoopState();
    const alert = (status: string) => ({ alerts: [{ status, labels: { alertname: "KubePersistentVolumeFillingUp", namespace: "monitoring", persistentvolumeclaim: "prom" }, annotations: { summary: "PV is filling up." } }] });
    ingestAlertmanager(loop.alerts, alert("firing"));
    const { captured } = wireCluster({ configData: ON, pods: [] });
    await tickAndSettle(makeConfig(), newCb(), loop);
    expect(captured()!.cases![0]).toMatchObject({ scope: "ns:monitoring", status: "watching" });
    ingestAlertmanager(loop.alerts, alert("resolved"));
    expect(loop.alerts.size).toBe(0);
  });

  test("the app chats with the same assistant, on its own thread, and is told when it is paused", async () => {
    const { appChat } = await import("./index.js");
    vi.mocked(runModel).mockResolvedValue({ isError: false, text: "api is healthy: 3 of 3 ready.", sessionId: "app-s1", costUsd: 0 } as never);
    liveState = true;
    wireCluster({ configData: ON, pods: [] });
    const loop = createLoopState();
    const progress: string[] = [];
    const reply = await appChat(makeConfig(), newCb(), loop, "main", "how is api?", (t) => progress.push(t));
    expect(reply).toBe("api is healthy: 3 of 3 ready.");
    expect(vi.mocked(runModel).mock.calls[0]![0]).toMatchObject({ env: { RIGEL_ORIGIN: "chat:app:main" } });
    await appChat(makeConfig(), newCb(), loop, "main", "and the db?", () => {});
    expect(vi.mocked(runModel).mock.calls[1]![0]).toMatchObject({ resumeSessionId: "app-s1" });

    wireCluster({ configData: { ...ON, enabled: "false" }, pods: [] });
    expect(await appChat(makeConfig(), newCb(), createLoopState(), "main", "hello", () => {})).toMatch(/paused/);
  });
});
