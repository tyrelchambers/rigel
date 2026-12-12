// @vitest-environment jsdom
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/lib/chatHandoff", () => ({ handoffToChat: vi.fn() }));
vi.mock("@/shell/NamespaceBar", () => ({ NamespaceSelector: () => null }));
vi.mock("@/store/yamlViewer", () => ({ editYaml: vi.fn(), viewYaml: vi.fn() }));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ open, action }: { open: boolean; action: { label?: string } | null }) =>
    open ? <div data-testid="confirm">{action?.label}</div> : null,
}));

const state: {
  resources: Record<string, Record<string, unknown>>;
  isLoading: boolean;
  error: string | null;
  namespaceFilter: string | null;
} = { resources: {}, isLoading: false, error: null, namespaceFilter: null };

vi.mock("@/store/cluster", () => ({
  useCluster: (sel: (s: typeof state) => unknown) => sel(state),
  filterByNamespace: (slice: Record<string, unknown> | undefined, ns: string | null) => {
    const all = Object.values(slice ?? {});
    if (ns == null) return all;
    return all.filter((o) => {
      const n = (o as { metadata?: { namespace?: string } })?.metadata?.namespace;
      return n === undefined || n === ns;
    });
  },
}));

import RbacPanel from "./RbacPanel";

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ resources: [], groups: [] }))));
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function renderPanel() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <MemoryRouter>
      <QueryClientProvider client={qc}>
        <RbacPanel />
      </QueryClientProvider>
    </MemoryRouter>,
  );
}

function setResources(r: Record<string, Record<string, unknown>>) {
  state.resources = {
    roles: {},
    clusterroles: {},
    rolebindings: {},
    clusterrolebindings: {},
    ...r,
  };
}

test("renders the subject derived from a binding", () => {
  setResources({
    rolebindings: {
      "1": {
        metadata: { name: "b1", namespace: "default", uid: "1" },
        roleRef: { kind: "Role", name: "reader" },
        subjects: [{ kind: "ServiceAccount", name: "rigel-agent", namespace: "default" }],
      },
    },
    roles: {
      "2": {
        metadata: { name: "reader", namespace: "default", uid: "2" },
        rules: [{ verbs: ["get"], resources: ["pods"] }],
      },
    },
  });
  renderPanel();
  expect(screen.getByText("Access")).toBeTruthy();
  expect(screen.getByRole("button", { name: /^Read only.*1$/, expanded: true })).toBeTruthy();
  expect(screen.getAllByText("rigel-agent").length).toBeGreaterThan(0);
});

// A namespaced RoleBinding can reference a ClusterRole; its rules must still
// resolve, or the subject's access silently under-reports.
test("a RoleBinding to a ClusterRole resolves its rules and flags full access", () => {
  setResources({
    rolebindings: {
      "1": {
        metadata: { name: "grant-admin", namespace: "default", uid: "1" },
        roleRef: { kind: "ClusterRole", name: "admin" },
        subjects: [{ kind: "ServiceAccount", name: "app", namespace: "default" }],
      },
    },
    clusterroles: {
      "2": {
        metadata: { name: "admin", uid: "2" },
        rules: [{ apiGroups: ["*"], resources: ["*"], verbs: ["*"] }],
      },
    },
  });
  renderPanel();
  expect(screen.getByRole("button", { name: /^Can change anything.*1$/, expanded: true })).toBeTruthy();
  fireEvent.click(screen.getByText("app"));
  expect(screen.getByText("Binding in default to admin")).toBeTruthy();
  expect(screen.getByText("Grant itself more access")).toBeTruthy();
});

test("deleting a role opens the confirm sheet", () => {
  setResources({
    clusterroles: {
      "2": { metadata: { name: "admin", uid: "2" }, rules: [{ verbs: ["*"], resources: ["*"] }] },
    },
    clusterrolebindings: {
      "1": {
        metadata: { name: "cadmin", uid: "1" },
        roleRef: { kind: "ClusterRole", name: "admin" },
        subjects: [{ kind: "Group", name: "system:masters" }],
      },
    },
  });
  renderPanel();
  fireEvent.change(screen.getByRole("combobox", { name: "Show" }), { target: { value: "roles" } });
  fireEvent.click(screen.getByRole("button", { name: "Delete role" }));
  expect(screen.getByTestId("confirm").textContent).toContain("Delete clusterrole admin");
});

test("editing a role opens the RoleEditor and applying opens the confirm sheet", () => {
  setResources({
    clusterroles: {
      "2": { metadata: { name: "admin", uid: "2" }, rules: [{ apiGroups: ["*"], resources: ["*"], verbs: ["*"] }] },
    },
  });
  renderPanel();
  fireEvent.change(screen.getByRole("combobox", { name: "Show" }), { target: { value: "roles" } });
  fireEvent.click(screen.getByRole("button", { name: "Edit role" }));
  // RoleEditor mounted
  expect(screen.getByText(/Edit role · admin/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /^Apply$/ }));
  expect(screen.getByTestId("confirm").textContent).toContain("Apply ClusterRole admin");
});

test("editing a binding opens the BindingEditor and applies", () => {
  setResources({
    rolebindings: {
      "1": {
        metadata: { name: "b1", namespace: "default", uid: "1" },
        roleRef: { kind: "ClusterRole", name: "admin" },
        subjects: [{ kind: "ServiceAccount", name: "app", namespace: "default" }],
      },
    },
    clusterroles: { "2": { metadata: { name: "admin", uid: "2" }, rules: [{ verbs: ["*"], resources: ["*"] }] } },
  });
  renderPanel();
  fireEvent.click(screen.getByText("app"));
  fireEvent.click(screen.getByRole("button", { name: "Edit b1" }));
  expect(screen.getByText(/Edit binding · b1/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /^Apply$/ }));
  expect(screen.getByTestId("confirm").textContent).toContain("Apply RoleBinding b1");
});

test("New menu creates a role", () => {
  setResources({});
  renderPanel();
  fireEvent.click(screen.getByRole("button", { name: "New RBAC object" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "ClusterRole" }));
  expect(screen.getByText("New role")).toBeTruthy();
});
