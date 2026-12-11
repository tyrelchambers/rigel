import { byUid, orderNode, issuerRefLabel, CERT_NAME_ANNOTATION } from "@/panels/acme/acmeChain";
import type {
  Certificate, CertificateRequest, Order, Challenge,
  CertView, RequestNode, Condition,
} from "./types";

function condition(conds: Condition[] | undefined, type: string): Condition | undefined {
  return (conds ?? []).find((c) => c.type === type);
}

function newestFirst<T extends { metadata: { creationTimestamp?: string; name: string } }>(items: T[]): T[] {
  return [...items].sort((a, b) => {
    const ta = a.metadata.creationTimestamp ?? "";
    const tb = b.metadata.creationTimestamp ?? "";
    if (ta !== tb) return tb.localeCompare(ta);
    return a.metadata.name.localeCompare(b.metadata.name);
  });
}

function requestNode(cr: CertificateRequest, orders: Order[], challenges: Challenge[]): RequestNode {
  const order = orders.find((o) => byUid(o.metadata.ownerReferences, cr.metadata.uid)) ?? null;
  const ready = condition(cr.status?.conditions, "Ready");
  const denied = condition(cr.status?.conditions, "Denied");
  const approved = condition(cr.status?.conditions, "Approved");
  return {
    name: cr.metadata.name,
    namespace: cr.metadata.namespace,
    ready: ready?.status === "True",
    reason: ready?.reason ?? ready?.message ?? "",
    message: ready?.message ?? "",
    approved: denied?.status === "True" ? "False" : approved?.status,
    createdAt: cr.metadata.creationTimestamp,
    order: order ? orderNode(order, challenges) : null,
  };
}

/** Join certs ← requests ← orders ← challenges into per-cert view models. */
export function buildCertViews(
  certs: Certificate[],
  requests: CertificateRequest[],
  orders: Order[],
  challenges: Challenge[],
): CertView[] {
  return certs.map((cert) => {
    const myReqs = newestFirst(
      requests.filter(
        (cr) =>
          cr.metadata.namespace === cert.metadata.namespace &&
          cr.metadata.annotations?.[CERT_NAME_ANNOTATION] === cert.metadata.name,
      ),
    );
    return {
      cert,
      name: cert.metadata.name,
      namespace: cert.metadata.namespace,
      uid: cert.metadata.uid,
      ready: condition(cert.status?.conditions, "Ready")?.status === "True",
      issuing: condition(cert.status?.conditions, "Issuing")?.status === "True" || myReqs.some((r) => condition(r.status?.conditions, "Ready")?.status !== "True"),
      dnsNames: cert.spec?.dnsNames ?? [],
      issuer: issuerRefLabel(cert.spec?.issuerRef),
      secretName: cert.spec?.secretName ?? "",
      notAfter: cert.status?.notAfter,
      requests: myReqs.map((cr) => requestNode(cr, orders, challenges)),
    };
  });
}

/** Case-insensitive match on name, namespace, and dnsNames. */
export function matchesSearch(v: CertView, search: string): boolean {
  const q = search.trim().toLowerCase();
  if (!q) return true;
  return (
    v.name.toLowerCase().includes(q) ||
    (v.namespace ?? "").toLowerCase().includes(q) ||
    v.dnsNames.some((d) => d.toLowerCase().includes(q))
  );
}
