import { describe, expect, test } from "vitest";
import { readFileSync } from "node:fs";
import { CATALOG } from "./loader";
import type { CatalogApp } from "./types";
import { daysSinceVerified, renderUpgradeDocs, staleUpgrades, upgradeProblems } from "./upgrades";
import { UPGRADE_DOCS_PATH } from "./generateUpgradeDocs";

describe("install.upgrade", () => {
  test("every catalog app has a valid upgrade block", () => {
    const bad = CATALOG.map((a) => [a.id, upgradeProblems(a)] as const).filter(([, p]) => p.length > 0);
    expect(bad).toEqual([]);
  });

  test("flags a lockstep image or Job the manifest doesn't have", () => {
    const app = {
      id: "x",
      name: "X",
      install: {
        mode: "manifest",
        manifest: "kind: Deployment\nspec:\n  containers:\n    - image: a/b:1.0\n",
        upgrade: { strategy: "image+job", lockstep: ["a/b", "a/c"], jobs: [{ component: "migrate", when: "before" }], notes: "n", docsURL: "https://x", verified: "2026-01-01" },
      },
    } as unknown as CatalogApp;
    expect(upgradeProblems(app)).toEqual(["lockstep image a/c isn't in the manifest", 'no Job with component "migrate" in the manifest']);
  });

  test("staleness counts whole days since verified", () => {
    const app = { id: "x", install: { upgrade: { verified: "2026-01-01" } } } as unknown as CatalogApp;
    expect(daysSinceVerified(app.install!.upgrade!, new Date("2026-04-01T12:00:00Z"))).toBe(90);
    expect(staleUpgrades([app], new Date("2026-04-01T00:00:00Z"))).toEqual([]);
    expect(staleUpgrades([app], new Date("2026-04-02T00:00:00Z")).map((s) => s.age)).toEqual([91]);
  });

  test("packages/catalog/UPGRADES.md matches the catalog", () => {
    expect(readFileSync(UPGRADE_DOCS_PATH, "utf8")).toBe(renderUpgradeDocs(CATALOG));
  });
});
