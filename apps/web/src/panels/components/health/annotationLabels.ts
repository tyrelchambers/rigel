const ANNOTATION_LABELS: Record<string, string> = {
  "cert-manager.io/cluster-issuer": "Certificate issuer",
  "cert-manager.io/issuer": "Certificate issuer",
  "external-dns.alpha.kubernetes.io/hostname": "DNS hostname",
  "kubernetes.io/ingress.class": "Ingress class",
  "nginx.ingress.kubernetes.io/proxy-body-size": "Upload size limit",
  "nginx.ingress.kubernetes.io/ssl-redirect": "Redirect to HTTPS",
  "traefik.ingress.kubernetes.io/router.entrypoints": "Traefik entry points",
  "traefik.ingress.kubernetes.io/router.middlewares": "Traefik middleware",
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
