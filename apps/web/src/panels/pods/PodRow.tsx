import { faScroll, faTrash } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Sparkline } from "@/components/Sparkline";
import type { PodMetricsEntry } from "@/lib/useMetricsHistory";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import { RestartCount } from "@/panels/components/health/RestartCount";
import type { Pod } from "./types";
import { readyText, relativeAge, restartCount } from "./podDisplay";
import type { PodSummary } from "./podHealth";
import { podMenu, type PodActions } from "./podMenu";

interface PodRowProps {
  pod: Pod;
  rowKey: string;
  summary: PodSummary;
  metrics: PodMetricsEntry | undefined;
  showMetrics: boolean;
  selected: boolean;
  actions: PodActions;
  onSelect: () => void;
}

export function PodRow({ pod, rowKey, summary, metrics, showMetrics, selected, actions, onSelect }: PodRowProps) {
  return (
    <ResourceRow
      rowKey={rowKey}
      name={pod.metadata.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={podMenu(actions)}
      quickActions={[
        { icon: faScroll, label: "View logs", onClick: actions.logs },
        { icon: faTrash, label: "Delete", onClick: actions.remove },
      ]}
    >
      {showMetrics && (
        <>
          <Metric title="CPU" values={metrics?.cpuSeries} text={metrics && `${metrics.cpuNow}m`} color="var(--chart-1)" />
          <Metric title="Memory" values={metrics?.memSeries} text={metrics && `${metrics.memNow}Mi`} color="var(--chart-2)" />
        </>
      )}

      <RestartCount count={restartCount(pod)} className="hidden w-9 @2xl:flex" />

      <span className="hidden w-24 shrink-0 truncate text-xs text-muted-foreground @3xl:block" title={pod.spec?.nodeName}>
        {pod.spec?.nodeName ?? "—"}
      </span>

      <span className="hidden w-9 shrink-0 text-xs text-muted-foreground @3xl:block">
        {relativeAge(pod.metadata.creationTimestamp)}
      </span>

      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{pod.metadata.namespace ?? "default"}</NamespaceChip>
      </span>

      <span className="w-8 shrink-0 text-right font-mono text-2xs font-semibold text-muted-foreground tabular-nums">
        {readyText(pod)}
      </span>
    </ResourceRow>
  );
}

function Metric({ title, values, text, color }: { title: string; values?: number[]; text?: string; color: string }) {
  return (
    <span title={title} className="hidden w-24 shrink-0 items-center gap-2 @5xl:flex">
      {text && (
        <>
          <span className="w-10">{values && <Sparkline values={values} color={color} width={40} height={14} />}</span>
          <span className="font-mono text-2xs text-muted-foreground">{text}</span>
        </>
      )}
    </span>
  );
}
