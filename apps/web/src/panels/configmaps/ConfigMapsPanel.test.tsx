// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/lib/chatHandoff", () => ({ handoffToChat: vi.fn() }));
vi.mock("@/store/yamlViewer", () => ({ editYaml: vi.fn(), viewYaml: vi.fn() }));
vi.mock("./ConfigMapEditor", () => ({
  ConfigMapEditor: ({ open, target, seed }: { open: boolean; target: { metadata: { name: string } } | null; seed: { name: string } | null }) =>
    open ? <div data-testid="editor">{target ? `edit ${target.metadata.name}` : `create ${seed?.name ?? ""}`}</div> : null,
}));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ action, notice }: { action: { kind: string; name: string } | null; notice?: string | null }) =>
    action ? <div data-testid="confirm">{`${action.kind} ${action.name}${notice ? ` — ${notice}` : ""}`}</div> : null,
}));

import ConfigMapsPanel from "./ConfigMapsPanel";
import { useCluster } from "@/store/cluster";

const deployment = (name: string, spec: Record<string, unknown>) => ({
  metadata: { name, namespace: "prod", uid: `d-${name}` },
  spec: { template: { spec: { containers: [{ name: "c", ...spec }] } } },
});

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  useCluster.setState({
    isLoading: false,
    error: null,
    focusRequest: null,
    namespaceFilter: null,
    accessByKind: {},
    resources: {
      configmaps: {
        a: { metadata: { name: "api-config", namespace: "prod", uid: "c1" }, data: { LOG_LEVEL: "info", "routes.yaml": "a: 1\nb: 2\n" } },
        b: { metadata: { name: "old-settings", namespace: "prod", uid: "c2" }, data: { x: "1" } },
        c: { metadata: { name: "kube-root-ca.crt", namespace: "prod", uid: "c3" }, data: { "ca.crt": "pem" } },
      },
      deployments: {
        api: deployment("api", { envFrom: [{ configMapRef: { name: "api-config" } }] }),
        worker: deployment("worker", { env: [{ name: "F", valueFrom: { configMapKeyRef: { name: "billing-flags", key: "f" } } }] }),
      },
    },
  });
});

afterEach(cleanup);

function renderPanel() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <ConfigMapsPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("ConfigMapsPanel", () => {
  it("groups by use, including ConfigMaps pods need but can't find", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Missing but needed.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("worker expects it, but it doesn't exist")).toBeTruthy();
    expect(screen.getByRole("button", { name: /^In use.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("Used by api")).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Not used by anything.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^System.*1$/, expanded: false })).toBeTruthy();
  });

  it("creates a missing ConfigMap with its name filled in", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Create billing-flags" }));
    expect(screen.getByTestId("editor").textContent).toBe("create billing-flags");
  });

  it("shows keys, consumers and restart advice in the drawer", () => {
    renderPanel();
    fireEvent.click(screen.getByText("api-config"));
    expect(screen.getByText("info")).toBeTruthy();
    expect(screen.getByText("2 lines")).toBeTruthy();
    expect(screen.getByRole("button", { name: /api.*Deployment, as environment variables/ })).toBeTruthy();
    expect(screen.getByText(/Restart api after saving/)).toBeTruthy();
  });

  it("warns who still reads a ConfigMap before deleting it", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "More actions for api-config" }));
    fireEvent.click(screen.getByRole("menuitem", { name: /Delete/ }));
    expect(screen.getByTestId("confirm").textContent).toBe("deleteResource api-config — api reads it and won't start again without it.");
  });

  it("shows the no-access notice when the list is empty and forbidden", () => {
    useCluster.setState({ resources: { configmaps: {} }, accessByKind: { configmaps: { status: "forbidden" } } as never });
    renderPanel();
    expect(screen.getByText("No access to configmaps.")).toBeTruthy();
  });
});
