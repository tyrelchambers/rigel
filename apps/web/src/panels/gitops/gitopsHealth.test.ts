import { describe, expect, it } from "vitest";
import type { GitSource } from "./gitApi";
import { itemName, repoLabel, repoWebUrl, summarizeGitOps, syncError } from "./gitopsHealth";

const source: GitSource = { name: "acme-infra", repoURL: "https://github.com/acme/infra.git", branch: "main", deployments: [] };

describe("summarizeGitOps", () => {
  it("groups folders by their last sync", () => {
    const failed = summarizeGitOps({ kind: "folder", source, dep: { name: "billing", path: "apps/billing", lastSyncedAt: "2026-12-11T10:00:00Z", lastStatus: "error", lastMessage: 'error: unknown field "spec.replica"\nmore' } });
    expect(failed).toMatchObject({ group: "failed", reason: 'unknown field "spec.replica"' });
    expect(summarizeGitOps({ kind: "folder", source, dep: { name: "web", path: "apps/web", lastSyncedAt: "2026-12-11T10:00:00Z", lastStatus: "ok" } }).group).toBe("synced");
    expect(summarizeGitOps({ kind: "folder", source, dep: { name: "new", path: "apps/new" } }).group).toBe("never");
    expect(summarizeGitOps({ kind: "repo", source }).reason).toBe("No folders added yet");
  });
});

describe("helpers", () => {
  it("labels repos and folders", () => {
    expect(itemName({ kind: "folder", source, dep: { name: "billing", path: "apps/billing" } })).toBe("acme-infra / billing");
    expect(repoLabel(source.repoURL)).toBe("github.com/acme/infra");
    expect(repoLabel("git@github.com:acme/infra.git")).toBe("github.com/acme/infra");
    expect(repoWebUrl(source.repoURL)).toBe("https://github.com/acme/infra");
    expect(syncError(undefined)).toBe("No reason recorded");
  });
});
