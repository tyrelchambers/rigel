import { differenceInMinutes, formatDistanceStrict } from "date-fns";
import type { HelmRelease, HelmRevision } from "@rigel/k8s/src/helm";
import type { HealthSummary } from "@/panels/components/health/tones";

export type ReleaseGroup = "attention" | "changing" | "deployed";

export const RELEASE_GROUPS: { value: ReleaseGroup; label: string }[] = [
  { value: "attention", label: "Needs attention" },
  { value: "changing", label: "Changing" },
  { value: "deployed", label: "Deployed" },
];

/** Helm holds a lock while pending; past this it's almost always stuck. */
const STUCK_MINUTES = 10;

const OPERATION: Record<string, string> = {
  "pending-install": "Installing",
  "pending-upgrade": "Upgrading",
  "pending-rollback": "Rolling back",
  uninstalling: "Uninstalling",
};

/** The newest revision, which may be a failed attempt above the one running. */
export function latestRevision(r: HelmRelease): HelmRevision {
  return r.revisions[0]!;
}

/** The newest revision before `below` that deployed cleanly, i.e. a safe rollback target. */
export function rollbackTarget(r: HelmRelease, below = r.currentRevision): HelmRevision | undefined {
  return r.revisions.find((rv) => rv.revision < below && (rv.status === "superseded" || rv.status === "deployed"));
}

/** Plain words for a revision in the history list. */
export function revisionText(rv: HelmRevision, prev: HelmRevision | undefined): string {
  const v = rv.chartVersion;
  if (rv.status === "failed") return prev ? `Upgrade to ${v} failed` : `Install of ${v} failed`;
  if (rv.status.startsWith("pending") || rv.status === "uninstalling") return `${OPERATION[rv.status] ?? rv.status} ${v}`;
  if (/^rollback/i.test(rv.description ?? "")) return `Rolled back, on ${v}`;
  if (!prev) return `Installed ${v}`;
  if (prev.chartVersion !== v) return `Upgraded to ${v}`;
  return `${v}, values changed`;
}

export function summarizeRelease(r: HelmRelease, now: Date = new Date()): HealthSummary<ReleaseGroup> {
  const latest = latestRevision(r);
  const ago = latest.updated ? formatDistanceStrict(latest.updated, now, { addSuffix: true }) : "";

  if (latest.status === "failed") {
    const upgrade = latest.revision > r.currentRevision && r.status === "deployed";
    const target = rollbackTarget(r, latest.revision);
    return {
      group: "attention",
      tone: "failing",
      status: upgrade ? "Upgrade failed" : "Failed",
      reason: upgrade
        ? `Upgrade to ${latest.chartVersion} failed ${ago}, still on ${r.chartVersion}`
        : `${latest.revision === 1 ? "Install" : "Last change"} failed ${ago}`,
      problem: {
        headline: upgrade ? `The upgrade to ${latest.chartVersion} failed` : `Revision ${latest.revision} failed`,
        detail: `${(latest.description || "Helm didn't say why.").replace(/([^.!?])$/, "$1.")}${upgrade ? ` Helm left the release on ${r.chartVersion}, which is still running.` : ""}${target && !upgrade ? ` Rolling back to revision ${target.revision} restores the last version that deployed.` : ""}`,
      },
    };
  }

  const op = OPERATION[latest.status];
  if (op) {
    const stuck = latest.updated ? differenceInMinutes(now, latest.updated) >= STUCK_MINUTES : false;
    if (stuck) {
      return {
        group: "attention",
        tone: "failing",
        status: "Stuck",
        reason: `${op} since ${ago}, Helm still holds the lock`,
        problem: {
          headline: `Stuck ${op.toLowerCase()}`,
          detail: "Helm is still marked as busy with this release, so new upgrades are refused. This usually means the helm process was interrupted; rolling back clears the lock.",
        },
      };
    }
    return { group: "changing", tone: "progressing", status: op, reason: `${op} ${latest.chartVersion}, started ${ago}`, problem: null };
  }

  return { group: "deployed", tone: "ok", status: null, reason: null, problem: null };
}

/** Kind → count of what the release's manifest creates. */
export function manifestKinds(manifest: string | undefined): Map<string, number> {
  const out = new Map<string, number>();
  for (const doc of (manifest ?? "").split(/^---\s*$/m)) {
    const kind = /^kind:\s*(\S+)/m.exec(doc)?.[1];
    if (kind) out.set(kind, (out.get(kind) ?? 0) + 1);
  }
  return out;
}

/** Count of values the user set, counting each leaf once. */
export function leafCount(value: unknown): number {
  if (value === null || typeof value !== "object") return 1;
  const entries = Array.isArray(value) ? value : Object.values(value as object);
  return entries.reduce((n: number, v) => n + leafCount(v), 0);
}
