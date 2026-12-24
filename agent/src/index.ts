import { fileURLToPath } from "node:url";
import { realpathSync } from "node:fs";
import { evaluateAlertRules, emptyAlertState } from "./alerts.js";
import { collectMetricSnapshot } from "./metrics.js";
import { loadConfig, resolveFixRunnerImage, resolveModelEnv, type Config } from "./config.js";
import { readRuntimeConfig, type RuntimeConfig, type AutofixConfig } from "./runtimeConfig.js";
import { coveredApps, incidentRepo, selectLogScanPods, type CoveredApps, type ResolvedRepo } from "./autofixScope.js";
import { GIT_SOURCES_CONFIGMAP, GITHUB_SECRET } from "@rigel/k8s/src/gitSources.js";
import { dispatchRepoFix } from "./repoFixDispatch.js";
import { reconcileFixJobs, type FixReconcileDeps } from "./reconcileFixJobs.js";
import { FIX_LABEL, FIX_LABEL_VALUE } from "./fixJob.js";
import { notifySignal, setSignalTyping, receiveSignal, notifyMatrix, receiveMatrix, markMatrixRead, setMatrixTyping, joinMatrixRoom, deliver } from "./notify.js";
import { SessionStore, ONE_HOUR_MS } from "./sessionStore.js";
import { Mutex, ThreadQueue } from "./threadQueue.js";
import { ThreadHistory } from "./threadHistory.js";
import {
  handleInbound,
  SeenTimestamps,
  normalizeNumber,
  type MessageHandler,
  type InboundHandlers,
} from "./signalInbound.js";
import {
  handleMatrixInbound,
  SeenEventIds,
  type MatrixInboundHandlers,
} from "./matrixInbound.js";
import {
  detectDatabaseClusters,
  detectDegradedDeployments,
  detectLogErrors,
  detectUnhealthyPods,
  fingerprint,
  type Incident,
} from "./detector.js";
import {
  detectCertificates, detectDegradedWorkloads, detectFailedJobs, detectHelmReleases, detectNodeTrouble, detectStuckPods,
  firingAlerts, ingestAlertmanager, type PushedAlert,
} from "./wideDetectors.js";
import { planDatabaseRepair, type DatabaseRepairPlan } from "./databaseRepair.js";
import { pendingVerification, verifyFix } from "./verify.js";
import { composeUpdate } from "./summarize.js";
import { assembleBrief, briefed, clockLine, closeOut, composeBrief, inQuietHours, isBriefDue, recoveries, route, type Update } from "./outreach.js";
import { kubectl, kubectlApply } from "./kubectl.js";
import { helmJson } from "./helm.js";
import { createApiServer, ensureApiToken, type SteerResult } from "./api.js";
import { CNPG_CLUSTER_RESOURCE, isRepoFixAction, resourceKeyFor, type SuggestedAction } from "./action.js";
import { conjugateDone, couldntPhrase } from "./notifyVoice.js";
import type { RepoFixDeps } from "./repoFixDispatch.js";
import { runThreadedDiagnosis } from "./threadedDiagnosis.js";
import { runChatTurn } from "./chatTurn.js";
import { routeChatReply } from "./chatHandler.js";
import { pendingFixesContext, sameAction } from "./chatQueue.js";
import { approveQueuedFix, consumeFixApprovals, type ApproveFixContext, type ApproveFixDeps } from "./approveQueuedFix.js";
import { runModel } from "./runModel.js";
import { PR_CHECK_MS, pullRequestOutcome, settlePullRequests, waitingOnPr } from "./pullRequestWatch.js";
import {
  applyCaseFailure, applyCaseReply, assignIncidents, handOver, isOpen, keepSteer, steerCase, casePrompt, caseSystemPrompt, tellOf, casesContext, noteCase,
  parseCaseNotes, parseCaseReply, sweepCases, type CaseIncident, type CaseRecord,
} from "./cases.js";
import { hookSettings, memoryDir, operatingPrinciples, OPERATOR_TOOLS, workDir } from "./principles.js";
import { drainJournal, floorAsks, spoolDir } from "./journal.js";
import { floorReason, mutationKey } from "./operatorPolicy.js";
import { executeAction } from "./executor.js";
import { CORDONED_BY_ANNOTATION, detectSelfCordonedNodes, selfUncordonAction } from "./selfCordon.js";
import { executeActionGuarded } from "./executeActionGuarded.js";
import { CircuitBreaker } from "./guardrails.js";
import { runSelfCheck, formatSelfCheck } from "./selfCheck.js";
import {
  appendAudit,
  autoSilence,
  pruneAutoSilenced,
  dispositionFromAudit,
  recentFix,
  isApprovable,
  readState,
  reconcileQueue,
  recordIncident,
  resolveIncident,
  storeBackup,
  touchIncident,
  writeState,
  type AssistantState,
  type AuditEntry,
  type Tier,
} from "./state.js";
import { evaluateDigests } from "./digest.js";

const VERSION = "0.1.0";

// Bounds for the per-pod log-error scan (detectLogErrors). Both keep each
// `kubectl logs` cheap: only the recent tail, hard-capped in bytes.
const LOG_SCAN_TAIL_LINES = 200;
const LOG_SCAN_LIMIT_BYTES = 65536;

function log(msg: string): void {
  process.stdout.write(`[assistant] ${new Date().toISOString()} ${msg}\n`);
}

/** Bounded recent-log tail for the log-error scan. Returns null when logs can't
 * be read (RBAC, or a multi-container pod that needs `-c`), so that pod is
 * skipped. The default container is used; multi-container pods are skipped for
 * now (a Slice-1 limitation). */
async function tailPodLogs(namespace: string, podName: string): Promise<string | null> {
  const res = await kubectl([
    "logs",
    podName,
    "-n",
    namespace,
    `--tail=${LOG_SCAN_TAIL_LINES}`,
    `--limit-bytes=${LOG_SCAN_LIMIT_BYTES}`,
  ]);
  return res.code === 0 ? res.stdout : null;
}

function nsArgs(cfg: Config): string[] {
  // Always list cluster-wide, then filter — simpler than per-namespace fan-out.
  return ["-A"];
}

/** The fix-PR orchestration IO the dispatch seam needs: a dedup-check (does a fix
 *  Job already exist?) + manifest apply. Bundled here so a single tick reuses one
 *  object and tests can drive it through the same mocked kubectl. */
function repoFixDeps(cfg: Config): RepoFixDeps {
  return {
    jobExists: async (name, namespace) =>
      (await kubectl(["get", "job", name, "-n", namespace, "-o", "name"])).code === 0,
    apply: (manifest) => kubectlApply(manifest),
    tokenSecret: async (name) => {
      const found = await findNamed(cfg, "secret", GITHUB_SECRET);
      const token = (found?.data as Record<string, string> | undefined)?.token;
      if (!found || !token) return null;
      if ((found.metadata as { namespace?: string }).namespace === cfg.stateNamespace) return GITHUB_SECRET;
      // The app keeps it in its own namespace, and a pod can only use Secrets
      // from the one it runs in: lend the Job a copy that goes when it does.
      const copy = await kubectlApply(JSON.stringify({
        apiVersion: "v1", kind: "Secret", type: "Opaque",
        metadata: { name, namespace: cfg.stateNamespace, labels: { "app.kubernetes.io/managed-by": "rigel-assistant", [FIX_LABEL]: FIX_LABEL_VALUE } },
        data: { token },
      }));
      return copy.code === 0 ? name : null;
    },
  };
}

async function githubToken(cfg: Config): Promise<string | null> {
  const token = ((await findNamed(cfg, "secret", GITHUB_SECRET))?.data as Record<string, string> | undefined)?.token;
  return token ? Buffer.from(token, "base64").toString("utf8") : null;
}

/** An object the app may keep in a different namespace than the agent's: the
 *  agent's own is preferred, then any other. */
async function findNamed(cfg: Config, kind: "secret" | "configmap", name: string): Promise<Record<string, unknown> | null> {
  const res = await kubectl(["get", kind, "-A", "--field-selector", `metadata.name=${name}`, "-o", "json"]);
  const all = res.code === 0 ? itemsOf(safeParse(res.stdout)) : [];
  return all.find((o) => (o.metadata as { namespace?: string } | undefined)?.namespace === cfg.stateNamespace) ?? all[0] ?? null;
}

/** The apps auto-fix covers, resolved against the live Deployments. */
async function loadCoveredApps(cfg: Config, autofix: AutofixConfig, deps: readonly unknown[]): Promise<CoveredApps> {
  if (!autofix.enabled) return new Map();
  const sources = await findNamed(cfg, "configmap", GIT_SOURCES_CONFIGMAP);
  return coveredApps(autofix, deps, (sources?.data as Record<string, string> | undefined)?.["sources.json"]);
}

/** The IO an operator-approved fix needs: the dispatch seam, and a fresh lookup of
 *  its app's repository. */
function approveFixDeps(cfg: Config, rc: RuntimeConfig): ApproveFixDeps {
  return {
    repoFix: repoFixDeps(cfg),
    repoFor: async (incident) => {
      const [pods, deps] = await Promise.all(["pods", "deployments"].map((k) => kubectl(["get", k, "-n", incident.namespace, "-o", "json"])));
      const list = (r: { code: number; stdout: string } | undefined) => (r?.code === 0 ? itemsOf(safeParse(r.stdout)) : []);
      return incidentRepo(await loadCoveredApps(cfg, rc.autofix, list(deps)), incident, list(pods));
    },
  };
}

function approveFixContext(cfg: Config, rc: RuntimeConfig, actor: ApproveFixContext["actor"], nowMs: number): ApproveFixContext {
  return {
    at: new Date(nowMs).toISOString(), nowMs, actor, tier: "ask",
    auditMaxEntries: cfg.auditMaxEntries,
    namespace: cfg.stateNamespace, image: cfg.fixRunnerImage,
    model: rc.model, legacyModel: rc.legacyModel, modelEnv: cfg.modelEnv,
  };
}

