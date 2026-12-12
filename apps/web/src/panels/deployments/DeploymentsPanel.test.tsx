// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/panels/gitops/gitApi", () => ({ useGitSources: () => ({ data: [] }) }));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ action }: { action: { kind: string; name: string } | null }) =>
    action ? <div data-testid="confirm">{`${action.kind} ${action.name}`}</div> : null,
}));
vi.mock("@/lib/api", async (orig) => ({
  ...(await orig<typeof import("@/lib/api")>()),
  fetchResourceYaml: vi.fn(async () => "kind: Deployment\nspec:\n  replicas: 2\n"),
}));
const goToResource = vi.hoisted(() => vi.fn());
vi.mock("@/lib/resourceNav", async (orig) => ({
  ...(await orig<typeof import("@/lib/resourceNav")>()),
  goToResource,
}));

import DeploymentsPanel from "./DeploymentsPanel";
import { useCluster } from "@/store/cluster";

function deployment(name: string, namespace: string, ready: number, desired: number) {
  return {
    metadata: {
      name,
      namespace,
      uid: `uid-${name}`,
      labels: { team: "platform" },
      annotations: {
        "deployment.kubernetes.io/revision": "2",
        "kubectl.kubernetes.io/last-applied-configuration": '{"kind":"Deployment"}',
      },
    },
    spec: {
      replicas: desired,
      selector: { matchLabels: { app: name } },
      template: { metadata: { labels: { app: name } }, spec: { containers: [{ name, image: `acme/${name}:v2` }] } },
    },
    status: { replicas: desired, readyReplicas: ready, updatedReplicas: desired },
  };
}

function pod(name: string, app: string, ready: boolean) {
  return {
    metadata: { name, namespace: "prod", uid: `uid-${name}`, labels: { app } },
    spec: { nodeName: "node-a", containers: [] },
    status: {
      phase: "Running",
      containerStatuses: [
        ready
          ? { name: app, ready, restartCount: 0 }
          : {
              name: app,
              ready,
              restartCount: 7,
              state: { waiting: { reason: "CrashLoopBackOff" } },
              lastState: { terminated: { reason: "OOMKilled", exitCode: 137 } },
            },
      ],
    },
  };
}

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  goToResource.mockClear();
  useCluster.setState({
    isLoading: false,
    error: null,
    namespaceFilter: null,
    focusRequest: null,
    resources: {
      deployments: { "prod/api": deployment("api", "prod", 1, 2), "data/redis": deployment("redis", "data", 1, 1) },
      pods: { "prod/api-ok": pod("api-ok", "api", true), "prod/api-bad": pod("api-bad", "api", false) },
      replicasets: {
        "prod/api-1": {
          metadata: {
            name: "api-1",
            namespace: "prod",
            annotations: { "deployment.kubernetes.io/revision": "1" },
            ownerReferences: [{ uid: "uid-api" }],
          },
          spec: { template: { spec: { containers: [{ name: "api", image: "acme/api:v1" }] } } },
        },
      },
      services: { "prod/api": { metadata: { name: "api-svc", namespace: "prod" }, spec: { selector: { app: "api" } } } },
    },
  });
});

afterEach(cleanup);

