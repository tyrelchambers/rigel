import { faArrowRight, faArrowsLeftRight } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { cn } from "@/lib/utils";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import { TONE_TEXT, type HealthSummary } from "@/panels/components/health/tones";
import type { Flow } from "./types";
import { flowName, podsText, type FlowGroup } from "./connectivityHealth";

interface FlowRowProps {
  flow: Flow;
  rowKey: string;
  summary: HealthSummary<FlowGroup>;
  selected: boolean;
  onAsk: () => void;
  onOpenService: () => void;
  onSelect: () => void;
}

export function FlowRow({ flow, rowKey, summary, selected, onAsk, onOpenService, onSelect }: FlowRowProps) {
  return (
    <ResourceRow
      rowKey={rowKey}
      name={flowName(flow)}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={[
        [{ icon: faArrowsLeftRight, label: "Ask Rigel", onClick: onAsk }],
        ...(flow.serviceExists ? [[{ icon: faArrowRight, label: "Open service", onClick: onOpenService }]] : []),
      ]}
      quickActions={flow.serviceExists ? [{ icon: faArrowRight, label: "Open service", onClick: onOpenService }] : []}
    >
      <span className={cn("hidden w-40 shrink-0 items-center gap-1.5 truncate font-mono text-2xs @3xl:flex", flow.serviceExists ? "text-muted-foreground" : TONE_TEXT.failing)}>
        <FontAwesomeIcon icon={faArrowRight} className="size-2.5 shrink-0" />
        <span className="truncate">{flow.serviceName}</span>
      </span>
      <span className="hidden w-24 shrink-0 text-xs text-muted-foreground @2xl:block">{podsText(flow)}</span>
      <span className="hidden w-32 shrink-0 truncate font-mono text-2xs text-muted-foreground @4xl:block">
        {flow.isExternal ? flow.ingressNames.join(", ") : <span className="font-sans text-xs">Internal only</span>}
      </span>
      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{flow.namespace}</NamespaceChip>
      </span>
    </ResourceRow>
  );
}