/** The cluster IO the Phase-4 fix reconcile needs: list completed fix Jobs +
 *  read each one's pod termination message. Wired to the same kubectl as the rest
 *  of the loop so tests drive it through one mock. */
function fixReconcileDeps(cfg: Config): FixReconcileDeps {
  const ns = cfg.stateNamespace;
  return {
    listFixJobs: async () => {
      // Distinguish "list FAILED" (null) from "genuinely empty" ([]): a non-zero
      // exit (RBAC denial / API 429 / timeout) OR a spawn throw is unreadable, NOT
      // "no jobs". The budget cap depends on this to fail CLOSED (a failed list must
      // never read as zero in-flight); the reconcile treats null the same as before.
      try {
        const res = await kubectl(["get", "jobs", "-l", `${FIX_LABEL}=${FIX_LABEL_VALUE}`, "-n", ns, "-o", "json"]);
        return res.code === 0 ? itemsOf(safeParse(res.stdout)) : null;
      } catch {
        return null;
      }
    },
    readTerminationMessage: async (jobName) => {
      const res = await kubectl([
        "get", "pod", "-l", `job-name=${jobName}`, "-n", ns,
        "-o", "jsonpath={.items[0].status.containerStatuses[0].state.terminated.message}",
      ]);
      return res.code === 0 ? res.stdout : null;
    },
  };
}

/** Delete a reconciled fix Job + its spec ConfigMap and token copy (same `rigel-fix-<id>` name).
 *  Idempotent (--ignore-not-found) and best-effort — never throws into the loop. */
async function gcFixResources(cfg: Config, name: string): Promise<void> {
  try {
    await kubectl(["delete", "job", name, "-n", cfg.stateNamespace, "--ignore-not-found"]);
    await kubectl(["delete", "configmap", name, "-n", cfg.stateNamespace, "--ignore-not-found"]);
    await kubectl(["delete", "secret", name, "-n", cfg.stateNamespace, "--ignore-not-found"]);
  } catch (e) {
    log(`fix GC error for ${name}: ${String(e)}`);
  }
}

function safeParse(s: string): unknown {
  try {
    return JSON.parse(s);
  } catch {
    return { items: [] };
  }
}

function itemsOf(raw: unknown): Record<string, unknown>[] {
  const list = raw as { items?: unknown[] };
  return Array.isArray(list?.items) ? (list.items as Record<string, unknown>[]) : [];
}

/** Helm releases are listed this often, not every tick: the listing is heavy. */
const HELM_CHECK_MS = 5 * 60_000;

async function detectAll(cfg: Config, autofix: AutofixConfig, loop: LoopState): Promise<{ incidents: Incident[]; pods: Record<string, unknown>[]; deps: Record<string, unknown>[]; nodes: Record<string, unknown>[]; clusters: Record<string, unknown>[]; podsOk: boolean; depsOk: boolean; nodesOk: boolean; clustersOk: boolean; staleCordonMarkers: string[]; logScanned: boolean; checked: string[]; covered: CoveredApps }> {
  const quiet = (args: string[]) => kubectl(args).catch(() => ({ stdout: "", stderr: "", code: -1 }));
  const [podsRes, depsRes, nodesRes, clustersRes, stsRes, dsRes, jobsRes, certsRes] = await Promise.all([
    kubectl(["get", "pods", ...nsArgs(cfg), "-o", "json"]),
    kubectl(["get", "deployments", ...nsArgs(cfg), "-o", "json"]),
    kubectl(["get", "nodes", "-o", "json"]),
    kubectl(["get", CNPG_CLUSTER_RESOURCE, ...nsArgs(cfg), "-o", "json"]),
    quiet(["get", "statefulsets", ...nsArgs(cfg), "-o", "json"]),
    quiet(["get", "daemonsets", ...nsArgs(cfg), "-o", "json"]),
    quiet(["get", "jobs.batch", ...nsArgs(cfg), "-o", "json"]),
    // Absent CRD → non-zero exit → simply not checked.
    quiet(["get", "certificates.cert-manager.io", ...nsArgs(cfg), "-o", "json"]),
  ]);
  const parsedPods = podsRes.code === 0 ? safeParse(podsRes.stdout) : { items: [] };
  const parsedDeps = depsRes.code === 0 ? safeParse(depsRes.stdout) : { items: [] };
  const pods = itemsOf(parsedPods);
  const deps = itemsOf(parsedDeps);
  let incidents: Incident[] = [];
  if (podsRes.code === 0) incidents.push(...detectUnhealthyPods(parsedPods));
  if (depsRes.code === 0) incidents.push(...detectDegradedDeployments(parsedDeps));
  const clustersOk = podsRes.code === 0 && clustersRes?.code === 0;
  const clusters = clustersOk ? itemsOf(safeParse(clustersRes.stdout)) : [];
  if (clustersOk) incidents.push(...detectDatabaseClusters({ items: clusters }, parsedPods));
  const nodes = nodesRes.code === 0 ? itemsOf(safeParse(nodesRes.stdout)) : [];
  const selfCordon = detectSelfCordonedNodes(nodes, Date.now());
  if (nodesRes.code === 0) incidents.push(...selfCordon.incidents);

  // The wider senses. Each is only "checked" (so its absence can clear things)
  // when its list actually came back.
  const now = Date.now();
  const checked: string[] = [];
  const ok = (r: { code: number } | undefined): boolean => r?.code === 0;
  if (podsRes.code === 0) {
    incidents.push(...detectStuckPods(parsedPods, now));
    checked.push("stuckPod");
  }
  if (nodesRes.code === 0) {
    incidents.push(...detectNodeTrouble({ items: nodes }));
    checked.push("nodeNotReady", "nodePressure");
  }
  if (ok(stsRes) && ok(dsRes)) {
    incidents.push(...detectDegradedWorkloads(safeParse(stsRes.stdout), safeParse(dsRes.stdout)));
    checked.push("degradedWorkload");
  }
  if (ok(jobsRes)) {
    incidents.push(...detectFailedJobs(safeParse(jobsRes.stdout), now));
    checked.push("failedJob");
  }
  if (ok(certsRes)) {
    incidents.push(...detectCertificates(safeParse(certsRes.stdout), now));
    checked.push("certificateNotReady");
  }
  if (!loop.helm || now - loop.helm.at >= HELM_CHECK_MS) {
    const releases = await helmJson(["list", "-A", "--failed", "--pending", "-o", "json"]);
    loop.helm = { at: now, ok: releases !== null, incidents: releases === null ? [] : detectHelmReleases(releases, now) };
  }
  if (loop.helm.ok) {
    incidents.push(...loop.helm.incidents);
    checked.push("helmRelease");
  }
  // Alerts pushed in by Alertmanager.
  incidents.push(...firingAlerts(loop.alerts, now));
  checked.push("alert");

  // Slice-1 bounded log scan: running pods the status checks didn't already flag
  // may be logging errors WITHOUT crashing. Bounded to the apps auto-fix covers;
  // with it off no logs are read at all.
  // Matched signatures fingerprint/debounce exactly like status signals.
  const covered = await loadCoveredApps(cfg, autofix, deps);
  let logScanned = false;
  if (podsRes.code === 0) {
    const scanPods = selectLogScanPods(covered, pods);
    if (scanPods.length > 0) {
      logScanned = true;
      const flagged = new Set(
        incidents.filter((i) => i.incidentKind === "unhealthyPod").map((i) => `${i.namespace}/${i.name}`),
      );
      incidents.push(...(await detectLogErrors({ items: scanPods }, flagged, tailPodLogs)));
    }
  }
  log(
    `detect: pods exit=${podsRes.code} (${podsRes.stdout.length}b) deps exit=${depsRes.code} (${depsRes.stdout.length}b) nodes exit=${nodesRes.code} (${nodesRes.stdout.length}b) → ${incidents.length} incident(s) before filter` +
      (incidents.length ? `: ${incidents.map((i) => `${i.namespace}/${i.name}:${i.reason}`).join(", ")}` : "") +
      (podsRes.code !== 0 ? ` | pods stderr: ${podsRes.stderr.slice(0, 200)}` : ""),
  );
  return { incidents, pods, deps, nodes, clusters, podsOk: podsRes.code === 0, depsOk: depsRes.code === 0, nodesOk: nodesRes.code === 0, clustersOk, staleCordonMarkers: selfCordon.stale, logScanned, checked, covered };
}

/** Whether the object an incident names is certainly gone: its kind was listed
 *  this tick and it isn't there. Kinds that aren't listed here never are. */
function objectGone(d: { pods: Record<string, unknown>[]; deps: Record<string, unknown>[]; nodes: Record<string, unknown>[]; podsOk: boolean; depsOk: boolean; nodesOk: boolean }): (kind: string, namespace: string, name: string) => boolean {
  const names = (list: Record<string, unknown>[]): Set<string> => new Set(list.map((o) => {
    const meta = (o.metadata ?? {}) as { namespace?: string; name?: string };
    return `${meta.namespace ?? ""}/${meta.name ?? ""}`;
  }));
  const pods = names(d.pods), deps = names(d.deps), nodes = names(d.nodes);
  return (kind, namespace, name) => {
    const key = `${namespace}/${name}`;
    if (kind === "unhealthyPod" || kind === "stuckPod" || kind === "loggedError") return d.podsOk && !pods.has(key);
    if (kind === "degradedDeployment") return d.depsOk && !deps.has(key);
    if (kind === "nodeNotReady" || kind === "nodePressure" || kind === "cordonedNode") return d.nodesOk && !nodes.has(key);
    return false;
  };
}

