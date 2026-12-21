import { fileURLToPath } from "node:url";
import { realpathSync } from "node:fs";
import { getHours, getMinutes } from "date-fns";
import { levelFor } from "./classifier.js";
import { isActionKind } from "@rigel/k8s/src/actionLevels.js";
import { evaluateAlertRules, emptyAlertState } from "./alerts.js";
import { collectMetricSnapshot } from "./metrics.js";
import { loadConfig, resolveFixRunnerImage, type Config } from "./config.js";
import { readRuntimeConfig, decideAutonomy, type RuntimeConfig, type AutofixConfig } from "./runtimeConfig.js";
import { selectLogScanPods } from "./autofixScope.js";
import { resolveWorkloadRepo } from "./repoResolve.js";
import { resolveAutofixEligibility, type AutofixEligibility } from "./autofixEligibility.js";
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
import { planDatabaseRepair, type DatabaseRepairPlan } from "./databaseRepair.js";
import { outageAround, outageOf } from "./outage.js";
import { pendingVerification, verifyFix } from "./verify.js";
import { composeUpdate } from "./summarize.js";
import { kubectl, kubectlApply } from "./kubectl.js";
import { CNPG_CLUSTER_RESOURCE, isRepoFixAction, resourceKeyFor, toKubectlInvocations, type SuggestedAction } from "./action.js";
import { conjugateDone, couldntPhrase } from "./notifyVoice.js";
import type { RepoFixDeps } from "./repoFixDispatch.js";
import { runThreadedDiagnosis } from "./threadedDiagnosis.js";
import { runChatTurn } from "./chatTurn.js";
import { routeChatReply } from "./chatHandler.js";
import { pendingFixesContext, sameAction } from "./chatQueue.js";
import { approveQueuedFix, consumeFixApprovals, type ApproveFixContext, type ApproveFixDeps } from "./approveQueuedFix.js";
import { runWorker } from "./worker.js";
import { diagnoseConfirmed } from "./diagnosePool.js";
import { runSupervisor, type SupervisorOutput } from "./supervisor.js";
import { executeAction } from "./executor.js";
import { CORDONED_BY_ANNOTATION, detectSelfCordonedNodes, selfUncordonAction } from "./selfCordon.js";
import { executeActionGuarded } from "./executeActionGuarded.js";
import { CircuitBreaker } from "./guardrails.js";
import { runSelfCheck, formatSelfCheck } from "./selfCheck.js";
import {
  appendAudit,
  autoSilence,
  countFixPrBudget,
  dispositionFromAudit,
  fixBudgetHold,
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
function repoFixDeps(): RepoFixDeps {
  return {
    jobExists: async (name, namespace) =>
      (await kubectl(["get", "job", name, "-n", namespace, "-o", "name"])).code === 0,
    apply: (manifest) => kubectlApply(manifest),
  };
}

/** The IO an operator-approved fix PR needs: the dispatch seam, the in-flight
 *  fix Jobs for the budget, and a fresh eligibility resolve for its workload. */
function approveFixDeps(cfg: Config, rc: RuntimeConfig): ApproveFixDeps {
  return {
    repoFix: repoFixDeps(),
    listFixJobs: () => fixReconcileDeps(cfg).listFixJobs(),
    eligibility: async (incident) => {
      const res = await kubectl(["get", "pods", "-n", incident.namespace, "-o", "json"]);
      return resolveAutofixEligibility(rc.autofix, incident, res.code === 0 ? itemsOf(safeParse(res.stdout)) : [], {
        resolveRepo: (ns, dep) => resolveWorkloadRepo({ kubectl }, ns, dep, cfg.stateNamespace),
      });
    },
  };
}

function approveFixContext(cfg: Config, rc: RuntimeConfig, actor: ApproveFixContext["actor"], nowMs: number): ApproveFixContext {
  return {
    at: new Date(nowMs).toISOString(), nowMs, actor, tier: levelFor("openFixPR", rc.actionLevels),
    maxPerDay: rc.autofix.maxPerDay, auditMaxEntries: cfg.auditMaxEntries,
    namespace: cfg.stateNamespace, image: cfg.fixRunnerImage,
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

/** Delete a reconciled fix Job + its spec ConfigMap (same `rigel-fix-<id>` name).
 *  Idempotent (--ignore-not-found) and best-effort — never throws into the loop. */
async function gcFixResources(cfg: Config, name: string): Promise<void> {
  try {
    await kubectl(["delete", "job", name, "-n", cfg.stateNamespace, "--ignore-not-found"]);
    await kubectl(["delete", "configmap", name, "-n", cfg.stateNamespace, "--ignore-not-found"]);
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

async function detectAll(cfg: Config, autofix: AutofixConfig): Promise<{ incidents: Incident[]; pods: Record<string, unknown>[]; deps: Record<string, unknown>[]; nodes: Record<string, unknown>[]; clusters: Record<string, unknown>[]; podsOk: boolean; depsOk: boolean; nodesOk: boolean; clustersOk: boolean; staleCordonMarkers: string[]; logScanned: boolean }> {
  const [podsRes, depsRes, nodesRes, clustersRes] = await Promise.all([
    kubectl(["get", "pods", ...nsArgs(cfg), "-o", "json"]),
    kubectl(["get", "deployments", ...nsArgs(cfg), "-o", "json"]),
    kubectl(["get", "nodes", "-o", "json"]),
    kubectl(["get", CNPG_CLUSTER_RESOURCE, ...nsArgs(cfg), "-o", "json"]),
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

  // Slice-1 bounded log scan: running pods the status checks didn't already flag
  // may be logging errors WITHOUT crashing. Gated to the autofix opt-in — OFF
  // means no log tailing at all (pre-2a behavior); ON tails only in-scope pods, so
  // the `kubectl logs --tail` calls are bounded to the small opted-in surface.
  // Matched signatures fingerprint/debounce exactly like status signals.
  let logScanned = false;
  if (podsRes.code === 0) {
    const scanPods = selectLogScanPods(autofix, pods);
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
  // (namespace filtering moved to tick() so it uses the LIVE rc.limits.namespaces)
  return { incidents, pods, deps, nodes, clusters, podsOk: podsRes.code === 0, depsOk: depsRes.code === 0, nodesOk: nodesRes.code === 0, clustersOk, staleCordonMarkers: selfCordon.stale, logScanned };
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
  // Live operational limits: push the breaker caps from the ConfigMap (defaults
  // to the deploy-time Config when unset — see parseLimits), so a setLimits edit
  // goes live next tick without a restart.
  cb.updateLimits(rc.limits);

  const notifications: string[] = [];
  // Count of incidents NEWLY auto-silenced this tick — drives an edge-triggered
  // refresh of the operator report's auto-silence line (see end of tick).
  let newlySilenced = 0;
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
  // (benign incidents the worker judged "acceptable") is unioned in so they don't
  // re-fire.
  const detection = await detectAll(cfg, rc.autofix);
  // Live namespace scope from rc.limits (was deploy-time cfg.namespaces in detectAll).
  const nsAllow = rc.limits.namespaces;
  const scoped = nsAllow.length > 0
    ? detection.incidents.filter((i) => i.namespace === "" || nsAllow.includes(i.namespace))
    : detection.incidents;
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
    return (loop.streaks.get(fp) ?? 0) >= rc.limits.confirmPolls && !loop.handled.has(fp) && repairPlans.get(fp)?.kind !== "wait";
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
      const recon = reconcileQueue(state.queue, presentNow, checkedKinds, now, cfg.queueTtlMs);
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

    if (detection.podsOk && detection.depsOk) state = checkFixes(state, cfg, loop, notifications, detection, present, now, ts);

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
    for (const ev of alertResult.events) notifications.push(ev.message);

    if (incidents.length > 0) {
      log(`tick: ${incidents.length} present, confirmPolls=${rc.limits.confirmPolls}, streaks=[${[...loop.streaks.entries()].map(([k, v]) => `${k}=${v}`).join("; ")}], ${confirmed.length} confirmed, ${loop.handled.size} handled`);
    }
    if (confirmed.length > 0) log(`handling ${confirmed.length} confirmed incident(s)`);

    // Resolve autofix eligibility ONCE per confirmed incident: the owning-Deployment
    // walk (pod→ReplicaSet→Deployment for pod incidents) + the scope check + the
    // GitOps-source lookup. Used twice: Stage A tells the worker it MAY open a fix PR
    // (only when a source actually resolved), and Stage B reuses it to route an
    // openFixPR proposal without re-resolving — and without the 2b bug of treating a
    // pod name as a Deployment name. Short-circuits to no cluster IO when autofix is
    // off / out of scope / openFixPR is Off, so this is cheap when autofix isn't in play.
    const eligibility = new Map<string, AutofixEligibility>(
      await Promise.all(
        confirmed.map(async (incident) => {
          let e: AutofixEligibility = { inScope: false, repo: null };
          if (rc.actionLevels.openFixPR === "off") return [fingerprint(incident), e] as const;
          try {
            e = await resolveAutofixEligibility(rc.autofix, incident, detection.pods, {
              resolveRepo: (ns, dep) => resolveWorkloadRepo({ kubectl }, ns, dep, cfg.stateNamespace),
            });
          } catch (err) {
            // Conservative bias: a resolve failure (e.g. a kubectl spawn error that
            // REJECTS, not just a non-zero exit) ⇒ not eligible ⇒ no PR. Never let it
            // abort the tick — the rest of remediation (the verdict-independent
            // kubectl path for every confirmed incident) must still run.
            log(`eligibility resolve failed for ${fingerprint(incident)} — treating as not eligible: ${String(err)}`);
            e = { inScope: false, repo: null };
          }
          return [fingerprint(incident), e] as const;
        }),
      ),
    );

    // Stage A: investigate every confirmed incident concurrently (bounded). The
    // Worker model call is the slow, side-effect-free part, so overlapping the
    // calls cuts wall-clock when several incidents land in one tick. The
    // deterministic guardrails stay in Stage B below.
    const packets = await diagnoseConfirmed(
      {
        diagnose: (incident) => {
          const plan = repairPlans.get(fingerprint(incident));
          if (incident.incidentKind === "cordonedNode") {
            return Promise.resolve({ verdict: "actionable", verdictReason: "node is Ready again", actions: [selfUncordonAction(incident.name)], analysis: describe(incident), costUsd: 0, failed: false });
          }
          if (plan?.kind === "repair") {
            return Promise.resolve({ verdict: "actionable", verdictReason: "failover is stalled behind the streaming readiness probe", actions: [plan.action], analysis: describe(incident), costUsd: 0, failed: false });
          }
          return runWorker(rc, [incident], eligibility.get(fingerprint(incident))?.repo ?? null, triedFixes(state, incident, now));
        },
        limit: cfg.maxConcurrentDiagnoses,
      },
      confirmed,
    );

    // Per-day fix-PR budget baseline, computed ONCE per tick before any dispatch:
    // real opened PRs still inside the rolling 24h window PLUS the fix Jobs currently
    // in flight (dispatched a prior tick, not yet reconciled into pullRequests). New
    // dispatches this tick are added via fixPrsDispatchedThisTick below, so the cap
    // holds even before the reconcile records them. The Jobs are listed ONCE (not
    // re-listed per dispatch) to dodge read-after-write races; the in-tick counter
    // covers same-tick dispatches. An additional cap on top of the circuit breaker
    // (that caps per-resource-per-hour actions; this caps PR creation per day).
    let fixBudgetBaseline = 0;
    let fixPrsDispatchedThisTick = 0;
    // Fail CLOSED: if the in-flight Job list can't be read this tick we can't verify
    // how many fixes are already pending, so we DEFER all fix-PR dispatch rather than
    // assume zero in-flight (which could open up to ~2x the cap). A non-zero exit
    // (RBAC / 429 / timeout) or a spawn throw both surface as `null` from listFixJobs
    // — a failed list is a DISTINCT call+verb from the dedup `get job` + `apply`, so it
    // does NOT imply create would fail; assuming so was the I1 over-open hole.
    let fixListUnreadable = false;
    if (rc.autofix.enabled && confirmed.length > 0) {
      let inFlight: unknown[] | null;
      try {
        inFlight = await fixReconcileDeps(cfg).listFixJobs();
      } catch {
        inFlight = null;
      }
      if (inFlight === null) {
        fixListUnreadable = true;
      } else {
        fixBudgetBaseline = countFixPrBudget(state.pullRequests, inFlight.length, now);
      }
    }

    const autonomyQueueWhy = decideAutonomy(rc.mode, rc.window, minOfDay(now)) === "queue"
      ? rc.mode === "advisory" ? "advisory mode — suggestion only" : "outside quiet-hours window — queued for approval"
      : null;

    // Stage B: decide + execute one incident at a time, in confirmed order, so the
    // circuit breaker and audit log stay deterministic regardless of which
    // diagnosis finished first.
    for (const packet of packets) {
      const incident = packet.incident;
      const fp = fingerprint(incident);

      // Diagnosed — mark handled so we don't re-dispatch next tick.
      loop.handled.add(fp);

      if (packet.error) {
        // Fail closed: a worker THROW never results in an action.
        const msg = packet.error;
        notifyUndiagnosedOutage(loop, notifications, incident, detection.deps, fp);
        state = workerAuthReport(state, msg);
        state = record(state, cfg, {
          at: ts, fingerprint: fp, incident: describe(incident), tier: "low",
          outcome: "failure", detail: `worker failed (fail-closed): ${msg}`,
        });
        continue;
      }

      const analysis = packet.analysis;
      const actions = packet.actions;

      if (packet.failed) {
        // The worker model call FAILED (provider/credential error) — NOT a triage.
        // Record low-noise (skipped) and never act; surface an auth lapse loudly.
        notifyUndiagnosedOutage(loop, notifications, incident, detection.deps, fp);
        state = workerAuthReport(state, packet.verdictReason || analysis);
        state = record(state, cfg, {
          at: ts, fingerprint: fp, incident: describe(incident), tier: "low",
          outcome: "skipped", detail: `worker unavailable (fail-closed): ${truncate(packet.verdictReason || analysis)}`,
        });
        continue;
      }

      // Verdict-based SUPPRESSION (auto-silence / queue-note) applies ONLY to
      // `loggedError` incidents — the log-scan signals where a benign or uncertain
      // triage is the whole point of asking the worker. A STATUS incident
      // (unhealthyPod / degradedDeployment) is NEVER silenced or queued because of
      // the verdict: its kubectl remediation runs verdict-independently below, exactly
      // as it did before triage existed. (The verdict still further gates an
      // `openFixPR` for any kind — handled per-action.)
      if (incident.incidentKind === "loggedError") {
        const outage = outageAround(incident, detection.incidents, detection.pods, detection.deps);
        if (packet.verdict === "acceptable" && outage) {
          state = record(state, cfg, {
            at: ts, fingerprint: fp, incident: describe(incident), tier: "low",
            outcome: "skipped", detail: `not silenced, ${outage}: ${truncate(packet.verdictReason || analysis)}`,
            analysis: truncate(analysis),
          });
          continue;
        }
        if (packet.verdict === "acceptable") {
          // Benign/expected — auto-silence the fingerprint so it doesn't re-fire.
          if (!(state.autoSilenced ?? []).includes(fp)) newlySilenced++;
          state = autoSilence(state, fp, { reason: incident.detail });
          state = record(state, cfg, {
            at: ts, fingerprint: fp, incident: describe(incident), tier: "low",
            outcome: "skipped", detail: `acceptable — auto-silenced: ${truncate(packet.verdictReason || analysis)}`,
            analysis: truncate(analysis),
          });
          log(`acceptable → silenced ${fp}`);
          continue;
        }
        if (packet.verdict === "uncertain") {
          // Not confident enough to act — queue a low-noise note for a human, no
          // notification, no autonomous action (even if an action was proposed).
          const note = packet.verdictReason.trim() || "uncertain — needs a human look";
          state = queue(state, cfg, ts, fp, describe(incident), note, "uncertain — flagged for review");
          state = record(state, cfg, {
            at: ts, fingerprint: fp, incident: describe(incident), proposal: note, tier: "low",
            outcome: "queued", detail: `uncertain: ${truncate(packet.verdictReason || analysis)}`, analysis: truncate(analysis),
          });
          continue;
        }
      }

      // Remediation. A kubectl action executes regardless of the verdict (its action
      // level / supervisor / circuit breaker below are the real safety net); an
      // `openFixPR` additionally requires an "actionable" verdict (gated in its own
      // branch). No proposed action ⇒ nothing to do (skipped, low-noise).
      if (!actions || actions.length === 0) {
        state = record(state, cfg, {
          at: ts, fingerprint: fp, incident: describe(incident), tier: "low",
          outcome: "skipped", detail: truncate(analysis),
        });
        const outage = outageOf(incident, detection.deps);
        if (outage) notifications.push(`▸ ${capitalize(outage)} and I don't have a safe fix, so it needs you. What I found: ${truncate(packet.verdictReason || analysis, 300)}`);
        continue;
      }

      const action = actions[0]!;
      const level = levelFor(action.kind, rc.actionLevels);
      if (!isActionKind(action.kind)) {
        const reason = "not an action the agent can take; run it yourself in Rigel";
        state = queue(state, cfg, ts, fp, describe(incident), action.label, reason);
        state = record(state, cfg, {
          at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
          tier: "ask", outcome: "queued", detail: reason, analysis: truncate(analysis),
        });
        notifications.push(`▸ You'll need to do this one yourself in Rigel: ${action.label}`);
        continue;
      }
      if (level === "off") {
        state = record(state, cfg, {
          at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
          tier: level, outcome: "skipped", detail: "turned off in Action levels", analysis: truncate(analysis),
        });
        continue;
      }

      // Repo-fix proposals (openFixPR) never mutate the cluster — they open a PR
      // against the workload's GitOps source. They are routed entirely off the
      // kubectl/preview path (previewCommand / executeAction THROW for openFixPR), so
      // an openFixPR can NEVER reach the kubectl executor. Gating, in order:
      //   1. the verdict must be "actionable" — a non-actionable verdict means no PR;
      //   2. the proposal must be DISPATCHABLE (in scope + a resolved GitOps source) —
      //      otherwise dispatchRepoFix records the precise skip and no review is spent;
      //   3. its action level: Ask me ⇒ queue for a human; Review ⇒ the adversarial
      //      fix-quality supervisor (buildFixPrompt) must APPROVE the proposed file
      //      change (reject ⇒ skip, escalate / supervisor-error ⇒ queue for a human);
      //      Auto ⇒ dispatch;
      //   4. then autonomy and the circuit breaker, like every action (a veto queues it).
      // Eligibility is reused from Stage A (the owning-Deployment walk), not
      // re-derived from the action (which mistook a pod name for a Deployment — 2b).
      if (isRepoFixAction(action.kind)) {
        if (packet.verdict !== "actionable") {
          state = record(state, cfg, {
            at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label, tier: level,
            outcome: "skipped",
            detail: `openFixPR proposed, but the worker verdict was "${packet.verdict}" (not actionable) — no PR`,
            analysis: truncate(analysis),
          });
          continue;
        }
        const e = eligibility.get(fp) ?? { inScope: false, repo: null };
        if (!e.inScope || !e.repo) {
          // Not dispatchable (autofix off / out of scope / not GitOps-tracked): let
          // dispatchRepoFix record the exact skip — an adversarial review of a fix
          // that can never open a PR would be wasted. The early-return skip guards
          // run BEFORE any Job/ConfigMap creation, so this path never creates a Job.
          const outcome = await dispatchRepoFix(repoFixDeps(), state, {
            at: ts, fingerprint: fp, incident: describe(incident), action, analysis,
            repo: e.repo, inScope: e.inScope, auditMaxEntries: cfg.auditMaxEntries,
            namespace: cfg.stateNamespace, image: cfg.fixRunnerImage, tier: level,
          });
          state = outcome.state;
          if (outcome.notification) notifications.push(outcome.notification);
          continue;
        }
        // Per-day fix-PR budget cap: at most rc.autofix.maxPerDay opened PRs in a
        // rolling 24h. Checked BEFORE the fix-quality supervisor so an exhausted
        // budget never spends an Opus review, and BEFORE any Job is created, so we
        // can never open more than the cap. An unreadable in-flight list defers ALL
        // dispatch this tick (fail closed). Skipped fixes are recorded for the audit.
        const budgetHold = fixBudgetHold(fixListUnreadable ? null : fixBudgetBaseline + fixPrsDispatchedThisTick, rc.autofix.maxPerDay);
        if (budgetHold) {
          state = record(state, cfg, {
            at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
            tier: level, outcome: "skipped", detail: budgetHold, analysis: truncate(analysis),
          });
          log(`${budgetHold}; skipping ${action.label}`);
          continue;
        }
        if (level === "ask") {
          state = queue(state, cfg, ts, fp, describe(incident), action.label, "fix PR, set to Ask me in Action levels", action);
          state = record(state, cfg, {
            at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
            tier: level, outcome: "queued", detail: "set to Ask me in Action levels", analysis: truncate(analysis),
          });
          notifications.push(`▸ Waiting on your OK: ${action.label} (set to Ask me in Action levels)`);
          continue;
        }
        if (level === "review") {
          // Dispatchable: the fix-quality supervisor judges the PROPOSED FILE CHANGE
          // (root-cause / minimal / safe-to-merge), NOT a kubectl command — pass an
          // empty command so previewCommand (which THROWS for openFixPR) is never run.
          let sup: SupervisorOutput;
          try {
            sup = await runSupervisor(rc, incident, action, analysis, "");
          } catch (err) {
            // Fail closed: supervisor unreachable / malformed verdict → never open a PR.
            state = queue(state, cfg, ts, fp, describe(incident), action.label, "fix PR, set to Review: supervisor error (fail-closed)", action);
            state = record(state, cfg, {
              at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
              tier: level, verdict: "escalated", outcome: "queued",
              detail: `fix-quality supervisor failed (fail-closed): ${String(err)}`,
            });
            continue;
          }
          if (sup.verdict.decision === "reject") {
            state = record(state, cfg, {
              at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
              tier: level, verdict: "rejected", outcome: "skipped",
              detail: `Opus rejected the fix (conf ${sup.verdict.confidence.toFixed(2)}): ${sup.verdict.reason}`, analysis: truncate(analysis),
            });
            continue;
          }
          if (sup.verdict.decision === "escalate") {
            state = queue(state, cfg, ts, fp, describe(incident), action.label, `fix PR, set to Review: Opus escalated: ${sup.verdict.reason}`, action);
            state = record(state, cfg, {
              at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
              tier: level, verdict: "escalated", outcome: "queued",
              detail: `Opus escalated the fix (conf ${sup.verdict.confidence.toFixed(2)}): ${sup.verdict.reason}`, analysis: truncate(analysis),
            });
            notifications.push(`▸ I'd like your OK to open a fix PR: ${action.label}`);
            continue;
          }
          log(`Opus approved fix PR (conf ${sup.verdict.confidence.toFixed(2)}): ${action.label}`);
        }
        if (autonomyQueueWhy) {
          state = queue(state, cfg, ts, fp, describe(incident), action.label, autonomyQueueWhy, action);
          state = record(state, cfg, {
            at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
            tier: level, outcome: "queued", detail: autonomyQueueWhy, analysis: truncate(analysis),
          });
          notifications.push(`▸ Waiting on your OK: ${action.label} (${autonomyQueueWhy})`);
          continue;
        }
        const fixKey = resourceKeyFor(action);
        const fixVerdict = cb.canAct(fp, fixKey, now);
        if (!fixVerdict.allowed) {
          const held = holdForBreaker(state, cfg, ts, fp, incident, action, level, fixVerdict.reason, analysis);
          state = held.state;
          notifications.push(held.notification);
          continue;
        }
        cb.record(fp, fixKey, now);
        // Approved or Auto → create the fix ConfigMap + Job via the seam (dispatchRepoFix
        // queues it pending the fix-runner, which opens the actual PR).
        const outcome = await dispatchRepoFix(repoFixDeps(), state, {
          at: ts, fingerprint: fp, incident: describe(incident), action, analysis,
          repo: e.repo, inScope: e.inScope, auditMaxEntries: cfg.auditMaxEntries,
          namespace: cfg.stateNamespace, image: cfg.fixRunnerImage, tier: level,
        });
        state = outcome.state;
        if (outcome.notification) {
          notifications.push(outcome.notification);
          // A fix is now in flight (Job created, or already existed) — charge it to
          // the rolling budget so further dispatches THIS tick respect the cap.
          fixPrsDispatchedThisTick++;
        }
        continue;
      }

      let command: string;
      try {
        command = previewCommand(action);
      } catch (e) {
        state = record(state, cfg, {
          at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
          tier: level, outcome: "skipped", detail: `malformed proposal: ${e instanceof Error ? e.message : String(e)}`, analysis: truncate(analysis),
        });
        continue;
      }
      if (level === "ask") {
        state = queue(state, cfg, ts, fp, describe(incident), action.label, "set to Ask me in Action levels", action);
        state = record(state, cfg, {
          at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
          command, tier: level, outcome: "queued", detail: "set to Ask me in Action levels", analysis: truncate(analysis),
        });
        notifications.push(`▸ Waiting on your OK: ${action.label} (set to Ask me in Action levels)`);
        continue;
      }

      // Review actions must clear the adversarial Opus supervisor first. Auto
      // actions execute on the deterministic guardrails alone.
      let execVerdict: "auto" | "approved" = "auto";
      if (level === "review") {
        let sup: SupervisorOutput;
        try {
          sup = await runSupervisor(rc, incident, action, analysis, command);
        } catch (e) {
          // Fail closed: supervisor unreachable / malformed verdict → never act.
          state = queue(state, cfg, ts, fp, describe(incident), action.label, "set to Review: supervisor error (fail-closed)", action);
          state = record(state, cfg, {
            at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
            tier: level, verdict: "escalated", outcome: "queued", detail: `supervisor failed (fail-closed): ${String(e)}`,
          });
          continue;
        }
        if (sup.verdict.decision === "reject") {
          state = record(state, cfg, {
            at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
            tier: level, verdict: "rejected", outcome: "skipped",
            detail: `Opus rejected (conf ${sup.verdict.confidence.toFixed(2)}): ${sup.verdict.reason}`,
          });
          continue;
        }
        if (sup.verdict.decision === "escalate") {
          state = queue(state, cfg, ts, fp, describe(incident), action.label, `set to Review: Opus escalated: ${sup.verdict.reason}`, action);
          state = record(state, cfg, {
            at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
            tier: level, verdict: "escalated", outcome: "queued",
            detail: `Opus escalated (conf ${sup.verdict.confidence.toFixed(2)}): ${sup.verdict.reason}`, analysis: truncate(analysis),
          });
          notifications.push(`▸ I'd like your OK on this one: ${action.label}`);
          continue;
        }
        execVerdict = "approved";
        log(`Opus approved (conf ${sup.verdict.confidence.toFixed(2)}): ${action.label}`);
      }

      // Autonomy gate: advisory mode (or being outside the quiet-hours window)
      // queues the action for approval instead of auto-executing — even Auto and
      // Opus-approved Review.
      if (autonomyQueueWhy) {
        state = queue(state, cfg, ts, fp, describe(incident), action.label, autonomyQueueWhy, action);
        state = record(state, cfg, {
          at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
          command, tier: level, outcome: "queued", detail: autonomyQueueWhy, analysis: truncate(analysis),
        });
        notifications.push(`▸ Waiting on your OK: ${action.label} (${autonomyQueueWhy})`);
        continue;
      }

      // Auto or Review (Opus-approved) — execute under the circuit breaker.
      const resourceKey = resourceKeyFor(action);
      const cbVerdict = cb.canAct(fp, resourceKey, now);
      if (!cbVerdict.allowed) {
        const held = holdForBreaker(state, cfg, ts, fp, incident, action, level, cbVerdict.reason, analysis, command);
        state = held.state;
        notifications.push(held.notification);
        continue;
      }

      cb.record(fp, resourceKey, now);
      try {
        const result = await executeAction(action);
        if (result.blocked) {
          state = record(state, cfg, {
            at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
            tier: level, verdict: execVerdict, outcome: "skipped", detail: `blocked: ${result.blocked}`, analysis: truncate(analysis),
          });
          log(`blocked ${action.label}: ${result.blocked}`);
          continue;
        }
        let backupRef: string | undefined;
        if (result.backupYaml) {
          const key = `${ts}_${fp}`.replace(/[^A-Za-z0-9_.-]/g, "_");
          backupRef = await storeBackup(cfg.backupsConfigMap, cfg.stateNamespace, key, result.backupYaml, cfg.maxBackups);
        }
        state = record(state, cfg, {
          at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
          command: result.commands.join(" && "), tier: level, verdict: execVerdict,
          outcome: result.success ? "success" : "failure", detail: truncate(result.output), backupRef, analysis: truncate(analysis),
        });
        log(`${result.success ? "✓" : "✗"} ${action.label} — ${result.commands.join(" && ")}`);
        notifications.push(result.success ? `✓ ${conjugateDone(action.kind, action.label)}` : `✗ ${couldntPhrase(action.label)}`);
        if (result.success) {
          state = {
            ...state,
            verifications: [
              ...(state.verifications ?? []),
              pendingVerification(action, { atMs: now, fingerprint: fp, incident: describe(incident), incidents: detection.incidents, pods: detection.pods }),
            ],
          };
        }
      } catch (e) {
        state = record(state, cfg, {
          at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
          tier: level, verdict: execVerdict, outcome: "failure", detail: String(e), analysis: truncate(analysis),
        });
      }
    }

    // Fix PRs the operator approved from the desktop since the last tick.
    if (rc.approvedFixes.length > 0) {
      const approved = await consumeFixApprovals(approveFixDeps(cfg, rc), cb, state, rc.approvedFixes, approveFixContext(cfg, rc, "desktop", now));
      state = approved.state;
      notifications.push(...approved.notifications);
    }

    // Phase-4 loop close: reconcile any FINISHED fix-runner Jobs — record the opened
    // PR (or the failure) and surface a notification. Recording happens BEFORE the
    // durable state write below; GC happens AFTER it, so a crash mid-reconcile
    // re-processes a still-present Job (dedup-safe) instead of losing an opened PR.
    try {
      const recon = await reconcileFixJobs(fixReconcileDeps(cfg), state, {
        at: ts, auditMaxEntries: cfg.auditMaxEntries, tier: levelFor("openFixPR", rc.actionLevels),
      });
      state = recon.state;
      notifications.push(...recon.notifications);
      fixGc = recon.gc;
    } catch (e) {
      log(`fix reconcile error: ${String(e)}`);
    }

    // Surface auto-silence in the operator report so suppressed-but-benign issues
    // aren't invisible (the raw audit was the only signal before). Edge-triggered —
    // only when something was NEWLY silenced this tick — so a manual "Clear" isn't
    // instantly undone by the persistent auto-silence set. The line is refreshed in
    // place (prior one stripped) and everything else (e.g. a sticky worker-credential
    // warning) is preserved.
    if (newlySilenced > 0) {
      state = { ...state, report: withAutoSilenceLine(state.report, state.autoSilenced ?? []) };
    }
  } else {
    log("kill-switch is off — observing only (digests still run)");
  }

  // ---- REPORT ----
  // Scheduled digests bypass the kill-switch, so they fire on schedule even while
  // remediation is paused; send-state persists in the SAME durable write below.
  state = await evaluateDigests(rc, state, detection, now);
  if (rc.enabled) state = await sendUpdates(rc, state, notifications, ts);
  await writeState(cfg.stateConfigMap, cfg.stateNamespace, state);

  if (rc.enabled) {
    // GC reconciled fix resources AFTER the durable state write (idempotent deletes).
    for (const name of fixGc) await gcFixResources(cfg, name);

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
      // Show the agent the fixes the autonomous loop has queued for approval, so
      // "yes, do the flagged fix" can run a loop-surfaced item — not just what
      // the agent proposes itself. Empty when nothing is queued.
      const state = await readState(cfg.stateConfigMap, cfg.stateNamespace);
      const ctx = pendingFixesContext(state.queue);
      const framed = ctx ? `${ctx}\n\n${message}` : message;
      const hKey = historyKey(threadKey ?? source);
      // A fresh session (first message, pod restart, idle reset, failed resume)
      // starts with the thread's last few exchanges so nothing has to be repeated.
      const primed = (q: string): string => {
        const earlier = loop.history.preamble(hKey, Date.now());
        return earlier ? `${earlier}\n\n${q}` : q;
      };
      const reply = await runThreadedDiagnosis(
        {
          sessions,
          diagnose: (q, resumeId) => runChatTurn(rc, resumeId ? q : primed(q), resumeId, onProgress),
          log,
        },
        threadKey ?? source,
        timestamp,
        framed,
      );
      const out = await routeChatReply(reply, (action) => executeChatAction(cfg, rc, cb, loop, source, action));
      loop.history.add(hKey, message, out, Date.now());
      persistChat(cfg, loop);
      return out;
    },
    log,
  };
}

/** Run an action the operator confirmed over chat. The human is the approver, so
 * — like the queue-approve path — a Review-level fix runs without the unattended
 * Opus supervisor, but every other guardrail still applies: unknown-kind/repo-fix
 * items are refused, the circuit breaker can veto, and a backup is snapshotted
 * before mutating. When the action matches a fix the loop had queued (correlated
 * by its kubectl invocation), it inherits that item's fingerprint, level and
 * breaker key, skips the breaker check (the approval is the decision), and is
 * dropped from the queue on run so the desktop UI stops showing it as pending.
 * A queued fix PR the operator approves is opened via approveQueuedFix; a fix PR
 * that matches nothing queued is refused. */
async function executeChatAction(
  cfg: Config,
  rc: RuntimeConfig,
  cb: CircuitBreaker,
  loop: LoopState,
  source: string,
  action: SuggestedAction,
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
  const level = levelFor(target.kind, rc.actionLevels);
  const resourceKey = resourceKeyFor(target);
  const fp = matched?.fingerprint || matched?.incident || `chat|${source}`;
  const incident = matched?.incident || "chat request";

  return executeActionGuarded(cb, { action, fingerprint: fp, resourceKey, approved: !!matched }, {
    now: () => Date.now(),
    execute: (a) => executeAction(a),
    storeBackup: async (key, yaml) => storeBackup(cfg.backupsConfigMap, cfg.stateNamespace, key, yaml, cfg.maxBackups),
    audit: ({ command, success, output, backupRef }) => loop.stateLock.run(async () => {
      let s = await readState(cfg.stateConfigMap, cfg.stateNamespace);
      s = appendAudit(s, {
        at: new Date().toISOString(), fingerprint: fp, incident, proposal: action.label,
        command, tier: level,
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
function minOfDay(now: number): number {
  const d = new Date(now);
  return getHours(d) * 60 + getMinutes(d);
}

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

/** A circuit-breaker veto queues the action for the operator's approval (the
 *  breaker caps unattended actions only) and says why. */
function holdForBreaker(
  state: AssistantState,
  cfg: Config,
  ts: string,
  fp: string,
  incident: Incident,
  action: SuggestedAction,
  level: Tier,
  breakerReason: string | undefined,
  analysis: string,
  command?: string,
): { state: AssistantState; notification: string } {
  const reason = breakerReason ?? "blocked by circuit breaker";
  const why = `hit the action limit: ${reason.replace(/^circuit-breaker: /, "")}`;
  let next = queue(state, cfg, ts, fp, describe(incident), action.label, why, action);
  next = record(next, cfg, {
    at: ts, fingerprint: fp, incident: describe(incident), proposal: action.label,
    command, tier: level, outcome: "queued", detail: reason, analysis: truncate(analysis),
  });
  return { state: next, notification: `▸ Waiting on your OK: ${action.label} (${why})` };
}

/** Surface a loud report when the worker provider's credential is failing (an
 * expired Claude token, a bad API key, etc.). Provider-agnostic: the Assistant
 * tab shows which provider each role uses and where to update its credential.
 * A no-op for non-auth failures. Fires for BOTH a thrown worker error and a
 * fail-closed (isError) provider/credential error. */
function workerAuthReport(state: AssistantState, msg: string): AssistantState {
  if (!/auth|oauth|401|token|unauthor/i.test(msg)) return state;
  return {
    ...state,
    report: `⚠️ The worker AI's credentials are failing (auth error). Update the worker provider's key/token in the Assistant tab. (${msg})`,
  };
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
): AssistantState {
  const exists = state.queue.some((q) =>
    q.incident === incident &&
    q.suggestion === suggestion &&
    JSON.stringify(q.action?.args ?? null) === JSON.stringify(action?.args ?? null),
  );
  if (exists) return state;
  return { ...state, queue: [{ at, fingerprint, incident, suggestion, reason, action }, ...state.queue].slice(0, cfg.auditMaxEntries) };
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

function previewCommand(action: SuggestedAction): string {
  return toKubectlInvocations(action)
    .map((args) => "kubectl " + args.join(" "))
    .join(" && ");
}

function truncate(s: string, max = 2000): string {
  return s.length > max ? s.slice(0, max) + "…" : s;
}

const DELIVERY_PREFIX = "⚠️ I can't reach you";
const MAX_MISSED = 5;

async function sendUpdates(rc: RuntimeConfig, state: AssistantState, notifications: string[], ts: string): Promise<AssistantState> {
  const outage = state.delivery;
  if (notifications.length === 0 && !outage) return state;
  const fresh = notifications.length > 0 ? await composeUpdate(rc, notifications) : null;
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
  notifications: string[],
  detection: { incidents: Incident[]; pods: Record<string, unknown>[]; deps: Record<string, unknown>[] },
  present: ReadonlySet<string>,
  now: number,
  ts: string,
): AssistantState {
  const pending = state.verifications ?? [];
  if (pending.length === 0) return state;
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
      notifications.push(`✓ Confirmed it worked: ${p.label}`);
      continue;
    }
    next = record(next, cfg, { at: ts, fingerprint: p.fingerprint, incident: p.incident, proposal: p.label, tier: "low", outcome: "failure", detail: `didn't work: ${r.why}` });
    next = { ...next, failedFixes: [{ atMs: now, namespace: p.action.namespace ?? "default", label: p.label, why: r.why }, ...(next.failedFixes ?? [])].slice(0, 20) };
    loop.handled.delete(p.fingerprint);
    notifications.push(`✗ That didn't fix it (${r.why}): ${p.label}. I'm trying something else.`);
  }
  return { ...next, verifications: keep };
}

const TRIED_WINDOW_MS = 6 * 3_600_000;

function triedFixes(state: AssistantState, incident: Incident, now: number): string[] {
  return (state.failedFixes ?? [])
    .filter((f) => now - f.atMs < TRIED_WINDOW_MS && f.namespace === (incident.namespace || "default"))
    .map((f) => `${f.label} (didn't work: ${f.why})`);
}

function notifyUndiagnosedOutage(loop: LoopState, notifications: string[], incident: Incident, deps: Record<string, unknown>[], fp: string): void {
  const outage = outageOf(incident, deps);
  if (!outage) return;
  loop.handled.delete(fp);
  if (loop.outageNotified.has(fp)) return;
  loop.outageNotified.add(fp);
  notifications.push(`▸ ${capitalize(outage)}. I couldn't work out the cause yet, so I'm retrying every few minutes.`);
}

function capitalize(s: string): string {
  return s.length === 0 ? s : s[0]!.toUpperCase() + s.slice(1);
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
    history: new ThreadHistory(),
    chatHydrated: false,
    threads: new ThreadQueue(),
    stateLock: new Mutex(),
  };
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
  const cfg: Config = { ...base, fixRunnerImage };
  log(`starting v${VERSION} — worker=${cfg.workerModel} poll=${cfg.pollIntervalMs}ms`);
  log(`provider CLI self-check — ${formatSelfCheck(await runSelfCheck())}`);
  const cb = new CircuitBreaker({
    maxPerResourcePerHour: cfg.maxPerResourcePerHour,
    maxPerNight: cfg.maxPerNight,
    maxAttemptsPerIncident: cfg.maxAttemptsPerIncident,
    windowMs: cfg.windowMs,
  });
  const loop = createLoopState();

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
