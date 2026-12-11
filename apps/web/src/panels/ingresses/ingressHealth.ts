import { differenceInDays, differenceInMinutes, formatDistance, isBefore } from "date-fns";
import { certRules } from "@rigel/k8s/src/issues/rules/certs";
import type { IssueInput, RawObject } from "@rigel/k8s/src/issues/types";
import { selectorMatches } from "@/lib/relatedResources";
import { sentence, podReady } from "@/panels/pods/podHealth";
import type { HealthSummary, Tone } from "@/panels/components/health/tones";
import type { Certificate } from "@/panels/certificates/types";
import type { Pod } from "@/panels/pods/types";
import type { Service } from "@/panels/services/types";
import type { Ingress, IngressRoute } from "./types";
import { flattenRoutes } from "./ingressesDisplay";

export type IngressGroup = "attention" | "issuing" | "working";

export const INGRESS_GROUPS: { value: IngressGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "issuing", label: "Getting a certificate" },
  { value: "working", label: "Working" },
];

export interface RouteHealth extends IngressRoute {
  tone: Tone;
  state: string | null;
  fault: "missing" | "port" | "pods" | null;
  serviceUid: string | undefined;
}

export interface CertificateHealth {
  secretName: string | undefined;
  hosts: string[];
  certificate: Certificate | undefined;
  tone: Tone;
  label: string;
  headline: string | null;
  detail: string | null;
}

export interface IngressSummary extends HealthSummary<IngressGroup> {
  routes: RouteHealth[];
  certificates: CertificateHealth[];
}

const ISSUING_GRACE_MINUTES = 30;

const NO_SERVICE = "—";

function sameNamespace(o: { metadata: { namespace?: string } }, namespace: string): boolean {
  return (o.metadata.namespace ?? "default") === namespace;
}

function exposesPort(service: Service, port: string): boolean {
  const ports = service.spec?.ports ?? [];
  return port === "" || ports.length === 0 || ports.some((p) => String(p.port) === port || p.name === port);
}

function routeHealth(
  route: IngressRoute,
  namespace: string,
  services: Service[] | undefined,
  pods: Pod[] | undefined,
): RouteHealth {
  const base = { ...route, tone: "ok" as Tone, state: null, fault: null, serviceUid: undefined };
  if (!services || route.service === NO_SERVICE) return base;
  const service = services.find((s) => sameNamespace(s, namespace) && s.metadata.name === route.service);
  if (!service) return { ...base, tone: "failing", state: "Doesn't exist", fault: "missing" };

  const found = { ...base, serviceUid: service.metadata.uid };
  if (!exposesPort(service, route.port)) {
    return { ...found, tone: "failing", state: `No port ${route.port}`, fault: "port" };
  }
  const selector = service.spec?.selector ?? {};
  if (!pods || Object.keys(selector).length === 0) return found;
  const backing = pods.filter(
    (p) =>
      sameNamespace(p, namespace) &&
      !p.metadata.deletionTimestamp &&
      p.status?.phase !== "Succeeded" &&
      selectorMatches(selector, p.metadata.labels),
  );
  if (backing.length === 0) return { ...found, tone: "failing", state: "No pods", fault: "pods" };
  const ready = backing.filter(podReady).length;
  const state = `${ready} of ${backing.length} pods ready`;
  return ready === 0 ? { ...found, tone: "failing", state, fault: "pods" } : { ...found, state };
}

function certificateHealth(
  tls: { hosts?: string[]; secretName?: string },
  namespace: string,
  certificates: Certificate[],
  secrets: RawObject[] | undefined,
  now: Date,
): CertificateHealth {
  const { secretName } = tls;
  const certificate = certificates.find((c) => sameNamespace(c, namespace) && c.spec?.secretName === secretName);
  const base = { secretName, hosts: tls.hosts ?? [], certificate, headline: null, detail: null };

  if (certificate) {
    const ready = certificate.status?.conditions?.find((c) => c.type === "Ready");
    if (ready?.status !== "True") {
      const waiting = differenceInMinutes(now, certificate.metadata.creationTimestamp ?? now);
      if (waiting < ISSUING_GRACE_MINUTES) return { ...base, tone: "progressing", label: "Pending" };
      const [issue] = certRules({ certificates: [certificate as RawObject] }, now);
      return {
        ...base,
        tone: "failing",
        label: "Not ready",
        headline: `Certificate ${certificate.metadata.name} isn't ready`,
        detail: [ready?.message, issue?.nextStep].filter((s): s is string => !!s).map(sentence).join(" "),
      };
    }
    const notAfter = certificate.status?.notAfter;
    if (!notAfter) return { ...base, tone: "ok", label: "HTTPS" };
    const expired = isBefore(notAfter, now);
    const label = expired ? "Expired" : `${differenceInDays(notAfter, now)}d left`;
    const issue = certRules({ certificates: [certificate as RawObject] }, now).find(
      (i) => i.rule === "certificateExpiringSoon",
    );
    if (!issue) return { ...base, tone: "ok", label };
    const when = formatDistance(notAfter, now, { addSuffix: true });
    return {
      ...base,
      tone: "failing",
      label,
      headline: expired ? `Certificate expired ${when}` : `Certificate expires ${when}`,
      detail: sentence(issue.nextStep),
    };
  }

  const secretMissing =
    secretName !== undefined &&
    secrets !== undefined &&
    !secrets.some((s) => (s.metadata?.namespace ?? "default") === namespace && s.metadata?.name === secretName);
  if (secretMissing) {
    return {
      ...base,
      tone: "failing",
      label: "Missing",
      headline: `TLS secret ${secretName} doesn't exist`,
      detail: "HTTPS won't work until you create the secret or issue a certificate that fills it.",
    };
  }
  return { ...base, tone: "ok", label: "HTTPS" };
}