export interface LoopState {
  streaks: Map<string, number>;
  handled: Set<string>;
  firstSeen: Map<string, number>;
  outageNotified: Set<string>;
  /** Inbound Signal messages already processed, so none is answered twice. */
  seen: SeenTimestamps;
  /** Inbound Matrix events already processed, so none is answered twice. */
  seenMatrix: SeenEventIds;
  /** Persisted /sync cursor — undefined until the first Matrix inbound poll. */
  matrixSince?: string;
  /** Per-sender Signal claude threads (a day's idle reset, in-memory). */
  sessions: SessionStore;
  /** Threads opened from the desktop app through the in-cluster API. */
  appSessions: SessionStore;
  /** Per-room Matrix claude threads (durable: no idle reset, persisted to the
   *  state ConfigMap and hydrated on the first inbound poll). */
  roomSessions: SessionStore;
  /** The last few exchanges per chat thread, persisted so a thread survives its
   *  CLI session being lost to a pod restart or an idle reset. */
  history: ThreadHistory;
  /** Whether `history`, `roomSessions` and the Matrix cursor were read back. */
  chatHydrated: boolean;
  /** Chat turns in flight: one thread's turns in order, threads side by side. */
  threads: ThreadQueue;
  /** Serializes read-modify-write of the state ConfigMap between the incident
   *  tick and the chat path, which run concurrently. */
  stateLock: Mutex;
  /** The runtime config the chat path last read, and when. */
  chatConfig?: { rc: RuntimeConfig; at: number };
  /** Alerts Alertmanager has pushed in and not yet resolved. */
  alerts: Map<string, PushedAlert>;
  /** The last Helm release check (it runs every few minutes, not every tick). */
  helm?: { at: number; ok: boolean; incidents: Incident[] };
  /** When GitHub was last asked about the pull requests cases wait on. */
  prsCheckedAt?: number;
  /** Case turns in flight, by case id. They run beside the tick, not inside it. */
  caseRuns: Map<string, Promise<void>>;
  /** When each chat thread's current and previous turns began. A floor command
   *  runs only if the operator was asked about it during the previous turn. */
  turnStarts: Map<string, { current: number; previous: number }>;
  /** Floor commands a chat reply tried to run before the operator was asked. */
  floorProposals: Map<string, number>;
}

export async function tick(
  cfg: Config,
  cb: CircuitBreaker,
  loop: LoopState,
): Promise<void> {
  const now = Date.now();
  const ts = new Date(now).toISOString();
  let state = await readState(cfg.stateConfigMap, cfg.stateNamespace);

  const rc = await readRuntimeConfig(cfg);
  // What to send this tick. Everything the operator didn't ask for passes through
  // `tell`, which sends it now or keeps it for the daily brief.
  const notifications: string[] = [];
  const tell = (u: Update): void => {
    const routed = route(state, u, rc.hours, now);
    state = routed.state;
    if (routed.send) notifications.push(routed.send);
  };
  state = {
    ...state,
    updatedAt: ts,
    status: { heartbeatAt: ts, enabled: rc.enabled, version: VERSION },
  };

  // ---- OBSERVE (always runs, even when the kill-switch is off) ----
  // Detection + the rolling incident history + scheduled digests must stay live
  // while remediation is paused, so this is no longer gated on rc.enabled — only the
  // remediate phase below is. Drop incidents the operator has silenced (known noise)
  // — no detection, no action on those fingerprints. The agent's own auto-silence set
  // (benign incidents the assistant judged "acceptable") is unioned in so they don't
  // re-fire.
  const detection = await detectAll(cfg, rc.autofix, loop);
  const nsAllow = cfg.namespaces;
  const scoped = nsAllow.length > 0
    ? detection.incidents.filter((i) => i.namespace === "" || nsAllow.includes(i.namespace))
    : detection.incidents;
  // Forget silenced issues that are over, so the list only holds live ones.
  const silencedBefore = state.autoSilenced?.length ?? 0;
  state = pruneAutoSilenced(state, new Set(scoped.map(fingerprint)), objectGone(detection), now);
  if ((state.autoSilenced?.length ?? 0) !== silencedBefore) {
    log(`forgot ${silencedBefore - (state.autoSilenced?.length ?? 0)} silenced issue(s) that are over`);
    state = { ...state, report: withAutoSilenceLine(state.report, state.autoSilenced ?? []) };
  }
  const autoSilenced = new Set(state.autoSilenced ?? []);
  const incidents = scoped.filter((i) => {
    const fp = fingerprint(i);
    return !rc.silenced.has(fp) && !autoSilenced.has(fp);
  });

  const present = new Set(incidents.map(fingerprint));
  // Recovered incidents fall out of the debounce/handled tracking so a fresh
  // recurrence re-triggers — and any open history record is marked resolved.
  for (const fp of [...loop.streaks.keys()]) {
    if (!present.has(fp)) {
      state = resolveIncident(state, fp, ts);
      loop.streaks.delete(fp);
      loop.handled.delete(fp);
      loop.firstSeen.delete(fp);
      loop.outageNotified.delete(fp);
    }
  }
  for (const i of incidents) {
    const fp = fingerprint(i);
    loop.streaks.set(fp, (loop.streaks.get(fp) ?? 0) + 1);
    if (!loop.firstSeen.has(fp)) loop.firstSeen.set(fp, now);
  }

  const repairPlans = new Map<string, DatabaseRepairPlan>(
    incidents.map((i) => [fingerprint(i), planDatabaseRepair(i, detection.clusters, loop.firstSeen.get(fingerprint(i)) ?? now, now)]),
  );
  const confirmed = incidents.filter((i) => {
    const fp = fingerprint(i);
    return (loop.streaks.get(fp) ?? 0) >= cfg.confirmPolls && !loop.handled.has(fp) && repairPlans.get(fp)?.kind !== "wait";
  });

  // Note every confirmed incident in the rolling history (create as "flagged" if
  // new, else just refresh lastSeenAt). touchIncident NEVER downgrades a disposition
  // the remediate phase set via record(), so this is safe to run every tick.
  for (const i of confirmed) {
    const fp = fingerprint(i);
    state = touchIncident(state, {
      at: ts, lastSeenAt: ts, fingerprint: fp,
      location: shortFingerprint(fp), reason: fp.split("|")[3] ?? "",
    });
  }

  // Fix-Job GC list is produced by the remediate phase but consumed after the
  // durable write below, so it lives in the tick scope (not the remediate block).
  let fixGc: string[] = [];
  let casesToRun: CaseRecord[] = [];
  if (rc.enabled) {
    // Re-validate the approval queue against live detection: auto-clear queued
    // suggestions whose incident has cleared (or whose resource is gone), so the
    // queue stays trustworthy.
    {
      const presentNow = new Set(incidents.map(fingerprint));
      const checkedKinds = new Set<string>();
      if (detection.podsOk) checkedKinds.add("unhealthyPod");
      // Only treat loggedError absence as "resolved" when the log scan actually ran
      // this tick (autofix on + in-scope pods); otherwise a disabled/skipped scan
      // would wrongly auto-clear a previously-queued loggedError item.
      if (detection.logScanned) checkedKinds.add("loggedError");
      if (detection.depsOk) checkedKinds.add("degradedDeployment");
      if (detection.nodesOk) checkedKinds.add("cordonedNode");
      if (detection.clustersOk) checkedKinds.add("databaseNotReady");
      for (const kind of detection.checked) checkedKinds.add(kind);
      const recon = reconcileQueue(state.queue, presentNow, checkedKinds, now, cfg.queueTtlMs, new Set((state.cases ?? []).filter(isOpen).map((c) => c.id)));
      if (recon.cleared.length > 0) {
        state = { ...state, queue: recon.kept };
        for (const c of recon.cleared) {
          state = appendAudit(
            state,
            {
              at: ts, fingerprint: c.item.fingerprint ?? "", incident: c.item.incident,
              proposal: c.item.suggestion, tier: "low", outcome: "skipped", detail: c.reason,
              actor: "autonomous",
            },
            cfg.auditMaxEntries,
          );
        }
        log(`reconcile: auto-cleared ${recon.cleared.length} moot queued item(s)`);
      }
    }

    if (detection.podsOk && detection.depsOk) {
      const checked = checkFixes(state, cfg, loop, detection, present, now, ts);
      state = checked.state;
      checked.updates.forEach(tell);
    }

    // Custom alert rules — deterministic, model-less, free-riding the fetch above.
    // Metric-threshold rules additionally need a per-node usage snapshot from the
    // metrics backend; collectMetricSnapshot is a no-op (no cluster calls) unless
    // an enabled metricThreshold rule exists and a backend is detected.
    const metricSnapshot = await collectMetricSnapshot(rc.alertRules, now);
    for (const node of detection.staleCordonMarkers) {
      const r = await kubectl(["annotate", "node", node, `${CORDONED_BY_ANNOTATION}-`]);
      log(r.code === 0 ? `cleared stale cordon marker on ${node}` : `couldn't clear cordon marker on ${node}: ${r.stderr.trim()}`);
    }
    const alertResult = evaluateAlertRules(
      rc.alertRules,
      detection.pods,
      detection.deps,
      state.alertState ?? emptyAlertState(),
      now,
      metricSnapshot,
      detection.nodes,
    );
    state = { ...state, alertState: alertResult.alertState };
    for (const ev of alertResult.events) tell({ level: "urgent", text: ev.message });

    if (incidents.length > 0) {
      log(`tick: ${incidents.length} present, confirmPolls=${cfg.confirmPolls}, streaks=[${[...loop.streaks.entries()].map(([k, v]) => `${k}=${v}`).join("; ")}], ${confirmed.length} confirmed, ${loop.handled.size} handled`);
    }
    if (confirmed.length > 0) log(`handling ${confirmed.length} confirmed incident(s)`);

    // Changes the assistant made since the last tick (in chat or on a case) come
    // out of the hook's journal into the audit log, each with its snapshot.
    state = await drainChanges(cfg, state);

    // Two problems have a fix that needs no model and no judgment, and keep it:
    // undoing the assistant's own cordon once the node is healthy, and unsticking
    // a database failover. Everything else becomes a case.
    const forCases: Incident[] = [];
    for (const incident of confirmed) {
      const fp = fingerprint(incident);
      loop.handled.add(fp);
      const plan = repairPlans.get(fp);
      const known = incident.incidentKind === "cordonedNode" ? selfUncordonAction(incident.name) : plan?.kind === "repair" ? plan.action : null;
      const verdict = known ? cb.canAct(fp, resourceKeyFor(known), now) : null;
      if (!known || !verdict?.allowed) {
        forCases.push(incident);
        continue;
      }
      cb.record(fp, resourceKeyFor(known), now);
      const ran = await runKnownFix(cfg, state, incident, known, detection, now, ts);
      state = ran.state;
      if (ran.update) tell(ran.update);
    }

    // ---- CASES ----
    // Confirmed trouble joins or opens a case; each open case is then checked
    // against what detection sees now. Turns are started after this tick's state
    // write and run beside the loop, so a long investigation never stalls
    // detection, digests or the heartbeat.
    const assigned = assignIncidents(state.cases ?? [], forCases.map(toCaseIncident), now);
    state = { ...state, cases: assigned.cases };
    if (state.cases!.some(waitingOnPr) && now - (loop.prsCheckedAt ?? 0) >= PR_CHECK_MS) {
      loop.prsCheckedAt = now;
      const token = await githubToken(cfg);
      if (token) state = await settlePullRequests(state, now, (url) => pullRequestOutcome(url, token));
    }
    const swept = sweepCases(state.cases!, present, new Set(loop.caseRuns.keys()), now, {
      reliable: detection.podsOk && detection.depsOk,
      slots: Math.max(0, cfg.maxConcurrentDiagnoses - loop.caseRuns.size),
    });
    state = { ...state, cases: swept.cases };
    for (const c of swept.resolved) {
      log(`case ${c.id} resolved: ${c.title}`);
      state = { ...state, queue: state.queue.filter((q) => q.caseId !== c.id) };
      const closed = closeOut(state, c, now);
      state = closed.state;
      if (closed.send) notifications.push(closed.send);
    }
    const back = recoveries(state, now);
    state = back.state;
    notifications.push(...back.send);
    for (const c of swept.stuck) {
      log(`case ${c.id} stuck after ${c.turns} turns: ${c.title}`);
      const about = c.summary ?? c.title;
      tell({
        caseId: c.id,
        // It can't judge this one itself any more, so go by what is failing.
        level: c.fingerprints.some((fp) => /^(databaseNotReady|nodeNotReady)\|/.test(fp)) ? "urgent" : "question",
        text: c.lastError
          ? `▸ I couldn't work on this and it is still failing: ${about}. My last attempt didn't run (${c.lastError}).`
          : `▸ I'm stuck on this after ${c.turns} attempts and it is still failing: ${about}. It needs you.`,
      });
    }
    casesToRun = swept.dispatch;

    // Fix PRs the operator approved from the desktop since the last tick.
    if (rc.approvedFixes.length > 0) {
      const approved = await consumeFixApprovals(approveFixDeps(cfg, rc), cb, state, rc.approvedFixes, approveFixContext(cfg, rc, "desktop", now));
      state = approved.state;
      for (const text of approved.notifications) tell({ level: "brief", text });
    }

    // Phase-4 loop close: reconcile any FINISHED fix-runner Jobs — record the opened
    // PR (or the failure) and surface a notification. Recording happens BEFORE the
    // durable state write below; GC happens AFTER it, so a crash mid-reconcile
    // re-processes a still-present Job (dedup-safe) instead of losing an opened PR.
    try {
      const recon = await reconcileFixJobs(fixReconcileDeps(cfg), state, {
        at: ts, auditMaxEntries: cfg.auditMaxEntries, tier: "auto",
      });
      state = recon.state;
      for (const n of recon.notifications) tell({ level: "brief", ...n });
      fixGc = recon.gc;
    } catch (e) {
      log(`fix reconcile error: ${String(e)}`);
    }
  } else {
    log("kill-switch is off — observing only (digests still run)");
  }

  // ---- REPORT ----
  // Scheduled digests bypass the kill-switch, so they fire on schedule even while
  // remediation is paused; send-state persists in the SAME durable write below.
  state = await evaluateDigests(rc, state, detection, now);
  if (rc.enabled) {
    state = await sendUpdates(rc, state, notifications, ts, now);
    state = await sendBrief(rc, state, now, ts);
  }
  await writeState(cfg.stateConfigMap, cfg.stateNamespace, state);

  if (rc.enabled) {
    // GC reconciled fix resources AFTER the durable state write (idempotent deletes).
    for (const name of fixGc) await gcFixResources(cfg, name);
    for (const c of casesToRun) startCase(cfg, loop, rc, c, detection);
  }
}

