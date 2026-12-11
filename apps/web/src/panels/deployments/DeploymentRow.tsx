import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faCodeBranch, faRotateRight, faSliders } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { compactAge } from "@/lib/time";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { Deployment } from "./types";
import { firstImage, imageRepo, imageTag } from "./deploymentDisplay";
import type { DeploymentSummary } from "./deploymentHealth";
import { deploymentMenu, type DeploymentActions } from "./deploymentMenu";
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

  return (
    <ResourceRow
      rowKey={rowKey}
      name={d.metadata.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={deploymentMenu(actions)}
      quickActions={[
        { icon: faRotateRight, label: "Restart", onClick: actions.restart },
        { icon: faSliders, label: "Scale", onClick: actions.scale },
      ]}
      badge={
        actions.linkedSource && (
          <span title={`Linked to GitOps source: ${actions.linkedSource}`} className="relative shrink-0">
            <FontAwesomeIcon icon={faCodeBranch} className="size-3 text-muted-foreground" />
          </span>
        )
      }
    >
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
        <NamespaceChip>{d.metadata.namespace ?? "default"}</NamespaceChip>
      </span>

      <ReplicaBar summary={summary} className="h-1.5 w-12" />
      <span className="w-8 shrink-0 text-right font-mono text-2xs font-semibold text-muted-foreground tabular-nums">
        {summary.ready}/{summary.desired}
      </span>
    </ResourceRow>
  );
}
