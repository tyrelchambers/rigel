import { formatDistanceToNowStrict } from "date-fns";
import { faPlay, faRotateRight } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { CronJob, DaemonSet, Job, StatefulSet, Workload, WorkloadKind } from "./types";
import { daemonSetDesired, daemonSetReady, jobCompletionsLabel, statefulSetDesired, statefulSetReady, workloadContainers } from "./workloadsDisplay";
import { nextRun, scheduleInWords, type WorkloadSummary } from "./workloadHealth";
import { workloadMenu, type WorkloadActions } from "./workloadMenu";

export const KIND_SINGULAR: Record<WorkloadKind, string> = {
  statefulsets: "StatefulSet",
  daemonsets: "DaemonSet",
  jobs: "Job",
  cronjobs: "CronJob",
};

interface WorkloadRowProps {
  workload: Workload;
  kind: WorkloadKind;
  rowKey: string;
  summary: WorkloadSummary;
  selected: boolean;
  actions: WorkloadActions;
  onSelect: () => void;
}

function detail(w: Workload, kind: WorkloadKind): { text: string; mono: boolean } {
  if (kind === "cronjobs") return { text: scheduleInWords((w as CronJob).spec?.schedule), mono: false };
  if (kind === "jobs") return { text: `${jobCompletionsLabel(w as Job).replace("/", " of ")} succeeded`, mono: false };
  return { text: workloadContainers(w, kind)[0]?.image ?? "—", mono: true };
}

function progress(w: Workload, kind: WorkloadKind): string {
  if (kind === "statefulsets") return `${statefulSetReady(w as StatefulSet)}/${statefulSetDesired(w as StatefulSet)}`;
  if (kind === "daemonsets") return `${daemonSetReady(w as DaemonSet)}/${daemonSetDesired(w as DaemonSet)} nodes`;
  if (kind === "jobs") {
    const at = (w as Job).status?.completionTime ?? (w as Job).status?.startTime ?? w.metadata.creationTimestamp;
    return at ? formatDistanceToNowStrict(at, { addSuffix: true }) : "—";
  }
  const next = nextRun(w as CronJob);
  return next ? `Next ${formatDistanceToNowStrict(next, { addSuffix: true })}` : "Not scheduled";
}

export function WorkloadRow({ workload, kind, rowKey, summary, selected, actions, onSelect }: WorkloadRowProps) {
  const { text, mono } = detail(workload, kind);
  return (
    <ResourceRow
      rowKey={rowKey}
      name={workload.metadata.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={workloadMenu(actions)}
      quickActions={[
        ...(actions.run ? [{ icon: faPlay, label: "Run now", onClick: actions.run }] : []),
        ...(actions.restart ? [{ icon: faRotateRight, label: "Restart", onClick: actions.restart }] : []),
      ]}
    >
      <span className="hidden w-24 shrink-0 text-xs text-muted-foreground @3xl:block">{KIND_SINGULAR[kind]}</span>
      <span className={`hidden w-48 shrink-0 truncate text-2xs text-muted-foreground @5xl:block ${mono ? "font-mono" : ""}`} title={text}>
        {text}
      </span>
      <span className="hidden w-28 shrink-0 truncate text-xs text-muted-foreground @2xl:block">{progress(workload, kind)}</span>
      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{workload.metadata.namespace ?? "default"}</NamespaceChip>
      </span>
    </ResourceRow>
  );
}
