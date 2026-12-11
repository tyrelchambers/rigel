// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/lib/chatHandoff", () => ({ handoffToChat: vi.fn() }));

import ConnectivityPanel from "./ConnectivityPanel";
import { useCluster } from "@/store/cluster";

const ready = { phase: "Running", containerStatuses: [{ name: "c", ready: true, restartCount: 0 }] };

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  useCluster.setState({
    isLoading: false,
    error: null,
    namespaceFilter: null,
    resources: {
      ingresses: {
        i: {
          metadata: { name: "billing", namespace: "prod", uid: "i" },
          spec: {
            ingressClassName: "nginx",
            tls: [{ hosts: ["billing.acme.dev"], secretName: "billing-tls" }],
            rules: [
              {
                host: "billing.acme.dev",
                http: {
                  paths: [
                    { path: "/", backend: { service: { name: "billing-api", port: { number: 8080 } } } },
                    { path: "/webhooks", backend: { service: { name: "billing-hooks", port: { number: 80 } } } },
                  ],
                },
              },
            ],
          },
        },
      },
      services: { h: { metadata: { name: "billing-hooks", namespace: "prod", uid: "s" }, spec: { type: "ClusterIP", selector: { app: "hooks" } } } },
      pods: { p: { metadata: { name: "hooks-1", namespace: "prod", uid: "p", labels: { app: "hooks" } }, spec: { containers: [{ name: "c" }] }, status: ready } },
    },
  });
});
afterEach(cleanup);

function renderPanel() {
  return render(
    <MemoryRouter>
      <ConnectivityPanel />
    </MemoryRouter>,
  );
}

describe("ConnectivityPanel", () => {
  it("separates what's broken for visitors from what works", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Broken for visitors.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("Points to service billing-api, which doesn't exist")).toBeTruthy();
    expect(screen.getByRole("button", { name: /^Working.*1$/, expanded: true })).toBeTruthy();
  });

  it("traces the path and lists other routes on the host", () => {
    renderPanel();
    fireEvent.click(screen.getAllByText("billing.acme.dev")[0]);
    expect(screen.getByText("https://billing.acme.dev")).toBeTruthy();
    expect(screen.getByText("billing-api:8080 doesn't exist")).toBeTruthy();
    expect(screen.getByText("The ingress sends traffic to service billing-api, which doesn't exist in prod. The closest match is billing-hooks.")).toBeTruthy();
    expect(screen.getByRole("button", { name: /\/webhooks.*billing-hooks:80, 1 of 1 ready/ })).toBeTruthy();
  });
});
