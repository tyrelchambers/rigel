// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { analyzeContainer, summarizeWorkload } from "./displayHelper";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ action, notice, onClose }: { action: Record<string, unknown> | null; notice?: string; onClose: () => void }) =>
    action ? (
      <button data-testid="confirm" data-notice={notice} data-action={JSON.stringify(action)} onClick={onClose}>
        {`${action.kind} ${action.name}/${action.container} ${action.requests}`}
      </button>
    ) : null,
}));
vi.mock("./MetricsInstallDialog", () => ({ MetricsInstallDialog: ({ open }: { open: boolean }) => (open ? <div>install dialog</div> : null) }));
vi.mock("./MetricsRemoveDialog", () => ({ MetricsRemoveDialog: ({ open }: { open: boolean }) => (open ? <div>remove dialog</div> : null) }));
const handoffToChat = vi.hoisted(() => vi.fn());
vi.mock("@/lib/chatHandoff", () => ({ handoffToChat }));
const data = vi.hoisted(() => ({ current: {} as Record<string, unknown> }));
vi.mock("./useRightSizing", () => ({ useRightSizing: () => data.current }));

import RightSizingPanel from "./RightSizingPanel";
import { useCluster } from "@/store/cluster";

const MiB = 1024 ** 2;
const GiB = 1024 ** 3;
const ours = { flavor: "VictoriaMetrics", namespace: "monitoring", service: "rigel-metrics", port: 8428 };
const theirs = { flavor: "Prometheus", namespace: "monitoring", service: "prometheus", port: 9090 };

function container(name: string, memRequest: number, memLimit: number, over: { memPeak?: number; hoursCovered?: number } = {}) {
  return analyzeContainer(
    { container: name, cpuRequest: 0.05, cpuLimit: 0.5, memRequest, memLimit },
    { container: name, cpuPeak: 0.1, cpuTypical: 0.05, memPeak: 100 * MiB, memTypical: 80 * MiB, hoursCovered: 720, ...over },
    { margins: { cpu: 1.5, memory: 1.2 }, oomKilled: false },
  );
}

function workload(kind: "deployment" | "statefulset", name: string, namespace: string, containers: ReturnType<typeof container>[], over: object = {}) {
  return summarizeWorkload(
    { kind, name, namespace, replicas: 1, margins: { cpu: 1.5, memory: 1.2 }, marginsSource: "default", linkedSource: null, ...over },
    containers,
  );
}

const reload = vi.fn();
const setChoice = vi.fn();

function setData(over: Record<string, unknown> = {}) {
  data.current = {
    workloads: [
      workload("deployment", "api", "prod", [container("app", 2 * GiB, 4 * GiB)]),
      workload("statefulset", "postgres", "data", [container("db", 100 * MiB, 400 * MiB, { memPeak: 384 * MiB })]),
      workload("deployment", "tidy", "prod", [container("app", 100 * MiB, 400 * MiB)]),
      workload("deployment", "pair", "prod", [container("app", 2 * GiB, 4 * GiB), container("proxy", 100 * MiB, 400 * MiB)]),
    ],
    usage: { available: true, backend: ours, items: [] },
    detecting: false,
    usingBackend: true,
    noBackend: false,
    backends: [ours, theirs],
    choice: { kind: "auto" },
    setChoice,
    reload,
    ...over,
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  setData();
  useCluster.setState({ namespaceFilter: null, resources: {} });
});

afterEach(cleanup);

function renderPanel() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <RightSizingPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

function openDrawer(name: string) {
  fireEvent.click(screen.getByRole("button", { name }));
  return within(screen.getByRole("complementary", { name: `${name} details` }));
}

describe("RightSizingPanel list", () => {
  it("groups workloads by fit and totals what could be freed", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Close to the limit.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Reserving too much.*2$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Right size.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("About 3.8 GiB to free")).toBeTruthy();
  });

  it("respects the namespace filter", () => {
    useCluster.setState({ namespaceFilter: "data" });
    renderPanel();
    expect(screen.queryByRole("button", { name: "api" })).toBeNull();
    expect(screen.getByRole("button", { name: "postgres" })).toBeTruthy();
  });

  it("applies from the row only when there is one container to change", () => {
    renderPanel();
    expect(screen.queryByRole("button", { name: "Apply suggestion pair" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Apply suggestion tidy" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Apply suggestion api" }));
    expect(screen.getByTestId("confirm").textContent).toBe("setResources api/app memory=80Mi");
    expect(screen.getByTestId("confirm").dataset.notice).toBe("Every pod in api restarts with the new settings.");
  });

  it("doesn't refetch usage after a resize is confirmed or cancelled", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Apply suggestion api" }));
    fireEvent.click(screen.getByTestId("confirm"));
    expect(reload).not.toHaveBeenCalled();
  });
});

