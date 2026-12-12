import { describe, it, expect } from "vitest";
import { shouldAutoOpenOnboarding } from "./shouldAutoOpen";

const KIND = { name: "kind-dev", cluster: "kind-dev", server: "https://127.0.0.1:6443", active: true };

describe("shouldAutoOpenOnboarding", () => {
  it("waits until contexts have loaded", () => {
    expect(shouldAutoOpenOnboarding({ contexts: undefined })).toBe(false);
  });

  it("opens when no cluster is attached", () => {
    expect(shouldAutoOpenOnboarding({ contexts: [] })).toBe(true);
  });

  it("stays shut when a cluster is already attached", () => {
    expect(shouldAutoOpenOnboarding({ contexts: [KIND] })).toBe(false);
  });
});
