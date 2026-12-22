import { describe, expect, test } from "vitest";
import { CircuitBreaker, operatorManagedPodReason } from "./guardrails.js";

const HOUR = 3_600_000;

describe("CircuitBreaker", () => {
  const cfg = { maxPerResourcePerHour: 2, maxPerNight: 5, maxAttemptsPerIncident: 3, windowMs: 24 * HOUR };

  test("allows the first action for a resource", () => {
    const cb = new CircuitBreaker(cfg);
    expect(cb.canAct("fp1", "default/memos", 1000).allowed).toBe(true);
  });

  test("blocks once the per-resource hourly cap is hit", () => {
    const cb = new CircuitBreaker(cfg);
    cb.record("fp1", "default/memos", 0);
    cb.record("fp2", "default/memos", 10);
    const verdict = cb.canAct("fp3", "default/memos", 20);
    expect(verdict.allowed).toBe(false);
    expect(verdict.reason).toMatch(/resource/i);
  });

  test("lets a resource act again after its actions age out of the hour window", () => {
    const cb = new CircuitBreaker(cfg);
    cb.record("fp1", "default/memos", 0);
    cb.record("fp2", "default/memos", 10);
    expect(cb.canAct("fp3", "default/memos", HOUR + 1).allowed).toBe(true);
  });

  test("blocks repeated attempts on the same incident after K tries (anti-thrash)", () => {
    const cb = new CircuitBreaker({ ...cfg, maxPerResourcePerHour: 99 });
    cb.record("loop", "default/api", 0);
    cb.record("loop", "default/api", 1);
    cb.record("loop", "default/api", 2);
    const verdict = cb.canAct("loop", "default/api", 3);
    expect(verdict.allowed).toBe(false);
    expect(verdict.reason).toMatch(/attempt|incident|repeat/i);
  });

  test("blocks once the nightly total cap is hit across all resources", () => {
    const cb = new CircuitBreaker({ ...cfg, maxPerResourcePerHour: 99, maxAttemptsPerIncident: 99 });
    for (let i = 0; i < 5; i++) cb.record(`fp${i}`, `default/r${i}`, i);
    expect(cb.canAct("fpX", "default/rX", 6).allowed).toBe(false);
    expect(cb.canAct("fpX", "default/rX", 6).reason).toMatch(/night|total|cap/i);
  });
});

describe("operatorManagedPodReason", () => {
  const owned = (apiVersion: string, kind: string) => ({ metadata: { name: "p", ownerReferences: [{ apiVersion, kind, name: "owner" }] } });

  test("blocks pods owned by a custom resource", () => {
    expect(operatorManagedPodReason(owned("postgresql.cnpg.io/v1", "Cluster"))).toContain("Cluster owner");
  });

  test("allows pods owned by built-in controllers or nothing", () => {
    expect(operatorManagedPodReason(owned("apps/v1", "ReplicaSet"))).toBeNull();
    expect(operatorManagedPodReason(owned("apps/v1", "StatefulSet"))).toBeNull();
    expect(operatorManagedPodReason(owned("batch/v1", "Job"))).toBeNull();
    expect(operatorManagedPodReason({ metadata: { name: "bare" } })).toBeNull();
  });
});