describe("RightSizingPanel drawer", () => {
  it("shows usage, what it is based on and the suggestion", () => {
    renderPanel();
    const drawer = openDrawer("api");
    expect(drawer.getByText("Deployment, based on 30 days of usage")).toBeTruthy();
    const row = drawer.getByRole("rowheader", { name: "Memory reserved" }).closest("tr")!;
    expect(within(row).getAllByRole("cell").map((c) => c.textContent)).toEqual(["2.0 GiB", "80 MiB"]);
    const limit = drawer.getByRole("rowheader", { name: "Memory limit" }).closest("tr")!;
    expect(within(limit).getAllByRole("cell").map((c) => c.textContent)).toEqual(["4.0 GiB", "No change"]);
    fireEvent.click(drawer.getByRole("button", { name: "Apply" }));
    expect(screen.getByTestId("confirm").textContent).toContain("setResources api/app");
  });

  it("gives each container its own suggestion", () => {
    renderPanel();
    const drawer = openDrawer("pair");
    expect(drawer.getByText("app suggestion")).toBeTruthy();
    expect(drawer.getByText("proxy suggestion")).toBeTruthy();
    expect(drawer.getByText(/Nothing to change/)).toBeTruthy();
    fireEvent.click(drawer.getByRole("button", { name: "Apply" }));
    expect(screen.getByTestId("confirm").textContent).toContain("setResources pair/app");
  });

  it("makes no suggestion until there is enough data", () => {
    setData({ workloads: [workload("deployment", "new", "prod", [container("app", 100 * MiB, 400 * MiB, { hoursCovered: 6 })])] });
    renderPanel();
    expect(screen.getByText("Suggestions need 24 hours of usage")).toBeTruthy();
    expect(openDrawer("new").queryByRole("button", { name: "Apply" })).toBeNull();
  });

  it("asks Rigel with the findings", () => {
    renderPanel();
    fireEvent.click(openDrawer("postgres").getByRole("button", { name: "Ask Rigel why" }));
    expect(handoffToChat).toHaveBeenCalledWith(expect.stringContaining("container db: close to the limit."));
  });

  it("opens a pull request instead for a GitOps-linked workload", () => {
    setData({ workloads: [workload("deployment", "linked", "prod", [container("app", 2 * GiB, 4 * GiB)], { linkedSource: "infra" })] });
    renderPanel();
    fireEvent.click(openDrawer("linked").getByRole("button", { name: "Open pull request" }));
    const confirm = screen.getByTestId("confirm");
    expect(JSON.parse(confirm.dataset.action!)).toMatchObject({
      kind: "proposeRepoFix",
      source: "infra",
      name: "linked",
      resourceKind: "deployment",
      edit: { op: "setResources", container: "app", requests: { memory: "80Mi" } },
    });
    expect(confirm.dataset.notice).toContain("Once the pull request is merged and synced");
  });

  it("warns when an autoscaler scales on the reservation being changed", () => {
    useCluster.setState({
      resources: {
        horizontalpodautoscalers: {
          a: {
            metadata: { namespace: "prod" },
            spec: {
              scaleTargetRef: { kind: "Deployment", name: "api" },
              metrics: [{ type: "Resource", resource: { name: "memory", target: { type: "Utilization" } } }],
            },
          },
        },
      },
    });
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Apply suggestion api" }));
    expect(screen.getByTestId("confirm").dataset.notice).toContain("api scales on memory use");
  });

  it("sets safety margins for the app or its namespace", () => {
    renderPanel();
    fireEvent.click(openDrawer("api").getByRole("button", { name: "Change" }));
    fireEvent.change(screen.getByRole("spinbutton", { name: /Memory/ }), { target: { value: "2" } });
    fireEvent.click(screen.getByRole("button", { name: "Everything in prod" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(JSON.parse(screen.getByTestId("confirm").dataset.action!)).toMatchObject({
      kind: "annotate",
      resourceKind: "namespace",
      name: "prod",
      annotations: { "rigel.dev/cpu-margin": "1.5", "rigel.dev/memory-margin": "2" },
    });
  });
});

describe("RightSizingPanel data source", () => {
  const open = () => fireEvent.click(screen.getByRole("button", { name: "Data source" }));

  it("switches source", async () => {
    renderPanel();
    open();
    fireEvent.click(await screen.findByRole("menuitem", { name: /prometheus in monitoring/ }));
    expect(setChoice).toHaveBeenCalledWith({ kind: "prometheus", ...theirs });
  });

  it("offers to remove only the source Rigel installed", async () => {
    renderPanel();
    open();
    expect(await screen.findByRole("menuitem", { name: "Remove VictoriaMetrics…" })).toBeTruthy();
    cleanup();
    setData({ usage: { available: true, backend: theirs, items: [] } });
    renderPanel();
    open();
    expect(await screen.findByRole("menuitem", { name: "Set up a data source…" })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: /^Remove/ })).toBeNull();
  });

  it("offers setup when there is no source", () => {
    setData({ usingBackend: false, noBackend: true, usage: null, backends: [], workloads: [] });
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Set up a data source" }));
    expect(screen.getByText("install dialog")).toBeTruthy();
  });
});
