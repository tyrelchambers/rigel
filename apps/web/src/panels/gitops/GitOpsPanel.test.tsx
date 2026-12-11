// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/lib/chatHandoff", () => ({ handoffToChat: vi.fn() }));
vi.mock("./SyncDialog", () => ({ SyncDialog: ({ target }: { target: { dep: { name: string } } }) => <div data-testid="sync">{target.dep.name}</div> }));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ action }: { action: { label: string } | null }) => (action ? <div data-testid="confirm">{action.label}</div> : null),
}));
vi.mock("./gitApi", async (orig) => ({
  ...(await orig<typeof import("./gitApi")>()),
  useGitSources: () => ({
    isLoading: false,
    data: [
      {
        name: "acme-infra",
        repoURL: "https://github.com/acme/infra.git",
        branch: "main",
        deployments: [
          { name: "billing", path: "apps/billing", lastSyncedAt: "2026-12-11T10:00:00Z", lastStatus: "error", lastMessage: 'error: unknown field "spec.replica"' },
          { name: "web", path: "apps/web", lastSyncedAt: "2026-12-11T10:00:00Z", lastStatus: "ok", lastSyncedSha: "e4d2a18aaaa" },
        ],
      },
    ],
  }),
}));

import GitOpsPanel from "./GitOpsPanel";
import { useCluster } from "@/store/cluster";

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  useCluster.setState({
    namespaceFilter: null,
    focusRequest: null,
    resources: {
      deployments: {
        a: { metadata: { name: "web-frontend", namespace: "prod", uid: "d1", annotations: { "rigel.dev/source-repo": "web" } }, spec: { replicas: 1 }, status: { replicas: 1, readyReplicas: 1, availableReplicas: 1, updatedReplicas: 1 } },
        b: { metadata: { name: "orphan", namespace: "prod", uid: "d2" }, spec: { replicas: 1 }, status: {} },
      },
      pods: {},
    },
  });
});
afterEach(cleanup);

function renderPanel() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <GitOpsPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("GitOpsPanel", () => {
  it("groups folders by sync and lists workloads no repo owns", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Sync failed.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText('unknown field "spec.replica"')).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Synced.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Not linked to a repo.*1$/, expanded: false })).toBeTruthy();
  });

  it("shows the apps a folder manages and syncs on demand", () => {
    renderPanel();
    fireEvent.click(screen.getByText("acme-infra / web"));
    expect(screen.getByRole("button", { name: /web-frontend.*Deployment, healthy/ })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Unlink web-frontend" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Sync now" }));
    expect(screen.getByTestId("sync").textContent).toBe("web");
  });
});