// Chat polls every couple of seconds, so a standing misconfiguration is logged once.
let warnedNoSignalSenders = false;
let warnedNoMatrixSenders = false;

/** How often inbound chat is polled, and how long the chat path trusts a
 *  runtime-config read before fetching it again. */
export const INBOUND_POLL_MS = 2_000;
const CHAT_CONFIG_TTL_MS = 15_000;

/**
 * One inbound chat poll, independent of the incident tick so a message is picked
 * up within a couple of seconds whatever the loop is busy with. Each message is
 * handed to its thread's queue and this returns without waiting for the reply.
 * The kill-switch pauses chat too. Never throws.
 */
export async function pollInbound(cfg: Config, cb: CircuitBreaker, loop: LoopState): Promise<void> {
  const now = Date.now();
  try {
    if (!loop.chatConfig || now - loop.chatConfig.at >= CHAT_CONFIG_TTL_MS) {
      loop.chatConfig = { rc: await readRuntimeConfig(cfg), at: now };
    }
  } catch (e) {
    log(`inbound: config read failed: ${String(e)}`);
    return;
  }
  const rc = loop.chatConfig.rc;
  if (!rc.enabled) return;
  const signalOn = !!(rc.signalApiUrl && rc.signalNumber);
  const matrixOn = !!(rc.matrix.homeserverUrl && rc.matrix.accessToken);
  if (!signalOn && !matrixOn) return;

  if (!loop.chatHydrated) {
    try {
      const s = await readState(cfg.stateConfigMap, cfg.stateNamespace);
      loop.matrixSince = s.matrixSince;
      loop.roomSessions.load(s.threadSessions, now);
      loop.history.load(s.threadHistory);
      loop.chatHydrated = true;
    } catch (e) {
      log(`inbound: state read failed: ${String(e)}`);
      return;
    }
  }

  // Signal and Matrix are independent: neither blocks nor fails the other.
  await Promise.all([
    signalOn ? handleSignalInbound(cfg, rc, cb, loop).catch((e) => log(`signal inbound error: ${String(e)}`)) : undefined,
    matrixOn ? handleMatrixInboundIO(cfg, rc, cb, loop).catch((e) => log(`matrix inbound error: ${String(e)}`)) : undefined,
  ]);
}

/** Save the chat threads (session pointers, transcripts, Matrix cursor) to the
 *  state ConfigMap. Queued behind the tick's own write; never awaited by a poll. */
function persistChat(cfg: Config, loop: LoopState): void {
  void loop.stateLock
    .run(async () => {
      const s = await readState(cfg.stateConfigMap, cfg.stateNamespace);
      await writeState(cfg.stateConfigMap, cfg.stateNamespace, {
        ...s, matrixSince: loop.matrixSince, threadSessions: loop.roomSessions.snapshot(), threadHistory: loop.history.snapshot(),
      });
    })
    .catch((e) => log(`chat state write failed: ${String(e)}`));
}

/** The transport-agnostic command handlers (help/status/queue/approve/diagnose),
 *  shared by the Signal and Matrix inbound loops. `approve` runs a queued,
 *  supervised fix through the same circuit breaker + backup path as the loop. */
function buildMessageHandler(
  cfg: Config,
  rc: RuntimeConfig,
  cb: CircuitBreaker,
  loop: LoopState,
  sessions: SessionStore,
  historyKey: (thread: string) => string,
): MessageHandler {
  return {
    spawn: (key, task) => loop.threads.run(historyKey(key), task),
    respond: async (message, source, timestamp, threadKey, onProgress) => {
      // Show the assistant what is waiting on the operator and which cases it is
      // working in the background, so "yes, do it" and "leave that one" land.
      const state = await readState(cfg.stateConfigMap, cfg.stateNamespace);
      const hKey = historyKey(threadKey ?? source);
      const startedAt = Date.now();
      loop.turnStarts.set(hKey, { current: startedAt, previous: loop.turnStarts.get(hKey)?.current ?? 0 });
      const ctx = [clockLine(rc.hours, startedAt), pendingFixesContext(state.queue), casesContext(state.cases ?? [], startedAt, state.brief?.asks)].filter(Boolean).join("\n\n");
      const framed = `${ctx}\n\n${message}`;
      // A fresh session (first message, pod restart, idle reset, failed resume)
      // starts with the thread's last few exchanges so nothing has to be repeated.
      const primed = (q: string): string => {
        const earlier = loop.history.preamble(hKey, Date.now());
        return earlier ? `${earlier}\n\n${q}` : q;
      };
      const reply = await runThreadedDiagnosis(
        {
          sessions,
          diagnose: (q, resumeId) => runChatTurn(rc, resumeId ? q : primed(q), resumeId, onProgress, `chat:${hKey}`),
          log,
        },
        threadKey ?? source,
        timestamp,
        framed,
      );
      const out = await routeChatReply(reply, (action) => executeChatAction(cfg, rc, cb, loop, source, action, hKey));
      await settleChatTurn(cfg, loop, reply);
      loop.history.add(hKey, message, out, Date.now());
      persistChat(cfg, loop);
      return out;
    },
    log,
  };
}

