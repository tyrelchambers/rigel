// Per-app upgrade rules (`install.upgrade` in catalog.json): validation, the
// staleness check, and the generated packages/catalog/UPGRADES.md.
//
// The block holds only rules that rarely change (strategy, lockstep images,
// version stops, migrate steps, upstream docs link). Notes for a specific jump
// come from upstream release notes at update time, so they can't go stale here.

import type { AppUpgrade, CatalogApp, UpgradeStrategy } from "./types";
import { manifestImages } from "./manifestImages";
import { imageRepoPath, repoPathsMatch } from "./detection";

export const UPGRADE_STRATEGIES: UpgradeStrategy[] = ["image", "image+job", "stepped", "helm", "manual"];

/** Days after `verified` before a block is reported as due for a re-check. */
export const UPGRADE_STALE_DAYS = 90;

const STRATEGY_LABEL: Record<UpgradeStrategy, string> = {
  image: "Image swap",
  "image+job": "Image swap + migrate step",
  stepped: "Stepped",
  helm: "Helm chart",
  manual: "Manual",
};

export function strategyLabel(s: UpgradeStrategy): string {
  return STRATEGY_LABEL[s];
}

/** Job components (`app.kubernetes.io/component`) of every Job in a manifest. */
function manifestJobComponents(manifest: string): string[] {
  const out: string[] = [];
  for (const doc of manifest.split(/^---$/m)) {
    if (!/^kind:\s*Job\s*$/m.test(doc)) continue;
    const m = doc.match(/app\.kubernetes\.io\/component:\s*["']?([\w.-]+)/);
    if (m) out.push(m[1]);
  }
  return out;
}

/** Problems with an app's upgrade block; empty when it's valid. */
export function upgradeProblems(app: CatalogApp): string[] {
  const u = app.install?.upgrade;
  if (!u) return ["missing install.upgrade"];
  const p: string[] = [];
  if (!UPGRADE_STRATEGIES.includes(u.strategy)) p.push(`unknown strategy "${u.strategy}"`);
  if (!u.notes?.trim()) p.push("notes is empty");
  if (!/^https:\/\//.test(u.docsURL ?? "")) p.push("docsURL must be an https URL");
  if (!/^\d{4}-\d{2}-\d{2}$/.test(u.verified ?? "") || Number.isNaN(Date.parse(u.verified))) p.push("verified must be YYYY-MM-DD");
  const helm = app.install?.mode === "helm";
  if (helm && (u.strategy === "image" || u.strategy === "image+job")) p.push(`a Helm app can't use the "${u.strategy}" strategy`);
  if (!helm && u.strategy === "helm") p.push('only Helm apps can use the "helm" strategy');
  if (u.strategy === "image+job" && !u.jobs?.length && !u.commands?.length) p.push('"image+job" needs jobs or commands');
  if (u.steps !== undefined && !(u.steps === "each-major" || u.steps === "each-minor" || (Array.isArray(u.steps) && u.steps.length > 0))) {
    p.push('steps must be "each-major", "each-minor" or a non-empty list of versions');
  }
  const manifest = app.install?.manifest ?? "";
  if (u.lockstep?.length) {
    const images = manifestImages(manifest).map(imageRepoPath);
    for (const l of u.lockstep) {
      if (!images.some((i) => repoPathsMatch(i, imageRepoPath(l)))) p.push(`lockstep image ${l} isn't in the manifest`);
    }
  }
  if (u.jobs?.length) {
    const jobs = manifestJobComponents(manifest);
    for (const j of u.jobs) if (!jobs.includes(j.component)) p.push(`no Job with component "${j.component}" in the manifest`);
  }
  return p;
}

/** Whole days between `verified` and `today` (both YYYY-MM-DD or Date). */
export function daysSinceVerified(u: AppUpgrade, today: Date = new Date()): number {
  const v = Date.parse(`${u.verified}T00:00:00Z`);
  const t = Date.UTC(today.getUTCFullYear(), today.getUTCMonth(), today.getUTCDate());
  return Math.floor((t - v) / 86_400_000);
}

/** Apps whose upgrade block hasn't been re-checked within `days`. */
export function staleUpgrades(apps: CatalogApp[], today: Date = new Date(), days = UPGRADE_STALE_DAYS): { app: CatalogApp; age: number }[] {
  const out: { app: CatalogApp; age: number }[] = [];
  for (const app of apps) {
    const u = app.install?.upgrade;
    if (!u) continue;
    const age = daysSinceVerified(u, today);
    if (age > days) out.push({ app, age });
  }
  return out.sort((a, b) => b.age - a.age);
}

function stepsText(u: AppUpgrade): string {
  if (!u.steps) return "";
  if (u.steps === "each-major") return "One major version at a time.";
  if (u.steps === "each-minor") return "One minor version at a time.";
  return `Stop at ${u.steps.join(", then ")} on the way up.`;
}

const cell = (s: string) => s.replace(/\|/g, "\\|").replace(/\n/g, " ");

/** packages/catalog/UPGRADES.md, generated from every app's upgrade block. */
export function renderUpgradeDocs(apps: CatalogApp[]): string {
  const sorted = [...apps].sort((a, b) => a.name.localeCompare(b.name));
  const L: string[] = [];
  L.push("# Catalog app upgrades");
  L.push("");
  L.push("<!-- Generated from install.upgrade in packages/catalog/catalog.json. Edit the catalog, then run:");
  L.push("     bun run packages/catalog/src/generateUpgradeDocs.ts -->");
  L.push("");
  L.push("How each catalog app moves to a newer version. Each entry keeps only rules that rarely change; read the upstream release notes for the specific jump (Rigel shows them in the update confirm sheet).");
  L.push("");
  L.push("| Strategy | What an update does |");
  L.push("| --- | --- |");
  L.push("| Image swap | Change the tag; migrations run on start. |");
  L.push("| Image swap + migrate step | Change the tag and run the listed migrate Job or command. |");
  L.push("| Stepped | Hop through the listed versions instead of jumping straight to the newest. |");
  L.push("| Helm chart | `helm upgrade`, with the chart-specific notes below. |");
  L.push("| Manual | Hand steps; Rigel links here instead of offering one-click update. |");
  L.push("");
  L.push("| App | Strategy | Backup | Rollback by tag | Verified |");
  L.push("| --- | --- | --- | --- | --- |");
  for (const a of sorted) {
    const u = a.install?.upgrade;
    if (!u) continue;
    L.push(`| [${cell(a.name)}](#${a.id}) | ${strategyLabel(u.strategy)} | ${u.backup ?? "—"} | ${u.reversible === false ? "no" : u.reversible ? "yes" : "—"} | ${u.verified} |`);
  }
  for (const a of sorted) {
    const u = a.install?.upgrade;
    if (!u) continue;
    L.push("");
    L.push(`<a id="${a.id}"></a>`);
    L.push(`## ${a.name}`);
    L.push("");
    L.push(`**${strategyLabel(u.strategy)}.** ${u.notes}`);
    const facts: string[] = [];
    const st = stepsText(u);
    if (st) facts.push(`Steps: ${st}`);
    if (u.lockstep?.length) facts.push(`Move together: ${u.lockstep.map((i) => `\`${i}\``).join(", ")}`);
    for (const j of u.jobs ?? []) facts.push(`Recreate the \`${j.component}\` Job with the new tag ${j.when} the app rolls`);
    for (const c of u.commands ?? []) facts.push(`Run ${c.when} the app rolls: \`${c.run}\``);
    for (const d of u.deps ?? []) facts.push(`Needs \`${d.image}\`${d.minVersion ? ` ${d.minVersion} or newer` : ""}${d.note ? `: ${d.note}` : ""}`);
    if (u.backup) facts.push(`Backup: ${u.backup}${u.reversible === false ? "; rolling back the tag isn't enough, restore the backup" : ""}`);
    for (const b of u.breaking ?? []) facts.push(`From ${b.at}: ${b.note}`);
    if (facts.length) {
      L.push("");
      for (const f of facts) L.push(`- ${f}`);
    }
    L.push("");
    L.push(`[Upstream upgrade docs](${u.docsURL}) · verified ${u.verified}`);
  }
  L.push("");
  return L.join("\n");
}
