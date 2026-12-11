import { formatDistanceStrict } from "date-fns";
import type { HealthSummary } from "@/panels/components/health/tones";
import type { Deployment } from "@/panels/deployments/types";
import type { GitDeployment, GitSource } from "./gitApi";

export type SyncGroup = "failed" | "never" | "synced" | "unlinked";

export const SYNC_GROUPS: { value: SyncGroup; label: string }[] = [
  { value: "failed", label: "Sync failed" },
  { value: "never", label: "Never synced" },
  { value: "synced", label: "Synced" },
  { value: "unlinked", label: "Not linked to a repo" },
];

/** A folder synced from a repo, a repo with no folders yet, or a workload no repo owns. */
export type GitOpsItem =
  | { kind: "folder"; source: GitSource; dep: GitDeployment }
  | { kind: "repo"; source: GitSource }
  | { kind: "unlinked"; workload: Deployment };

export function itemKey(i: GitOpsItem): string {
  if (i.kind === "folder") return `folder/${i.source.name}/${i.dep.name}`;
  if (i.kind === "repo") return `repo/${i.source.name}`;
  return `unlinked/${i.workload.metadata.uid || `${i.workload.metadata.namespace}/${i.workload.metadata.name}`}`;
}

export function itemName(i: GitOpsItem): string {
  if (i.kind === "folder") return `${i.source.name} / ${i.dep.name}`;
  if (i.kind === "repo") return i.source.name;
  return i.workload.metadata.name;
}

/** The first line of a sync error, without kubectl's "error: " prefix. */
export function syncError(message: string | undefined): string {
  const line = (message ?? "").split("\n").find((l) => l.trim()) ?? "";
  return line.replace(/^error:\s*/i, "").trim() || "No reason recorded";
}

/** "github.com/acme/infra" from a clone URL. */
export function repoLabel(url: string): string {
  return url.replace(/^https?:\/\//, "").replace(/^git@([^:]+):/, "$1/").replace(/\.git$/, "");
}

/** A browsable https URL for a repo, when the clone URL allows one. */
export function repoWebUrl(url: string): string | null {
  const label = repoLabel(url);
  return /^[\w.-]+\/[\w.-]+\/[\w.-]+/.test(label) ? `https://${label}` : null;
}

export function summarizeGitOps(i: GitOpsItem): HealthSummary<SyncGroup> {
  if (i.kind === "unlinked") return { group: "unlinked", tone: "inactive", status: null, reason: null, problem: null };
  if (i.kind === "repo") return { group: "never", tone: "inactive", status: null, reason: "No folders added yet", problem: null };
  const dep = i.dep;
  if (!dep.lastSyncedAt) return { group: "never", tone: "inactive", status: null, reason: "Never synced", problem: null };
  if (dep.lastStatus === "error") {
    const err = syncError(dep.lastMessage);
    return {
      group: "failed",
      tone: "failing",
      status: "Sync failed",
      reason: err,
      problem: {
        headline: "The last sync failed",
        detail: `${dep.lastMessage?.trim() || "kubectl didn't say why."} The cluster still runs whatever the previous successful sync applied.`,
      },
    };
  }
  return { group: "synced", tone: "ok", status: null, reason: null, problem: null };
}

/** "12 minutes ago" for a folder's last sync. */
export function syncedAgo(dep: GitDeployment, now: Date = new Date()): string | null {
  return dep.lastSyncedAt ? formatDistanceStrict(dep.lastSyncedAt, now, { addSuffix: true }) : null;
}
