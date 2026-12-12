import { faEye, faSparkles } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { compactAge } from "@/lib/time";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { HealthSummary } from "@/panels/components/health/tones";
import type { K8sEvent } from "./types";
import { eventTitle, type EventGroup } from "./eventHealth";
import { when } from "./eventsDisplay";

interface EventRowProps {
  event: K8sEvent;
  rowKey: string;
  summary: HealthSummary<EventGroup>;
  selected: boolean;
  onAsk: () => void;
  onViewYaml: () => void;
  onSelect: () => void;
}

export function EventRow({ event, rowKey, summary, selected, onAsk, onViewYaml, onSelect }: EventRowProps) {
  const ns = event.involvedObject?.namespace ?? event.metadata.namespace;
  return (
    <ResourceRow
      rowKey={rowKey}
      name={eventTitle(event)}
      mono={false}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={[
        [{ icon: faSparkles, label: "Ask Rigel", onClick: onAsk }],
        [{ icon: faEye, label: "View raw event…", onClick: onViewYaml }],
      ]}
      quickActions={summary.group === "warnings" ? [{ icon: faSparkles, label: "Ask Rigel", onClick: onAsk }] : []}
    >
      <span className="hidden w-40 shrink-0 truncate font-mono text-2xs text-muted-foreground @3xl:block">{event.reason ?? "—"}</span>
      <span className="hidden w-24 shrink-0 truncate text-xs text-muted-foreground @4xl:block">{event.involvedObject?.kind ?? "—"}</span>
      <span className="hidden w-10 shrink-0 text-xs text-muted-foreground @2xl:block">{event.count ?? 1}×</span>
      <span className="w-16 shrink-0 text-xs text-muted-foreground">{compactAge(when(event), { suffix: true, clampFuture: true })}</span>
      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">{ns && <NamespaceChip>{ns}</NamespaceChip>}</span>
    </ResourceRow>
  );
}
