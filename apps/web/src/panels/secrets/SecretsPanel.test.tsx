// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/lib/chatHandoff", () => ({ handoffToChat: vi.fn() }));
vi.mock("@/store/yamlViewer", () => ({ editYaml: vi.fn(), viewYaml: vi.fn() }));
vi.mock("./SecretEditor", () => ({
  SecretEditor: ({ open, target, seed }: { open: boolean; target: { metadata: { name: string } } | null; seed: { name: string } | null }) =>
    open ? <div data-testid="editor">{target ? `edit ${target.metadata.name}` : `create ${seed?.name ?? ""}`}</div> : null,
}));

import SecretsPanel from "./SecretsPanel";
import { useCluster } from "@/store/cluster";

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  useCluster.setState({
    isLoading: false,
    error: null,
    focusRequest: null,
    namespaceFilter: null,
    accessByKind: {},
    resources: {
      secrets: {
        a: { metadata: { name: "api-secrets", namespace: "prod", uid: "s1" }, type: "Opaque", data: { JWT_SECRET: btoa("hunter2") } },
        b: { metadata: { name: "old-key", namespace: "prod", uid: "s2" }, type: "Opaque", data: { k: btoa("v") } },
      },
      deployments: {
        api: {
          metadata: { name: "api", namespace: "prod", uid: "d1" },
          spec: { template: { spec: { containers: [{ name: "c", envFrom: [{ secretRef: { name: "api-secrets" } }, { secretRef: { name: "db-login" } }] }] } } },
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
        <SecretsPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("SecretsPanel", () => {
  it("groups Secrets by use and surfaces missing ones", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Needs attention.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("api expects it, but it doesn't exist")).toBeTruthy();
    expect(screen.getByRole("button", { name: /^In use.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Not used by anything.*1$/, expanded: true })).toBeTruthy();
  });

  it("keeps values hidden until asked, and never puts them in labels", () => {
    renderPanel();
    fireEvent.click(screen.getByText("api-secrets"));
    expect(screen.queryByText("hunter2")).toBeNull();
    expect(screen.getByRole("button", { name: "Copy JWT_SECRET" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Show values" }));
    expect(screen.getByText("hunter2")).toBeTruthy();
  });

  it("creates a missing Secret with its name filled in", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Create db-login" }));
    expect(screen.getByTestId("editor").textContent).toBe("create db-login");
  });
});
