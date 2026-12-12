import { describe, it, expect } from "vitest";
import { buildCertViews, matchesSearch } from "./certificatesDisplay";
import type { Certificate, CertificateRequest, Order, Challenge } from "./types";

function cert(p: Partial<Certificate["metadata"]> & { name: string }, status?: Certificate["status"], spec?: Certificate["spec"]): Certificate {
  return { metadata: { uid: p.name + "-uid", namespace: "default", ...p }, spec, status };
}

describe("buildCertViews — chain join", () => {
  it("reads Ready and Issuing from the conditions", () => {
    const [ready] = buildCertViews([cert({ name: "a" }, { conditions: [{ type: "Ready", status: "True" }] })], [], [], []);
    const [issuing] = buildCertViews([cert({ name: "b" }, { conditions: [{ type: "Issuing", status: "True" }] })], [], [], []);
    expect([ready.ready, ready.issuing, issuing.ready, issuing.issuing]).toEqual([true, false, false, true]);
  });

  it("joins request → order → challenge by annotation + ownerReferences", () => {
    const c = cert({ name: "app-tls", uid: "cert-uid" }, { conditions: [{ type: "Issuing", status: "True" }] }, { dnsNames: ["app.example.com"], secretName: "app-tls" });
    const cr: CertificateRequest = {
      metadata: { name: "app-tls-1", uid: "cr-uid", namespace: "default", annotations: { "cert-manager.io/certificate-name": "app-tls" } },
      status: { conditions: [{ type: "Ready", status: "False", reason: "Pending" }] },
    };
    const order: Order = {
      metadata: { name: "app-tls-1-abc", uid: "order-uid", namespace: "default", ownerReferences: [{ uid: "cr-uid", kind: "CertificateRequest", name: "app-tls-1" }] },
      status: { state: "pending", reason: "" },
    };
    const ch: Challenge = {
      metadata: { name: "app-tls-1-abc-0", uid: "ch-uid", namespace: "default", ownerReferences: [{ uid: "order-uid", kind: "Order", name: "app-tls-1-abc" }] },
      spec: { type: "HTTP-01", dnsName: "app.example.com" },
      status: { state: "pending", reason: "waiting" },
    };

    const views = buildCertViews([c], [cr], [order], [ch]);
    expect(views).toHaveLength(1);
    const v = views[0]!;
    expect(v.name).toBe("app-tls");
    expect(v.issuing).toBe(true);
    expect(v.dnsNames).toEqual(["app.example.com"]);
    expect(v.requests).toHaveLength(1);
    expect(v.requests[0]!.order!.name).toBe("app-tls-1-abc");
    expect(v.requests[0]!.order!.challenges[0]!.type).toBe("HTTP-01");
    expect(v.requests[0]!.order!.challenges[0]!.state).toBe("pending");
  });

  it("attaches multiple requests newest-first and tolerates orphans", () => {
    const c = cert({ name: "x", uid: "x-uid" });
    const older: CertificateRequest = { metadata: { name: "x-1", uid: "cr1", namespace: "default", creationTimestamp: "2026-01-01T00:00:00Z", annotations: { "cert-manager.io/certificate-name": "x" } } };
    const newer: CertificateRequest = { metadata: { name: "x-2", uid: "cr2", namespace: "default", creationTimestamp: "2026-02-01T00:00:00Z", annotations: { "cert-manager.io/certificate-name": "x" } } };
    const orphanOrder: Order = { metadata: { name: "lost", uid: "o", namespace: "default", ownerReferences: [{ uid: "nope", kind: "CertificateRequest", name: "?" }] } };

    const views = buildCertViews([c], [older, newer], [orphanOrder], []);
    expect(views[0]!.requests.map((r) => r.name)).toEqual(["x-2", "x-1"]);
    expect(views[0]!.requests[0]!.order).toBeNull();
  });

  it("renders a Ready cert with no requests (empty chain)", () => {
    const c = cert({ name: "steady", uid: "s" }, { conditions: [{ type: "Ready", status: "True" }], notAfter: "2099-01-01T00:00:00Z" });
    const views = buildCertViews([c], [], [], []);
    expect(views[0]!.ready).toBe(true);
    expect(views[0]!.requests).toEqual([]);
  });
});

describe("matchesSearch", () => {
  it("matches on name, namespace, dnsNames", () => {
    const c = cert({ name: "web-tls", namespace: "prod" }, undefined, { dnsNames: ["shop.example.com"] });
    const v = buildCertViews([c], [], [], [])[0]!;
    expect(matchesSearch(v, "shop")).toBe(true);
    expect(matchesSearch(v, "prod")).toBe(true);
    expect(matchesSearch(v, "nope")).toBe(false);
    expect(matchesSearch(v, "")).toBe(true);
  });
});
