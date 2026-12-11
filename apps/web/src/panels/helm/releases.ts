import { groupReleases, type HelmRelease, type ReleaseSecret } from "@rigel/k8s/src/helm";
import type { SortOption } from "@/panels/components/PanelSort";

/** Derive Helm releases from a list of the store's secret objects. */
export function releasesFromSecrets(secrets: unknown[]): HelmRelease[] {
  return groupReleases(secrets as ReleaseSecret[]);
}

export const RELEASE_SORTS: SortOption<HelmRelease>[] = [
  { value: "name", label: "Name", compare: (a, b) => a.name.localeCompare(b.name) },
  { value: "updated", label: "Recently changed", compare: (a, b) => (b.updated ?? "").localeCompare(a.updated ?? "") },
  { value: "namespace", label: "Namespace", compare: (a, b) => a.namespace.localeCompare(b.namespace) || a.name.localeCompare(b.name) },
];

export function matchesRelease(r: HelmRelease, query: string): boolean {
  const q = query.trim().toLowerCase();
  return !q || [r.name, r.namespace, r.chartName, r.chartVersion, r.appVersion ?? ""].some((f) => f.toLowerCase().includes(q));
}
