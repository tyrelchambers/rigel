import { describe, expect, it } from "vitest";
import type { K8sEvent } from "./types";
import { eventGroup, eventSubline, eventTitle, reporter } from "./eventHealth";

const ev = (over: Partial<K8sEvent>): K8sEvent => ({
  metadata: { name: "e", namespace: "prod", uid: "e" },
  type: "Normal",
  reason: "Pulled",
  message: null,
  count: 1,
  firstTimestamp: null,
  lastTimestamp: null,
  involvedObject: { kind: "Pod", name: "api-1", namespace: "prod", uid: "p" },
  ...over,
});

describe("eventGroup", () => {
  it("splits warnings, changes and routine events", () => {
    expect(eventGroup(ev({ type: "Warning", reason: "BackOff" }))).toBe("warnings");
    expect(eventGroup(ev({ reason: "ScalingReplicaSet" }))).toBe("changes");
    expect(eventGroup(ev({ reason: "Pulled" }))).toBe("normal");
  });
});

describe("wording", () => {
  it("titles an event by its message's first clause", () => {
    expect(eventTitle(ev({ message: 'Failed to pull image "acme/billing:v0.9.3": rpc error: code = NotFound desc = not found' }))).toBe('Failed to pull image "acme/billing:v0.9.3"');
    expect(eventTitle(ev({ message: "Back-off restarting failed container api in pod api-gateway-7c9_prod(8a1f4c2e-1111)" }))).toBe("Back-off restarting failed container api");
    expect(eventTitle(ev({ message: null, reason: "Scheduled" }))).toBe("Scheduled");
  });

  it("names the object, how often, and who reported it", () => {
    expect(eventSubline(ev({ count: 14 }))).toBe("api-1, 14 times");
    expect(reporter(ev({ source: { component: "kubelet", host: "node-a" } }))).toBe("kubelet on node-a");
  });
});
