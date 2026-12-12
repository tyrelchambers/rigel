import { describe, expect, it } from "vitest";
import type { Secret } from "@rigel/k8s";
import { TEST_CERT } from "@/lib/x509.fixture";
import type { ConfigConsumer } from "@/panels/components/health/configUsage";
import type { Pod } from "@/panels/pods/types";
import { rejectedPullSecrets, summarizeSecret } from "./secretHealth";

const use: ConfigConsumer = { kind: "deployments", name: "api", via: ["env"], optional: false };
const secret = (name: string, type?: string, data: Record<string, string> = {}, namespace = "prod"): Secret => ({
  metadata: { name, namespace, uid: name },
  type,
  data,
});
const item = (s: Secret, consumers: ConfigConsumer[] = []) => ({ name: s.metadata.name, namespace: s.metadata.namespace!, object: s, consumers });
const tls = secret("api-tls", "kubernetes.io/tls", { "tls.crt": btoa(TEST_CERT), "tls.key": btoa("k") });

describe("summarizeSecret", () => {
  it("groups by use, with Kubernetes' own Secrets under System", () => {
    expect(summarizeSecret(item(secret("a"), [use]), new Set()).group).toBe("used");
    expect(summarizeSecret(item(secret("a")), new Set()).group).toBe("unused");
    expect(summarizeSecret(item(secret("sh.helm.release.v1.x.v1", "helm.sh/release.v1")), new Set()).group).toBe("system");
    expect(summarizeSecret(item(secret("t", "kubernetes.io/service-account-token")), new Set()).group).toBe("system");
  });

  it("flags a certificate close to expiring, and leaves a healthy one alone", () => {
    const soon = summarizeSecret(item(tls, [use]), new Set(), new Date("2028-01-10T19:47:26Z"));
    expect(soon.group).toBe("attention");
    expect(soon.reason).toBe("Certificate expires in 5 days");
    const later = summarizeSecret(item(tls, [use]), new Set(), new Date("2027-06-01T00:00:00Z"));
    expect(later.group).toBe("used");
    const expired = summarizeSecret(item(tls, [use]), new Set(), new Date("2028-02-01T00:00:00Z"));
    expect(expired.status).toBe("Expired");
  });

  it("flags a pull Secret the registry rejected", () => {
    const s = summarizeSecret(item(secret("ghcr", "kubernetes.io/dockerconfigjson"), [use]), new Set(["prod/ghcr"]));
    expect(s.reason).toBe("Registry rejected it on the last pull");
  });

  it("treats a missing required Secret as needing attention", () => {
    expect(summarizeSecret({ name: "keys", namespace: "prod", object: null, consumers: [use] }, new Set()).group).toBe("attention");
  });
});

describe("rejectedPullSecrets", () => {
  const pod = (message: string): Pod => ({
    metadata: { name: "p", namespace: "prod", uid: "p" },
    spec: { containers: [{ name: "c" }], imagePullSecrets: [{ name: "ghcr" }] },
    status: { containerStatuses: [{ name: "c", ready: false, restartCount: 0, state: { waiting: { reason: "ImagePullBackOff", message } } }] },
  });

  it("blames the login only when the registry refused it", () => {
    expect([...rejectedPullSecrets([pod("pull access denied: 401 Unauthorized")])]).toEqual(["prod/ghcr"]);
    expect(rejectedPullSecrets([pod("manifest for app:v9 not found")]).size).toBe(0);
  });
});
