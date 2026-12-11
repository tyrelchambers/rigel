// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/lib/chatHandoff", () => ({ handoffToChat: vi.fn() }));
vi.mock("@/store/yamlViewer", () => ({ viewYaml: vi.fn() }));
vi.mock("@/lib/api", async (orig) => ({ ...(await orig<typeof import("@/lib/api")>()), fetchCertManagerPlugin: () => Promise.resolve(true) }));
vi.mock("@/components/ConfirmSheet", () => ({
  ConfirmSheet: ({ action }: { action: { label: string; args?: string[] } | null }) =>
    action ? <div data-testid="confirm">{`${action.label}: ${action.args?.join(" ")}`}</div> : null,
}));

import CertificatesPanel from "./CertificatesPanel";
import { useCluster } from "@/store/cluster";

const future = new Date(Date.now() + 62 * 86400_000).toISOString();
const soon = new Date(Date.now() + 5 * 86400_000).toISOString();

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  useCluster.setState({
    isLoading: false,
    error: null,
    focusRequest: null,
    namespaceFilter: null,
    accessByKind: {},
    resources: {
      "certificates.cert-manager.io": {
        a: { metadata: { name: "api-tls", namespace: "prod", uid: "c1" }, spec: { dnsNames: ["api.acme.dev", "www.acme.dev"], secretName: "api-tls", issuerRef: { name: "letsencrypt-prod" } }, status: { conditions: [{ type: "Ready", status: "True" }], notAfter: future } },
        b: { metadata: { name: "docs-tls", namespace: "tools", uid: "c2" }, spec: { dnsNames: ["docs.acme.dev"], secretName: "docs-tls", issuerRef: { name: "letsencrypt-prod" } }, status: { conditions: [{ type: "Ready", status: "True" }], notAfter: soon } },
      },
      ingresses: { i: { metadata: { name: "api", namespace: "prod", uid: "i1" }, spec: { tls: [{ secretName: "api-tls" }] } } },
    },
  });
});

afterEach(cleanup);

function renderPanel() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <CertificatesPanel />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("CertificatesPanel", () => {
  it("groups by health with days left", () => {
    renderPanel();
    expect(screen.getByRole("button", { name: /^Needs attention.*1$/, expanded: true })).toBeTruthy();
    expect(screen.getByText("Expires in 5 days and hasn't renewed")).toBeTruthy();
    expect(screen.getByText("api.acme.dev +1")).toBeTruthy();
  });

  it("shows where the certificate is saved and served", () => {
    renderPanel();
    fireEvent.click(screen.getAllByText("api-tls")[0]);
    expect(screen.getByRole("button", { name: /^api$/ })).toBeTruthy();
  });

  it("retries through cmctl after confirming", async () => {
    renderPanel();
    fireEvent.click(await screen.findByRole("button", { name: "Retry docs-tls" }));
    expect(screen.getByTestId("confirm").textContent).toBe("Issue docs-tls again now: cert-manager renew docs-tls -n tools");
  });
});
