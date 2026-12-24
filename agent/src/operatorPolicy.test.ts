import { describe, expect, test } from "vitest";
import { decideOperator, floorReason, isMutation, LOOP_GUARD_MAX, mutationKey, mutationTargets } from "./operatorPolicy.js";

describe("the fixed floor", () => {
  test.each([
    "kubectl delete pvc data-0 -n payments",
    "kubectl -n payments delete persistentvolumeclaim/data-0",
    "kubectl delete pv pvc-123",
    "kubectl delete ns staging",
    "kubectl delete namespace/staging --wait=false",
    "kubectl delete crd certificates.cert-manager.io",
    "kubectl delete node worker-2",
    "kubectl delete clusters.postgresql.cnpg.io app-db -n data",
    "kubectl delete pod,pvc -l app=db -n data",
    "kubectl delete pods --all -n payments",
    "kubectl delete deploy -A -l tier=web",
    "kubectl delete -f manifests/",
    "kubectl delete $KIND thing",
    "sh -c 'kubectl delete pvc data-0'",
    "echo data-0 | xargs kubectl delete pvc",
    "kubectl get pvc -o name | xargs kubectl delete",
    "kubectl exec -n data app-db-1 -- psql -c 'DROP DATABASE app'",
    "kubectl exec db-0 -- psql -c \"truncate table orders\"",
    "kubectl delete deployment rigel-assistant -n default",
    "kubectl patch configmap assistant-config -n default --type merge -p '{\"data\":{\"enabled\":\"true\"}}'",
    "kubectl delete clusterrolebinding rigel-assistant",
  ])("waits for a yes: %s", (cmd) => {
    expect(floorReason(cmd)).not.toBeNull();
    expect(decideOperator(cmd).decision).toBe("deny");
  });

  test.each([
    "kubectl delete pod api-7d9f-abc -n payments",
    "kubectl delete job backfill -n data",
    "kubectl delete deployment old-api -n staging",
    "kubectl rollout restart statefulset/redis -n cache",
    "kubectl scale deploy/api --replicas=0 -n payments",
    "kubectl set resources deployment/api -n payments --limits=memory=1Gi",
    "kubectl drain worker-2 --ignore-daemonsets",
    "kubectl exec -n payments api-0 -- cat /etc/app/config.yaml",
    "kubectl get secret db-credentials -n data -o yaml",
    "kubectl get pvc -A",
    "kubectl get configmap assistant-config -n default -o yaml",
    "kubectl describe deployment rigel-assistant",
    "helm upgrade api ./chart -n payments --reuse-values",
    "helm uninstall old-release -n staging",
    "curl -sS http://api.payments.svc:8080/healthz",
    "dig +short api.payments.svc.cluster.local",
  ])("runs without asking: %s", (cmd) => {
    expect(floorReason(cmd)).toBeNull();
    expect(decideOperator(cmd).decision).toBe("allow");
  });

  test("the reason names what would be lost and how to ask", () => {
    const v = decideOperator("kubectl delete pvc data-0 -n payments");
    expect(v.reason).toMatch(/deletes a pvc, which has no undo/);
    expect(v.reason).toMatch(/```action/);
    expect(v.reason).toMatch(/```ask/);
  });
});

describe("decideOperator", () => {
  test("reads are allowed and are not mutations", () => {
    expect(decideOperator("kubectl get pods -A")).toMatchObject({ decision: "allow", mutation: false });
  });

  test("a change is allowed and flagged for a snapshot", () => {
    expect(decideOperator("kubectl rollout restart deploy/api -n payments")).toMatchObject({ decision: "allow", mutation: true });
    expect(decideOperator("kubectl exec api-0 -- kill 1")).toMatchObject({ decision: "allow", mutation: true });
  });

  test("port-forward and edit can't run headless", () => {
    expect(decideOperator("kubectl port-forward svc/api 8080").decision).toBe("deny");
    expect(decideOperator("kubectl edit deploy/api").reason).toMatch(/kubectl patch/);
  });

  test("the loop guard stops the same change after the cap, but never a read", () => {
    const cmd = "kubectl rollout restart deploy/api -n payments";
    expect(decideOperator(cmd, LOOP_GUARD_MAX - 1).decision).toBe("allow");
    const v = decideOperator(cmd, LOOP_GUARD_MAX);
    expect(v.decision).toBe("deny");
    expect(v.reason).toMatch(/already made this same change 3 times/);
    expect(decideOperator("kubectl get pods", 99).decision).toBe("allow");
  });
});

