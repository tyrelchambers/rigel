// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ action }: { action: { kind: string; name: string } | null }) =>
    action ? <div data-testid="confirm">{`${action.kind} ${action.name}`}</div> : null,
}));
const api = vi.hoisted(() => ({ forwards: [] as object[], stop: vi.fn() }));
vi.mock("@/lib/api", async (orig) => ({
  ...(await orig<typeof import("@/lib/api")>()),
  useForwards: () => ({ data: api.forwards }),
  useStopForward: () => ({ mutate: api.stop, isPending: false }),
}));
const goToResource = vi.hoisted(() => vi.fn());
vi.mock("@/lib/resourceNav", async (orig) => ({ ...(await orig<typeof import("@/lib/resourceNav")>()), goToResource }));

import ServicesPanel from "./ServicesPanel";
import { useCluster } from "@/store/cluster";

const forward = { id: "f1", namespace: "prod", service: "api", targetKind: "svc", localPort: 8080, remotePort: 80, status: "running", createdAt: 0 };

function service(name: string, namespace: string, spec: object = {}) {
  return {
    metadata: { name, namespace, uid: `uid-${name}` },
    spec: { type: "ClusterIP", clusterIP: "10.0.0.1", selector: { app: name }, ports: [{ port: 80, targetPort: 8080 }], ...spec },
  };
}

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  goToResource.mockClear();
  api.stop.mockClear();
  api.forwards = [];
  useCluster.setState({
    isLoading: false,
    error: null,
    namespaceFilter: null,
    focusRequest: null,
    accessByKind: {},
    resources: {
      services: {
        a: service("api", "prod", { ports: [{ name: "http", port: 80 }, { name: "metrics", port: 9090 }, { name: "dns", port: 53, protocol: "UDP" }] }),
        b: service("orphan", "data"),
        c: service("kubernetes", "default", { selector: undefined }),
      },
      pods: {
        a: {
          metadata: { name: "api-1", namespace: "prod", uid: "uid-pod", labels: { app: "api" } },
          spec: { containers: [], nodeName: "node-a" },
          status: { phase: "Running", containerStatuses: [{ name: "api", ready: true, restartCount: 0 }] },
        },
      },
      deployments: {
        a: { metadata: { name: "api", namespace: "prod", uid: "uid-dep" }, spec: { replicas: 1, template: { metadata: { labels: { app: "api" } } } } },
      },
      ingresses: {
        a: {
          metadata: { name: "api", namespace: "prod", uid: "uid-ing" },
          spec: {
            rules: [{ host: "api.acme.dev", http: { paths: [{ backend: { service: { name: "api" } } }] } }],
            tls: [{ hosts: ["api.acme.dev"] }],
          },
        },
      },
    },
  });
});

afterEach(cleanup);

function renderPanel() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <ServicesPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

function openDrawer(name: string) {
  fireEvent.click(screen.getByRole("button", { name }));
  return within(screen.getByRole("complementary", { name: `${name} details` }));
}

describe("ServicesPanel list", () => {
  it("groups services by health", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Needs attention.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Working.*2$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("No pods match its selector")).toBeTruthy();
  });

  it("shows forwarded ports only when there are some", () => {
    renderPanel();
    expect(screen.queryByText("Forwarded ports")).toBeNull();
    cleanup();
    api.forwards = [forward];
    renderPanel();
    expect(screen.getByRole("link", { name: "localhost:8080" }).getAttribute("href")).toBe("http://localhost:8080");
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(api.stop).toHaveBeenCalledWith("f1");
    expect(screen.getByTitle("Forwarding")).toBeTruthy();
  });

  it("opens the forward dialog from the row", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Forward port api" }));
    expect(screen.getByText("svc/api:80")).toBeTruthy();
  });

  it("opens a focused service even when the search hides it", () => {
    renderPanel();
    fireEvent.change(screen.getByLabelText("Search name, port, selector"), { target: { value: "orphan" } });
    act(() => useCluster.setState({ focusRequest: { route: "/services", kind: "service", key: "uid-api" } }));
    expect(screen.getByRole("complementary", { name: "api details" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "api", pressed: true })).toBeTruthy();
  });
});

describe("ServicesPanel drawer", () => {
  it("forwards a specific TCP port", () => {
    renderPanel();
    const drawer = openDrawer("api");
    expect(drawer.queryByRole("button", { name: "Forward port 53" })).toBeNull();
    fireEvent.click(drawer.getByRole("button", { name: "Forward port 9090" }));
    expect(screen.getByText("svc/api:9090")).toBeTruthy();
  });

  it("lists its pods and links to its deployment", () => {
    renderPanel();
    const drawer = openDrawer("api");
    expect(drawer.getByText("1 of 1 ready")).toBeTruthy();
    fireEvent.click(drawer.getByRole("button", { name: /api-1/ }));
    expect(goToResource).toHaveBeenCalledWith(expect.anything(), expect.objectContaining({ kind: "pods", uid: "uid-pod" }));
    fireEvent.click(drawer.getByRole("button", { name: "api" }));
    expect(goToResource).toHaveBeenCalledWith(expect.anything(), expect.objectContaining({ kind: "deployments", uid: "uid-dep" }));
  });

  it("links to the public address of its ingress", () => {
    renderPanel();
    expect(openDrawer("api").getByRole("link", { name: "api.acme.dev" }).getAttribute("href")).toBe("https://api.acme.dev/");
  });

  it("offers the in-cluster name to copy", () => {
    renderPanel();
    expect(openDrawer("api").getByRole("button", { name: "Copy api.prod.svc" })).toBeTruthy();
  });

  it("confirms a delete", async () => {
    renderPanel();
    fireEvent.click(openDrawer("api").getByRole("button", { name: "More actions" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /Delete/ }));
    expect((await screen.findByTestId("confirm")).textContent).toBe("deleteResource api");
  });
});
