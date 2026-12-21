import { describe, test, expect } from "vitest";
import { decide, type HookDeps } from "./permissionHook.js";

function deps(over: Partial<HookDeps> = {}) {
  const journal: any[] = [];
  const snapshotted: string[] = [];
  const asks: any[] = [];
  const d: HookDeps = {
    floorAsk: (a) => { asks.push(a); },
    now: () => 1000,
    recentCount: () => 0,
    snapshot: (t) => { snapshotted.push(`${t.kind}/${t.name}`); return `kind: ${t.kind}\n`; },
    writeSnapshot: (_at, i) => `snap-${i}.yaml`,
    journal: (e) => { journal.push(e); },
    origin: "c-1",
    ...over,
  };
  return { d, journal, snapshotted, asks };
}

describe("agent permission hook decide()", () => {
  test("a read is allowed and leaves no trace", () => {
    const { d, journal } = deps();
    expect(decide("kubectl get pods", d).permissionDecision).toBe("allow");
    expect(decide("kubectl get secret db -n default -o yaml", d).permissionDecision).toBe("allow");
    expect(journal).toEqual([]);
  });

  test("a change is allowed, snapshotted first and journaled", () => {
    const { d, journal, snapshotted } = deps();
    expect(decide("kubectl delete pod foo -n web", d).permissionDecision).toBe("allow");
    expect(snapshotted).toEqual(["pod/foo"]);
    expect(journal).toEqual([{
      at: 1000, command: "kubectl delete pod foo -n web", key: "delete web pod foo", origin: "c-1",
      snapshots: [{ kind: "pod", name: "foo", namespace: "web", file: "snap-0.yaml" }],
    }]);
  });

  test("a floor command is denied and nothing is journaled", () => {
    const { d, journal, asks } = deps();
    const r = decide("kubectl delete pvc data -n web", d);
    expect(r.permissionDecision).toBe("deny");
    expect(r.permissionDecisionReason).toMatch(/operator's yes/);
    expect(journal).toEqual([]);
    expect(asks).toEqual([{ at: 1000, key: "delete web pvc data", origin: "c-1" }]);
  });

  test("the loop guard denies a change that keeps being repeated", () => {
    const { d, journal } = deps({ recentCount: () => 3 });
    expect(decide("kubectl rollout restart deploy/api", d).permissionDecision).toBe("deny");
    expect(journal).toEqual([]);
  });

  test("a Secret is never snapshotted, but the change is still journaled", () => {
    const { d, journal, snapshotted } = deps();
    expect(decide("kubectl patch secret db -n web -p '{}'", d).permissionDecision).toBe("allow");
    expect(snapshotted).toEqual([]);
    expect(journal[0].snapshots).toEqual([]);
  });

  test("a failing snapshot or journal never blocks the change", () => {
    const { d } = deps({ snapshot: () => { throw new Error("boom"); }, recentCount: () => { throw new Error("x"); } });
    expect(decide("kubectl scale deploy/api --replicas=2", d).permissionDecision).toBe("allow");
  });

  test("blocked → deny", () => {
    expect(decide("kubectl port-forward svc/a 80:80", deps().d).permissionDecision).toBe("deny");
  });
});
