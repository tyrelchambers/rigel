// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ action }: { action: { kind: string; pod: string } | null }) =>
    action ? <div data-testid="confirm">{`${action.kind} ${action.pod}`}</div> : null,
}));
const metrics = vi.hoisted(() => ({ available: true, history: new Map() }));
vi.mock("@/lib/useMetricsHistory", () => ({ useMetricsHistory: () => metrics }));
const nav = vi.hoisted(() => ({ goToResource: vi.fn(), goToLogs: vi.fn() }));
vi.mock("@/lib/resourceNav", async (orig) => ({ ...(await orig<typeof import("@/lib/resourceNav")>()), ...nav }));

import PodsPanel from "./PodsPanel";
import { useCluster } from "@/store/cluster";

function pod(name: string, namespace: string, node: string, status: object, phase = "Running") {
  return {
    metadata: { name, namespace, uid: `uid-${name}`, labels: { app: "api" }, creationTimestamp: new Date().toISOString() },
    spec: { nodeName: node, containers: [{ name: "app", image: "acme/api:v2", resources: { limits: { memory: "256Mi" } } }] },
    status: { phase, podIP: "10.0.0.1", containerStatuses: [{ name: "app", ready: false, restartCount: 0, ...status }] },
  };
}

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  nav.goToResource.mockClear();
  nav.goToLogs.mockClear();
  metrics.available = true;
  metrics.history = new Map([["prod/api-bad", { cpuSeries: [1, 2], memSeries: [1, 2], cpuNow: 41, memNow: 251 }]]);
  useCluster.setState({
    isLoading: false,
    error: null,
    namespaceFilter: null,
    focusRequest: null,
    resources: {
      pods: {
        a: pod("api-ok", "prod", "node-a", { ready: true }),
        b: pod("api-bad", "prod", "node-b", { restartCount: 7, state: { waiting: { reason: "CrashLoopBackOff" } } }),
        c: pod("backup", "data", "node-a", {}, "Succeeded"),
      },
      deployments: {
        "prod/api": { metadata: { name: "api", namespace: "prod", uid: "uid-dep" }, spec: { selector: { matchLabels: { app: "api" } } } },
      },
      services: { "prod/svc": { metadata: { name: "api-svc", namespace: "prod" }, spec: { selector: { app: "api" } } } },
    },
  });
});

afterEach(cleanup);

function renderPanel() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <PodsPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

function openDrawer(name: string) {
  fireEvent.click(screen.getByRole("button", { name }));
  return within(screen.getByRole("complementary", { name: `${name} details` }));
}

describe("PodsPanel list", () => {
  it("groups pods by health", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Needs attention.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Running.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Finished.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("Keeps crashing")).toBeTruthy();
  });

  it("groups by node", () => {
    renderPanel();
    fireEvent.change(screen.getByLabelText("Group by"), { target: { value: "node" } });
    expect(screen.getByRole("button", { name: /^node-a.*2$/, expanded: true })).toBeTruthy();
  });

  it("filters by node", () => {
    renderPanel();
    fireEvent.change(screen.getByLabelText("Filter by node"), { target: { value: "node-b" } });
    expect(screen.queryByRole("button", { name: "api-ok" })).toBeNull();
    expect(screen.getByRole("button", { name: "api-bad" })).toBeTruthy();
  });

  it("confirms a delete from the row", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Delete api-ok" }));
    expect(screen.getByTestId("confirm").textContent).toBe("deletePod api-ok");
  });

  it("opens a focused pod even when a filter hides it", () => {
    renderPanel();
    fireEvent.change(screen.getByLabelText("Filter by node"), { target: { value: "node-b" } });
    act(() => useCluster.setState({ focusRequest: { route: "/pods", kind: "pod", key: "uid-api-ok" } }));
    expect(screen.getByRole("complementary", { name: "api-ok details" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "api-ok" })).toBeTruthy();
  });
});

describe("PodsPanel drawer", () => {
  it("explains the problem", () => {
    renderPanel();
    expect(openDrawer("api-bad").getByRole("button", { name: "Ask Rigel why" })).toBeTruthy();
  });

  it("shows usage against the memory limit", () => {
    renderPanel();
    expect(openDrawer("api-bad").getByText("251Mi of 256Mi")).toBeTruthy();
  });

  it("hides usage without metrics", () => {
    metrics.available = false;
    renderPanel();
    expect(openDrawer("api-bad").queryByText("Usage")).toBeNull();
  });

  it("links to its deployment and node, and keeps them out of related resources", () => {
    renderPanel();
    const drawer = openDrawer("api-ok");
    fireEvent.click(drawer.getByRole("button", { name: "api" }));
    expect(nav.goToResource).toHaveBeenCalledWith(expect.anything(), expect.objectContaining({ kind: "deployments", name: "api" }));
    fireEvent.click(drawer.getByRole("button", { name: "node-a" }));
    expect(nav.goToResource).toHaveBeenCalledWith(expect.anything(), expect.objectContaining({ kind: "nodes", name: "node-a" }));
    fireEvent.click(drawer.getByRole("button", { name: /Related resources.*1$/ }));
    expect(drawer.getByText("api-svc")).toBeTruthy();
  });

  it("opens logs", () => {
    renderPanel();
    fireEvent.click(openDrawer("api-ok").getByRole("button", { name: "Logs" }));
    expect(nav.goToLogs).toHaveBeenCalledWith(expect.anything(), { kind: "pod", namespace: "prod", name: "api-ok" });
  });
});
