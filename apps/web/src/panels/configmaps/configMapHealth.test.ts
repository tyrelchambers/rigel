import { describe, expect, it } from "vitest";
import type { ConfigConsumer } from "@/panels/components/health/configUsage";
import type { ConfigMap } from "./types";
import { configMapItems, summarizeConfigMap } from "./configMapHealth";

const cm = (name: string, namespace = "prod"): ConfigMap => ({ metadata: { name, namespace, uid: name } });
const use = (name: string, optional = false): ConfigConsumer => ({ kind: "deployments", name, via: ["env"], optional });

describe("configMapItems", () => {
  const consumers = new Map([
    ["prod/api-config", [use("api")]],
    ["prod/flags", [use("worker")]],
    ["prod/maybe", [use("worker", true)]],
    ["dev/flags", [use("dev-worker")]],
  ]);

  it("adds a stand-in for each required ConfigMap that doesn't exist", () => {
    const items = configMapItems([cm("api-config")], consumers, null);
    expect(items.map((i) => `${i.namespace}/${i.name}:${i.configMap ? "real" : "missing"}`)).toEqual([
      "prod/api-config:real",
      "prod/flags:missing",
      "dev/flags:missing",
    ]);
  });

  it("respects the namespace filter for stand-ins", () => {
    expect(configMapItems([], consumers, "dev").map((i) => i.name)).toEqual(["flags"]);
  });
});

describe("summarizeConfigMap", () => {
  it("groups by use", () => {
    expect(summarizeConfigMap({ name: "a", namespace: "prod", configMap: cm("a"), consumers: [use("api")] }).group).toBe("used");
    expect(summarizeConfigMap({ name: "a", namespace: "prod", configMap: cm("a"), consumers: [] }).group).toBe("unused");
    expect(summarizeConfigMap({ name: "kube-root-ca.crt", namespace: "prod", configMap: cm("kube-root-ca.crt"), consumers: [] }).group).toBe("system");
    expect(summarizeConfigMap({ name: "x", namespace: "kube-system", configMap: cm("x", "kube-system"), consumers: [] }).group).toBe("system");
  });

  it("explains a missing one", () => {
    const s = summarizeConfigMap({ name: "flags", namespace: "prod", configMap: null, consumers: [use("worker")] });
    expect(s.group).toBe("missing");
    expect(s.reason).toBe("worker expects it, but it doesn't exist");
    expect(s.problem?.headline).toBe("flags doesn't exist");
  });
});
