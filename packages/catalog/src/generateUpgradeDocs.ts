// CLI: regenerate docs/catalog/upgrades.md from every app's install.upgrade.
//
//   bun run packages/catalog/src/generateUpgradeDocs.ts           # write
//   bun run packages/catalog/src/generateUpgradeDocs.ts --check   # exit 1 if out of date

import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CATALOG } from "./loader";
import { renderUpgradeDocs } from "./upgrades";

export const UPGRADE_DOCS_PATH = resolve(dirname(fileURLToPath(import.meta.url)), "../../../docs/catalog/upgrades.md");

function main(): void {
  const want = renderUpgradeDocs(CATALOG);
  if (process.argv.includes("--check")) {
    let have = "";
    try {
      have = readFileSync(UPGRADE_DOCS_PATH, "utf8");
    } catch {}
    if (have !== want) {
      console.error("docs/catalog/upgrades.md is out of date; run packages/catalog/src/generateUpgradeDocs.ts");
      process.exit(1);
    }
    return;
  }
  mkdirSync(dirname(UPGRADE_DOCS_PATH), { recursive: true });
  writeFileSync(UPGRADE_DOCS_PATH, want);
  console.log(`wrote ${UPGRADE_DOCS_PATH}`);
}

if (import.meta.main) main();
