import { describe, expect, it } from "vitest";
import { configConsumers, consumerHow, usedByText } from "./configUsage";

const pod = (spec: Record<string, unknown>) => ({ template: { spec } });

describe("configConsumers", () => {
  const resources = {
    deployments: {
      a: { metadata: { name: "api", namespace: "prod", uid: "d1" }, spec: pod({ containers: [{ name: "c", envFrom: [{ secretRef: { name: "keys" } }] }], imagePullSecrets: [{ name: "ghcr" }] }) },
    },
    pods: {
      owned: { metadata: { name: "api-1", namespace: "prod", ownerReferences: [{ kind: "ReplicaSet" }] }, spec: { imagePullSecrets: [{ name: "ghcr" }] } },
      bare: { metadata: { name: "debug", namespace: "prod" }, spec: { volumes: [{ name: "v", secret: { secretName: "keys" } }] } },
    },
    ingresses: { i: { metadata: { name: "web", namespace: "prod" }, spec: { tls: [{ secretName: "web-tls" }] } } },
  };

  it("finds workloads, bare pods and ingresses, skipping owned pods", () => {
    const secrets = configConsumers("secret", resources);
    expect(secrets.get("prod/keys")?.map((c) => c.name)).toEqual(["api", "debug"]);
    expect(secrets.get("prod/ghcr")?.map((c) => c.name)).toEqual(["api"]);
    expect(secrets.get("prod/web-tls")?.[0]).toMatchObject({ kind: "ingresses", via: ["tls"] });
  });

  it("only returns the asked-for kind", () => {
    expect(configConsumers("configmap", resources).size).toBe(0);
  });
});

describe("wording", () => {
  it("describes how and by whom", () => {
    expect(consumerHow({ kind: "deployments", name: "api", via: ["env", "files"], optional: false })).toBe(
      "Deployment, as environment variables and mounted as files",
    );
    expect(usedByText([])).toBe("Not used");
    expect(usedByText([{ kind: "pods", name: "a", via: ["env"], optional: false }], "Needed")).toBe("Needed by a");
  });
});
