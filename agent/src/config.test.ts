import { afterEach, describe, expect, test, vi } from "vitest";
import { loadConfig, resolveFixRunnerImage, resolveModelEnv, type Config } from "./config.js";
import type { KubectlResult } from "./kubectl.js";

const ok = (stdout: string): KubectlResult => ({ stdout, stderr: "", code: 0 });
const fail = (): KubectlResult => ({ stdout: "", stderr: "forbidden", code: 1 });

// resolveFixRunnerImage reads only stateNamespace + fixRunnerImage; the rest of
// Config is irrelevant here, so cast a minimal object.
function cfg(over: Partial<Config> = {}): Config {
  return { stateNamespace: "default", fixRunnerImage: "ghcr.io/me/rigel-assistant:env-default", ...over } as Config;
}

describe("loadConfig — entitlement fields", () => {
  afterEach(() => vi.unstubAllEnvs());

  test("defaults: empty token, api.rigel.run endpoint, 12h check, 30d grace", () => {
    vi.stubEnv("RIGEL_AGENT_TOKEN", "");
    vi.stubEnv("RIGEL_ENTITLEMENT_ENDPOINT", "");
    const c = loadConfig();
    expect(c.agentToken).toBe("");
    expect(c.entitlementEndpoint).toBe("https://api.rigel.run");
    expect(c.entitlementCheckMs).toBe(12 * 60 * 60 * 1000);
    expect(c.entitlementGraceMs).toBe(30 * 24 * 60 * 60 * 1000);
  });

  test("reads RIGEL_AGENT_TOKEN and RIGEL_ENTITLEMENT_ENDPOINT from env", () => {
    vi.stubEnv("RIGEL_AGENT_TOKEN", "tok-abc");
    vi.stubEnv("RIGEL_ENTITLEMENT_ENDPOINT", "https://api.example.test");
    const c = loadConfig();
    expect(c.agentToken).toBe("tok-abc");
    expect(c.entitlementEndpoint).toBe("https://api.example.test");
  });
});

describe("resolveFixRunnerImage", () => {
  test("returns the agent's OWN running image from the pod self-lookup", async () => {
    const kubectl = vi.fn(async () => ok("ghcr.io/me/rigel-assistant:sha-abc123"));
    const log = vi.fn();
    const image = await resolveFixRunnerImage(cfg(), { kubectl, hostname: "rigel-assistant-7d9f-xyz", log });
    expect(image).toBe("ghcr.io/me/rigel-assistant:sha-abc123");
    // It looked up its own pod by HOSTNAME in the state namespace.
    expect(kubectl).toHaveBeenCalledWith([
      "get", "pod", "rigel-assistant-7d9f-xyz", "-n", "default", "-o", "jsonpath={.spec.containers[0].image}",
    ]);
    expect(log).not.toHaveBeenCalled();
  });

  test("falls back to the env image when HOSTNAME is unset (and logs)", async () => {
    const kubectl = vi.fn();
    const log = vi.fn();
    const image = await resolveFixRunnerImage(cfg(), { kubectl, hostname: undefined, log });
    expect(image).toBe("ghcr.io/me/rigel-assistant:env-default");
    expect(kubectl).not.toHaveBeenCalled();
    expect(log).toHaveBeenCalledOnce();
  });

  test("falls back to the env image when the self-lookup fails (non-zero exit)", async () => {
    const kubectl = vi.fn(async () => fail());
    const log = vi.fn();
    const image = await resolveFixRunnerImage(cfg(), { kubectl, hostname: "pod", log });
    expect(image).toBe("ghcr.io/me/rigel-assistant:env-default");
    expect(log).toHaveBeenCalledOnce();
  });

  test("falls back to the env image when the lookup returns an empty image", async () => {
    const kubectl = vi.fn(async () => ok("   "));
    const log = vi.fn();
    const image = await resolveFixRunnerImage(cfg(), { kubectl, hostname: "pod", log });
    expect(image).toBe("ghcr.io/me/rigel-assistant:env-default");
    expect(log).toHaveBeenCalledOnce();
  });

  test("falls back to the env image when kubectl THROWS (spawn error)", async () => {
    const kubectl = vi.fn(async () => { throw new Error("spawn kubectl ENOENT"); });
    const log = vi.fn();
    const image = await resolveFixRunnerImage(cfg(), { kubectl, hostname: "pod", log });
    expect(image).toBe("ghcr.io/me/rigel-assistant:env-default");
    expect(log).toHaveBeenCalledOnce();
  });
});

describe("resolveModelEnv", () => {
  test("keeps only the agent's model credentials, by reference", async () => {
    const key = { name: "ANTHROPIC_API_KEY", valueFrom: { secretKeyRef: { name: "mine", key: "k" } } };
    const kubectl = vi.fn(async () => ok(JSON.stringify([key, { name: "RIGEL_AGENT_TOKEN", value: "x" }])));
    expect(await resolveModelEnv(cfg(), { kubectl, hostname: "pod", log: vi.fn() })).toEqual([key]);
    expect(await resolveModelEnv(cfg(), { kubectl: async () => fail(), hostname: "pod", log: vi.fn() })).toEqual([]);
  });
});
