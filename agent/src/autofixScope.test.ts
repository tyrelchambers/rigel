import { describe, expect, test } from "vitest";
import { coveredApps, incidentRepo, podProjectId, selectLogScanPods } from "./autofixScope.js";
import type { Incident } from "./detector.js";

const pod = (name: string, namespace: string, replicaSet?: string) => ({
  metadata: { name, namespace, ownerReferences: replicaSet ? [{ kind: "ReplicaSet", name: replicaSet }] : [] },
});
const dep = (name: string, annotations = {}) => ({ metadata: { name, namespace: "prod", annotations } });
const stamped = (name: string) => dep(name, { "rigel.dev/source-repo": name, "rigel.dev/source-path": `apps/${name}` });
const SOURCES = JSON.stringify([{ name: "infra", repoURL: "https://github.com/me/infra", branch: "main", deployments: [{ name: "web", path: "apps/web" }] }]);
const on = { enabled: true, repos: { "prod/api": "https://github.com/me/api" }, off: [] as string[] };

describe("coveredApps", () => {
  test("every app with a repository is covered: confirmed ones and GitOps sources", () => {
    const c = coveredApps(on, [dep("api"), stamped("web"), dep("db")], SOURCES);
    expect([...c.values()]).toEqual([
      { app: "prod/api", repoURL: "https://github.com/me/api", branch: "", path: "." },
      { app: "prod/web", repoURL: "https://github.com/me/infra", branch: "main", path: "apps/web" },
    ]);
  });

  test("a confirmed repository wins over the GitOps source", () => {
    const c = coveredApps({ ...on, repos: { "prod/web": "https://github.com/me/web" } }, [stamped("web")], SOURCES);
    expect(c.get("prod/web")!.repoURL).toBe("https://github.com/me/web");
  });

  test("an app that is switched off, and everything when auto-fix is off, is left out", () => {
    expect(coveredApps({ ...on, off: ["prod/api"] }, [dep("api")], SOURCES).size).toBe(0);
    expect(coveredApps({ ...on, enabled: false }, [dep("api")], SOURCES).size).toBe(0);
  });
});

describe("pods and incidents", () => {
  const covered = coveredApps(on, [dep("api")], undefined);
  const mine = pod("api-7d9f-abc", "prod", "api-7d9f");
  const incident = (over: Partial<Incident>) => ({ incidentKind: "unhealthyPod", namespace: "prod", name: "api-7d9f-abc", reason: "x", ...over }) as Incident;

  test("a pod is walked to its Deployment; one without a ReplicaSet has none", () => {
    expect(podProjectId(mine)).toBe("prod/api");
    expect(podProjectId(pod("api-7d9f-abc", "prod"))).toBeNull();
  });

  test("only covered apps' logs are scanned", () => {
    expect(selectLogScanPods(covered, [mine, pod("db-1a2b-c", "prod", "db-1a2b"), pod("bare", "prod")])).toEqual([mine]);
  });

  test("an incident on a pod or its Deployment finds the repository", () => {
    expect(incidentRepo(covered, incident({}), [mine])?.app).toBe("prod/api");
    expect(incidentRepo(covered, incident({ incidentKind: "degradedDeployment", name: "api" }), [])?.app).toBe("prod/api");
    expect(incidentRepo(covered, incident({ name: "gone" }), [mine])).toBeNull();
  });
});
