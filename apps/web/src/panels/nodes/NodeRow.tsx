import { faBan, faPlay } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { MeterBar } from "@/panels/components/health/MeterBar";
import { ResourceRow } from "@/panels/components/health/ResourceRow";
import type { Node } from "./types";
import { role } from "./nodeDisplay";
import type { NodeSummary } from "./nodeHealth";
import { nodeMenu, type NodeActions } from "./nodeMenu";

export interface NodeUsage {
  cpu: number | null;
  memory: number | null;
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

function Meter({ title, fraction }: { title: string; fraction: number | null }) {
  return (
    <span title={title} className="hidden w-28 shrink-0 items-center gap-2 @3xl:flex">
      {fraction === null ? (
        <span className="text-2xs text-muted-foreground">No data</span>
      ) : (
        <>
          <MeterBar fraction={fraction} className="h-1.5 w-12" />
          <span className="font-mono text-2xs text-muted-foreground">{Math.round(fraction * 100)}%</span>
        </>
      )}
    </span>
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
      <Meter title="Memory" fraction={usage.memory} />
      <Meter title="CPU" fraction={usage.cpu} />
      <span className="hidden w-28 shrink-0 text-xs text-muted-foreground @4xl:block">
        {usage.pods} / {usage.maxPods || "?"} pods
      </span>
      <span className="w-16 shrink-0 text-right font-mono text-2xs text-muted-foreground">
        {node.status?.nodeInfo?.kubeletVersion ?? "—"}
      </span>
    </ResourceRow>
  );
}
