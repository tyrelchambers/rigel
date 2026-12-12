import { describe, expect, test } from "vitest";
import type {
  PersistentVolumeClaim,
  PersistentVolume,
  StorageClass,
} from "./types";
import { isDefaultStorageClass, claimRef, matchesSearch, matchesStorage } from "./storageDisplay";

function pvc(overrides: Partial<PersistentVolumeClaim> = {}): PersistentVolumeClaim {
  return {
    metadata: { name: "claim", namespace: "default", uid: "u1", ...overrides.metadata },
    spec: overrides.spec,
    status: overrides.status,
  };
}

function pv(overrides: Partial<PersistentVolume> = {}): PersistentVolume {
  return {
    metadata: { name: "vol", uid: "u1", ...overrides.metadata },
    spec: overrides.spec,
    status: overrides.status,
  };
}

function sc(overrides: Partial<StorageClass> = {}): StorageClass {
  return {
    metadata: { name: "sc", uid: "u1", ...overrides.metadata },
    provisioner: overrides.provisioner,
    reclaimPolicy: overrides.reclaimPolicy,
    volumeBindingMode: overrides.volumeBindingMode,
    allowVolumeExpansion: overrides.allowVolumeExpansion,
  };
}

describe("isDefaultStorageClass", () => {
  test('true only when annotation == "true"', () => {
    expect(
      isDefaultStorageClass(
        sc({
          metadata: {
            name: "fast",
            annotations: { "storageclass.kubernetes.io/is-default-class": "true" },
          },
        }),
      ),
    ).toBe(true);
  });
  test('false when annotation is "false"', () => {
    expect(
      isDefaultStorageClass(
        sc({
          metadata: {
            name: "fast",
            annotations: { "storageclass.kubernetes.io/is-default-class": "false" },
          },
        }),
      ),
    ).toBe(false);
  });
  test("false when annotation missing", () => {
    expect(isDefaultStorageClass(sc())).toBe(false);
    expect(isDefaultStorageClass(sc({ metadata: { name: "x", annotations: {} } }))).toBe(false);
  });
});

describe("claimRef", () => {
  test("formats namespace/name", () => {
    expect(claimRef(pv({ spec: { claimRef: { namespace: "shop", name: "data" } } }))).toBe(
      "shop/data",
    );
  });
  test("defaults namespace to 'default' when missing", () => {
    expect(claimRef(pv({ spec: { claimRef: { name: "data" } } }))).toBe("default/data");
  });
  test("null when no claimRef", () => {
    expect(claimRef(pv())).toBeNull();
    expect(claimRef(pv({ spec: {} }))).toBeNull();
  });
  test("null when claimRef has no name", () => {
    expect(claimRef(pv({ spec: { claimRef: { namespace: "shop" } } }))).toBeNull();
  });
});

describe("matchesSearch", () => {
  test("blank/whitespace query matches all", () => {
    expect(matchesSearch(["foo"], "")).toBe(true);
    expect(matchesSearch(["foo"], "   ")).toBe(true);
  });
  test("case-insensitive substring on joined haystack", () => {
    expect(matchesSearch(["Frontend", "shop"], "FRONT")).toBe(true);
    expect(matchesSearch(["Frontend", "shop"], "shop")).toBe(true);
  });
  test("skips undefined and null fields", () => {
    expect(matchesSearch([undefined, "bar", null], "bar")).toBe(true);
    expect(matchesSearch([undefined, null], "bar")).toBe(false);
  });
  test("no match returns false", () => {
    expect(matchesSearch(["foo", "bar"], "zzz")).toBe(false);
  });
});

describe("matchesStorage: claims", () => {
  const claim = pvc({
    metadata: { name: "data-postgres-0", namespace: "shop", uid: "u1" },
    spec: { storageClassName: "fast-ssd", volumeName: "pvc-abc123" },
    status: { phase: "Bound" },
  });
  test("matches name / namespace / storageClass / volumeName / phase", () => {
    expect(matchesStorage({ kind: "pvc", pvc: claim }, "postgres")).toBe(true);
    expect(matchesStorage({ kind: "pvc", pvc: claim }, "shop")).toBe(true);
    expect(matchesStorage({ kind: "pvc", pvc: claim }, "fast-ssd")).toBe(true);
    expect(matchesStorage({ kind: "pvc", pvc: claim }, "pvc-abc")).toBe(true);
    expect(matchesStorage({ kind: "pvc", pvc: claim }, "bound")).toBe(true);
  });
  test("no storageClassName: still searchable on other fields", () => {
    expect(matchesStorage({ kind: "pvc", pvc: pvc({ metadata: { name: "c", namespace: "ns", uid: "u" } }) }, "c")).toBe(
      true,
    );
  });
  test("matches the pods that mount it", () => {
    expect(matchesStorage({ kind: "pvc", pvc: claim }, "loki", ["loki-0"])).toBe(true);
  });
  test("no match", () => {
    expect(matchesStorage({ kind: "pvc", pvc: claim }, "zzz")).toBe(false);
  });
});

describe("matchesStorage: volumes", () => {
  const vol = pv({
    metadata: { name: "pvc-abc123", uid: "u1" },
    spec: {
      storageClassName: "fast-ssd",
      persistentVolumeReclaimPolicy: "Retain",
      claimRef: { namespace: "shop", name: "data" },
    },
    status: { phase: "Bound" },
  });
  test("matches name / storageClass / claimRef / phase / reclaimPolicy", () => {
    expect(matchesStorage({ kind: "pv", pv: vol }, "pvc-abc")).toBe(true);
    expect(matchesStorage({ kind: "pv", pv: vol }, "fast-ssd")).toBe(true);
    expect(matchesStorage({ kind: "pv", pv: vol }, "shop/data")).toBe(true);
    expect(matchesStorage({ kind: "pv", pv: vol }, "bound")).toBe(true);
    expect(matchesStorage({ kind: "pv", pv: vol }, "retain")).toBe(true);
  });
  test("no claimRef: claim clause skipped, others still work", () => {
    expect(matchesStorage({ kind: "pv", pv: pv({ metadata: { name: "free-vol", uid: "u" } }) }, "free")).toBe(true);
  });
  test("no match", () => {
    expect(matchesStorage({ kind: "pv", pv: vol }, "zzz")).toBe(false);
  });
});

describe("matchesStorage: classes", () => {
  const clazz = sc({
    metadata: { name: "fast-ssd", uid: "u1" },
    provisioner: "ebs.csi.aws.com",
    reclaimPolicy: "Delete",
    volumeBindingMode: "WaitForFirstConsumer",
  });
  test("matches name / provisioner / reclaimPolicy / volumeBindingMode", () => {
    expect(matchesStorage({ kind: "class", sc: clazz }, "fast")).toBe(true);
    expect(matchesStorage({ kind: "class", sc: clazz }, "ebs.csi")).toBe(true);
    expect(matchesStorage({ kind: "class", sc: clazz }, "delete")).toBe(true);
    expect(matchesStorage({ kind: "class", sc: clazz }, "waitforfirst")).toBe(true);
  });
  test("missing provisioner: clause skipped, name still works", () => {
    expect(matchesStorage({ kind: "class", sc: sc({ metadata: { name: "local", uid: "u" } }) }, "local")).toBe(
      true,
    );
  });
  test("no match", () => {
    expect(matchesStorage({ kind: "class", sc: clazz }, "zzz")).toBe(false);
  });
});
