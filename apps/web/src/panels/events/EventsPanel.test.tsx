// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/lib/chatHandoff", () => ({ handoffToChat: vi.fn() }));
vi.mock("@/store/yamlViewer", () => ({ viewYaml: vi.fn() }));

import EventsPanel from "./EventsPanel";
import { useCluster } from "@/store/cluster";

const ago = (m: number) => new Date(Date.now() - m * 60_000).toISOString();
const ev = (name: string, type: string, reason: string, message: string, m: number, obj = "api-1", count = 1) => ({
  metadata: { name, namespace: "prod", uid: name },
  type,
  reason,
  message,
  count,
  firstTimestamp: ago(m + 10),
  lastTimestamp: ago(m),
  involvedObject: { kind: "Pod", name: obj, namespace: "prod", uid: obj },
  source: { component: "kubelet", host: "node-a" },
});

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  useCluster.setState({
    isLoading: false,
    error: null,
    namespaceFilter: null,
    resources: {
      events: {
        a: ev("a", "Warning", "BackOff", "Back-off restarting failed container api in pod api-1_prod(abc-123)", 1, "api-1", 14),
        b: ev("b", "Normal", "ScalingReplicaSet", "Scaled up replica set web-6f4 to 4", 2, "web"),
        c: ev("c", "Normal", "Pulled", "Container image already present on machine", 3),
        d: ev("d", "Warning", "Old", "Old warning", 200),
      },
      pods: { p: { metadata: { name: "api-1", namespace: "prod", ownerReferences: [{ kind: "ReplicaSet", name: "api-gateway-7c9fd8b6" }] } } },
    },
  });
});
afterEach(cleanup);

function renderPanel() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <EventsPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("EventsPanel", () => {
  it("groups the last hour into warnings, changes and routine events", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Warnings.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("Back-off restarting failed container api")).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Changes.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Normal.*1$/, expanded: false })).toBeTruthy();
  });

  it("shows who it belongs to and other events for the same pod", () => {
    renderPanel();
    fireEvent.click(screen.getByText("Back-off restarting failed container api"));
    expect(screen.getByRole("button", { name: /api-gateway/ })).toBeTruthy();
    expect(screen.getByText("kubelet on node-a")).toBeTruthy();
    expect(screen.getByRole("button", { name: /Pulled/ })).toBeTruthy();
  });
});