function renderPanel() {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter>
        <DeploymentsPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

function openDrawer(name: string) {
  fireEvent.click(screen.getByRole("button", { name }));
  return within(screen.getByRole("complementary", { name: `${name} details` }));
}

describe("DeploymentsPanel list", () => {
  it("groups deployments by health and hides empty groups", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Needs attention.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Healthy.*1$/, expanded: true })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /^Rolling out/, expanded: true })).toBeNull();
    expect(screen.getByText("1 of 2 pods keeps crashing, last exit OOMKilled")).toBeTruthy();
  });

  it("collapses a section", async () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: /^Healthy/, expanded: true }));
    await waitFor(() => expect(screen.queryByRole("button", { name: "redis" })).toBeNull());
    expect(screen.getByRole("button", { name: "api" })).toBeTruthy();
  });

  it("filters by health", () => {
    renderPanel();
    const filters = within(screen.getByRole("group", { name: "Filter by health" }));
    fireEvent.click(filters.getByRole("button", { name: /Healthy/ }));
    expect(screen.queryByRole("button", { name: "api" })).toBeNull();
    expect(screen.getByRole("button", { name: "redis" })).toBeTruthy();
  });

  it("groups by namespace", () => {
    renderPanel();
    fireEvent.change(screen.getByLabelText("Group by"), { target: { value: "namespace" } });
    expect(screen.getByRole("button", { name: /^prod/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^data/, expanded: true })).toBeTruthy();
  });

  it("confirms a restart from the row", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Restart redis" }));
    expect(screen.getByTestId("confirm").textContent).toBe("restart redis");
    expect(screen.queryByRole("complementary")).toBeNull();
  });

  it("opens the drawer for a focus request", () => {
    useCluster.setState({ focusRequest: { route: "/deployments", kind: "deployment", key: "uid-redis" } });
    renderPanel();
    expect(screen.getByRole("complementary", { name: "redis details" })).toBeTruthy();
  });
});

describe("DeploymentsPanel drawer", () => {
  it("explains the problem and offers the previous version", () => {
    renderPanel();
    const drawer = openDrawer("api");
    expect(drawer.getByText("1 of 2 pods keeps crashing")).toBeTruthy();
    fireEvent.click(drawer.getByRole("button", { name: "Roll back to v1" }));
    expect(screen.getByTestId("confirm").textContent).toBe("rollback api");
  });

  it("shows no problem card for a healthy deployment", () => {
    renderPanel();
    expect(openDrawer("redis").queryByText("Ask Rigel why")).toBeNull();
  });

  it("links each pod", () => {
    renderPanel();
    fireEvent.click(openDrawer("api").getByRole("button", { name: /api-bad/ }));
    expect(goToResource).toHaveBeenCalledWith(expect.anything(), expect.objectContaining({ kind: "pods", uid: "uid-api-bad" }));
  });

  it("starts collapsed and lists related resources by type", () => {
    renderPanel();
    const drawer = openDrawer("api");
    expect(drawer.queryByText("api-svc")).toBeNull();
    fireEvent.click(drawer.getByRole("button", { name: /Related resources/ }));
    expect(drawer.getByText("api-svc")).toBeTruthy();
    expect(drawer.getByText("Service")).toBeTruthy();
  });

  it("names known annotations and reveals JSON values", () => {
    renderPanel();
    const drawer = openDrawer("api");
    fireEvent.click(drawer.getByRole("button", { name: /Annotations/ }));
    expect(drawer.getByText("Last applied configuration")).toBeTruthy();
    fireEvent.click(drawer.getByRole("button", { name: "View JSON" }));
    expect(drawer.getByText('"kind"')).toBeTruthy();
  });

  it("loads the spec when its section opens", async () => {
    renderPanel();
    const drawer = openDrawer("api");
    fireEvent.click(drawer.getByRole("button", { name: /raw spec/ }));
    await waitFor(() => expect(drawer.getByText("replicas:")).toBeTruthy());
  });

  it("closes", () => {
    renderPanel();
    fireEvent.click(openDrawer("api").getByRole("button", { name: "Close details" }));
    expect(screen.queryByRole("complementary")).toBeNull();
  });

  it("closes when its deployment is deleted", () => {
    renderPanel();
    openDrawer("api");
    act(() => useCluster.setState({ resources: {} }));
    expect(screen.queryByRole("complementary")).toBeNull();
  });

  it("offers the remaining actions in the menu", async () => {
    renderPanel();
    fireEvent.click(openDrawer("api").getByRole("button", { name: "More actions" }));
    await waitFor(() => expect(screen.getByRole("menuitem", { name: /Pause rollout/ })).toBeTruthy());
    expect(screen.queryByRole("menuitem", { name: /Roll back/ })).toBeNull();
    fireEvent.click(screen.getByRole("menuitem", { name: /Delete/ }));
    await waitFor(() => expect(screen.getByTestId("confirm").textContent).toBe("deleteWorkload api"));
  });
});
