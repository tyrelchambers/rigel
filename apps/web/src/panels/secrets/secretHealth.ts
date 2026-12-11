import { differenceInCalendarDays, formatDistanceStrict } from "date-fns";
import type { Secret } from "@rigel/k8s";
import { parseCertificate, type CertInfo } from "@/lib/x509";
import { configKey, missingSummary, type ConfigItem } from "@/panels/components/health/configUsage";
import type { HealthSummary } from "@/panels/components/health/tones";
import { SYSTEM_NAMESPACES } from "@/panels/namespaces/namespaceHealth";
import type { Pod } from "@/panels/pods/types";
import { decoded } from "./secretsDisplay";

export type SecretGroup = "attention" | "used" | "unused" | "system";

export const SECRET_GROUPS: { value: SecretGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "used", label: "In use" },
  { value: "unused", label: "Not used by anything" },
  { value: "system", label: "System" },
];

export type SecretItem = ConfigItem<Secret>;

/** Kubernetes and Helm write these for their own bookkeeping. */
const SYSTEM_TYPES = new Set(["kubernetes.io/service-account-token", "bootstrap.kubernetes.io/token", "helm.sh/release.v1"]);

/** A certificate this close to expiring should already have been renewed. */
export const CERT_WARNING_DAYS = 14;

const PULL_WAITING = new Set(["ErrImagePull", "ImagePullBackOff"]);
const AUTH_FAILURE = /unauthori[sz]ed|authentication required|access denied|denied|forbidden|401|403/i;

/** The certificate in a TLS Secret, if it has a readable one. */
export function secretCert(secret: Secret): CertInfo | null {
  if (secret.type !== "kubernetes.io/tls") return null;
  const pem = decoded(secret, "tls.crt");
  return pem ? parseCertificate(pem) : null;
}

/**
 * namespace/name of pull Secrets a registry refused on a pod's last pull. Only
 * counts failures whose message says the login was rejected, so a typo in an
 * image tag doesn't get blamed on the credentials.
 */
export function rejectedPullSecrets(pods: Pod[]): Set<string> {
  const out = new Set<string>();
  for (const pod of pods) {
    const statuses = [...(pod.status?.containerStatuses ?? []), ...(pod.status?.initContainerStatuses ?? [])];
    const rejected = statuses.some((c) => {
      const w = c.state?.waiting;
      return w?.reason && PULL_WAITING.has(w.reason) && AUTH_FAILURE.test(w.message ?? "");
    });
    if (!rejected) continue;
    for (const ref of pod.spec?.imagePullSecrets ?? []) if (ref.name) out.add(configKey(pod.metadata.namespace, ref.name));
  }
  return out;
}

export function summarizeSecret(item: SecretItem, rejected: Set<string>, now: Date = new Date()): HealthSummary<SecretGroup> {
  const secret = item.object;
  if (!secret) return missingSummary(item, "attention");
  if (SYSTEM_TYPES.has(secret.type ?? "") || SYSTEM_NAMESPACES.has(item.namespace)) {
    return { group: "system", tone: "inactive", status: null, reason: null, problem: null };
  }

  const cert = secretCert(secret);
  if (cert) {
    const days = differenceInCalendarDays(cert.notAfter, now);
    if (days <= CERT_WARNING_DAYS) {
      const expired = days < 0;
      const when = formatDistanceStrict(cert.notAfter, now, { addSuffix: true });
      return {
        group: "attention",
        tone: "failing",
        status: expired ? "Expired" : "Expiring",
        reason: expired ? `Certificate expired ${when}` : `Certificate expires ${when}`,
        problem: {
          headline: expired ? `Certificate expired ${when}` : `Certificate expires ${when}`,
          detail: `${cert.dnsNames.join(", ") || cert.commonName || "This certificate"} ${expired ? "is" : "will be"} served with a certificate browsers reject. If cert-manager issues it, renewal should have happened by now; check the Certificate and its issuer.`,
        },
      };
    }
  }

  if (rejected.has(configKey(item.namespace, item.name))) {
    return {
      group: "attention",
      tone: "failing",
      status: "Rejected",
      reason: "Registry rejected it on the last pull",
      problem: {
        headline: "Registry rejected this login",
        detail: "Pods using it can't pull their images. The token may have expired or lost access to the repository; update the credentials and the pods will retry on their own.",
      },
    };
  }

  if (item.consumers.length === 0) return { group: "unused", tone: "inactive", status: null, reason: null, problem: null };
  return { group: "used", tone: "ok", status: null, reason: null, problem: null };
}