/** After a chat turn: move the changes it made into the audit log and fold any
 *  ```case notes into their cases. */
async function settleChatTurn(cfg: Config, loop: LoopState, reply: string): Promise<void> {
  await loop.stateLock.run(async () => {
    const before = await readState(cfg.stateConfigMap, cfg.stateNamespace);
    let state = await drainChanges(cfg, before);
    const now = Date.now();
    for (const n of parseCaseNotes(reply)) {
      const target = (state.cases ?? []).find((c) => c.id === n.id && c.status !== "resolved");
      if (!target) continue;
      state = {
        ...state,
        cases: (state.cases ?? []).map((c) => (c.id === n.id ? noteCase(c, n.note, n.leave, now) : c)),
        // Their answer settles whatever that case had waiting on them.
        queue: state.queue.filter((q) => q.caseId !== n.id),
      };
    }
    if (state !== before) await writeState(cfg.stateConfigMap, cfg.stateNamespace, state);
  }).catch((e) => log(`chat settle error: ${String(e)}`));
}

/** Has the operator already been asked about this floor command? True when a
 *  case put it in front of them before this turn began, or when this thread's
 *  PREVIOUS turn tried it (and was refused) or proposed it. A floor command
 *  therefore never runs in the same turn it first comes up. */
function floorCleared(loop: LoopState, hKey: string, command: string, queuedAt: string | undefined): boolean {
  const turn = loop.turnStarts.get(hKey) ?? { current: Date.now(), previous: 0 };
  if (queuedAt && Date.parse(queuedAt) < turn.current) return true;
  const key = `${hKey}|${mutationKey(command)}`;
  const inPreviousTurn = (at: number): boolean => turn.previous > 0 && at >= turn.previous && at < turn.current;
  const proposed = loop.floorProposals.get(key);
  let asked = false;
  try {
    asked = floorAsks(spoolDir(), Date.now()).some((a) => a.origin === `chat:${hKey}` && a.key === mutationKey(command) && inPreviousTurn(a.at));
  } catch {
    asked = false;
  }
  if (asked || (proposed !== undefined && inPreviousTurn(proposed))) {
    loop.floorProposals.delete(key);
    return true;
  }
  loop.floorProposals.set(key, turn.current);
  return false;
}

/** Run an action block from a chat reply. The operator asked for it, so it runs
 * with a snapshot and an audit entry and without the unattended-action breaker.
 * The exception is the fixed floor: such a command runs only when the operator
 * was asked about it before this turn (see floorCleared); otherwise it is held
 * and they are asked now. When the action matches something waiting on the
 * operator it inherits that item's incident and clears it. A queued fix PR the
 * operator approves is opened via approveQueuedFix. */
async function executeChatAction(
  cfg: Config,
  rc: RuntimeConfig,
  cb: CircuitBreaker,
  loop: LoopState,
  source: string,
  action: SuggestedAction,
  hKey: string,
): Promise<string> {
  const pre = await readState(cfg.stateConfigMap, cfg.stateNamespace);
  const matched = pre.queue.filter(isApprovable).find((q) => sameAction(q.action, action));
  if (matched && isRepoFixAction(matched.action.kind)) {
    // Chat runs beside the tick, so every state read-modify-write takes the lock.
    return loop.stateLock.run(async () => {
      const fresh = await readState(cfg.stateConfigMap, cfg.stateNamespace);
      const item = fresh.queue.filter(isApprovable).find((q) => sameAction(q.action, action));
      if (!item) return `"${matched.suggestion}" is no longer waiting for approval.`;
      const out = await approveQueuedFix(approveFixDeps(cfg, rc), cb, fresh, item, approveFixContext(cfg, rc, "chat", Date.now()));
      if (out.state !== fresh) await writeState(cfg.stateConfigMap, cfg.stateNamespace, out.state);
      return out.reply;
    });
  }
  const target = matched?.action ?? action;
  if (action.kind === "command" && Array.isArray(action.args)) {
    const command = `kubectl ${action.args.join(" ")}`;
    const floor = floorReason(command);
    if (floor && !floorCleared(loop, hKey, command, matched?.at)) {
      return `Can't run that yet: ${floor}, so it needs your yes first.\n${command}\nReply yes and I'll run it.`;
    }
  }
  const resourceKey = resourceKeyFor(target);
  const fp = matched?.fingerprint || matched?.incident || `chat|${source}`;
  const incident = matched?.incident || "chat request";

  return executeActionGuarded(cb, { action, fingerprint: fp, resourceKey, approved: true }, {
    now: () => Date.now(),
    execute: (a) => executeAction(a),
    storeBackup: async (key, yaml) => storeBackup(cfg.backupsConfigMap, cfg.stateNamespace, key, yaml, cfg.maxBackups),
    audit: ({ command, success, output, backupRef }) => loop.stateLock.run(async () => {
      let s = await readState(cfg.stateConfigMap, cfg.stateNamespace);
      s = appendAudit(s, {
        at: new Date().toISOString(), fingerprint: fp, incident, proposal: action.label,
        command, tier: "ask",
        verdict: "approved", outcome: success ? "success" : "failure",
        detail: truncate(`${matched ? "flagged fix approved" : "confirmed"} via chat — ${output}`), backupRef,
        actor: "chat",
      }, cfg.auditMaxEntries);
      // Running a queued fix clears it (whether it succeeded or not — a failure is
      // in the audit log and re-detection re-queues); re-filter the fresh state by
      // value since `matched` came from an earlier read.
      if (matched) s = { ...s, queue: s.queue.filter((q) => !(q.action && sameAction(q.action, action))) };
      await writeState(cfg.stateConfigMap, cfg.stateNamespace, s);
    }),
    log,
  });
}

/** Wire the real IO handlers and run one inbound poll. `approve` runs a
 * previously-queued, supervised fix through the same circuit breaker + backup
 * path as the autonomous loop. */
async function handleSignalInbound(
  cfg: Config,
  rc: RuntimeConfig,
  cb: CircuitBreaker,
  loop: LoopState,
): Promise<void> {
  // Allowlist: explicit recipients, else fall back to the linked number itself.
  const allow = rc.signalRecipients.length > 0 ? rc.signalRecipients : rc.signalNumber ? [rc.signalNumber] : [];
  if (allow.length === 0) {
    if (!warnedNoSignalSenders) log("signal inbound: no authorized numbers configured — skipping");
    warnedNoSignalSenders = true;
    return;
  }

  const handlers: InboundHandlers = {
    receive: (apiUrl, number) => receiveSignal(apiUrl, number),
    reply: async (to, text) => { await notifySignal(rc.signalApiUrl!, rc.signalNumber!, [to], text); },
    setTyping: (to, typing) => setSignalTyping(rc.signalApiUrl!, rc.signalNumber!, to, typing),
    resetThread: async (source) => {
      loop.sessions.clear(source);
      loop.history.clear(signalThreadKey(source));
      persistChat(cfg, loop);
    },
    ...buildMessageHandler(cfg, rc, cb, loop, loop.sessions, signalThreadKey),
  };

  await handleInbound({ enabled: true, apiUrl: rc.signalApiUrl, number: rc.signalNumber, allow }, handlers, loop.seen);
}

/** Wire the real IO handlers and run one Matrix inbound poll. Allowlist: explicit
 *  allowed senders, else fall back to the bot's own id. Persists the /sync cursor
 *  to assistant-state so a restart resumes cleanly. */
async function handleMatrixInboundIO(
  cfg: Config,
  rc: RuntimeConfig,
  cb: CircuitBreaker,
  loop: LoopState,
): Promise<void> {
  const m = rc.matrix;
  const allow = m.allowedSenders;
  if (allow.length === 0) {
    if (!warnedNoMatrixSenders) log("matrix inbound: no authorized senders configured — skipping");
    warnedNoMatrixSenders = true;
    return;
  }
  const handlers: MatrixInboundHandlers = {
    sync: (since) => receiveMatrix(m.homeserverUrl!, m.accessToken!, since),
    reply: async (roomId, text) => { await notifyMatrix(m.homeserverUrl!, m.accessToken!, roomId, text); },
    markRead: (roomId, eventId) => markMatrixRead(m.homeserverUrl!, m.accessToken!, roomId, eventId),
    setTyping: (roomId, typing) => setMatrixTyping(m.homeserverUrl!, m.accessToken!, roomId, m.userId ?? "", typing),
    join: (roomId) => joinMatrixRoom(m.homeserverUrl!, m.accessToken!, roomId),
    resetThread: async (roomId) => {
      loop.roomSessions.clear(roomId);
      loop.history.clear(matrixThreadKey(roomId));
    },
    ...buildMessageHandler(cfg, rc, cb, loop, loop.roomSessions, matrixThreadKey),
  };
  const next = await handleMatrixInbound(
    { enabled: true, homeserverUrl: m.homeserverUrl, accessToken: m.accessToken, allow, botUserId: m.userId, since: loop.matrixSince },
    handlers,
    loop.seenMatrix,
  );
  if (next !== loop.matrixSince) {
    loop.matrixSince = next;
    persistChat(cfg, loop);
  }
}

/** Thread keys, namespaced per transport so a phone number and a room id can
 *  never collide in the queue or the stored transcripts. */
const signalThreadKey = (source: string): string => `signal:${normalizeNumber(source)}`;
const matrixThreadKey = (roomId: string): string => `matrix:${roomId}`;

