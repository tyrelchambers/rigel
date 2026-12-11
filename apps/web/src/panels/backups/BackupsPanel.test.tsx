// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/lib/chatHandoff", () => ({ handoffToChat: vi.fn() }));
vi.mock("@/store/yamlViewer", () => ({ viewYaml: vi.fn() }));
vi.mock("@/lib/api", async (orig) => ({ ...(await orig<typeof import("@/lib/api")>()), useCnpgPluginAvailable: () => ({ data: true }) }));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ action }: { action: { kind: string; label: string } | null }) => (action ? <div data-testid="confirm">{`${action.kind}: ${action.label}`}</div> : null),
}));

import BackupsPanel from "./BackupsPanel";
import { useCluster } from "@/store/cluster";

const ago = (h: number) => new Date(Date.now() - h * 3600_000).toISOString();
const backup = (name: string, h: number, phase: string, error?: string) => ({
  metadata: { name, namespace: "data", uid: name, labels: { "cnpg.io/scheduled-backup": "daily" } },
  spec: { cluster: { name: "app-db" }, method: "barmanObjectStore" },
  status: { phase, error, startedAt: ago(h), stoppedAt: phase === "completed" ? ago(h - 0.1) : undefined, destinationPath: "s3://acme-backups/app-db" },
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
      "clusters.postgresql.cnpg.io": { c: { metadata: { name: "app-db", namespace: "data", uid: "c" }, spec: { instances: 1, storage: { size: "10Gi" } }, status: { readyInstances: 1 } } },
      "backups.postgresql.cnpg.io": { a: backup("app-db-new", 2, "failed", "AccessDenied 403"), b: backup("app-db-old", 30, "completed") },
    },
  });
});
afterEach(cleanup);

function renderPanel() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <BackupsPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("BackupsPanel", () => {
  it("groups runs by result with the reason a run failed", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Failed.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("Access denied writing to s3://acme-backups")).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Completed.*1$/, expanded: true })).toBeTruthy();
  });

  it("restores a completed backup into a new database after review", () => {
    renderPanel();
    fireEvent.click(screen.getByText("app-db-old"));
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    expect(screen.getByTestId("confirm").textContent).toBe("applyManifest: Restore app-db from app-db-old into a new database");
  });

  it("re-runs a failed backup from the row", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Back up again app-db-new" }));
    expect(screen.getByTestId("confirm").textContent).toBe("command: Back up app-db");
  });
});
