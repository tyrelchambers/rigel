// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ action }: { action: { kind: string; node: string } | null }) =>
    action ? <div data-testid="confirm">{`${action.kind} ${action.node}`}</div> : null,
}));
vi.mock("@/lib/api", async (orig) => ({
  ...(await orig<typeof import("@/lib/api")>()),
  useNodeMetrics: () => ({ data: { available: true, items: [{ name: "busy", cpu: "1500", memory: "15360Mi" }] } }),
  useNodeDisk: () => ({ data: { available: true, items: [{ name: "busy", capacityBytes: 100 * 1024 ** 3, usedBytes: 60 * 1024 ** 3, availableBytes: 40 * 1024 ** 3 }] } }),
}));
vi.mock("@/lib/useMetricsHistory", () => ({
  useMetricsHistory: () => ({ available: true, history: new Map([["data/loki-0", { cpuSeries: [], memSeries: [], cpuNow: 1, memNow: 4096 }]]) }),
}));

import NodesPanel from "./NodesPanel";
import { useCluster } from "@/store/cluster";

const capacity = { cpu: "4", memory: "16Gi", pods: "110", "ephemeral-storage": "100Gi" };

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  useCluster.setState({
    isLoading: false,
    error: null,
    focusRequest: null,
    accessByKind: {},
    resources: {
      nodes: {
        busy: {
          metadata: { name: "busy", uid: "n1", labels: { "node-role.kubernetes.io/control-plane": "" } },
          status: { capacity, conditions: [{ type: "Ready", status: "True" }, { type: "MemoryPressure", status: "True" }], nodeInfo: { kubeletVersion: "v1.31.2" } },
        },
        quiet: {
          metadata: { name: "quiet", uid: "n2" },
          spec: { unschedulable: true },
          status: { capacity, conditions: [{ type: "Ready", status: "True" }] },
        },
      },
      pods: {
        a: { metadata: { name: "loki-0", namespace: "data", uid: "p1" }, spec: { nodeName: "busy", containers: [] } },
        b: { metadata: { name: "small", namespace: "data", uid: "p2" }, spec: { nodeName: "busy", containers: [] } },
      },
    },
  });
});

afterEach(cleanup);

function renderPanel() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <NodesPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("NodesPanel", () => {
  it("groups nodes by health", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Needs attention.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Not taking new pods.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("Memory pressure")).toBeTruthy();
  });

  it("labels the usage bars and says what's used", () => {
    renderPanel();
    expect(screen.getByLabelText("Memory: 15 GiB of 16 GiB, 94%")).toBeTruthy();
    expect(screen.getByLabelText("CPU: 1.50 of 4.00 cores, 38%")).toBeTruthy();
    expect(screen.getByLabelText("Memory: 16 GiB, no usage data")).toBeTruthy();
    expect(screen.getByLabelText("Disk: 60 GiB of 100 GiB, 60%")).toBeTruthy();
  });

  it("cordons and uncordons from the row", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Cordon busy" }));
    expect(screen.getByTestId("confirm").textContent).toBe("cordon busy");
    fireEvent.click(screen.getByRole("button", { name: "Uncordon quiet" }));
    expect(screen.getByTestId("confirm").textContent).toBe("uncordon quiet");
  });

  it("shows usage and the biggest pods first", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "busy" }));
    const drawer = within(screen.getByRole("complementary", { name: "busy details" }));
    expect(drawer.getByText("15 GiB of 16 GiB")).toBeTruthy();
    expect(drawer.getByText("60 GiB of 100 GiB")).toBeTruthy();
    const pods = drawer.getAllByRole("button", { name: /loki-0|small/ }).map((b) => b.textContent);
    expect(pods[0]).toContain("loki-0");
    fireEvent.click(drawer.getByRole("button", { name: "Drain" }));
    expect(screen.getByTestId("confirm").textContent).toBe("drain busy");
  });

  it("opens a focused node", () => {
    renderPanel();
    act(() => useCluster.setState({ focusRequest: { route: "/nodes", kind: "node", key: "n2" } }));
    expect(screen.getByRole("complementary", { name: "quiet details" })).toBeTruthy();
  });
});
