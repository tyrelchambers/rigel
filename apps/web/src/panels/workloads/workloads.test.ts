import { describe, expect, test } from "vitest";
import type { Job, CronJob } from "./types";
import {
  jobPhase,
  jobCompletionsLabel,
  generateTriggerJobName,
  matchesSearch,
  statefulSetReady,
  statefulSetDesired,
  daemonSetReady,
  daemonSetDesired,
} from "./workloadsDisplay";
import {
  formatSelector,
  workloadUpdateStrategy,
  workloadContainers,
  volumeClaimTemplateSummaries,
} from "./workloadsDisplay";
import type { StatefulSet } from "./types";

const NOW = 1_686_789_123_000; // fixed Date.now() in ms

function job(overrides: Partial<Job> = {}): Job {
  return {
    metadata: { name: "j", namespace: "default", ...overrides.metadata },
    spec: overrides.spec,
    status: overrides.status,
  };
}

function cron(overrides: Partial<CronJob> = {}): CronJob {
  return {
    metadata: { name: "c", namespace: "default", ...overrides.metadata },
    spec: overrides.spec,
    status: overrides.status,
  };
}

describe("jobPhase", () => {
  test("Suspended when spec.suspend === true (wins over everything)", () => {
    expect(jobPhase(job({ spec: { suspend: true }, status: { active: 5 } }))).toBe("Suspended");
  });
  test("Failed when a Failed=True condition is present", () => {
    expect(
      jobPhase(job({ status: { conditions: [{ type: "Failed", status: "True" }] } })),
    ).toBe("Failed");
  });
  test("Complete when a Complete=True condition is present", () => {
    expect(
      jobPhase(job({ status: { conditions: [{ type: "Complete", status: "True" }] } })),
    ).toBe("Complete");
  });
  test("Failed takes precedence over Complete", () => {
    expect(
      jobPhase(
        job({
          status: {
            conditions: [
              { type: "Complete", status: "True" },
              { type: "Failed", status: "True" },
            ],
          },
        }),
      ),
    ).toBe("Failed");
  });
  test("Running when active > 0 and no terminal conditions", () => {
    expect(jobPhase(job({ status: { active: 2 } }))).toBe("Running");
  });
  test("Pending otherwise", () => {
    expect(jobPhase(job({ status: {} }))).toBe("Pending");
    expect(jobPhase(job())).toBe("Pending");
  });
  test("condition with status !== True is ignored", () => {
    expect(
      jobPhase(job({ status: { conditions: [{ type: "Failed", status: "False" }] } })),
    ).toBe("Pending");
  });
});

describe("jobCompletionsLabel", () => {
  test("succeeded over spec.completions", () => {
    expect(jobCompletionsLabel(job({ spec: { completions: 3 }, status: { succeeded: 3 } }))).toBe(
      "3/3",
    );
  });
  test("defaults: succeeded 0, completions 1", () => {
    expect(jobCompletionsLabel(job())).toBe("0/1");
  });
});

describe("generateTriggerJobName", () => {
  test("deterministic with a fixed timestamp (spec example)", () => {
    // 1686789123 % 100000 = 89123
    expect(generateTriggerJobName("backup-db", NOW)).toBe("backup-db-manual-89123");
  });
  test("truncates base names longer than 40 chars", () => {
    const longName = "a".repeat(60);
    const result = generateTriggerJobName(longName, NOW);
    expect(result).toBe(`${"a".repeat(40)}-manual-89123`);
  });
});

describe("matchesSearch", () => {
  test("empty search matches everything", () => {
    expect(matchesSearch("web", "default", [], "")).toBe(true);
    expect(matchesSearch("web", "default", [], "   ")).toBe(true);
  });
  test("case-insensitive name match", () => {
    expect(matchesSearch("MyJob", "default", [], "myjob")).toBe(true);
  });
  test("matches namespace", () => {
    expect(matchesSearch("web", "kube-system", [], "system")).toBe(true);
  });
  test("matches extra fields (e.g. schedule / phase)", () => {
    expect(matchesSearch("c", "default", ["0 2 * * *"], "2 *")).toBe(true);
    expect(matchesSearch("j", "default", ["Running"], "running")).toBe(true);
  });
  test("no match returns false", () => {
    expect(matchesSearch("web", "default", ["0 2 * * *"], "zzz")).toBe(false);
  });
});

describe("ready accessors", () => {
  test("statefulset ready/desired with fallbacks", () => {
    expect(statefulSetReady({ metadata: { name: "s" }, status: { readyReplicas: 2 } })).toBe(2);
    expect(statefulSetDesired({ metadata: { name: "s" }, spec: { replicas: 3 } })).toBe(3);
    expect(statefulSetDesired({ metadata: { name: "s" }, status: { replicas: 4 } })).toBe(4);
    expect(statefulSetDesired({ metadata: { name: "s" } })).toBe(0);
  });
  test("daemonset ready/desired", () => {
    expect(
      daemonSetReady({ metadata: { name: "d" }, status: { numberReady: 5 } }),
    ).toBe(5);
    expect(
      daemonSetDesired({ metadata: { name: "d" }, status: { desiredNumberScheduled: 6 } }),
    ).toBe(6);
  });
});

describe("formatSelector", () => {
  test("joins sorted matchLabels", () => {
    expect(formatSelector({ tier: "web", app: "x" })).toBe("app=x,tier=web");
  });
  test("returns a dash when empty or undefined", () => {
    expect(formatSelector({})).toBe("—");
    expect(formatSelector(undefined)).toBe("—");
  });
});

describe("workloadUpdateStrategy", () => {
  test("reads spec.updateStrategy.type, defaulting to RollingUpdate", () => {
    expect(workloadUpdateStrategy({ metadata: { name: "s" }, spec: { updateStrategy: { type: "OnDelete" } } } as StatefulSet)).toBe("OnDelete");
    expect(workloadUpdateStrategy({ metadata: { name: "s" } } as StatefulSet)).toBe("RollingUpdate");
  });
});

describe("workloadContainers", () => {
  test("reads spec.template for sts/ds/job", () => {
    const j = job({ spec: { template: { spec: { containers: [{ name: "c", image: "busybox" }] } } } });
    expect(workloadContainers(j, "jobs")).toEqual([{ name: "c", image: "busybox" }]);
  });
  test("reads spec.jobTemplate.spec.template for cronjobs", () => {
    const c = cron({ spec: { jobTemplate: { spec: { template: { spec: { containers: [{ name: "cj", image: "alpine" }] } } } } } });
    expect(workloadContainers(c, "cronjobs")).toEqual([{ name: "cj", image: "alpine" }]);
  });
  test("returns an empty array when there is no template", () => {
    expect(workloadContainers(job(), "jobs")).toEqual([]);
  });
});

describe("volumeClaimTemplateSummaries", () => {
  test("summarizes name / storage / storageClass", () => {
    const sts = { metadata: { name: "db" }, spec: { volumeClaimTemplates: [
      { metadata: { name: "data" }, spec: { storageClassName: "fast", resources: { requests: { storage: "10Gi" } } } },
    ] } } as StatefulSet;
    expect(volumeClaimTemplateSummaries(sts)).toEqual([{ name: "data", storage: "10Gi", storageClass: "fast" }]);
  });
  test("returns an empty array when absent", () => {
    expect(volumeClaimTemplateSummaries({ metadata: { name: "db" } } as StatefulSet)).toEqual([]);
  });
});