describe("mutationTargets", () => {
  test("names what a change touches, in each kubectl spelling", () => {
    expect(mutationTargets("kubectl rollout restart deployment/api -n payments")).toEqual([{ kind: "deployment", name: "api", namespace: "payments" }]);
    expect(mutationTargets("kubectl -n payments scale deploy api --replicas=3")).toEqual([{ kind: "deploy", name: "api", namespace: "payments" }]);
    expect(mutationTargets("kubectl delete pod a b --namespace=web")).toEqual([
      { kind: "pod", name: "a", namespace: "web" }, { kind: "pod", name: "b", namespace: "web" },
    ]);
    expect(mutationTargets("kubectl set env deployment/worker QUEUE_URL=redis://r -n jobs")).toEqual([{ kind: "deployment", name: "worker", namespace: "jobs" }]);
    expect(mutationTargets("kubectl cordon worker-2")).toEqual([{ kind: "node", name: "worker-2", namespace: null }]);
    expect(mutationTargets("kubectl patch hpa api -n payments --type merge -p '{\"spec\":{\"maxReplicas\":8}}'")).toEqual([{ kind: "hpa", name: "api", namespace: "payments" }]);
  });

  test("names nothing for reads, manifests, selectors and helm", () => {
    expect(mutationTargets("kubectl get pods -n payments")).toEqual([]);
    expect(mutationTargets("kubectl rollout status deploy/api")).toEqual([]);
    expect(mutationTargets("kubectl apply -f fix.yaml")).toEqual([]);
    expect(mutationTargets("kubectl delete pod -l app=api -n payments")).toEqual([]);
    expect(mutationTargets("helm upgrade api ./chart")).toEqual([]);
  });

  test("caps the number of snapshots and drops repeats", () => {
    expect(mutationTargets("kubectl delete pod a b c d e f g -n x")).toHaveLength(5);
    expect(mutationTargets("kubectl label pod a x=1 -n x && kubectl annotate pod a y=2 -n x")).toHaveLength(1);
  });
});

describe("mutationKey and isMutation", () => {
  test("the same change keys the same regardless of flag order or values", () => {
    expect(mutationKey("kubectl rollout restart deploy/api -n payments")).toBe(mutationKey("kubectl -n payments rollout restart deploy/api"));
    expect(mutationKey("kubectl scale deploy/api --replicas=2 -n p")).toBe(mutationKey("kubectl scale deploy/api --replicas=5 -n p"));
    expect(mutationKey("kubectl rollout restart deploy/api -n payments")).not.toBe(mutationKey("kubectl rollout restart deploy/web -n payments"));
  });

  test("isMutation follows the kubectl and helm verbs", () => {
    expect(isMutation("kubectl get pods")).toBe(false);
    expect(isMutation("kubectl delete pod a")).toBe(true);
    expect(isMutation("helm rollback api 3")).toBe(true);
    expect(isMutation("kubectl set resources deploy/a --limits=cpu=1 --dry-run=server")).toBe(false);
    expect(isMutation("kubectl scale deploy/a --replicas=2 --dry-run=server && kubectl scale deploy/a --replicas=2")).toBe(true);
    expect(isMutation("kubectl scale deploy/a --replicas=2 --dry-run=none")).toBe(true);
  });
});
