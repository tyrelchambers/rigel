import { describe, expect, it } from "vitest";
import type { PersistentVolumeClaim, StorageClass } from "./types";
import { claimFill, claimMounts, summarizeStorage, type StorageContext } from "./storageHealth";

const GIB = 1024 ** 3;
const now = new Date("2026-06-09T12:00:00Z");
const sc = (name: string, extra: Partial<StorageClass> = {}): StorageClass => ({ metadata: { name }, provisioner: "rancher.io/local-path", ...extra });
const pvc = (name: string, phase: string, extra: Partial<NonNullable<PersistentVolumeClaim["spec"]>> = {}, created = "2026-06-09T11:00:00Z"): PersistentVolumeClaim => ({
  metadata: { name, namespace: "prod", uid: name, creationTimestamp: created },
  spec: { storageClassName: "local-path", resources: { requests: { storage: "100Gi" } }, ...extra },
  status: { phase, capacity: phase === "Bound" ? { storage: "100Gi" } : undefined },
});
const ctx = (over: Partial<StorageContext> = {}): StorageContext => ({ classes: [sc("local-path")], mounts: new Map(), usage: new Map(), ...over });
const mounted = new Map([["prod/data", [{ pod: "loki-0", readOnly: false }]]]);

describe("summarizeStorage", () => {
  it("is in use when a pod mounts it, not attached otherwise", () => {
    expect(summarizeStorage({ kind: "pvc", pvc: pvc("data", "Bound") }, ctx({ mounts: mounted }), now).group).toBe("used");
    expect(summarizeStorage({ kind: "pvc", pvc: pvc("data", "Bound") }, ctx(), now).group).toBe("unattached");
  });

  it("flags a claim that's almost full", () => {
    const s = summarizeStorage({ kind: "pvc", pvc: pvc("data", "Bound") }, ctx({ mounts: mounted, usage: new Map([["prod/data", { usedBytes: 93 * GIB, capacityBytes: 500 * GIB }]]) }), now);
    expect(s.group).toBe("attention");
    expect(s.reason).toBe("93% full");
  });

  it("explains a claim no class can serve", () => {
    const s = summarizeStorage({ kind: "pvc", pvc: pvc("uploads", "Pending", { storageClassName: "fast-ssd" }) }, ctx(), now);
    expect(s.group).toBe("attention");
    expect(s.reason).toBe("Waiting 1 hour for a volume, no storage class named fast-ssd");
  });

  it("doesn't flag a claim that waits for its first pod", () => {
    const lazy = ctx({ classes: [sc("local-path", { volumeBindingMode: "WaitForFirstConsumer" })] });
    expect(summarizeStorage({ kind: "pvc", pvc: pvc("data", "Pending") }, lazy, now).group).toBe("unattached");
  });

  it("gives a fresh pending claim a few minutes", () => {
    const s = summarizeStorage({ kind: "pvc", pvc: pvc("data", "Pending", {}, "2026-06-09T11:58:00Z") }, ctx({ mounts: mounted }), now);
    expect(s).toMatchObject({ group: "used", tone: "progressing" });
  });

  it("puts volumes and classes in their own groups", () => {
    expect(summarizeStorage({ kind: "pv", pv: { metadata: { name: "pv" }, status: { phase: "Released" } } }, ctx(), now)).toMatchObject({ group: "volumes", tone: "paused" });
    expect(summarizeStorage({ kind: "class", sc: sc("local-path") }, ctx(), now).group).toBe("classes");
  });
});

describe("claimFill", () => {
  it("measures against the claim size when the kubelet reports the whole disk", () => {
    expect(claimFill(pvc("d", "Bound"), { usedBytes: 50 * GIB, capacityBytes: 500 * GIB })?.fraction).toBe(0.5);
  });
});

describe("claimMounts", () => {
  it("records where each pod mounts a claim", () => {
    const m = claimMounts([
      {
        metadata: { name: "loki-0", namespace: "monitoring", uid: "p" },
        spec: {
          volumes: [{ name: "storage", persistentVolumeClaim: { claimName: "data-loki-0" } }],
          containers: [{ name: "loki", volumeMounts: [{ name: "storage", mountPath: "/data" }] }],
        },
      },
    ]);
    expect(m.get("monitoring/data-loki-0")).toEqual([{ pod: "loki-0", uid: "p", path: "/data", readOnly: false }]);
  });
});
