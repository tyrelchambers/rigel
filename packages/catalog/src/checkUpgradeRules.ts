// CLI: check catalog apps' install.upgrade blocks.
//
//   bun run packages/catalog/src/checkUpgradeRules.ts             # all apps: problems + stale blocks (markdown)
//   bun run packages/catalog/src/checkUpgradeRules.ts --id twenty # one app; exit 1 on a problem
//
// A problem (missing or invalid block) exits 1. A stale block (not re-checked
// against upstream in UPGRADE_STALE_DAYS) is only reported, never fails.

import { CATALOG } from "./loader";
import { staleUpgrades, strategyLabel, upgradeProblems, UPGRADE_STALE_DAYS } from "./upgrades";

function main(): void {
  const i = process.argv.indexOf("--id");
  const id = i === -1 ? null : process.argv[i + 1];
  const apps = id ? CATALOG.filter((a) => a.id === id) : CATALOG;
  if (id && apps.length === 0) {
    console.error(`[FAIL] upgrade — no catalog app with id "${id}"`);
    process.exit(2);
  }

  const problems = apps.flatMap((a) => upgradeProblems(a).map((p) => ({ app: a.id, p })));
  const stale = staleUpgrades(apps);

  if (id) {
    for (const { p } of problems) console.error(`[FAIL] upgrade — ${id}: ${p}`);
    const u = apps[0].install?.upgrade;
    if (!problems.length && u) console.log(`[PASS] upgrade — ${id}: ${strategyLabel(u.strategy)}, verified ${u.verified}`);
    for (const s of stale) console.log(`[INFO] upgrade rules for ${id} are ${s.age} days old; re-check ${s.app.install?.upgrade?.docsURL}`);
  } else {
    const L: string[] = ["# Catalog upgrade rules", ""];
    if (problems.length) {
      L.push(`## Invalid upgrade blocks`, "");
      for (const { app, p } of problems) L.push(`- ${app}: ${p}`);
      L.push("");
    }
    if (stale.length) {
      L.push(`## Due for a re-check (older than ${UPGRADE_STALE_DAYS} days)`, "");
      L.push("| App | Verified | Age (days) | Upstream upgrade docs |", "| --- | --- | --- | --- |");
      for (const s of stale) L.push(`| ${s.app.id} | ${s.app.install?.upgrade?.verified} | ${s.age} | ${s.app.install?.upgrade?.docsURL} |`);
      L.push("");
    }
    if (!problems.length && !stale.length) L.push(`All ${apps.length} upgrade blocks are valid and checked within ${UPGRADE_STALE_DAYS} days.`);
    console.log(L.join("\n"));
  }
  if (problems.length) process.exit(1);
}

if (import.meta.main) main();
