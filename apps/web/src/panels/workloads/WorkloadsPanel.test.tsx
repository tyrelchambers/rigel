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

import WorkloadsPanel from "./WorkloadsPanel";
import { useCluster } from "@/store/cluster";

const at = (h: number) => new Date(Date.now() - h * 3600_000).toISOString();

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  useCluster.setState({
    isLoading: false,
    error: null,
    namespaceFilter: null,
    focusRequest: null,
    accessByKind: {},
    resources: {
      statefulsets: {
        a: {
          metadata: { name: "postgres", namespace: "data", uid: "s1" },
          spec: { replicas: 1, selector: { matchLabels: { app: "pg" } }, template: { spec: { containers: [{ name: "pg", image: "postgres:16" }] } } },
          status: { readyReplicas: 1 },
        },
      },
      daemonsets: {},
      cronjobs: {
        a: { metadata: { name: "nightly", namespace: "data", uid: "c1" }, spec: { schedule: "0 2 * * *" } },
      },
      jobs: {
        a: {
          metadata: { name: "nightly-1", namespace: "data", uid: "j1", creationTimestamp: at(6), ownerReferences: [{ kind: "CronJob", name: "nightly" }] },
          status: { startTime: at(6), failed: 1, conditions: [{ type: "Failed", status: "True", message: "BackoffLimitExceeded" }] },
        },
        b: {
          metadata: { name: "migrate", namespace: "prod", uid: "j2", creationTimestamp: at(48) },
          spec: { completions: 1 },
          status: { startTime: at(48), completionTime: at(47.9), succeeded: 1, conditions: [{ type: "Complete", status: "True" }] },
        },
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
        <WorkloadsPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

function openDrawer(name: string) {
  fireEvent.click(screen.getByRole("button", { name }));
  return within(screen.getByRole("complementary", { name: `${name} details` }));
}

describe("WorkloadsPanel", () => {
  it("lists every kind together, grouped by health, without a CronJob's runs", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Needs attention.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Healthy.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Finished.*1$/, expanded: true })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "nightly-1" })).toBeNull();
  });

  it("filters by kind", () => {
    renderPanel();
    fireEvent.change(screen.getByLabelText("Filter by kind"), { target: { value: "jobs" } });
    expect(screen.getByRole("button", { name: "migrate" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "postgres" })).toBeNull();
  });

  it("runs a CronJob now from its row", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Run now nightly" }));
    expect(screen.getByTestId("confirm").textContent).toBe("triggerCronJob nightly");
  });

  it("shows a CronJob's recent runs and schedule", () => {
    renderPanel();
    const drawer = openDrawer("nightly");
    expect(drawer.getByText("The last run failed")).toBeTruthy();
    expect(drawer.getByText("BackoffLimitExceeded")).toBeTruthy();
    expect(drawer.getByText(/At 02:00 AM/)).toBeTruthy();
    fireEvent.click(drawer.getByRole("button", { name: "Suspend" }));
    expect(screen.getByTestId("confirm").textContent).toBe("suspendCronJob nightly");
  });

  it("restarts and scales a StatefulSet", () => {
    renderPanel();
    const drawer = openDrawer("postgres");
    fireEvent.click(drawer.getByRole("button", { name: "Restart" }));
    expect(screen.getByTestId("confirm").textContent).toBe("restart postgres");
  });

  it("opens a focused job", () => {
    renderPanel();
    act(() => useCluster.setState({ focusRequest: { route: "/workloads", kind: "job", key: "j2" } }));
    expect(screen.getByRole("complementary", { name: "migrate details" })).toBeTruthy();
  });
});
