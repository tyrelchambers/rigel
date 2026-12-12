// What actually belongs to one workload, by following the cluster rather than
// by matching names.
//
// The purge engine finds an app by instance label with a name-prefix fallback,
// which is right for a removal flow where the operator reads and confirms the
// list. It is wrong for adoption: asked for reddex-deploy it also returned
// reddex-custom-website-deploy and reddex-custom-nextjs-deploy, a different app
// that merely shares a prefix, and committing those into the repo would put a
// second app's manifests under the first one's name.
//
// Kubernetes already states these relationships, so nothing here guesses: a
// Deployment names its pod labels, a Service names the labels it selects, an
// Ingress names the Service behind it, and a pod spec names every ConfigMap,
// Secret and PVC it mounts or reads.

export interface ClusterObject {
  kind?: string;
  metadata?: { name?: string; namespace?: string };
  spec?: Record<string, unknown>;
}

/** How a pod reads a referenced object: env vars, mounted files, or image pulls. */
export type ClosureVia = "env" | "files" | "pull";

export interface ClosureRef {
  kind: string;
  name: string;
  via: ClosureVia[];
  /** True when every reference to it is marked optional, so the pod starts without it. */
  optional: boolean;
}

/** Whether every label in `selector` is present and equal in `labels`. */
export function selectorMatches(selector: Record<string, string>, labels: Record<string, string>): boolean {
  const keys = Object.keys(selector);
  if (keys.length === 0) return false;
  return keys.every((k) => labels[k] === selector[k]);
}

/** The pod labels a workload gives the things it creates. */
export function podLabelsOf(workload: ClusterObject): Record<string, string> {
  const spec = workload.spec as
    | { selector?: { matchLabels?: Record<string, string> }; template?: { metadata?: { labels?: Record<string, string> } } }
    | undefined;
  return spec?.selector?.matchLabels ?? spec?.template?.metadata?.labels ?? {};
}

/** The pod spec of a workload, a CronJob's job template, or a bare Pod. */
function podSpecOf(obj: ClusterObject): Record<string, unknown> {
  const spec = obj.spec as
    | { template?: { spec?: Record<string, unknown> }; jobTemplate?: { spec?: { template?: { spec?: Record<string, unknown> } } } }
    | undefined;
  return spec?.template?.spec ?? spec?.jobTemplate?.spec?.template?.spec ?? (obj.kind === "Pod" ? (obj.spec ?? {}) : {});
}

type Ref = { name?: string; secretName?: string; claimName?: string; optional?: boolean };

/** Every ConfigMap, Secret and PVC the pod template actually references, and how. */
export function referencedResources(workload: ClusterObject): ClosureRef[] {
  const out: ClosureRef[] = [];
  const byKey = new Map<string, ClosureRef>();
  const add = (kind: string, name: unknown, via: ClosureVia, optional = false) => {
    if (typeof name !== "string" || !name) return;
    const key = `${kind}/${name}`;
    const found = byKey.get(key);
    if (found) {
      if (!found.via.includes(via)) found.via.push(via);
      found.optional &&= optional;
      return;
    }
    const ref = { kind, name, via: [via], optional };
    byKey.set(key, ref);
    out.push(ref);
  };

  const pod = podSpecOf(workload) as {
    containers?: Array<Record<string, unknown>>;
    initContainers?: Array<Record<string, unknown>>;
    volumes?: Array<Record<string, unknown>>;
    imagePullSecrets?: Array<{ name?: string }>;
  };

  for (const container of [...(pod.containers ?? []), ...(pod.initContainers ?? [])]) {
    for (const source of (container.envFrom as Array<Record<string, Ref>>) ?? []) {
      add("configmap", source.configMapRef?.name, "env", source.configMapRef?.optional);
      add("secret", source.secretRef?.name, "env", source.secretRef?.optional);
    }
    for (const variable of (container.env as Array<{ valueFrom?: Record<string, Ref> }>) ?? []) {
      const cm = variable.valueFrom?.configMapKeyRef;
      const secret = variable.valueFrom?.secretKeyRef;
      add("configmap", cm?.name, "env", cm?.optional);
      add("secret", secret?.name, "env", secret?.optional);
    }
  }
  for (const volume of pod.volumes ?? []) {
    const cm = volume.configMap as Ref | undefined;
    const secret = volume.secret as Ref | undefined;
    add("configmap", cm?.name, "files", cm?.optional);
    add("secret", secret?.secretName, "files", secret?.optional);
    add("persistentvolumeclaim", (volume.persistentVolumeClaim as Ref | undefined)?.claimName, "files");
    const projected = (volume.projected as { sources?: Array<Record<string, Ref>> } | undefined)?.sources ?? [];
    for (const source of projected) {
      add("configmap", source.configMap?.name, "files", source.configMap?.optional);
      add("secret", source.secret?.name, "files", source.secret?.optional);
    }
  }
  for (const pull of pod.imagePullSecrets ?? []) add("secret", pull.name, "pull");
  return out;
}

/**
 * The Services that actually target this workload's pods, and the Ingresses
 * that actually route to those Services. Name similarity is never consulted.
 */
export function routingFor(
  workload: ClusterObject,
  services: ClusterObject[],
  ingresses: ClusterObject[],
): { services: string[]; ingresses: string[] } {
  const labels = podLabelsOf(workload);
  const matched = services
    .filter((svc) => {
      const selector = (svc.spec as { selector?: Record<string, string> } | undefined)?.selector;
      return selector ? selectorMatches(selector, labels) : false;
    })
    .map((svc) => svc.metadata?.name ?? "")
    .filter(Boolean);

  const names = new Set(matched);
  const routed = ingresses
    .filter((ing) => backendServices(ing).some((name) => names.has(name)))
    .map((ing) => ing.metadata?.name ?? "")
    .filter(Boolean);

  return { services: matched, ingresses: routed };
}

/** Every Service an Ingress sends traffic to, across both API shapes. */
export function backendServices(ingress: ClusterObject): string[] {
  const spec = ingress.spec as
    | {
        defaultBackend?: { service?: { name?: string } };
        rules?: Array<{ http?: { paths?: Array<{ backend?: { service?: { name?: string }; serviceName?: string } }> } }>;
      }
    | undefined;
  const out: string[] = [];
  const push = (name?: string) => {
    if (name) out.push(name);
  };
  push(spec?.defaultBackend?.service?.name);
  for (const rule of spec?.rules ?? []) {
    for (const path of rule.http?.paths ?? []) {
      push(path.backend?.service?.name);
      push(path.backend?.serviceName);
    }
  }
  return out;
}
