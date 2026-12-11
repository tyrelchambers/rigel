import { describe, expect, test } from "vitest";
import type { IssueInput } from "@rigel/k8s/src/issues/types";
import type { Ingress } from "./types";
import { mostUrgentCertificate, summarizeIngress } from "./ingressHealth";

const NOW = new Date("2026-06-09T12:00:00Z");

function ingress(services: string[] = ["api"], tls?: string, port = 80): Ingress {
  return {
    metadata: { name: "web", namespace: "prod", uid: "u1" },
    spec: {
      rules: services.map((name) => ({ host: "acme.dev", http: { paths: [{ path: "/", backend: { service: { name, port: { number: port } } } }] } })),
      tls: tls ? [{ hosts: ["acme.dev"], secretName: tls }] : undefined,
    },
  };
}

const service = (name = "api") => ({
  metadata: { name, namespace: "prod", uid: `uid-${name}` },
  spec: { selector: { app: name }, ports: [{ port: 80 }] },
});

const pod = (app = "api", ready = true) => ({
  metadata: { name: `${app}-1`, namespace: "prod", uid: app, labels: { app } },
  status: { phase: "Running", containerStatuses: [{ name: app, ready, restartCount: 0 }] },
});

function certificate(over: { ready?: boolean; notAfter?: string; created?: string } = {}) {
  return {
    metadata: { name: "web-cert", namespace: "prod", uid: "c1", creationTimestamp: over.created ?? "2026-01-01T00:00:00Z" },
    spec: { secretName: "web-tls" },
    status: {
      conditions: [{ type: "Ready", status: over.ready === false ? "False" : "True", message: "order failed" }],
      notAfter: over.notAfter,
    },
  };
}

const healthy: IssueInput = { services: [service()], pods: [pod()], secrets: [], certificates: [] };

const run = (ing: Ingress, input: IssueInput) => summarizeIngress(ing, input, NOW);

describe("summarizeIngress routes", () => {
  test("working when its service has ready pods", () => {
    const s = run(ingress(), healthy);
    expect(s).toMatchObject({ group: "working", tone: "ok", problem: null });
    expect(s.routes[0]).toMatchObject({ state: "1 of 1 pods ready", serviceUid: "uid-api" });
  });

  test("a missing service needs attention", () => {
    const s = run(ingress(["gone"]), healthy);
    expect(s).toMatchObject({ group: "attention", status: "Broken route", reason: "Service gone doesn't exist" });
    expect(s.problem?.detail).toContain("Some requests to acme.dev can't reach anything.");
  });

  test("the same service name in another namespace doesn't count", () => {
    const elsewhere = { ...service(), metadata: { ...service().metadata, namespace: "dev" } };
    expect(run(ingress(), { ...healthy, services: [elsewhere] }).group).toBe("attention");
  });

  test("a port the service doesn't have needs attention", () => {
    expect(run(ingress(["api"], undefined, 9999), healthy).reason).toBe("Service api doesn't have port 9999");
  });

  test("no ready pods needs attention", () => {
    expect(run(ingress(), { ...healthy, pods: [pod("api", false)] }).reason).toBe("No ready pods behind api");
    expect(run(ingress(), { ...healthy, pods: [] }).routes[0].state).toBe("No pods");
  });

  test("a service without a selector is not judged by its pods", () => {
    const external = { ...service(), spec: { ports: [{ port: 80 }] } };
    expect(run(ingress(), { ...healthy, services: [external], pods: [] }).group).toBe("working");
  });

  test("nothing is reported for kinds that haven't loaded", () => {
    expect(run(ingress(["gone"], "web-tls"), {}).group).toBe("working");
  });

  test("several problems are summarized together", () => {
    const s = run(ingress(["gone"], "web-tls"), healthy);
    expect(s.reason).toBe("Service gone doesn't exist, and 1 more");
    expect(s.problem?.detail).toContain("Also: TLS secret web-tls doesn't exist.");
  });
});

describe("summarizeIngress certificates", () => {
  const withCert = (c: ReturnType<typeof certificate>, secrets: object[] = [{ metadata: { name: "web-tls", namespace: "prod" } }]) =>
    run(ingress(["api"], "web-tls"), { ...healthy, secrets, certificates: [c] });

  test("a valid certificate shows the time left", () => {
    const s = withCert(certificate({ notAfter: "2026-08-10T12:00:00Z" }));
    expect(s.group).toBe("working");
    expect(s.certificates[0].label).toBe("62d left");
  });

  test("one expiring soon needs attention", () => {
    const s = withCert(certificate({ notAfter: "2026-06-14T12:00:00Z" }));
    expect(s).toMatchObject({ group: "attention", status: "Certificate problem", reason: "Certificate expires in 5 days" });
  });

  test("an expired one says so", () => {
    const s = withCert(certificate({ notAfter: "2026-06-04T12:00:00Z" }));
    expect(s.reason).toBe("Certificate expired 5 days ago");
    expect(s.certificates[0].label).toBe("Expired");
  });

  test("a new certificate is still being issued, even before its secret exists", () => {
    const s = withCert(certificate({ ready: false, created: "2026-06-09T11:50:00Z" }), []);
    expect(s).toMatchObject({ group: "issuing", tone: "progressing", problem: null });
  });

  test("one that stays unready needs attention", () => {
    const s = withCert(certificate({ ready: false }));
    expect(s.reason).toBe("Certificate web-cert isn't ready");
    expect(s.problem?.detail).toContain("order failed.");
  });

  test("a secret with no certificate is plain HTTPS", () => {
    const s = run(ingress(["api"], "web-tls"), { ...healthy, secrets: [{ metadata: { name: "web-tls", namespace: "prod" } }] });
    expect(s).toMatchObject({ group: "working" });
    expect(s.certificates[0].label).toBe("HTTPS");
  });

  test("no HTTPS is not a problem", () => {
    expect(run(ingress(), healthy).certificates).toEqual([]);
  });

  test("the most urgent certificate comes first", () => {
    const soon = withCert(certificate({ notAfter: "2026-07-10T12:00:00Z" })).certificates[0];
    const later = withCert(certificate({ notAfter: "2026-09-10T12:00:00Z" })).certificates[0];
    expect(mostUrgentCertificate([later, soon])).toBe(soon);
    expect(mostUrgentCertificate([])).toBeUndefined();
  });
});
