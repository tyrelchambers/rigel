import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faCodeBranch, faEllipsis, faRotateRight, faSliders } from "@awesome.me/kit-6050953220/icons/classic/solid";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import { Button } from "@/components/ui/button";
import { compactAge } from "@/lib/time";
import { cn } from "@/lib/utils";
import type { Deployment } from "./types";
import { desiredReplicas, firstImage, imageRepo, imageTag } from "./deploymentDisplay";
import type { DeploymentSummary } from "./deploymentHealth";
import { DeploymentMenuItems, type DeploymentActions } from "./DeploymentMenuItems";
import { HEALTH_DOT, HEALTH_TEXT } from "./healthStyles";
import { ReplicaBar } from "./ReplicaBar";

interface DeploymentRowProps {
  d: Deployment;
  rowKey: string;
  summary: DeploymentSummary;
  selected: boolean;
  actions: DeploymentActions;
  onSelect: () => void;
}

export function DeploymentRow({ d, rowKey, summary, selected, actions, onSelect }: DeploymentRowProps) {
  const image = firstImage(d);
  const scaledToZero = desiredReplicas(d) === 0;

  function openContextMenu(e: React.MouseEvent<HTMLButtonElement>) {
    const r = e.currentTarget.getBoundingClientRect();
    e.currentTarget
      .closest('[data-slot="context-menu-trigger"]')
      ?.dispatchEvent(
        new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: r.right, clientY: r.bottom }),
      );
  }

  return (
    <ContextMenu>
      <ContextMenuTrigger
        data-row-key={rowKey}
        className={cn(
          "group/row relative flex items-center gap-3 rounded-md px-3 hover:bg-card",
          summary.reason ? "py-2" : "py-2.5",
          selected && "bg-[var(--accent-dim)] ring-1 ring-[var(--accent-primary)] ring-inset hover:bg-[var(--accent-dim)]",
        )}
      >
        <span
          aria-hidden
          className={cn(
            "size-2 shrink-0 rounded-full",
            scaledToZero ? "border-2 border-[var(--fg-tertiary)]" : HEALTH_DOT[summary.group],
          )}
        />

        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onSelect}
              aria-pressed={selected}
              className="min-w-0 truncate text-left font-mono text-xs font-semibold outline-none after:absolute after:inset-0 after:rounded-md focus-visible:after:ring-2 focus-visible:after:ring-ring/50"
            >
              {d.metadata.name}
            </button>
            {actions.linkedSource && (
              <span title={`Linked to GitOps source: ${actions.linkedSource}`} className="relative shrink-0">
                <FontAwesomeIcon icon={faCodeBranch} className="size-3 text-muted-foreground" />
              </span>
            )}
          </div>
          {summary.reason && (
            <p
              title={summary.reason}
              className={cn(
                "mt-0.5 truncate text-2xs",
                scaledToZero ? "text-muted-foreground" : HEALTH_TEXT[summary.group],
              )}
            >
              {summary.reason}
            </p>
          )}
        </div>

        <div className="relative hidden shrink-0 items-center opacity-0 group-hover/row:opacity-100 focus-within:opacity-100 @2xl:flex">
          <Button variant="ghost" size="icon-xs" aria-label={`Restart ${d.metadata.name}`} title="Restart" onClick={actions.restart}>
            <FontAwesomeIcon icon={faRotateRight} />
          </Button>
          <Button variant="ghost" size="icon-xs" aria-label={`Scale ${d.metadata.name}`} title="Scale" onClick={actions.scale}>
            <FontAwesomeIcon icon={faSliders} />
          </Button>
          <Button variant="ghost" size="icon-xs" aria-label={`More actions for ${d.metadata.name}`} title="More" onClick={openContextMenu}>
            <FontAwesomeIcon icon={faEllipsis} />
          </Button>
        </div>

        <div className="hidden w-72 shrink-0 font-mono text-2xs @5xl:flex" title={image}>
          {image && (
            <>
              <span className="truncate text-muted-foreground">{imageRepo(image)}</span>
              <span className="max-w-32 shrink-0 truncate">:{imageTag(image)}</span>
            </>
          )}
        </div>

        <span className="hidden w-16 shrink-0 text-xs text-muted-foreground @3xl:block">
          {compactAge(summary.deployedAt, { suffix: true, clampFuture: true })}
        </span>

        <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
          <span className="max-w-full truncate rounded-sm border border-[var(--border-subtle)] bg-[var(--surface-sunken)] px-1.5 py-px font-mono text-3xs font-medium text-muted-foreground">
            {d.metadata.namespace ?? "default"}
          </span>
        </span>

        <ReplicaBar summary={summary} className="h-1.5 w-12" />
        <span className="w-8 shrink-0 text-right font-mono text-2xs font-semibold text-muted-foreground tabular-nums">
          {summary.ready}/{summary.desired}
        </span>
      </ContextMenuTrigger>
      <ContextMenuContent>
        <DeploymentMenuItems actions={actions} Item={ContextMenuItem} Separator={ContextMenuSeparator} />
      </ContextMenuContent>
    </ContextMenu>
  );
}
