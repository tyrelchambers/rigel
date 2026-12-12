import { describe, expect, it } from "vitest";
import type { Grant, ListSubject } from "./types";
import { capabilities, powerOf, scopeText, summarizeSubject } from "./accessHealth";

const sa: ListSubject = { key: "k", kind: "ServiceAccount", name: "ci-deployer", namespace: "tools", dangerous: true };
const grant = (rules: Grant["rules"], scope: Grant["scope"] = { kind: "Cluster" }, role = "cluster-admin"): Grant => ({
  bindingName: `${role}-binding`,
  bindingKind: scope.kind === "Cluster" ? "ClusterRoleBinding" : "RoleBinding",
  roleRef: { kind: "ClusterRole", name: role },
  scope,
  rules,
});
const admin = grant([{ verbs: ["*"], resources: ["*"], apiGroups: ["*"] }]);
const editor = grant([{ verbs: ["get", "update"], resources: ["deployments"] }], { kind: "Namespaced", namespace: "prod" }, "edit");
const viewer = grant([{ verbs: ["get", "list"], resources: ["pods"] }], { kind: "Namespaced", namespace: "prod" }, "view");

describe("powerOf", () => {
  it("ranks subjects by what they can change", () => {
    expect(powerOf(sa, [admin])).toBe("anything");
    expect(powerOf(sa, [editor])).toBe("some");
    expect(powerOf(sa, [viewer])).toBe("read");
    expect(powerOf({ ...sa, name: "system:kube-scheduler", kind: "User" }, [admin])).toBe("system");
    expect(powerOf({ ...sa, namespace: "kube-system" }, [admin])).toBe("system");
  });

  it("treats writing access rules as unlimited, since it can grant itself more", () => {
    expect(powerOf(sa, [grant([{ verbs: ["create"], resources: ["rolebindings"] }])])).toBe("anything");
  });
});

describe("summarizeSubject", () => {
  it("flags an app with full access, naming who uses it", () => {
    const s = summarizeSubject(sa, [admin], ["github-runner"]);
    expect(s.reason).toBe("Service account with cluster-admin, used by github-runner");
    expect(s.problem?.detail).toBe(
      "It can grant itself more access, read and change secrets in every namespace and create and delete namespaces. Apps usually only need to manage their own resources in their own namespace.",
    );
  });

  it("doesn't call a person being an admin a problem", () => {
    expect(summarizeSubject({ ...sa, kind: "User", name: "tyrel@acme.dev", namespace: undefined }, [admin]).problem).toBeNull();
  });
});

describe("helpers", () => {
  it("describes capabilities and scope", () => {
    expect(capabilities([editor]).map((c) => `${c.area}: ${c.text}`)).toEqual(["Apps: Create, change and delete, in prod"]);
    expect(scopeText([editor, viewer])).toEqual({ text: "prod", namespace: "prod" });
    expect(scopeText([admin]).text).toBe("Cluster-wide");
  });
});