/** Local minutes-of-day (respects the container TZ env) for the quiet-hours window. */
function record(state: AssistantState, cfg: Config, entry: AuditEntry): AssistantState {
  let next = appendAudit(state, { ...entry, actor: entry.actor ?? "autonomous" }, cfg.auditMaxEntries);
  // Mirror the disposition into the rolling incident history so a digest can
  // describe what was acted on, not only what was observed. Upserts by fingerprint
  // (the observe phase already created a "flagged" record via touchIncident), so a
  // remediation outcome UPGRADES it (flagged → autoFixed/queued/failed) in place.
  next = recordIncident(next, {
    at: entry.at, lastSeenAt: entry.at, fingerprint: entry.fingerprint,
    location: shortFingerprint(entry.fingerprint), reason: entry.fingerprint.split("|")[3] ?? "",
    disposition: dispositionFromAudit(entry),
    note: entry.proposal,
  });
  return next;
}

const MODEL_AUTH_REPORT = "⚠️ The assistant can't sign in to its AI model";

/** Surface a loud report when the model's credential is failing (an expired
 * Claude token, a bad API key, etc.). A no-op for non-auth failures. */
function modelAuthReport(state: AssistantState, msg: string): AssistantState {
  if (!/auth|oauth|401|token|unauthor/i.test(msg)) return state;
  return {
    ...state,
    report: `${MODEL_AUTH_REPORT}, so it isn't working on anything. Update the credential on the Assistant page, under Settings. (${msg})`,
  };
}

/** A turn that ran proves the credential works again. */
function clearModelAuthReport(state: AssistantState): AssistantState {
  return state.report?.startsWith(MODEL_AUTH_REPORT) ? { ...state, report: "" } : state;
}

/** Queue a suggestion, deduped by incident + label + action args. The args
 *  check matters for `command` actions: two different destructive commands can
 *  share a generic label, so matching on incident+suggestion alone would drop
 *  the second one. Loop-queued actions have no `args` (null === null), so this
 *  is a no-op there — only `command`-action dedup gets more precise. */
export function queue(
  state: AssistantState,
  cfg: Config,
  at: string,
  fingerprint: string,
  incident: string,
  suggestion: string,
  reason: string,
  action?: SuggestedAction,
  caseId?: string,
): AssistantState {
  const exists = state.queue.some((q) =>
    q.incident === incident &&
    q.suggestion === suggestion &&
    JSON.stringify(q.action?.args ?? null) === JSON.stringify(action?.args ?? null),
  );
  if (exists) return state;
  const item = { at, fingerprint, incident, suggestion, reason, action, ...(caseId ? { caseId } : {}) };
  return { ...state, queue: [item, ...state.queue].slice(0, cfg.auditMaxEntries) };
}

function describe(i: Incident): string {
  const loc = i.namespace ? `${i.namespace}/${i.name}` : i.name;
  return `${loc}: ${i.reason}${i.detail ? ` (${i.detail})` : ""}`;
}

/** A compact `namespace/name` (or just `name` when cluster-scoped) for an incident
 *  fingerprint (kind|ns|name|reason), falling back to the raw fingerprint when it
 *  isn't in that shape. */
function shortFingerprint(fp: string): string {
  const p = fp.split("|");
  if (p.length < 3 || !p[2]) return fp;
  return p[1] ? `${p[1]}/${p[2]}` : p[2];
}

const AUTO_SILENCE_PREFIX = "Auto-silenced ";

/** Refresh the report's single auto-silence summary line: strip any prior one
 *  (so it never accumulates), preserve every other line, and append the current
 *  count + a short list of the newest few. Returns the report unchanged-in-shape
 *  when the set is empty (just the prior non-auto-silence lines). Pure. */
function withAutoSilenceLine(report: string | undefined, silenced: string[]): string {
  const kept = (report ?? "").split("\n").filter((l) => l !== "" && !l.startsWith(AUTO_SILENCE_PREFIX));
  if (silenced.length > 0) {
    const shown = silenced.slice(0, 3).map(shortFingerprint).join(", ");
    const more = silenced.length > 3 ? `, +${silenced.length - 3} more` : "";
    kept.push(`${AUTO_SILENCE_PREFIX}${silenced.length} benign issue(s): ${shown}${more}`);
  }
  return kept.join("\n");
}

function truncate(s: string, max = 2000): string {
  return s.length > max ? s.slice(0, max) + "…" : s;
}

const DELIVERY_PREFIX = "⚠️ I can't reach you";
const MAX_MISSED = 5;

async function sendUpdates(rc: RuntimeConfig, state: AssistantState, notifications: string[], ts: string, now: number): Promise<AssistantState> {
  // What was missed waits for the morning, unless something is going out anyway.
  if (notifications.length === 0 && (!state.delivery || inQuietHours(rc.hours, now))) return state;
  return sendText(rc, state, notifications.length > 0 ? await composeUpdate(rc, notifications) : null, ts);
}

/** The daily brief, once quiet hours end. Sent only when there is something to
 *  say; a new install starts counting from now. */
async function sendBrief(rc: RuntimeConfig, state: AssistantState, now: number, ts: string): Promise<AssistantState> {
  if (!state.brief) return { ...state, brief: { at: ts, asks: [] } };
  if (!isBriefDue(state, rc.hours, now)) return state;
  const brief = assembleBrief(state, now);
  const sent = brief.asks.length + brief.news.length > 0 ? await sendText(rc, state, await composeBrief(rc, brief, now), ts) : state;
  return briefed(sent, brief, now);
}

/** Send one message to the operator on every channel, holding it (and saying so
 *  in the app) when none gets through, and flushing what was held when one does. */
async function sendText(rc: RuntimeConfig, state: AssistantState, fresh: string | null, ts: string): Promise<AssistantState> {
  const outage = state.delivery;
  if (!fresh && !outage) return state;
  const missed = outage?.missed ?? [];
  const text = [fresh, ...(missed.length > 0 ? [`Earlier, while I couldn't reach you:\n${missed.join("\n\n")}`] : [])].filter(Boolean).join("\n\n");
  const result = await deliver(rc, text);
  const reportLines = (state.report ?? "").split("\n").filter((l) => l !== "" && !l.startsWith(DELIVERY_PREFIX));
  if (result.delivered.length > 0) {
    if (result.failed.length > 0) reportLines.push(`${DELIVERY_PREFIX} on ${result.failed.join(", ")}, so I used ${result.delivered.join(", ")} instead.`);
    return { ...state, delivery: undefined, report: reportLines.join("\n") };
  }
  if (result.failed.length === 0) return state;
  const nextMissed = [...(fresh ? [fresh] : []), ...missed].slice(0, MAX_MISSED);
  log(`delivery failed on ${result.failed.join(", ")}; ${nextMissed.length} update(s) held`);
  reportLines.push(`${DELIVERY_PREFIX} on ${result.failed.join(", ")}. What you missed: ${nextMissed.join(" ").replace(/\s+/g, " ")}`);
  return {
    ...state,
    delivery: { since: outage?.since ?? ts, channels: result.failed, missed: nextMissed },
    report: reportLines.join("\n"),
  };
}

function checkFixes(
  state: AssistantState,
  cfg: Config,
  loop: LoopState,
  detection: { incidents: Incident[]; pods: Record<string, unknown>[]; deps: Record<string, unknown>[] },
  present: ReadonlySet<string>,
  now: number,
  ts: string,
): { state: AssistantState; updates: Update[] } {
  const pending = state.verifications ?? [];
  const updates: Update[] = [];
  if (pending.length === 0) return { state, updates };
  const view = { now, present, incidents: detection.incidents, pods: detection.pods, deps: detection.deps };
  const keep: typeof pending = [];
  let next = state;
  for (const p of pending) {
    const r = verifyFix(p, view);
    if (r.status === "pending") {
      keep.push(p);
      continue;
    }
    if (r.status === "verified") {
      next = record(next, cfg, { at: ts, fingerprint: p.fingerprint, incident: p.incident, proposal: p.label, tier: "low", outcome: "success", detail: "verified: it worked" });
      updates.push({ level: "brief", text: `✓ Confirmed it worked: ${p.label}` });
      continue;
    }
    next = record(next, cfg, { at: ts, fingerprint: p.fingerprint, incident: p.incident, proposal: p.label, tier: "low", outcome: "failure", detail: `didn't work: ${r.why}` });
    next = { ...next, failedFixes: [{ atMs: now, namespace: p.action.namespace ?? "default", label: p.label, why: r.why }, ...(next.failedFixes ?? [])].slice(0, 20) };
    loop.handled.delete(p.fingerprint);
    // It becomes a case from here, and the case says what the operator needs to know.
  }
  return { state: { ...next, verifications: keep }, updates };
}

// ---- known fixes, the change journal and cases ----

function toCaseIncident(i: Incident): CaseIncident {
  return { fingerprint: fingerprint(i), incidentKind: i.incidentKind, namespace: i.namespace, name: i.name, text: describe(i) };
}

/** Run one of the two model-free fixes, with its snapshot, audit entry, message
 *  and a pending check that it worked. */
