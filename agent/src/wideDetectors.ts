/**
 * The wider senses: trouble the original detectors (crashing pods, short
 * Deployments, databases) never saw. Each is a pure function over a `kubectl
 * get -o json` list, so it is cheap to test and adds one list call per tick.
 * Anything subtler is the model's job once a case is open; these only have to
 * notice that something is wrong and say where.
 */
import type { Incident } from "./detector.js";

type Obj = Record<string, any>;

function items(raw: unknown): Obj[] {
  const list = raw as { items?: unknown[] };
  return Array.isArray(list?.items) ? (list.items as Obj[]) : [];
}

const age = (iso: unknown, now: number): number => {
  const t = Date.parse(typeof iso === "string" ? iso : "");
  return Number.isNaN(t) ? 0 : now - t;
};

const condition = (o: Obj, type: string): Obj | undefined =>
  (Array.isArray(o.status?.conditions) ? (o.status.conditions as Obj[]) : []).find((c) => c.type === type);

/** A pod that can't be scheduled, or has sat in creation, for this long. */
export const STUCK_POD_MS = 5 * 60_000;

/** Pods that never started: nowhere to schedule them, or stuck creating
 *  (an image that will never pull is already caught as an unhealthy pod). */
export function detectStuckPods(raw: unknown, now: number = Date.now()): Incident[] {
  const out: Incident[] = [];
  for (const pod of items(raw)) {
    if (pod.status?.phase !== "Pending" || pod.metadata?.deletionTimestamp) continue;
    if (age(pod.metadata?.creationTimestamp, now) < STUCK_POD_MS) continue;
    const namespace: string = pod.metadata?.namespace ?? "default";
    const name: string = pod.metadata?.name ?? "?";
    const scheduled = condition(pod, "PodScheduled");
    if (scheduled?.status === "False") {
      out.push({ incidentKind: "stuckPod", namespace, name, reason: "Unschedulable", detail: String(scheduled.message ?? "").slice(0, 300) });
      continue;
    }
    const waiting = (pod.status?.containerStatuses as Obj[] | undefined)?.map((c) => c.state?.waiting?.reason).find(Boolean);
    if (waiting === "ContainerCreating" || waiting === "PodInitializing" || waiting === undefined) {
      out.push({ incidentKind: "stuckPod", namespace, name, reason: "StuckStarting", detail: waiting ? `still ${waiting}` : "no container has started" });
    }
  }
  return out;
}

const PRESSURES = ["MemoryPressure", "DiskPressure", "PIDPressure"] as const;

/** Nodes that are not Ready, or are reporting pressure. */
export function detectNodeTrouble(raw: unknown): Incident[] {
  const out: Incident[] = [];
  for (const node of items(raw)) {
    const name: string = node.metadata?.name ?? "?";
    const ready = condition(node, "Ready");
    if (ready && ready.status !== "True") {
      out.push({ incidentKind: "nodeNotReady", namespace: "", name, reason: "NotReady", detail: String(ready.message ?? ready.reason ?? "").slice(0, 300) });
      continue;
    }
    for (const p of PRESSURES) {
      if (condition(node, p)?.status === "True") out.push({ incidentKind: "nodePressure", namespace: "", name, reason: p, detail: String(condition(node, p)?.message ?? "").slice(0, 300) });
    }
  }
  return out;
}

/** StatefulSets and DaemonSets running short. */
export function detectDegradedWorkloads(statefulSets: unknown, daemonSets: unknown): Incident[] {
  const out: Incident[] = [];
  for (const s of items(statefulSets)) {
    const desired: number = s.spec?.replicas ?? 1;
    const ready: number = s.status?.readyReplicas ?? 0;
    if (desired > 0 && ready < desired) {
      out.push({ incidentKind: "degradedWorkload", namespace: s.metadata?.namespace ?? "default", name: s.metadata?.name ?? "?", reason: "StatefulSetDegraded", detail: `${ready}/${desired} ready` });
    }
  }
  for (const d of items(daemonSets)) {
    const desired: number = d.status?.desiredNumberScheduled ?? 0;
    const ready: number = d.status?.numberReady ?? 0;
    if (desired > 0 && ready < desired) {
      out.push({ incidentKind: "degradedWorkload", namespace: d.metadata?.namespace ?? "default", name: d.metadata?.name ?? "?", reason: "DaemonSetDegraded", detail: `${ready}/${desired} ready` });
    }
  }
  return out;
}

/** How long a failed Job keeps counting. */
export const FAILED_JOB_WINDOW_MS = 6 * 3_600_000;

/** Jobs that failed recently. A CronJob's runs share one incident (named for
 *  the CronJob), and it clears as soon as a later run succeeds. */
export function detectFailedJobs(raw: unknown, now: number = Date.now()): Incident[] {
  const latest = new Map<string, { at: number; failed: boolean; namespace: string; name: string; detail: string }>();
  for (const job of items(raw)) {
    if (job.metadata?.labels?.["rigel.dev/fix"]) continue; // the assistant's own fix runners
    const failed = condition(job, "Failed");
    const complete = condition(job, "Complete");
    const done = failed?.status === "True" ? failed : complete?.status === "True" ? complete : null;
    if (!done) continue;
    const at = Date.parse(done.lastTransitionTime ?? job.status?.completionTime ?? job.metadata?.creationTimestamp ?? "");
    if (Number.isNaN(at)) continue;
    const namespace: string = job.metadata?.namespace ?? "default";
    const owner = (job.metadata?.ownerReferences as Obj[] | undefined)?.find((o) => o.kind === "CronJob")?.name as string | undefined;
    const name: string = owner ?? job.metadata?.name ?? "?";
    const key = `${namespace}/${name}`;
    const prev = latest.get(key);
    if (prev && prev.at >= at) continue;
    latest.set(key, { at, failed: done === failed, namespace, name, detail: String(failed?.message ?? failed?.reason ?? "").slice(0, 300) });
  }
  return [...latest.values()]
    .filter((j) => j.failed && now - j.at < FAILED_JOB_WINDOW_MS)
    .map((j) => ({ incidentKind: "failedJob" as const, namespace: j.namespace, name: j.name, reason: "JobFailed", detail: j.detail }));
}

