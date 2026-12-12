import type { PersistentVolume, StorageClass } from "./types";
import type { StorageItem } from "./storageHealth";

/** Pure display helpers for the Storage page. See `docs/parity/storage.md`. */

/** True when the StorageClass carries the cluster-default annotation. */
export function isDefaultStorageClass(sc: StorageClass): boolean {
  return (
    sc.metadata.annotations?.["storageclass.kubernetes.io/is-default-class"] ===
    "true"
  );
}

/**
 * Format a PV's claim reference as `<namespace>/<name>`. Namespace defaults to
 * "default" when missing. Returns null when there is no claimRef (PV unbound).
 */
export function claimRef(pv: PersistentVolume): string | null {
  const ref = pv.spec?.claimRef;
  if (!ref?.name) return null;
  return `${ref.namespace ?? "default"}/${ref.name}`;
}

/**
 * Case-insensitive substring match. Joins the (defined) search fields into one
 * haystack and tests for the trimmed, lowercased query. Empty query matches all.
 */
export function matchesSearch(
  searchFields: (string | undefined | null)[],
  query: string,
): boolean {
  const q = query.trim().toLowerCase();
  if (q === "") return true;
  const haystack = searchFields
    .filter((f): f is string => f !== undefined && f !== null)
    .join(" ")
    .toLowerCase();
  return haystack.includes(q);
}

/**
 * Search across what a reader would type for any storage row: names, namespace,
 * storage class, the claim/volume pairing, provisioner, and the pods (`apps`)
 * that mount a claim.
 */
export function matchesStorage(item: StorageItem, query: string, apps: string[] = []): boolean {
  if (item.kind === "pvc") {
    const { metadata, spec, status } = item.pvc;
    return matchesSearch([metadata.name, metadata.namespace, spec?.storageClassName, spec?.volumeName, status?.phase, ...apps], query);
  }
  if (item.kind === "pv") {
    const { metadata, spec, status } = item.pv;
    return matchesSearch([metadata.name, spec?.storageClassName, claimRef(item.pv), status?.phase, spec?.persistentVolumeReclaimPolicy], query);
  }
  const sc = item.sc;
  return matchesSearch([sc.metadata.name, sc.provisioner, sc.reclaimPolicy, sc.volumeBindingMode], query);
}
