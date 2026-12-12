import { faBan, faPlay } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";
import { MeterBar } from "@/panels/components/health/MeterBar";
import { ResourceRow } from "@/panels/components/health/ResourceRow";
import type { Node } from "./types";
import { role } from "./nodeDisplay";
import type { NodeSummary } from "./nodeHealth";
import { nodeMenu, type NodeActions } from "./nodeMenu";

export interface NodeUsage {
  cpu: number | null;
  memory: number | null;
  /** "1.50 of 4.00 cores" (or just the capacity when there's no usage data). */
  cpuText: string;
  /** "15 GiB of 16 GiB" (or just the capacity when there's no usage data). */
  memoryText: string;
  disk: number | null;
  /** Root filesystem, from the kubelet: "60 GiB of 100 GiB". */
  diskText: string;
  pods: number;
  maxPods: number;
}

interface NodeRowProps {
  node: Node;
  rowKey: string;
  summary: NodeSummary;
  usage: NodeUsage;
  selected: boolean;
  actions: NodeActions;
  onSelect: () => void;
}

export const ROLE_LABEL = { "control-plane": "Control plane", worker: "Worker" } as const;

/** A labelled usage bar; hovering shows what's used out of what's there. */
function Meter({
  label,
  fraction,
  detail,
  missing,
  roomy = false,
  onSelect,
}: {
  label: string;
  fraction: number | null;
  detail: string;
  /** Why there's no usage figure, for the popover. */
  missing: string;
  /** Only show once the row is wide, so narrow rows keep memory and CPU. */
  roomy?: boolean;
  onSelect: () => void;
}) {
  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <span
            onClick={onSelect}
            aria-label={fraction === null ? `${label}: ${detail}, no usage data` : `${label}: ${detail}, ${Math.round(fraction * 100)}%`}
            className={cn("relative hidden w-36 shrink-0 cursor-default items-center gap-2", roomy ? "@4xl:flex" : "@3xl:flex")}
          />
        }
      >
        <span className="w-7 shrink-0 text-3xs font-medium tracking-wide text-[var(--fg-tertiary)] uppercase">{label === "Memory" ? "Mem" : label}</span>
        {fraction === null ? (
          <span className="text-2xs text-muted-foreground">No data</span>
        ) : (
          <>
            <MeterBar fraction={fraction} className="h-1.5 w-12" />
            <span className="font-mono text-2xs text-muted-foreground">{Math.round(fraction * 100)}%</span>
          </>
        )}
      </TooltipTrigger>
      <TooltipContent className="flex-col items-start gap-0.5">
        <span className="font-semibold">{label}</span>
        <span className="text-muted-foreground">
          {fraction === null ? `${detail}, ${missing}` : `${detail} used (${Math.round(fraction * 100)}%)`}
        </span>
      </TooltipContent>
    </Tooltip>
  );
}

export function NodeRow({ node, rowKey, summary, usage, selected, actions, onSelect }: NodeRowProps) {
  return (
    <ResourceRow
      rowKey={rowKey}
      name={node.metadata.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={nodeMenu(actions)}
      quickActions={[{ icon: actions.cordoned ? faPlay : faBan, label: actions.cordoned ? "Uncordon" : "Cordon", onClick: actions.toggleCordon }]}
    >
      <span className="hidden w-24 shrink-0 text-xs text-muted-foreground @2xl:block">{ROLE_LABEL[role(node)]}</span>
      <TooltipProvider delay={150}>
        <Meter label="Memory" fraction={usage.memory} detail={usage.memoryText} missing="no usage data from metrics-server" onSelect={onSelect} />
        <Meter label="CPU" fraction={usage.cpu} detail={usage.cpuText} missing="no usage data from metrics-server" onSelect={onSelect} />
        <Meter label="Disk" fraction={usage.disk} detail={usage.diskText} missing="the kubelet isn't reporting disk use" roomy onSelect={onSelect} />
      </TooltipProvider>
      <span className="hidden w-28 shrink-0 text-xs text-muted-foreground @4xl:block">
        {usage.pods} / {usage.maxPods || "?"} pods
      </span>
      <span className="w-16 shrink-0 text-right font-mono text-2xs text-muted-foreground">
        {node.status?.nodeInfo?.kubeletVersion ?? "—"}
      </span>
    </ResourceRow>
  );
}
