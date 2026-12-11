import { useNavigate } from "react-router";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight, faArrowsRotate, faCodeBranch, faFileCode, faFolderPlus, faLink, faXmark } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToResource } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { TONE_DOT, type HealthSummary } from "@/panels/components/health/tones";
import type { Deployment } from "@/panels/deployments/types";
import type { DeploymentSummary } from "@/panels/deployments/deploymentHealth";
import type { GitDeployment, GitSource } from "./gitApi";
import { itemName, repoLabel, repoWebUrl, syncedAgo, type GitOpsItem, type SyncGroup } from "./gitopsHealth";
import { gitopsMenu, type GitOpsActions } from "./gitopsMenu";
import type { WorkloadRef } from "./linkSource";

interface GitOpsDrawerProps {
  item: GitOpsItem;
  summary: HealthSummary<SyncGroup>;
  /** Workloads linked to this folder, with their health. */
  managed: { workload: Deployment; summary: DeploymentSummary }[];
  /** Every folder a workload could be linked to (for unlinked workloads). */
  folders: { source: GitSource; dep: GitDeployment }[];
  actions: GitOpsActions;
  onUnlink: (w: WorkloadRef) => void;
  onLinkTo: (folder: { source: GitSource; dep: GitDeployment }) => void;
  onClose: () => void;
}

const ROW = "group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs";
const BUTTON_ROW = `${ROW} outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset`;

export function GitOpsDrawer({ item, summary, managed, folders, actions, onUnlink, onLinkTo, onClose }: GitOpsDrawerProps) {
  const navigate = useNavigate();
  const source = item.kind === "unlinked" ? null : item.source;
  const dep = item.kind === "folder" ? item.dep : null;
  const web = source ? repoWebUrl(source.repoURL) : null;

  const subtitle =
    item.kind === "folder"
      ? [`${item.dep.path} on ${item.source.branch}`, syncedAgo(item.dep) ? `last synced ${syncedAgo(item.dep)}` : "never synced"].join(", ")
      : item.kind === "repo"
        ? `${repoLabel(item.source.repoURL)} on ${item.source.branch}, no folders yet`
        : "Running in the cluster, but no repo owns it";

  return (
    <DetailDrawer
      name={itemName(item)}
      namespace={item.kind === "unlinked" ? (item.workload.metadata.namespace ?? "default") : "repo"}
      summary={summary}
      subtitle={subtitle}
      menu={gitopsMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      problemAction={
        actions.editFiles ? (
          <Button variant="muted" size="sm" onClick={actions.editFiles}>
            <FontAwesomeIcon icon={faFileCode} /> Edit files
          </Button>
        ) : undefined
      }
      toolbar={
        <>
          {actions.sync && (
            <Button variant="muted" size="sm" onClick={actions.sync}>
              <FontAwesomeIcon icon={faArrowsRotate} /> Sync now
            </Button>
          )}
          {actions.editFiles && (
            <Button variant="muted" size="sm" onClick={actions.editFiles}>
              <FontAwesomeIcon icon={faFileCode} /> Edit files
            </Button>
          )}
          {item.kind === "repo" && actions.addFolder && (
            <Button variant="muted" size="sm" onClick={actions.addFolder}>
              <FontAwesomeIcon icon={faFolderPlus} /> Add folder
            </Button>
          )}
          {item.kind === "unlinked" && actions.openDeployment && (
            <Button variant="muted" size="sm" onClick={actions.openDeployment}>
              <FontAwesomeIcon icon={faArrowRight} /> Open deployment
            </Button>
          )}
        </>
      }
    >
      {dep?.lastSyncedAt && (
        <DrawerSection title="Last sync">
          <FactList>
            {dep.lastSyncedSha && (
              <Fact label="Commit">
                <span className="font-mono">{dep.lastSyncedSha.slice(0, 7)}</span>
              </Fact>
            )}
            <Fact label="When">{syncedAgo(dep)}</Fact>
            <Fact label="Result">{dep.lastStatus === "error" ? "Failed" : "Applied"}</Fact>
          </FactList>
        </DrawerSection>
      )}

      {item.kind === "folder" && (
        <DrawerSection
          title="Apps it manages"
          action={
            actions.linkWorkload && (
              <DrawerPill icon={faLink} onClick={actions.linkWorkload}>
                Link a workload
              </DrawerPill>
            )
          }
        >
          {managed.length === 0 ? (
            <p className="text-xs text-muted-foreground">No workload is linked yet. Linking tells Rigel where a workload's manifests live, so fixes can come back as pull requests.</p>
          ) : (
            <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
              {managed.map(({ workload: w, summary: s }) => (
                <li key={`${w.metadata.namespace}/${w.metadata.name}`} className="flex items-center">
                  <button type="button" onClick={() => goToResource(navigate, { kind: "deployments", name: w.metadata.name, namespace: w.metadata.namespace, uid: w.metadata.uid })} className={BUTTON_ROW}>
                    <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[s.tone])} />
                    <span className="w-36 shrink-0 truncate font-mono font-semibold">{w.metadata.name}</span>
                    <span className="min-w-0 flex-1 truncate text-muted-foreground">Deployment, {(s.reason ?? "healthy").replace(/^./, (c) => c.toLowerCase())}</span>
                    <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/item:text-foreground" />
                  </button>
                  <Button
                    variant="ghost"
                    size="icon-xs"
                    className="mr-2"
                    aria-label={`Unlink ${w.metadata.name}`}
                    title="Unlink"
                    onClick={() => onUnlink({ name: w.metadata.name, namespace: w.metadata.namespace ?? "default", kind: "deployment" })}
                  >
                    <FontAwesomeIcon icon={faXmark} />
                  </Button>
                </li>
              ))}
            </ul>
          )}
        </DrawerSection>
      )}

      {item.kind === "unlinked" && (
        <DrawerSection title="Link it to a folder">
          {folders.length === 0 ? (
            <p className="text-xs text-muted-foreground">Add a repo first, then link this deployment to the folder that holds its manifests.</p>
          ) : (
            <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
              {folders.map((f) => (
                <li key={`${f.source.name}/${f.dep.name}`}>
                  <button type="button" onClick={() => onLinkTo(f)} className={BUTTON_ROW}>
                    <FontAwesomeIcon icon={faLink} className="size-3 shrink-0 text-[var(--fg-tertiary)]" />
                    <span className="min-w-0 flex-1 truncate font-mono font-semibold">
                      {f.source.name} / {f.dep.name}
                    </span>
                    <span className="shrink-0 font-mono text-muted-foreground">{f.dep.path}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </DrawerSection>
      )}

      {source && (
        <DrawerSection title="Source">
          <FactList>
            <Fact label="Repo">
              {web ? (
                <DrawerPill icon={faCodeBranch} mono href={web}>
                  {repoLabel(source.repoURL)}
                </DrawerPill>
              ) : (
                <span className="font-mono">{repoLabel(source.repoURL)}</span>
              )}
            </Fact>
            <Fact label="Branch">
              <span className="font-mono">{source.branch}</span>
            </Fact>
            {dep && (
              <Fact label="Folder">
                <span className="font-mono">{dep.path}</span>
              </Fact>
            )}
            <Fact label="Syncs">When you press Sync now</Fact>
          </FactList>
        </DrawerSection>
      )}
    </DetailDrawer>
  );
}
