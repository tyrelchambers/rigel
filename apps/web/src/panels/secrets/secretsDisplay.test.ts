import { describe, expect, test } from "vitest";
import type { Secret } from "@rigel/k8s";
import {
  keyCount,
  keysSorted,
  secretTypeDisplayName,
  registryHosts,
  decoded,
  rawBytes,
  matchesSearch,
} from "./secretsDisplay";

/** base64 of a string's UTF-8 bytes, mirroring how kubectl encodes values. */
function b64(s: string): string {
  const bytes = new TextEncoder().encode(s);
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

function secret(overrides: Partial<Secret> = {}): Secret {
  return {
    metadata: { name: "sec", namespace: "default", uid: "u1", ...overrides.metadata },
    type: overrides.type,
    data: overrides.data,
  };
}

describe("keyCount", () => {
  test("counts data keys", () => {
    expect(keyCount(secret({ data: { a: b64("1"), b: b64("2") } }))).toBe(2);
  });
  test("zero when data absent", () => {
    expect(keyCount(secret())).toBe(0);
  });
});

describe("keysSorted", () => {
  test("sorts alphabetically", () => {
    expect(keysSorted(secret({ data: { zebra: b64("1"), apple: b64("2"), mango: b64("3") } }))).toEqual([
      "apple",
      "mango",
      "zebra",
    ]);
  });
  test("empty when no keys", () => {
    expect(keysSorted(secret())).toEqual([]);
  });
});

describe("secretTypeDisplayName", () => {
  test("names what each known type holds", () => {
    expect(secretTypeDisplayName("Opaque")).toBe("Values");
    expect(secretTypeDisplayName("kubernetes.io/dockerconfigjson")).toBe("Registry login");
    expect(secretTypeDisplayName("kubernetes.io/tls")).toBe("TLS certificate");
    expect(secretTypeDisplayName("kubernetes.io/basic-auth")).toBe("Login");
    expect(secretTypeDisplayName("kubernetes.io/ssh-auth")).toBe("SSH key");
    expect(secretTypeDisplayName("kubernetes.io/service-account-token")).toBe("Service account token");
    expect(secretTypeDisplayName("helm.sh/release.v1")).toBe("Helm release");
  });
  test("undefined / empty are plain values", () => {
    expect(secretTypeDisplayName(undefined)).toBe("Values");
    expect(secretTypeDisplayName("")).toBe("Values");
  });
  test("unknown types show the raw type", () => {
    expect(secretTypeDisplayName("custom.example.com/whatever")).toBe("custom.example.com/whatever");
  });
});

describe("registryHosts", () => {
  test("lists the registries a pull secret logs in to", () => {
    const json = JSON.stringify({ auths: { "ghcr.io": {}, "https://index.docker.io/v1/": {} } });
    const s = { metadata: { name: "p", uid: "p" }, type: "kubernetes.io/dockerconfigjson", data: { ".dockerconfigjson": btoa(json) } };
    expect(registryHosts(s)).toEqual(["ghcr.io", "index.docker.io"]);
  });
});
describe("rawBytes", () => {
  test("decodes base64 byte count", () => {
    expect(rawBytes(secret({ data: { k: b64("hello") } }), "k")).toBe(5); // "hello" → 5 bytes
    expect(rawBytes(secret({ data: { k: b64("abc") } }), "k")).toBe(3);
  });
  test("UTF-8 multibyte counted as bytes", () => {
    // "é" is 2 bytes, "😀" is 4 bytes in UTF-8.
    expect(rawBytes(secret({ data: { k: b64("é") } }), "k")).toBe(2);
    expect(rawBytes(secret({ data: { k: b64("😀") } }), "k")).toBe(4);
  });
  test("missing key → 0", () => {
    expect(rawBytes(secret({ data: { k: b64("x") } }), "nope")).toBe(0);
    expect(rawBytes(secret(), "k")).toBe(0);
  });
  test("binary value byte count", () => {
    // single 0xFF byte → base64 "/w==" → 1 byte.
    expect(rawBytes(secret({ data: { k: "/w==" } }), "k")).toBe(1);
  });
  test("malformed base64 → 0", () => {
    expect(rawBytes(secret({ data: { k: "abc" } }), "k")).toBe(0); // length not multiple of 4
  });
});

describe("decoded", () => {
  test("returns UTF-8 text for valid keys", () => {
    expect(decoded(secret({ data: { k: b64("hello world") } }), "k")).toBe("hello world");
  });
  test("preserves multibyte UTF-8", () => {
    expect(decoded(secret({ data: { k: b64("café 😀") } }), "k")).toBe("café 😀");
  });
  test("returns null for non-UTF-8 binary", () => {
    // 0xFF is not a valid standalone UTF-8 byte → decode fails → null.
    expect(decoded(secret({ data: { k: "/w==" } }), "k")).toBeNull();
  });
  test("returns null for missing key", () => {
    expect(decoded(secret({ data: { k: b64("x") } }), "missing")).toBeNull();
    expect(decoded(secret(), "k")).toBeNull();
  });
  test("returns null for malformed base64", () => {
    expect(decoded(secret({ data: { k: "abc" } }), "k")).toBeNull();
  });
});

const item = (s: Secret) => ({ name: s.metadata.name, namespace: s.metadata.namespace ?? "default", object: s });

describe("matchesSearch", () => {
  const s = secret({
    metadata: { name: "registry-pull", namespace: "production", uid: "u1" },
    type: "kubernetes.io/dockerconfigjson",
    data: { ".dockerconfigjson": b64('{"auths":{"docker.io":{"password":"hunter2"}}}') },
  });

  test("blank query matches everything", () => {
    expect(matchesSearch(item(s), "")).toBe(true);
    expect(matchesSearch(item(s), "   ")).toBe(true);
  });
  test("matches name case-insensitively", () => {
    expect(matchesSearch(item(s), "REGISTRY")).toBe(true);
  });
  test("matches namespace", () => {
    expect(matchesSearch(item(s), "prod")).toBe(true);
  });
  test("matches raw type", () => {
    expect(matchesSearch(item(s), "dockerconfigjson")).toBe(true);
  });
  test("matches display type name", () => {
    expect(matchesSearch(item(s), "registry login")).toBe(true);
  });
  test("matches key names", () => {
    expect(matchesSearch(item(s), ".dockerconfig")).toBe(true);
  });
  test("no match returns false", () => {
    expect(matchesSearch(item(s), "nonexistent")).toBe(false);
    expect(matchesSearch({ name: "ghcr-pull", namespace: "prod", object: null }, "ghcr")).toBe(true);
  });
  test("does NOT match decoded values (sensitive)", () => {
    // "hunter2" is inside the decoded value — must never be searchable.
    expect(matchesSearch(item(s), "hunter2")).toBe(false);
  });
});