function unique(values: string[]): string[] {
  return [...new Set(values)];
}

function list(values: string[]): string {
  return values.join(", ");
}

interface Finding {
  status: string;
  headline: string;
  detail: string;
}

function routeFindings(routes: RouteHealth[]): Finding[] {
  const findings: Finding[] = [];
  const missing = unique(routes.filter((r) => r.fault === "missing").map((r) => r.service));
  if (missing.length > 0) {
    const hosts = unique(routes.filter((r) => r.fault === "missing").map((r) => r.host)).filter((h) => h !== "*");
    const one = missing.length === 1;
    findings.push({
      status: "Broken route",
      headline: one ? `Service ${missing[0]} doesn't exist` : `Services ${list(missing)} don't exist`,
      detail: `Some requests${hosts.length > 0 ? ` to ${list(hosts)}` : ""} can't reach anything. Create the ${one ? "service" : "services"}, or point the ${one ? "route at one that exists" : "routes at ones that exist"}.`,
    });
  }
  const ports = unique(routes.filter((r) => r.fault === "port").map((r) => `${r.service} doesn't have port ${r.port}`));
  if (ports.length > 0) {
    findings.push({
      status: "Broken route",
      headline: `Service ${list(ports)}`,
      detail: "Add the port to the service, or change the route to a port it has.",
    });
  }
  const idle = unique(routes.filter((r) => r.fault === "pods").map((r) => r.service));
  if (idle.length > 0) {
    findings.push({
      status: "No ready pods",
      headline: `No ready pods behind ${list(idle)}`,
      detail: "Requests fail until at least one pod is ready.",
    });
  }
  return findings;
}

export function summarizeIngress(ingress: Ingress, input: IssueInput, now: Date = new Date()): IngressSummary {
  const namespace = ingress.metadata.namespace ?? "default";
  const routes = flattenRoutes(ingress).map((r) =>
    routeHealth(r, namespace, input.services as Service[] | undefined, input.pods as Pod[] | undefined),
  );
  const certificates = (ingress.spec?.tls ?? []).map((tls) =>
    certificateHealth(tls, namespace, (input.certificates ?? []) as unknown as Certificate[], input.secrets, now),
  );
  const base = { routes, certificates };

  const findings: Finding[] = [
    ...routeFindings(routes),
    ...certificates
      .filter((c) => c.headline !== null)
      .map((c) => ({ status: "Certificate problem", headline: c.headline!, detail: c.detail ?? "" })),
  ];
  const [first, ...rest] = findings;
  if (first) {
    const others = rest.map((f) => sentence(f.headline));
    return {
      ...base,
      group: "attention",
      tone: "failing",
      status: first.status,
      reason: rest.length > 0 ? `${first.headline}, and ${rest.length} more` : first.headline,
      problem: {
        headline: first.headline,
        detail: [first.detail, ...(others.length > 0 ? [`Also: ${others.join(" ")}`] : [])].filter(Boolean).join(" "),
      },
    };
  }
  if (certificates.some((c) => c.tone === "progressing")) {
    return {
      ...base,
      group: "issuing",
      tone: "progressing",
      status: "Getting a certificate",
      reason: "Waiting for a certificate",
      problem: null,
    };
  }
  return { ...base, group: "working", tone: "ok", status: null, reason: null, problem: null };
}

const URGENCY: Tone[] = ["failing", "progressing", "ok"];

export function mostUrgentCertificate(certificates: CertificateHealth[]): CertificateHealth | undefined {
  return [...certificates].sort(
    (a, b) =>
      URGENCY.indexOf(a.tone) - URGENCY.indexOf(b.tone) ||
      (a.certificate?.status?.notAfter ?? "9999").localeCompare(b.certificate?.status?.notAfter ?? "9999"),
  )[0];
}
