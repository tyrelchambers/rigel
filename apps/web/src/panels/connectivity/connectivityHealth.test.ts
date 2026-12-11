import { describe, expect, it } from "vitest";
import type { Flow } from "./types";
import { closestService, flowName, podsText, summarizeFlow } from "./connectivityHealth";

const flow = (over: Partial<Flow>): Flow => ({
  id: "prod/api",
  hosts: ["api.acme.dev"],
  ingressNames: ["api"],
  serviceName: "api",
  namespace: "prod",
  serviceType: "ClusterIP",
  serviceExists: true,
  readyPods: 3,
  totalPods: 3,
  pods: [],
  isExternal: true,
  issues: [],
  health: "ok",
  ...over,
});

describe("summarizeFlow", () => {
  it("files working flows and splits broken ones by who's affected", () => {
    expect(summarizeFlow(flow({})).group).toBe("working");
    expect(summarizeFlow(flow({ health: "broken", readyPods: 0 })).group).toBe("visitors");
    expect(summarizeFlow(flow({ health: "warn", isExternal: false, hosts: [], readyPods: 0, totalPods: 1 })).reason).toBe("0 of 1 pod ready");
  });

  it("names the missing service and suggests the closest one", () => {
    const s = summarizeFlow(flow({ health: "broken", serviceName: "billing-api", serviceExists: false, totalPods: 0, readyPods: 0 }), ["billing-hooks", "web"]);
    expect(s.reason).toBe("Points to service billing-api, which doesn't exist");
    expect(s.problem?.detail).toBe("The ingress sends traffic to service billing-api, which doesn't exist in prod. The closest match is billing-hooks.");
  });
});

describe("labels", () => {
  it("names public flows by host and internal ones by service", () => {
    expect(flowName(flow({ hosts: ["acme.dev", "www.acme.dev"] }))).toBe("acme.dev +1");
    expect(flowName(flow({ hosts: [], isExternal: false, serviceName: "redis" }))).toBe("redis");
    expect(podsText(flow({ serviceExists: false }))).toBe("No pods");
    expect(closestService("search", ["web", "api"])).toBeUndefined();
  });
});