async function runKnownFix(
  cfg: Config,
  state: AssistantState,
  incident: Incident,
  action: SuggestedAction,
  detection: { incidents: Incident[]; pods: Record<string, unknown>[] },
  now: number,
  ts: string,
): Promise<{ state: AssistantState; update?: Update }> {
  const fp = fingerprint(incident);
  const entry = { at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label, tier: "auto" as Tier, verdict: "auto" as const };
  try {
    const result = await executeAction(action);
    if (result.blocked) {
      log(`blocked ${action.label}: ${result.blocked}`);
      return { state: record(state, cfg, { ...entry, outcome: "skipped", detail: `blocked: ${result.blocked}` }) };
    }
    let backupRef: string | undefined;
    if (result.backupYaml) {
      const key = `${ts}_${fp}`.replace(/[^A-Za-z0-9_.-]/g, "_");
      backupRef = await storeBackup(cfg.backupsConfigMap, cfg.stateNamespace, key, result.backupYaml, cfg.maxBackups);
    }
    let next = record(state, cfg, {
      ...entry, command: result.commands.join(" && "), outcome: result.success ? "success" : "failure", detail: truncate(result.output), backupRef,
    });
    log(`${result.success ? "✓" : "✗"} ${action.label} — ${result.commands.join(" && ")}`);
    const update: Update = result.success
      ? { level: "brief", text: `✓ ${conjugateDone(action.kind, action.label)}` }
      : { level: action.kind === "repairDatabase" ? "urgent" : "brief", text: `✗ ${couldntPhrase(action.label)}` };
    if (result.success) {
      next = {
        ...next,
        verifications: [
          ...(next.verifications ?? []),
          pendingVerification(action, { atMs: now, fingerprint: fp, incident: describe(incident), incidents: detection.incidents, pods: detection.pods }),
        ],
      };
    }
    return { state: next, update };
  } catch (e) {
    return { state: record(state, cfg, { ...entry, outcome: "failure", detail: String(e) }) };
  }
}

/** Move the hook's journal into the audit log: one entry per change the
 *  assistant made, with the snapshot taken just before it as the entry's backup.
 *  A change that touched several resources gets one entry per extra snapshot, so
 *  each can be reverted on its own. */
async function drainChanges(cfg: Config, state: AssistantState): Promise<AssistantState> {
  let entries: ReturnType<typeof drainJournal>;
  try {
    entries = drainJournal(spoolDir());
  } catch (e) {
    log(`change journal unreadable: ${String(e)}`);
    return state;
  }
  if (entries.length === 0) return state;
  let next = state;
  const perCase = new Map<string, number>();
  for (const e of entries) {
    const at = new Date(e.at).toISOString();
    const ownCase = (next.cases ?? []).find((c) => c.id === e.origin);
    const chat = e.origin.startsWith("chat");
    if (ownCase) perCase.set(ownCase.id, (perCase.get(ownCase.id) ?? 0) + 1);
    const base = {
      at, fingerprint: ownCase?.fingerprints[0] ?? "", incident: ownCase ? ownCase.title : "chat request",
      tier: "auto" as Tier, verdict: "auto" as const, outcome: "success" as const, actor: (chat ? "chat" : "autonomous") as AuditEntry["actor"],
    };
    const refs: { ref: string; what: string }[] = [];
    for (const [i, snap] of e.snapshots.entries()) {
      const yaml = e.yaml[snap.file];
      if (!yaml) continue;
      try {
        const key = `${at}_${snap.kind}_${snap.namespace ?? "cluster"}_${snap.name}_${i}`.replace(/[^A-Za-z0-9_.-]/g, "_");
        refs.push({ ref: await storeBackup(cfg.backupsConfigMap, cfg.stateNamespace, key, yaml, cfg.maxBackups), what: `${snap.kind}/${snap.name}` });
      } catch (err) {
        log(`snapshot of ${snap.kind}/${snap.name} could not be stored: ${String(err)}`);
      }
    }
    next = appendAudit(next, {
      ...base, proposal: truncate(e.command, 120), command: e.command, backupRef: refs[0]?.ref,
      detail: refs.length > 0 ? `changed by the assistant; snapshot of ${refs[0]!.what} taken first` : "changed by the assistant",
    }, cfg.auditMaxEntries);
    for (const extra of refs.slice(1)) {
      next = appendAudit(next, { ...base, proposal: `Snapshot of ${extra.what}`, backupRef: extra.ref, detail: `taken before: ${truncate(e.command, 200)}` }, cfg.auditMaxEntries);
    }
  }
  if (perCase.size > 0) {
    next = { ...next, cases: (next.cases ?? []).map((c) => (perCase.has(c.id) ? { ...c, changes: c.changes + perCase.get(c.id)! } : c)) };
  }
  return next;
}

/** How long one case turn may run. */
export const CASE_TURN_TIMEOUT_MS = 15 * 60_000;

/** Start a case turn beside the loop. One turn per case at a time. */
function startCase(
  cfg: Config,
  loop: LoopState,
  rc: RuntimeConfig,
  c: CaseRecord,
  view: CaseView,
): void {
  if (loop.caseRuns.has(c.id)) return;
  const run = runCase(cfg, loop, rc, c, view)
    .catch((e) => log(`case ${c.id} turn error: ${String(e)}`))
    .finally(() => loop.caseRuns.delete(c.id));
  loop.caseRuns.set(c.id, run);
}

/** Wait for every case turn in flight. For tests and shutdown. */
export async function casesIdle(loop: LoopState): Promise<void> {
  while (loop.caseRuns.size > 0) await Promise.all([...loop.caseRuns.values()]);
}

async function runCase(
  cfg: Config,
  loop: LoopState,
  rc: RuntimeConfig,
  c: CaseRecord,
  view: CaseView,
): Promise<void> {
  const live = view.incidents.filter((i) => c.fingerprints.includes(fingerprint(i)));
  // A fix that belongs in the app's source can go there as a pull request, when
  // its repository is known.
  let fix: CaseFix | null = null;
  for (const incident of live) {
    const repo = incidentRepo(view.covered, incident, view.pods);
    if (repo) {
      fix = { incident, repo };
      break;
    }
  }
  const hints = live.flatMap((i) => (i.incidentKind === "cordonedNode" ? [`${i.name} was cordoned by you earlier and is Ready again; uncordoning it has already been tried several times this hour.`] : []));
  const lastFix = fix ? recentFix((await readState(cfg.stateConfigMap, cfg.stateNamespace)).pullRequests, fix.repo.app, fingerprint(fix.incident), Date.now()) : undefined;
  const turn = (resume: string | undefined) =>
    runModel({
      config: rc,
      prompt: casePrompt(resume ? c : { ...c, sessionId: undefined }, { clock: clockLine(rc.hours, Date.now()), incidents: live.map(toCaseIncident), hints, fixRepo: fix?.repo, lastFix }),
      systemPrompt: caseSystemPrompt(operatingPrinciples()),
      allowedReads: OPERATOR_TOOLS,
      settingsJson: hookSettings(),
      resumeSessionId: resume,
      timeoutMs: CASE_TURN_TIMEOUT_MS,
      cwd: workDir(),
      env: { RIGEL_ORIGIN: c.id },
    });
  log(`case ${c.id} turn ${c.turns + 1}: ${c.title}`);
  let result = await turn(c.sessionId);
  // A session lost to a restart can't be resumed: start a fresh one, which is
  // primed with what the case last reported.
  if (result.isError && c.sessionId) result = await turn(undefined);

  await loop.stateLock.run(async () => {
    const now = Date.now();
    const ts = new Date(now).toISOString();
    let state = await drainChanges(cfg, await readState(cfg.stateConfigMap, cfg.stateNamespace));
    const cur = (state.cases ?? []).find((x) => x.id === c.id);
    if (!cur) {
      await writeState(cfg.stateConfigMap, cfg.stateNamespace, state);
      return;
    }
    const fp = cur.fingerprints[0] ?? "";
    const audit = { at: ts, fingerprint: fp, incident: cur.title, tier: "auto" as Tier };
    let updated: CaseRecord;
    let update: Update | undefined;
    if (result.isError) {
      const msg = result.errorMessage ?? "the model call failed";
      log(`case ${c.id} turn failed: ${msg}`);
      updated = applyCaseFailure(cur, msg, now);
      state = modelAuthReport(state, msg);
      state = record(state, cfg, { ...audit, outcome: "skipped", detail: `couldn't work the case: ${truncate(msg)}` });
    } else {
      state = clearModelAuthReport(state);
      const reply = parseCaseReply(result.text);
      updated = applyCaseReply(cur, reply, result.sessionId, 0, now);
      const said = tellOf(reply);
      update = { ...said, text: said.message, caseId: c.id };
      if (reply.silence) {
        const before = state.autoSilenced?.length ?? 0;
        for (const f of cur.fingerprints) state = autoSilence(state, f, { reason: reply.silence.reason });
        if ((state.autoSilenced?.length ?? 0) !== before) state = { ...state, report: withAutoSilenceLine(state.report, state.autoSilenced ?? []) };
      }
      if (reply.ask) {
        const label = reply.ask.label || truncate(reply.ask.question, 120);
        const action: SuggestedAction | undefined = reply.ask.command ? { kind: "command", args: reply.ask.command, label } : undefined;
        state = queue(state, cfg, ts, fp, cur.title, label, truncate(reply.ask.question, 400), action, cur.id);
      }
      if (reply.fixPr) {
        const opened = await openCaseFixPr(cfg, rc, state, cur, reply.fixPr, fix, reply.message, now, ts);
        state = opened.state;
        if (opened.started) updated = handOver(updated, now);
        if (opened.line) update.text = [said.message, opened.line.replace(/^▸ /, "")].filter(Boolean).join(" ");
      }
      state = record(state, cfg, {
        ...audit,
        proposal: reply.ask ? reply.ask.label || "Asked the operator" : reply.silence ? "Silenced as harmless" : undefined,
        outcome: reply.ask ? "queued" : reply.silence && !reply.message ? "skipped" : "success",
        detail: truncate(reply.message || reply.silence?.reason || "no report"),
        analysis: truncate(result.text),
      });
    }
    state = { ...state, cases: (state.cases ?? []).map((x) => (x.id === c.id ? { ...keepSteer(c, cur, updated, now), changes: x.changes } : x)) };
    if (update) {
      const routed = route(state, update, rc.hours, now);
      state = routed.send ? await sendText(rc, routed.state, routed.send, ts) : routed.state;
    }
    await writeState(cfg.stateConfigMap, cfg.stateNamespace, state);
  });
}

