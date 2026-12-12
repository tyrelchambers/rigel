import type { Namespace } from "./types";

// Re-export the shared compact relative-age helper so the panel imports a
// single display module (mirrors NamespaceRow.ageString() in Swift).
export { relativeAge } from "../pods/podDisplay";

/** Phase shown for a namespace: status.phase, defaulting to "Active". */
export function phaseOf(ns: Namespace): string {
  return ns.status?.phase ?? "Active";
}

/**
 * Case-insensitive substring match against the namespace name and phase.
 * Empty/blank query matches everything.
 */
export function matchesSearch(ns: Namespace, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (q === "") return true;
  if (ns.metadata.name.toLowerCase().includes(q)) return true;
  if (phaseOf(ns).toLowerCase().includes(q)) return true;
  return false;
}

// --- DNS-1123 namespace name validation (client-side) -----------------------

/** DNS-1123 label: lowercase alphanumerics + hyphens, start/end alphanumeric. */
const DNS_1123_LABEL = /^[a-z0-9]([-a-z0-9]*[a-z0-9])?$/;

/**
 * True when `name` is a valid Kubernetes namespace name (DNS-1123 label):
 * 1–63 chars, pattern `^[a-z0-9]([-a-z0-9]*[a-z0-9])?$`.
 */
export function isValidNamespaceName(name: string): boolean {
  if (name.length < 1 || name.length > 63) return false;
  return DNS_1123_LABEL.test(name);
}
