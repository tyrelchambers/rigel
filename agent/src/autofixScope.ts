import {
  findByDeployment,
  parseGitSources,
  SOURCE_PATH_ANNOTATION,
  SOURCE_REPO_ANNOTATION,
} from "@rigel/k8s/src/gitSources.js";
import type { Incident } from "./detector.js";
import type { AutofixConfig } from "./runtimeConfig.js";

/**
 * Which apps auto-fix covers, and the repository each one's source is in. An app
 * is a Deployment, named `namespace/deployment`. Every app with a repository is
 * covered unless the operator switched it off. All pure.
 */
export interface ResolvedRepo {
  /** The app, `namespace/deployment`. */
  app: string;
  repoURL: string;
  /** "" = the repository's default branch. */
  branch: string;
  /** Where the app's manifests are in the repo, "." when that isn't known. */
  path: string;
}

export type CoveredApps = Map<string, ResolvedRepo>;

/** The covered apps: a repository confirmed for auto-fix wins, then the GitOps
 *  source stamped on the Deployment. Nothing when auto-fix is off. */
export function coveredApps(autofix: AutofixConfig, deployments: readonly unknown[], sourcesJSON: string | undefined): CoveredApps {
  const out: CoveredApps = new Map();
  if (!autofix.enabled) return out;
  const sources = parseGitSources(sourcesJSON);
  for (const raw of deployments) {
    const meta = (raw as { metadata?: { name?: string; namespace?: string; annotations?: Record<string, string> } }).metadata;
    if (!meta?.name) continue;
    const app = `${meta.namespace ?? "default"}/${meta.name}`;
    if (autofix.off.includes(app)) continue;
    const confirmed = autofix.repos[app];
    if (confirmed) {
      out.set(app, { app, repoURL: confirmed, branch: "", path: "." });
      continue;
    }
    const source = (meta.annotations?.[SOURCE_REPO_ANNOTATION] ?? "").trim();
    const match = source ? findByDeployment(sources, source) : null;
    if (!match) continue;
    const path = (meta.annotations?.[SOURCE_PATH_ANNOTATION] ?? "").trim() || match.dep.path;
    out.set(app, { app, repoURL: match.repo.repoURL, branch: match.repo.branch, path });
  }
  return out;
}

/**
 * Best-effort `namespace/deployment` app id for a pod, derived from its
 * controlling ReplicaSet ownerReference (the standard Deployment→ReplicaSet→Pod
 * chain): strip the trailing pod-template-hash segment from the ReplicaSet name.
 * Returns null when the pod isn't owned by a hash-suffixed ReplicaSet (a bare pod,
 * a Job, a StatefulSet/DaemonSet).
 */
export function podProjectId(pod: unknown): string | null {
  const p = pod as {
    metadata?: { namespace?: string; ownerReferences?: { kind?: string; name?: string }[] };
  };
  const ns = p.metadata?.namespace ?? "default";
  const rs = (p.metadata?.ownerReferences ?? []).find((o) => o.kind === "ReplicaSet" && typeof o.name === "string");
  if (!rs || typeof rs.name !== "string") return null;
  const m = /^(.+)-[a-z0-9]+$/.exec(rs.name);
  if (!m || !m[1]) return null;
  return `${ns}/${m[1]}`;
}

/** The pods whose logs are scanned for errors: those of the covered apps. */
export function selectLogScanPods<T>(covered: CoveredApps, pods: readonly T[]): T[] {
  return pods.filter((p) => {
    const app = podProjectId(p);
    return app !== null && covered.has(app);
  });
}

/** The repository behind an incident's app, or null when there is none to fix.
 *  A pod incident is walked to its Deployment through this tick's pod list. */
export function incidentRepo(covered: CoveredApps, incident: Incident, pods: readonly unknown[]): ResolvedRepo | null {
  if (incident.incidentKind === "degradedDeployment") return covered.get(`${incident.namespace}/${incident.name}`) ?? null;
  const pod = pods.find((p) => {
    const m = (p as { metadata?: { name?: string; namespace?: string } }).metadata;
    return m?.name === incident.name && (m?.namespace ?? "default") === incident.namespace;
  });
  const app = pod === undefined ? null : podProjectId(pod);
  return app === null ? null : covered.get(app) ?? null;
}
