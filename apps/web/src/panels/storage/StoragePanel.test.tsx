// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const GIB = 1024 ** 3;
vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/lib/chatHandoff", () => ({ handoffToChat: vi.fn() }));
vi.mock("@/store/yamlViewer", () => ({ viewYaml: vi.fn() }));
vi.mock("@/lib/api", async (orig) => ({
  ...(await orig<typeof import("@/lib/api")>()),
  useNodeDisk: () => ({
    data: { available: true, items: [{ name: "n1", capacityBytes: 0, usedBytes: 0, availableBytes: 0, volumes: [{ namespace: "monitoring", claim: "data-loki-0", usedBytes: 93 * GIB, capacityBytes: 500 * GIB }] }] },
  }),
}));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ action }: { action: { label: string; args?: string[] } | null }) =>
    action ? <div data-testid="confirm">{`${action.label}: ${action.args?.join(" ")}`}</div> : null,
}));

import StoragePanel from "./StoragePanel";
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
      persistentvolumeclaims: {
        a: {
          metadata: { name: "data-loki-0", namespace: "monitoring", uid: "c1" },
          spec: { storageClassName: "longhorn", volumeName: "pvc-1", resources: { requests: { storage: "100Gi" } } },
          status: { phase: "Bound", capacity: { storage: "100Gi" } },
        },
        b: {
          metadata: { name: "old-data", namespace: "data", uid: "c2" },
          spec: { storageClassName: "longhorn", resources: { requests: { storage: "8Gi" } } },
          status: { phase: "Bound", capacity: { storage: "8Gi" } },
        },
      },
      persistentvolumes: { v: { metadata: { name: "pvc-1", uid: "v1" }, spec: { capacity: { storage: "100Gi" }, claimRef: { namespace: "monitoring", name: "data-loki-0" } }, status: { phase: "Bound" } } },
      storageclasses: { s: { metadata: { name: "longhorn", uid: "s1" }, provisioner: "driver.longhorn.io", allowVolumeExpansion: true } },
      pods: {
        p: {
          metadata: { name: "loki-0", namespace: "monitoring", uid: "p1" },
          spec: { volumes: [{ name: "storage", persistentVolumeClaim: { claimName: "data-loki-0" } }], containers: [{ name: "loki", volumeMounts: [{ name: "storage", mountPath: "/data" }] }] },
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
        <StoragePanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("StoragePanel", () => {
  it("groups claims by health with volumes and classes tucked away", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Needs attention.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("93% full")).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Not attached.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Volumes.*1$/, expanded: false })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Storage classes.*1$/, expanded: false })).toBeTruthy();
    expect(screen.getByText("93 GiB of 100 GiB used")).toBeTruthy();
  });

  it("shows where the claim is mounted", () => {
    renderPanel();
    fireEvent.click(screen.getByText("data-loki-0"));
    expect(screen.getByRole("button", { name: /loki-0.*Mounted at \/data, read and write/ })).toBeTruthy();
  });

  it("expands a claim through a patch the user confirms", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Expand data-loki-0" }));
    expect((screen.getByLabelText("New size in GiB") as HTMLInputElement).value).toBe("150");
    fireEvent.click(screen.getByRole("button", { name: "Expand" }));
    expect(screen.getByTestId("confirm").textContent).toBe(
      'Expand data-loki-0 to 150 GiB: patch pvc data-loki-0 -n monitoring --type merge -p {"spec":{"resources":{"requests":{"storage":"150Gi"}}}}',
    );
  });
});
