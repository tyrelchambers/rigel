import { describe, expect, it } from "vitest";
import type { HelmRelease, HelmRevision } from "@rigel/k8s/src/helm";
import { leafCount, manifestKinds, revisionText, rollbackTarget, summarizeRelease } from "./helmHealth";

const now = new Date("2026-06-09T12:00:00Z");
const rev = (revision: number, status: string, chartVersion: string, updated: string, description = ""): HelmRevision => ({
  revision,
  status,
  chartName: "authentik",
  chartVersion,
  updated,
  description,
});
const release = (revisions: HelmRevision[]): HelmRelease => {
  const current = revisions.find((r) => r.status === "deployed") ?? revisions[0];
  return { name: "authentik", namespace: "auth", currentRevision: current.revision, status: current.status, chartName: "authentik", chartVersion: current.chartVersion, updated: current.updated, revisions };
};

const failedUpgrade = release([
  rev(7, "failed", "2024.12.1", "2026-06-09T10:00:00Z", "Upgrade \"authentik\" failed: post-upgrade hooks failed: timed out waiting for the condition"),
  rev(6, "deployed", "2024.10.4", "2026-05-28T12:00:00Z"),
  rev(5, "superseded", "2024.10.4", "2026-05-10T12:00:00Z"),
]);

describe("summarizeRelease", () => {
  it("surfaces a failed upgrade even though the old revision still runs", () => {
    const s = summarizeRelease(failedUpgrade, now);
    expect(s.group).toBe("attention");
    expect(s.reason).toBe("Upgrade to 2024.12.1 failed 2 hours ago, still on 2024.10.4");
    expect(s.problem?.detail).toContain("timed out");
  });

  it("calls out a release stuck pending", () => {
    const s = summarizeRelease(release([rev(3, "pending-upgrade", "1.2.0", "2026-06-09T11:00:00Z"), rev(2, "deployed", "1.1.0", "2026-06-01T00:00:00Z")]), now);
    expect(s).toMatchObject({ group: "attention", status: "Stuck" });
  });

  it("shows a fresh change as in progress, and deployed as fine", () => {
    expect(summarizeRelease(release([rev(3, "pending-upgrade", "1.2.0", "2026-06-09T11:58:00Z")]), now).group).toBe("changing");
    expect(summarizeRelease(release([rev(1, "deployed", "1.0.0", "2026-06-01T00:00:00Z")]), now).group).toBe("deployed");
  });
});

describe("history helpers", () => {
  it("names each revision in plain words", () => {
    const [r7, r6, r5] = failedUpgrade.revisions;
    expect(revisionText(r7, r6)).toBe("Upgrade to 2024.12.1 failed");
    expect(revisionText(r6, r5)).toBe("2024.10.4, values changed");
    expect(revisionText(r5, undefined)).toBe("Installed 2024.10.4");
  });

  it("rolls back to the last revision that deployed cleanly", () => {
    expect(rollbackTarget(failedUpgrade)?.revision).toBe(5);
    expect(rollbackTarget(failedUpgrade, 7)?.revision).toBe(6);
  });

  it("counts what a manifest creates and the values set", () => {
    const kinds = manifestKinds("---\nkind: Deployment\n---\nkind: Service\n---\n# c\nkind: Deployment\n");
    expect([...kinds]).toEqual([["Deployment", 2], ["Service", 1]]);
    expect(leafCount({ a: 1, b: { c: 2, d: [3, 4] } })).toBe(4);
  });
});
