import type { Service, ServicePort } from "./types";
import type { Pod } from "../pods/types";
import type { SortOption } from "@/panels/components/PanelSort";
import { selectorMatches } from "@/lib/relatedResources";

/**
 * Pure display helpers for the Services panel. Mirrors the Swift `Service`
 * computed properties (`portSummaries`, `externalAddress`, `isExternalName`)
 * and `ServicesViewModel` derivations. See `docs/parity/services.md`.
 */

/** `spec.type` or the Kubernetes default "ClusterIP". */
export function typeLabel(service: Service): string {
  return service.spec?.type ?? "ClusterIP";
}

/** True for ExternalName services (no clusterIP / endpoints). */
export function isExternalName(service: Service): boolean {
  return typeLabel(service) === "ExternalName";
}

export function portSummary(p: ServicePort): string {
  const target = p.targetPort != null ? String(p.targetPort) : undefined;
  const arrow = target != null && target !== String(p.port) ? ` → ${target}` : "";
  const node = p.nodePort != null ? ` (node ${p.nodePort})` : "";
  return `${p.port}${arrow}${node}`;
}

/** Formatted summary for each port (empty array when there are no ports). */
export function portSummaries(ports: ServicePort[] | undefined): string[] {
  return (ports ?? []).map(portSummary);
}

/**
 * External address. Mirrors Swift `Service.externalAddress`, priority:
 *   1. LoadBalancer ingress IPs/hostnames (comma-separated)
 *   2. static spec.externalIPs (comma-separated)
 *   3. spec.externalName (single string)
 *   => null if none exist.
 */
export function externalAddress(service: Service): string | null {
  const lb = (service.status?.loadBalancer?.ingress ?? [])
    .map((e) => e.ip ?? e.hostname)
    .filter((v): v is string => !!v);
  if (lb.length > 0) return lb.join(", ");

  const ips = service.spec?.externalIPs;
  if (ips && ips.length > 0) return ips.join(", ");

  const ext = service.spec?.externalName;
  if (ext && ext.length > 0) return ext;

  return null;
}

export function servicePods(service: Service, pods: Pod[]): Pod[] | null {
  const selector = service.spec?.selector;
  if (!selector || Object.keys(selector).length === 0) return null;
  const namespace = service.metadata.namespace ?? "default";
  return pods.filter(
    (pod) =>
      (pod.metadata.namespace ?? "default") === namespace &&
      !pod.metadata.deletionTimestamp &&
      pod.status?.phase !== "Succeeded" &&
      selectorMatches(selector, pod.metadata.labels),
  );
}

/**
 * Case-insensitive substring match across name, namespace, type label,
 * clusterIP, formatted port summaries, and selector `key=value` strings.
 * Empty/blank query matches everything. Mirrors `ServicesViewModel.filtered`.
 */
export function matchesSearch(service: Service, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (q === "") return true;

  const fields: string[] = [
    service.metadata.name,
    service.metadata.namespace ?? "",
    typeLabel(service),
    service.spec?.clusterIP ?? "",
    ...portSummaries(service.spec?.ports),
    ...Object.entries(service.spec?.selector ?? {}).map(([k, v]) => `${k}=${v}`),
  ];

  return fields.some((f) => f.toLowerCase().includes(q));
}

export function canForward(service: Service, port: ServicePort): boolean {
  return !isExternalName(service) && (port.protocol ?? "TCP") === "TCP";
}

const byName = (a: Service, b: Service) => a.metadata.name.localeCompare(b.metadata.name);

const createdAt = (s: Service) => Date.parse(s.metadata.creationTimestamp ?? "") || 0;

export const SERVICE_SORT_OPTIONS: SortOption<Service>[] = [
  { value: "name", label: "Name", compare: byName },
  {
    value: "namespace",
    label: "Namespace",
    compare: (a, b) => (a.metadata.namespace ?? "").localeCompare(b.metadata.namespace ?? "") || byName(a, b),
  },
  { value: "type", label: "Type", compare: (a, b) => typeLabel(a).localeCompare(typeLabel(b)) || byName(a, b) },
  { value: "age", label: "Age", compare: (a, b) => createdAt(a) - createdAt(b) || byName(a, b) },
];
