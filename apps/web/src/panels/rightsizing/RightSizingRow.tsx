import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight, faCheck } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { cn } from "@/lib/utils";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import { formatCpuCores, formatMemBytes } from "./displayHelper";
import { rightSizingMenu, type RightSizingActions } from "./rightSizingMenu";
import type { WorkloadKind, WorkloadRightSizing } from "./types";
import { resourceChange, type FitSummary, type ResourceChange } from "./workloadFit";

export const KIND_LABEL: Record<WorkloadKind, string> = {
  deployment: "Deployment",
  statefulset: "StatefulSet",
  daemonset: "DaemonSet",
};

interface RightSizingRowProps {
  workload: WorkloadRightSizing;
  rowKey: string;
  summary: FitSummary;
  selected: boolean;
  actions: RightSizingActions;
  onSelect: () => void;
}

export function RightSizingRow({ workload, rowKey, summary, selected, actions, onSelect }: RightSizingRowProps) {
  return (
    <ResourceRow
      rowKey={rowKey}
      name={workload.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={rightSizingMenu(actions)}
      quickActions={actions.applySole ? [{ icon: faCheck, label: actions.applyLabel, onClick: actions.applySole }] : []}
    >
      <Change change={resourceChange(workload, "cpu")} className="hidden w-44 @5xl:flex" />
      <Change change={resourceChange(workload, "memory")} className="hidden w-56 @3xl:flex" />

      <span className="hidden w-44 shrink-0 truncate text-xs text-[var(--status-pending)] @4xl:block" title={freeText(workload) ?? undefined}>
        {freeText(workload)}
      </span>

      <span className="hidden w-20 shrink-0 text-xs text-muted-foreground @5xl:block">{KIND_LABEL[workload.kind]}</span>

      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{workload.namespace}</NamespaceChip>
      </span>
    </ResourceRow>
  );
}

export function freeText(w: Pick<WorkloadRightSizing, "reclaimableMemBytes" | "reclaimableCpuCores">): string | null {
  const parts = [
    ...(w.reclaimableMemBytes > 0 ? [formatMemBytes(w.reclaimableMemBytes)] : []),
    ...(w.reclaimableCpuCores > 0 ? [`${formatCpuCores(w.reclaimableCpuCores)} CPU`] : []),
  ];
  return parts.length > 0 ? `${parts.join(", ")} to free` : null;
}

function Change({ change, className }: { change: ResourceChange; className: string }) {
  return (
    <span className={cn("shrink-0 items-center gap-1.5 text-2xs whitespace-nowrap", className)}>
      <span className="text-[var(--fg-tertiary)]">{change.label}</span>
      <span className={cn("font-mono", change.suggested && "text-muted-foreground")}>{change.now}</span>
      {change.suggested && (
        <>
          <FontAwesomeIcon icon={faArrowRight} className="size-2.5 text-[var(--fg-tertiary)]" />
          <span className="font-mono font-semibold">{change.suggested}</span>
        </>
      )}
    </span>
  );
}