/** What a case turn sees of the tick that started it. */
interface CaseView {
  incidents: Incident[];
  pods: Record<string, unknown>[];
  covered: CoveredApps;
}

interface CaseFix {
  incident: Incident;
  repo: ResolvedRepo;
}

/** Start the fix a case handed over. Returns the line to add to the case's message. */
async function openCaseFixPr(
  cfg: Config,
  rc: RuntimeConfig,
  state: AssistantState,
  c: CaseRecord,
  action: SuggestedAction,
  fix: CaseFix | null,
  analysis: string,
  now: number,
  ts: string,
): Promise<{ state: AssistantState; line?: string; started?: boolean }> {
  const fp = fix ? fingerprint(fix.incident) : c.fingerprints[0] ?? "";
  const incident = fix ? describe(fix.incident) : c.title;
  const skip = (detail: string, line: string) => ({
    state: record(state, cfg, { at: ts, fingerprint: fp, incident, proposal: action.label, tier: "auto", outcome: "skipped", detail, analysis: truncate(analysis) }),
    line,
  });
  if (!fix) return skip("no source repository is known for this app", "I couldn't open a pull request for that: I don't know which repository this app comes from.");
  const last = recentFix(state.pullRequests, fix.repo.app, fp, now);
  if (last?.status === "open") return skip("a pull request for this is already open", `A pull request for this is already open, so I didn't start another: ${last.prUrl ?? ""}`.trim());
  // A failed attempt isn't repeated on its own; the operator can ask for another.
  if (last && last.status !== "merged" && !c.steeredAt) return skip("this was already tried in the last day", "I already tried to fix this in the source in the last day, so I didn't start again.");
  const outcome = await dispatchRepoFix(repoFixDeps(cfg), state, {
    at: ts, fingerprint: fp, incident, action, analysis,
    repo: fix.repo, auditMaxEntries: cfg.auditMaxEntries,
    namespace: cfg.stateNamespace, image: cfg.fixRunnerImage, tier: "auto",
    model: rc.model, legacyModel: rc.legacyModel, modelEnv: cfg.modelEnv, caseId: c.id,
  });
  return outcome.notification
    ? { state: outcome.state, line: outcome.notification, started: true }
    : { state: outcome.state, line: `I couldn't start the fix: ${outcome.state.audit[0]?.detail ?? "unknown error"}` };
}

/** Fresh in-memory loop state for a run. Exported so tests can drive `tick`. */
export function createLoopState(): LoopState {
  return {
    streaks: new Map(),
    handled: new Set(),
    firstSeen: new Map(),
    outageNotified: new Set(),
    seen: new SeenTimestamps(),
    seenMatrix: new SeenEventIds(),
    sessions: new SessionStore(24 * ONE_HOUR_MS, normalizeNumber),
    roomSessions: new SessionStore(Number.POSITIVE_INFINITY),
    appSessions: new SessionStore(7 * 24 * ONE_HOUR_MS),
    history: new ThreadHistory(),
    chatHydrated: false,
    threads: new ThreadQueue(),
    stateLock: new Mutex(),
    alerts: new Map(),
    caseRuns: new Map(),
    turnStarts: new Map(),
    floorProposals: new Map(),
  };
}

/** The runtime config for a chat turn, re-read at most every few seconds. */
async function chatRuntimeConfig(cfg: Config, loop: LoopState): Promise<RuntimeConfig> {
  const now = Date.now();
  if (!loop.chatConfig || now - loop.chatConfig.at >= CHAT_CONFIG_TTL_MS) {
    loop.chatConfig = { rc: await readRuntimeConfig(cfg), at: now };
  }
  return loop.chatConfig.rc;
}

/** One chat turn from the desktop app. Same assistant, same cases and memory as
 *  the messaging channels; the thread is keyed by the name the app gives it. */
export async function appChat(
  cfg: Config,
  cb: CircuitBreaker,
  loop: LoopState,
  thread: string,
  message: string,
  onProgress: (text: string) => void,
): Promise<string> {
  const rc = await chatRuntimeConfig(cfg, loop);
  if (!rc.enabled) return "I'm paused. Turn me back on in Rigel and I'll pick this up.";
  if (!loop.chatHydrated) {
    const s = await readState(cfg.stateConfigMap, cfg.stateNamespace);
    loop.matrixSince = s.matrixSince;
    loop.roomSessions.load(s.threadSessions, Date.now());
    loop.history.load(s.threadHistory);
    loop.chatHydrated = true;
  }
  const key = `app:${thread}`;
  const handler = buildMessageHandler(cfg, rc, cb, loop, loop.appSessions, () => key);
  // Queued behind any turn already running on this thread.
  return new Promise<string>((resolve, reject) => {
    loop.threads.run(key, () => handler.respond(message, "app", Date.now(), thread, onProgress).then(resolve, reject));
  });
}

/** The operator pressed a button (or wrote a reply) on a case in the app. The
 *  next tick starts the turn. */
export async function steer(cfg: Config, loop: LoopState, id: string, note: string, leave: boolean): Promise<SteerResult> {
  const rc = await chatRuntimeConfig(cfg, loop);
  if (!rc.enabled && !leave) return "paused";
  return loop.stateLock.run(async () => {
    const state = await readState(cfg.stateConfigMap, cfg.stateNamespace);
    const target = (state.cases ?? []).find((c) => c.id === id && isOpen(c));
    if (!target) return "gone";
    await writeState(cfg.stateConfigMap, cfg.stateNamespace, {
      ...state,
      cases: (state.cases ?? []).map((c) => (c.id === id ? steerCase(c, note, leave, Date.now()) : c)),
      // Their answer settles whatever this case had waiting on them.
      queue: state.queue.filter((q) => q.caseId !== id),
    });
    log(`case ${id} ${leave ? "left alone" : "steered"} by the operator`);
    return "ok";
  });
}

/** What the app shows: the cases, what is waiting on the operator, and status. */
async function overview(cfg: Config): Promise<unknown> {
  const s = await readState(cfg.stateConfigMap, cfg.stateNamespace);
  return {
    version: VERSION, status: s.status, report: s.report,
    cases: s.cases ?? [], queue: s.queue, memory: !!memoryDir(),
  };
}

/** Start the in-cluster API. Off when RIGEL_API_PORT is 0 or no token can be set up. */
async function startApi(cfg: Config, cb: CircuitBreaker, loop: LoopState): Promise<void> {
  const port = Number(process.env.RIGEL_API_PORT ?? "8080");
  if (!Number.isFinite(port) || port <= 0) return;
  const token = await ensureApiToken(cfg.stateNamespace, { kubectl, env: process.env.RIGEL_API_TOKEN });
  if (!token) log("api: no token could be read or created; every request will be refused");
  const server = createApiServer({
    token: () => token,
    overview: () => overview(cfg),
    chat: (thread, message, onProgress) => appChat(cfg, cb, loop, thread, message, onProgress),
    steer: (id, note, leave) => steer(cfg, loop, id, note, leave),
    alerts: (payload) => ingestAlertmanager(loop.alerts, payload),
    memoryDir,
    log,
  });
  server.on("error", (e) => log(`api: ${String(e)}`));
  server.listen(port, () => log(`api: listening on :${port}`));
}

async function main(): Promise<void> {
  const base = loadConfig();
  // Run fix Jobs on the agent's OWN running image (resolved once at startup), not
  // the RIGEL_FIX_RUNNER_IMAGE env — CI's `kubectl set image` updates the running
  // image but not that env, so it drifts stale. Falls back to the env on failure.
  const fixRunnerImage = await resolveFixRunnerImage(base, { kubectl, hostname: process.env.HOSTNAME, log });
  if (fixRunnerImage !== base.fixRunnerImage) {
    log(`fix-runner image resolved to the agent's running image: ${fixRunnerImage}`);
  }
  const modelEnv = await resolveModelEnv(base, { kubectl, hostname: process.env.HOSTNAME, log });
  const cfg: Config = { ...base, fixRunnerImage, modelEnv };
  log(`starting v${VERSION} — poll=${cfg.pollIntervalMs}ms`);
  log(`provider CLI self-check — ${formatSelfCheck(await runSelfCheck())}`);
  const cb = new CircuitBreaker({
    maxPerResourcePerHour: cfg.maxPerResourcePerHour,
    maxPerNight: cfg.maxPerNight,
    maxAttemptsPerIncident: cfg.maxAttemptsPerIncident,
    windowMs: cfg.windowMs,
  });
  const loop = createLoopState();
  void startApi(cfg, cb, loop).catch((e) => log(`api: failed to start: ${String(e)}`));

  // Chat runs on its own fast loop beside the incident loop, so a message is
  // answered while a diagnosis is still in flight.
  void (async () => {
    // eslint-disable-next-line no-constant-condition
    while (true) {
      await pollInbound(cfg, cb, loop);
      await new Promise((r) => setTimeout(r, INBOUND_POLL_MS));
    }
  })();

  // eslint-disable-next-line no-constant-condition
  while (true) {
    try {
      await loop.stateLock.run(() => tick(cfg, cb, loop));
    } catch (e) {
      log(`tick error: ${String(e)}`);
    }
    await new Promise((r) => setTimeout(r, cfg.pollIntervalMs));
  }
}

// Only start the poll loop when executed directly (node dist/index.js /
// tsx src/index.ts). Imported (e.g. by tests) this module exports `tick`/
// `createLoopState` without starting the loop. `process.argv[1]` preserves
// symlinks while `import.meta.url` is realpath-resolved by the loader, so
// compare realpaths — otherwise a symlinked launch path silently no-ops main().
const entryArg = process.argv[1];
const entryPath = entryArg ? realpathSync(entryArg) : "";
if (entryPath === fileURLToPath(import.meta.url)) {
  main().catch((e) => {
    log(`fatal: ${String(e)}`);
    process.exit(1);
  });
}
