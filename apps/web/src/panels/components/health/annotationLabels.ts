const ANNOTATION_LABELS: Record<string, string> = {
  "deployment.kubernetes.io/revision": "Revision",
  "kubectl.kubernetes.io/last-applied-configuration": "Last applied configuration",
  "kubernetes.io/change-cause": "Change cause",
  "meta.helm.sh/release-name": "Helm release",
  "meta.helm.sh/release-namespace": "Helm release namespace",
  "prometheus.io/path": "Prometheus path",
  "prometheus.io/port": "Prometheus port",
  "prometheus.io/scrape": "Prometheus scraping",
  "rigel.dev/source-path": "GitOps source path",
  "rigel.dev/source-repo": "GitOps source",
};

export function annotationLabel(key: string): string | undefined {
  return ANNOTATION_LABELS[key];
}
