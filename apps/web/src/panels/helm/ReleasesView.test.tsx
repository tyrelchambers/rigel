// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { gzipSync, strToU8 } from "fflate";

vi.mock("@/lib/ws", () => ({ subscribe: vi.fn(), unsubscribe: vi.fn() }));
vi.mock("@/lib/chatHandoff", () => ({ handoffToChat: vi.fn() }));

import { ReleasesView } from "./ReleasesView";
import { useCluster } from "@/store/cluster";

const enc = (p: unknown) => {
  let b = "";
  for (const x of gzipSync(strToU8(JSON.stringify(p)))) b += String.fromCharCode(x);
  return btoa(btoa(b));
};
const sec = (v: number, status: string, version: string, updated: string) => ({
  metadata: { name: `sh.helm.release.v1.authentik.v${v}`, namespace: "auth" },
  data: { release: enc({ name: "authentik", namespace: "auth", version: v, info: { status, last_deployed: updated, description: "post-upgrade hooks failed" }, chart: { metadata: { name: "authentik", version } } }) },
});

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  useCluster.setState({
    namespaceFilter: null,
    focusRequest: null,
    resources: { secrets: { a: sec(3, "failed", "2.0.0", new Date(Date.now() - 7200_000).toISOString()), b: sec(2, "deployed", "1.0.0", "2026-01-01T00:00:00Z"), c: sec(1, "superseded", "1.0.0", "2025-12-01T00:00:00Z") } },
  });
});
afterEach(cleanup);

describe("ReleasesView", () => {
  it("flags a failed upgrade and offers the rollback that clears it", () => {
    render(
      <QueryClientProvider client={new QueryClient()}>
        <MemoryRouter>
          <ReleasesView search="" sortValue="name" sortDir="asc" onUpgrade={() => {}} />
        </MemoryRouter>
      </QueryClientProvider>,
    );
    expect(screen.getByText("Upgrade to 2.0.0 failed 2 hours ago, still on 1.0.0")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Roll back authentik" }));
    expect(screen.getByText("Roll back authentik to revision 2?")).toBeTruthy();
  });
});