/** A certificate may take this long to issue before it counts as stuck. */
export const CERT_GRACE_MS = 10 * 60_000;
export const CERT_EXPIRY_WARN_MS = 7 * 24 * 3_600_000;

/** cert-manager Certificates that won't issue, or are about to expire unrenewed. */
export function detectCertificates(raw: unknown, now: number = Date.now()): Incident[] {
  const out: Incident[] = [];
  for (const cert of items(raw)) {
    const namespace: string = cert.metadata?.namespace ?? "default";
    const name: string = cert.metadata?.name ?? "?";
    const ready = condition(cert, "Ready");
    if (ready && ready.status !== "True") {
      if (age(ready.lastTransitionTime ?? cert.metadata?.creationTimestamp, now) < CERT_GRACE_MS) continue;
      out.push({ incidentKind: "certificateNotReady", namespace, name, reason: "NotIssued", detail: String(ready.message ?? ready.reason ?? "").slice(0, 300) });
      continue;
    }
    const notAfter = Date.parse(cert.status?.notAfter ?? "");
    if (!Number.isNaN(notAfter) && notAfter - now < CERT_EXPIRY_WARN_MS) {
      out.push({ incidentKind: "certificateNotReady", namespace, name, reason: "ExpiringSoon", detail: `expires ${cert.status.notAfter}` });
    }
  }
  return out;
}

/** A release may sit in a pending state this long (an install in progress). */
export const HELM_PENDING_MS = 15 * 60_000;

/** Helm releases whose latest revision failed or is stuck mid-operation. Input
 *  is `helm list -A --failed --pending -o json`. */
export function detectHelmReleases(raw: unknown, now: number = Date.now()): Incident[] {
  if (!Array.isArray(raw)) return [];
  const out: Incident[] = [];
  for (const r of raw as Obj[]) {
    const status = String(r.status ?? "");
    const name = String(r.name ?? "?");
    const namespace = String(r.namespace ?? "default");
    if (status === "failed") {
      out.push({ incidentKind: "helmRelease", namespace, name, reason: "Failed", detail: `chart ${r.chart ?? "?"}, revision ${r.revision ?? "?"}` });
    } else if (status.startsWith("pending") && age(String(r.updated ?? "").replace(/ \+0000 UTC$/, "Z").replace(" ", "T"), now) >= HELM_PENDING_MS) {
      out.push({ incidentKind: "helmRelease", namespace, name, reason: "StuckPending", detail: `${status}, chart ${r.chart ?? "?"}` });
    }
  }
  return out;
}

// ---- Alertmanager ----

export interface PushedAlert {
  incident: Incident;
  at: number;
}

/** A firing alert stays an incident this long without a "resolved" notice. */
export const ALERT_MAX_AGE_MS = 24 * 3_600_000;
/** Alerts that describe the monitoring pipeline itself, not the cluster. */
const IGNORED_ALERTS = new Set(["Watchdog", "InfoInhibitor"]);

/** Fold an Alertmanager webhook payload into the set of firing alerts. Returns
 *  how many alerts were taken. */
export function ingestAlertmanager(store: Map<string, PushedAlert>, payload: unknown, now: number = Date.now()): number {
  const alerts = (payload as { alerts?: unknown })?.alerts;
  if (!Array.isArray(alerts)) return 0;
  let n = 0;
  for (const a of alerts as Obj[]) {
    const labels = (a.labels ?? {}) as Record<string, string>;
    const name = String(labels.alertname ?? "").trim();
    if (!name || IGNORED_ALERTS.has(name)) continue;
    const namespace = String(labels.namespace ?? "");
    const subject = labels.pod ?? labels.deployment ?? labels.statefulset ?? labels.daemonset ?? labels.job_name ?? labels.node ?? labels.instance ?? "";
    const reason = subject ? `${name}:${subject}` : name;
    const key = `alert|${namespace}|${name}|${reason}`;
    n += 1;
    if (a.status === "resolved") {
      store.delete(key);
      continue;
    }
    const ann = (a.annotations ?? {}) as Record<string, string>;
    const detail = String(ann.summary ?? ann.description ?? ann.message ?? "").replace(/\s+/g, " ").slice(0, 300);
    store.set(key, { at: now, incident: { incidentKind: "alert", namespace, name, reason, detail: [labels.severity, detail].filter(Boolean).join(": ") } });
  }
  return n;
}

/** The alerts still firing, dropping any that have gone stale. */
export function firingAlerts(store: Map<string, PushedAlert>, now: number = Date.now()): Incident[] {
  for (const [key, a] of store) if (now - a.at > ALERT_MAX_AGE_MS) store.delete(key);
  return [...store.values()].map((a) => a.incident);
}
