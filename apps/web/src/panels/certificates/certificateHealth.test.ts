import { describe, expect, it } from "vitest";
import type { Certificate, CertificateRequest, Challenge, Order } from "./types";
import { buildCertViews } from "./certificatesDisplay";
import { daysLeftText, issuanceSteps, summarizeCertificate } from "./certificateHealth";

const now = new Date("2026-06-09T12:00:00Z");
const cert = (status: Certificate["status"]): Certificate => ({
  metadata: { name: "status-tls", namespace: "tools", uid: "c1" },
  spec: { dnsNames: ["status.acme.dev"], secretName: "status-tls", issuerRef: { kind: "ClusterIssuer", name: "letsencrypt-prod" } },
  status,
});
const request = (created: string, ready = "False"): CertificateRequest => ({
  metadata: { name: "status-tls-1", namespace: "tools", uid: "r1", creationTimestamp: created, annotations: { "cert-manager.io/certificate-name": "status-tls" } },
  status: { conditions: [{ type: "Approved", status: "True" }, { type: "Ready", status: ready }] },
});
const order: Order = {
  metadata: { name: "status-tls-1-o", namespace: "tools", uid: "o1", ownerReferences: [{ uid: "r1", kind: "CertificateRequest", name: "status-tls-1" }] },
  spec: { issuerRef: { kind: "ClusterIssuer", name: "letsencrypt-prod" } },
  status: { state: "pending" },
};
const challenge: Challenge = {
  metadata: { name: "status-tls-1-o-c", namespace: "tools", uid: "ch1", creationTimestamp: "2026-06-09T09:00:00Z", ownerReferences: [{ uid: "o1", kind: "Order", name: "o" }] },
  spec: { type: "DNS-01", dnsName: "status.acme.dev" },
  status: { state: "pending", reason: "" },
};
const ready = [{ type: "Ready", status: "True" }];

describe("summarizeCertificate", () => {
  it("is valid when ready and far from expiry", () => {
    const [v] = buildCertViews([cert({ conditions: ready, notAfter: "2026-08-10T00:00:00Z" })], [], [], []);
    expect(summarizeCertificate(v, now).group).toBe("valid");
    expect(daysLeftText(v, now)).toBe("61 days left");
  });

  it("flags one close to expiring that hasn't renewed", () => {
    const [v] = buildCertViews([cert({ conditions: ready, notAfter: "2026-06-14T12:00:00Z" })], [], [], []);
    expect(summarizeCertificate(v, now).reason).toBe("Expires in 5 days and hasn't renewed");
  });

  it("shows a fresh issuance as renewing", () => {
    const [v] = buildCertViews([cert({ conditions: [...ready, { type: "Issuing", status: "True" }], notAfter: "2026-07-07T00:00:00Z" })], [request("2026-06-09T11:58:00Z")], [], []);
    expect(summarizeCertificate(v, now)).toMatchObject({ group: "renewing", reason: "Renewal started 2 minutes ago" });
  });

  it("explains an issuance stuck on its DNS challenge", () => {
    const [v] = buildCertViews([cert({ conditions: [{ type: "Ready", status: "False" }, { type: "Issuing", status: "True" }] })], [request("2026-06-09T09:00:00Z")], [order], [challenge]);
    const s = summarizeCertificate(v, now);
    expect(s.group).toBe("attention");
    expect(s.reason).toBe("Stuck for 3 hours, the DNS challenge isn't being answered");
    expect(s.problem?.detail).toContain("_acme-challenge.status.acme.dev");
  });
});

describe("issuanceSteps", () => {
  it("walks the issuance and stops at the stuck step", () => {
    const [v] = buildCertViews([cert({ conditions: [{ type: "Issuing", status: "True" }] })], [request("2026-06-09T09:00:00Z")], [order], [challenge]);
    expect(issuanceSteps(v, now).map((s) => `${s.label}:${s.state}:${s.detail}`)).toEqual([
      "Requested:done:3 hours ago",
      "Approved:done:Order created with letsencrypt-prod",
      "Proving ownership:active:DNS challenge pending for 3 hours",
      "Issued:waiting:Waiting on the step above",
    ]);
  });
});
