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
vi.mock("./IngressEditor", () => ({
  IngressEditor: ({ target }: { target: { metadata: { name: string } } | null }) =>
    target ? <div data-testid="editor">{target.metadata.name}</div> : null,
}));
const goToResource = vi.hoisted(() => vi.fn());
vi.mock("@/lib/resourceNav", async (orig) => ({ ...(await orig<typeof import("@/lib/resourceNav")>()), goToResource }));

import IngressesPanel from "./IngressesPanel";
import { useCluster } from "@/store/cluster";

function ingress(name: string, namespace: string, host: string, service: string, secretName?: string) {
  return {
    metadata: { name, namespace, uid: `uid-${name}`, annotations: { "cert-manager.io/cluster-issuer": "letsencrypt" } },
    spec: {
      ingressClassName: "nginx",
      rules: [{ host, http: { paths: [{ path: "/", backend: { service: { name: service, port: { number: 80 } } } }] } }],
      tls: secretName ? [{ hosts: [host], secretName }] : undefined,
    },
  };
}

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  goToResource.mockClear();
  window.open = vi.fn();
  useCluster.setState({
    isLoading: false,
    error: null,
    namespaceFilter: null,
    focusRequest: null,
    accessByKind: {},
    resources: {
      ingresses: {
        a: ingress("api", "prod", "api.acme.dev", "api-svc", "api-tls"),
        b: ingress("billing", "data", "billing.acme.dev", "gone"),
      },
      services: {
        a: { metadata: { name: "api-svc", namespace: "prod", uid: "uid-svc" }, spec: { selector: { app: "api" }, ports: [{ port: 80 }] } },
      },
      pods: {
        a: {
          metadata: { name: "api-1", namespace: "prod", uid: "uid-pod", labels: { app: "api" } },
          spec: { containers: [] },
          status: { phase: "Running", containerStatuses: [{ name: "api", ready: true, restartCount: 0 }] },
        },
      },
      secrets: { a: { metadata: { name: "api-tls", namespace: "prod" } } },
      "certificates.cert-manager.io": {
        a: {
          metadata: { name: "api-cert", namespace: "prod", uid: "uid-cert" },
          spec: { secretName: "api-tls", issuerRef: { name: "letsencrypt", kind: "ClusterIssuer" } },
          status: { conditions: [{ type: "Ready", status: "True" }], notAfter: "2999-01-01T00:00:00Z" },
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
        <IngressesPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

function openDrawer(name: string) {
  fireEvent.click(screen.getByRole("button", { name }));
  return within(screen.getByRole("complementary", { name: `${name} details` }));
}

describe("IngressesPanel list", () => {
  it("groups ingresses by health", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Needs attention.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Working.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("Service gone doesn't exist")).toBeTruthy();
    expect(screen.getByText("No HTTPS")).toBeTruthy();
  });

  it("finds an ingress by host", () => {
    renderPanel();
    fireEvent.change(screen.getByLabelText("Search name, host, service"), { target: { value: "billing.acme" } });
    expect(screen.queryByRole("button", { name: "api" })).toBeNull();
    expect(screen.getByRole("button", { name: "billing" })).toBeTruthy();
  });

  it("groups by class", () => {
    renderPanel();
    fireEvent.change(screen.getByLabelText("Group by"), { target: { value: "class" } });
    expect(screen.getByRole("button", { name: /^nginx.*2$/, expanded: true })).toBeTruthy();
  });

  it("opens the site over HTTPS when the ingress has it", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Open site api" }));
    expect(window.open).toHaveBeenCalledWith("https://api.acme.dev/", "_blank", "noreferrer");
    fireEvent.click(screen.getByRole("button", { name: "Open site billing" }));
    expect(window.open).toHaveBeenCalledWith("http://billing.acme.dev/", "_blank", "noreferrer");
  });

  it("opens a focused ingress even when the search hides it", () => {
    renderPanel();
    fireEvent.change(screen.getByLabelText("Search name, host, service"), { target: { value: "billing" } });
    act(() => useCluster.setState({ focusRequest: { route: "/ingresses", kind: "ingress", key: "uid-api" } }));
    expect(screen.getByRole("complementary", { name: "api details" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "api" })).toBeTruthy();
  });
});

describe("IngressesPanel drawer", () => {
  it("links each route to its service", () => {
    renderPanel();
    const drawer = openDrawer("api");
    expect(drawer.getByText("1 of 1 pods ready")).toBeTruthy();
    fireEvent.click(drawer.getByRole("button", { name: /api-svc:80/ }));
    expect(goToResource).toHaveBeenCalledWith(expect.anything(), expect.objectContaining({ kind: "services", uid: "uid-svc" }));
  });

  it("doesn't link a route whose service is missing", () => {
    renderPanel();
    const route = openDrawer("billing").getByRole("button", { name: /gone:80/ }) as HTMLButtonElement;
    expect(route.disabled).toBe(true);
  });

  it("shows the certificate and who issued it", () => {
    renderPanel();
    const drawer = openDrawer("api");
    fireEvent.click(drawer.getByRole("button", { name: "api-cert" }));
    expect(goToResource).toHaveBeenCalledWith(expect.anything(), expect.objectContaining({ kind: "certificates.cert-manager.io", uid: "uid-cert" }));
    expect(drawer.getByText(/letsencrypt/)).toBeTruthy();
  });

  it("lists the pods but not the services already shown", () => {
    renderPanel();
    const drawer = openDrawer("api");
    fireEvent.click(drawer.getByRole("button", { name: /Related resources.*1$/ }));
    expect(drawer.getByText("api-1")).toBeTruthy();
  });

  it("edits", () => {
    renderPanel();
    fireEvent.click(openDrawer("api").getByRole("button", { name: "Edit" }));
    expect(screen.getByTestId("editor").textContent).toBe("api");
  });

  it("confirms a delete", async () => {
    renderPanel();
    fireEvent.click(openDrawer("api").getByRole("button", { name: "More actions" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /Delete/ }));
    expect((await screen.findByTestId("confirm")).textContent).toBe("deleteResource api");
  });
});
