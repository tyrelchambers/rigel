// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ action }: { action: { kind: string; name: string } | null }) =>
    action ? <div data-testid="confirm">{`${action.kind} ${action.name}`}</div> : null,
}));

import NamespacesPanel from "./NamespacesPanel";
import { useCluster } from "@/store/cluster";

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  useCluster.setState({
    isLoading: false,
    error: null,
    focusRequest: null,
    accessByKind: {},
    namespaceFilter: null,
    resources: {
      namespaces: {
        prod: { metadata: { name: "prod", uid: "n1" } },
        dev: { metadata: { name: "dev", uid: "n2" } },
        "kube-system": { metadata: { name: "kube-system", uid: "n3" } },
      },
      pods: {
        a: {
          metadata: { name: "api-1", namespace: "prod", uid: "p1", creationTimestamp: "2026-06-09T10:00:00Z" },
          spec: { containers: [{ name: "c" }] },
          status: {
            phase: "Running",
            containerStatuses: [{ name: "c", ready: false, restartCount: 7, state: { waiting: { reason: "CrashLoopBackOff" } } }],
          },
        },
      },
      configmaps: { c: { metadata: { name: "cfg", namespace: "prod" } } },
      resourcequotas: {
        q: { metadata: { name: "q", namespace: "prod" }, status: { hard: { pods: "10" }, used: { pods: "8" } } },
      },
    },
  });
});

afterEach(cleanup);

function renderPanel() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <NamespacesPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("NamespacesPanel", () => {
  it("groups namespaces and keeps system ones collapsed", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Needs attention.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Healthy.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^System.*1$/, expanded: false })).toBeTruthy();
    expect(screen.getByText("80% of quota")).toBeTruthy();
  });

  it("shows only a namespace from the row", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Show only dev" }));
    expect(useCluster.getState().namespaceFilter).toBe("dev");
  });

  it("opens the drawer with problems, quota and contents", () => {
    renderPanel();
    fireEvent.click(screen.getByText("prod"));
    expect(screen.getByRole("button", { name: /api-1/ })).toBeTruthy();
    expect(screen.getByText("8 of 10")).toBeTruthy();
    expect(screen.getByRole("button", { name: /ConfigMaps\s*1/ })).toBeTruthy();
  });

  it("creates a namespace through the confirm sheet", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "New" }));
    fireEvent.change(screen.getByLabelText("namespace name"), { target: { value: "staging" } });
    fireEvent.click(screen.getByRole("button", { name: "Create" }));
    expect(screen.getByTestId("confirm").textContent).toBe("createNamespace staging");
  });
});
