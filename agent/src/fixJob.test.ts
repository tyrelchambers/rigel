import { describe, expect, test } from "vitest";
import {
  buildFixJob,
  buildFixSpecConfigMap,
  fixJobId,
  fixResourceName,
  readFixMeta,
  FIX_SPEC_KEY,
  FIX_LABEL,
  FIX_ANNOTATION,
  type FixMeta,
  type FixSpec,
} from "./fixJob.js";

const MODEL = { provider: "claude", model: "claude-opus-5-6" } as FixSpec["model"];
const APP = "default/memos";
const PROBLEM = "unhealthyPod|default|CrashLoopBackOff";
const FP = "unhealthyPod|default|memos-7d9f-abc|CrashLoopBackOff";

const SPEC: FixSpec = {
  app: APP, repoURL: "https://github.com/me/memos", branch: "main", path: "apps/memos",
  title: "Bump memos image to a healthy tag", brief: "The pinned tag CrashLoops.", model: MODEL, legacyModel: MODEL,
};

const META: FixMeta = {
  fingerprint: FP,
  incident: "default/memos-7d9f-abc: CrashLoopBackOff",
  repoURL: "https://github.com/me/memos",
  branch: "main",
  source: APP,
  title: "Bump memos image to a healthy tag",
};

describe("fixJobId", () => {
  test("is deterministic for the same app + problem, and differs otherwise", () => {
    expect(fixJobId(APP, PROBLEM)).toBe(fixJobId(APP, PROBLEM));
    expect(fixJobId(APP, "a")).not.toBe(fixJobId(APP, "b"));
    expect(fixJobId("other/memos", PROBLEM)).not.toBe(fixJobId(APP, PROBLEM));
  });

  test("yields a DNS-1123 label and keeps rigel-fix-<id> within 63 chars", () => {
    const id = fixJobId("default/" + "x".repeat(300), PROBLEM);
    expect(fixResourceName(id).length).toBeLessThanOrEqual(63);
    expect(id).toMatch(/^[a-z0-9]([-a-z0-9]*[a-z0-9])?$/);
  });
});

describe("buildFixSpecConfigMap", () => {
  test("serializes the spec under spec.json with the rigel-fix-<id> name", () => {
    const id = fixJobId(APP, PROBLEM);
    const cm = buildFixSpecConfigMap("default", id, SPEC, META);
    expect(cm.kind).toBe("ConfigMap");
    expect(cm.metadata.name).toBe(fixResourceName(id));
    expect(cm.metadata.namespace).toBe("default");
    expect(cm.metadata.labels["rigel.dev/fix-id"]).toBe(id);
    expect(cm.metadata.labels[FIX_LABEL]).toBe("true");
    expect(JSON.parse(cm.data[FIX_SPEC_KEY]!)).toEqual(SPEC);
  });

  test("stamps the fix provenance as annotations the reconcile reads back", () => {
    const id = fixJobId(APP, PROBLEM);
    const cm = buildFixSpecConfigMap("default", id, SPEC, META);
    expect(cm.metadata.annotations[FIX_ANNOTATION.fingerprint]).toBe(FP);
    expect(readFixMeta(cm.metadata.annotations)).toEqual(META);
  });
});

describe("buildFixJob", () => {
  const MODEL_ENV = [{ name: "ANTHROPIC_API_KEY", valueFrom: { secretKeyRef: { name: "claude", key: "key" } } }];
  const id = fixJobId(APP, PROBLEM);
  const job = buildFixJob({ namespace: "default", id, image: "ghcr.io/me/rigel-assistant:abc123", tokenSecret: "rigel-fix-token", modelEnv: MODEL_ENV, meta: META });
  const podSpec = (job.spec.template as { spec: Record<string, unknown> }).spec;
  const container = (podSpec.containers as Record<string, unknown>[])[0]!;
  const [clone, fix] = podSpec.initContainers as Record<string, unknown>[];
  const envNames = (c: unknown) => (c as { env: { name: string }[] }).env.map((e) => e.name);

  test("is discoverable + traceable: the fix label + annotations round-trip", () => {
    expect(job.metadata.labels["app.kubernetes.io/managed-by"]).toBe("rigel-assistant");
    expect(job.metadata.labels[FIX_LABEL]).toBe("true");
    expect(readFixMeta(job.metadata.annotations)).toEqual(META);
  });

  test("is a one-shot Job: restartPolicy Never, backoffLimit 0, TTL set", () => {
    expect(job.kind).toBe("Job");
    expect(job.metadata.name).toBe(fixResourceName(id));
    expect(job.spec.backoffLimit).toBe(0);
    expect(job.spec.ttlSecondsAfterFinished).toBeGreaterThan(0);
    expect(podSpec.restartPolicy).toBe("Never");
  });

  test("runs the three stages in turn on the passed agent image", () => {
    expect([clone, fix, container].map((c) => c!.command)).toEqual(["clone", "fix", "publish"].map((s) => ["node", "/app/dist/fixRunner.js", s]));
    expect([clone, fix, container].every((c) => c!.image === "ghcr.io/me/rigel-assistant:abc123")).toBe(true);
  });

  test("the stage that runs the repository's code never has the GitHub token, and only it has the model's", () => {
    expect(envNames(fix)).toContain("ANTHROPIC_API_KEY");
    expect(envNames(fix)).not.toContain("GITHUB_TOKEN");
    for (const c of [clone, container]) {
      expect(envNames(c)).toContain("GITHUB_TOKEN");
      expect(envNames(c)).not.toContain("ANTHROPIC_API_KEY");
    }
  });

  test("runs as the zero-RBAC rigel-fix-runner SA with no API token mounted", () => {
    expect(podSpec.serviceAccountName).toBe("rigel-fix-runner");
    expect(podSpec.automountServiceAccountToken).toBe(false);
  });

  test("references the GitHub token by Secret name + the spec ConfigMap", () => {
    const env = container.env as { name: string; value?: string; valueFrom?: { secretKeyRef?: { name: string; key: string } } }[];
    const token = env.find((e) => e.name === "GITHUB_TOKEN");
    expect(token?.valueFrom?.secretKeyRef).toEqual({ name: "rigel-fix-token", key: "token" });
    const mounts = container.volumeMounts as { name: string; mountPath: string }[];
    expect(mounts.some((m) => m.name === "fix-spec")).toBe(true);
    const volumes = podSpec.volumes as { name: string; configMap?: { name: string } }[];
    expect(volumes.find((v) => v.name === "fix-spec")?.configMap?.name).toBe(fixResourceName(id));
  });

  test("writes its result to the termination log path", () => {
    const env = container.env as { name: string; value?: string }[];
    expect(env.find((e) => e.name === "TERMINATION_LOG")?.value).toBe("/dev/termination-log");
    expect(container.terminationMessagePath).toBe("/dev/termination-log");
  });

  test("has CPU/memory limits", () => {
    const r = container.resources as { limits: Record<string, string> };
    expect(r.limits.cpu).toBeTruthy();
    expect(r.limits.memory).toBeTruthy();
  });
});
