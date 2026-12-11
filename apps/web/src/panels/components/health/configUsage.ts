import { referencedResources, type ClosureVia, type ClusterObject } from "@rigel/k8s/src/workloadClosure";

// Who reads a ConfigMap or Secret, worked out from the pod specs that name it.
// Shared by the ConfigMaps and Secrets pages.

export type ConfigKind = "configmap" | "secret";

export interface ConfigConsumer {
  /** Store kind of the consumer, so a row can link to it. */
  kind: string;
  name: string;
  uid?: string;
  via: (ClosureVia | "tls")[];
  optional: boolean;
}

export const CONSUMER_KINDS = ["deployments", "statefulsets", "daemonsets", "cronjobs", "jobs", "pods", "ingresses"] as const;

const KIND_LABEL: Record<string, string> = {
  deployments: "Deployment",
  statefulsets: "StatefulSet",
  daemonsets: "DaemonSet",
  cronjobs: "CronJob",
  jobs: "Job",
  pods: "Pod",
  ingresses: "Ingress",
};

const VIA_TEXT: Record<ConfigConsumer["via"][number], string> = {
  env: "as environment variables",
  files: "mounted as files",
  pull: "to pull images",
  tls: "as its TLS certificate",
};

type Obj = ClusterObject & { metadata?: { name?: string; namespace?: string; uid?: string; ownerReferences?: unknown[] } };

export function configKey(namespace: string | undefined, name: string): string {
  return `${namespace ?? "default"}/${name}`;
}

/** "Deployment, as environment variables and mounted as files" */
export function consumerHow(c: ConfigConsumer): string {
  return `${KIND_LABEL[c.kind] ?? c.kind}, ${c.via.map((v) => VIA_TEXT[v]).join(" and ")}`;
}

/** "Used by api-gateway" / "Used by 3 apps" / "Not used" */
export function usedByText(consumers: ConfigConsumer[], verb = "Used"): string {
  if (consumers.length === 0) return "Not used";
  if (consumers.length === 1) return `${verb} by ${consumers[0].name}`;
  return `${verb} by ${consumers.length} apps`;
}

/**
 * namespace/name → everything that reads it. Pods and Jobs that a controller
 * owns are skipped so a Deployment counts once, not once per replica.
 */
export function configConsumers(kind: ConfigKind, resources: Record<string, Record<string, unknown> | undefined>): Map<string, ConfigConsumer[]> {
  const out = new Map<string, ConfigConsumer[]>();
  const push = (ns: string | undefined, name: string, c: ConfigConsumer) => {
    const key = configKey(ns, name);
    out.set(key, [...(out.get(key) ?? []), c]);
  };
  for (const storeKind of CONSUMER_KINDS) {
    for (const obj of Object.values((resources[storeKind] ?? {}) as Record<string, Obj>)) {
      const meta = obj.metadata ?? {};
      if (!meta.name) continue;
      if (storeKind === "ingresses") {
        if (kind !== "secret") continue;
        const tls = ((obj.spec as { tls?: { secretName?: string }[] } | undefined)?.tls ?? []).map((t) => t.secretName).filter(Boolean);
        for (const secret of new Set(tls)) push(meta.namespace, secret!, { kind: storeKind, name: meta.name, uid: meta.uid, via: ["tls"], optional: false });
        continue;
      }
      if ((storeKind === "pods" || storeKind === "jobs") && (meta.ownerReferences?.length ?? 0) > 0) continue;
      const typed = storeKind === "pods" ? { ...obj, kind: "Pod" } : obj;
      for (const ref of referencedResources(typed)) {
        if (ref.kind !== kind) continue;
        push(meta.namespace, ref.name, { kind: storeKind, name: meta.name, uid: meta.uid, via: ref.via, optional: ref.optional });
      }
    }
  }
  return out;
}
