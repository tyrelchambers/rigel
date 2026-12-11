import { useNavigate } from "react-router";
import { formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faBan, faEye, faPlay, faRightFromBracket } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToResource } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerCollapsible, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { MeterRow } from "@/panels/components/health/MeterBar";
import { AnnotationsSection, LabelsSection, SpecSection } from "@/panels/components/health/ResourceSections";
import { TONE_DOT } from "@/panels/components/health/tones";
import type { Pod } from "@/panels/pods/types";
import type { Node } from "./types";
import { formatBytesValue, formatCoresValue, internalIP, role } from "./nodeDisplay";
import { CONDITION_TEXT, conditionHealthy, type NodeSummary } from "./nodeHealth";
import { nodeMenu, type NodeActions } from "./nodeMenu";
import { ROLE_LABEL } from "./NodeRow";

export interface NodeCapacity {
  cpuUsed: number | null;
  cpuTotal: number;
  memUsed: number | null;
  memTotal: number;
  diskUsed: number | null;
  diskTotal: number;
  pods: Pod[];
  maxPods: number;
  podMemory: (pod: Pod) => number | null;
}

interface NodeDrawerProps {
  node: Node;
  summary: NodeSummary;
  capacity: NodeCapacity;
  actions: NodeActions;
  onClose: () => void;
}

const SHOWN_PODS = 5;

const ratio = (used: number | null, total: number) => (used === null || total <= 0 ? null : used / total);

export function NodeDrawer({ node, summary, capacity: c, actions, onClose }: NodeDrawerProps) {
  const navigate = useNavigate();
  const info = node.status?.nodeInfo;
  const created = node.metadata.creationTimestamp;
  const biggest = [...c.pods]
    .map((pod) => ({ pod, mem: c.podMemory(pod) }))
    .sort((a, b) => (b.mem ?? -1) - (a.mem ?? -1) || a.pod.metadata.name.localeCompare(b.pod.metadata.name))
    .slice(0, SHOWN_PODS);
  const conditions = node.status?.conditions ?? [];
  const taints = node.spec?.taints ?? [];

  return (
    <DetailDrawer
      name={node.metadata.name}
      namespace={ROLE_LABEL[role(node)]}
      summary={summary}
      subtitle={[internalIP(node), created && `joined ${formatDistanceToNow(created, { addSuffix: true })}`].filter(Boolean).join(", ")}
      menu={nodeMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      toolbar={
        <>
          <Button variant="muted" size="sm" onClick={actions.toggleCordon}>
            <FontAwesomeIcon icon={actions.cordoned ? faPlay : faBan} /> {actions.cordoned ? "Uncordon" : "Cordon"}
          </Button>
          <Button variant="muted" size="sm" onClick={actions.drain}>
            <FontAwesomeIcon icon={faRightFromBracket} /> Drain
          </Button>
          <Button variant="muted" size="sm" onClick={actions.viewYaml}>
            <FontAwesomeIcon icon={faEye} /> View YAML
          </Button>
        </>
      }
      problemAction={
        !actions.cordoned && (
          <Button variant="muted" size="sm" onClick={actions.toggleCordon}>
            <FontAwesomeIcon icon={faBan} /> Cordon
          </Button>
        )
      }
    >
      <DrawerSection title="Usage">
        <div className="flex flex-col gap-3.5">
          <MeterRow
            label="Memory"
            fraction={ratio(c.memUsed, c.memTotal)}
            value={c.memUsed === null ? `${formatBytesValue(c.memTotal)}, no usage data` : `${formatBytesValue(c.memUsed)} of ${formatBytesValue(c.memTotal)}`}
          />
          <MeterRow
            label="CPU"
            fraction={ratio(c.cpuUsed, c.cpuTotal)}
            value={c.cpuUsed === null ? `${formatCoresValue(c.cpuTotal)} cores, no usage data` : `${formatCoresValue(c.cpuUsed)} of ${formatCoresValue(c.cpuTotal)} cores`}
          />
          <MeterRow
            label="Disk"
            fraction={ratio(c.diskUsed, c.diskTotal)}
            value={c.diskUsed === null ? `${formatBytesValue(c.diskTotal)}, no usage data` : `${formatBytesValue(c.diskUsed)} of ${formatBytesValue(c.diskTotal)}`}
          />
          <MeterRow label="Pods" fraction={ratio(c.pods.length, c.maxPods)} value={`${c.pods.length} of ${c.maxPods}`} />
        </div>
      </DrawerSection>

      {biggest.length > 0 && (
        <DrawerSection title={biggest.some((b) => b.mem !== null) ? "Biggest pods" : "Pods"} action={<span className="text-2xs text-muted-foreground">{c.pods.length} on this node</span>}>
          <ul className="-mx-2">
            {biggest.map(({ pod, mem }) => (
              <li key={pod.metadata.uid}>
                <button
                  type="button"
                  onClick={() => goToResource(navigate, { kind: "pods", name: pod.metadata.name, namespace: pod.metadata.namespace, uid: pod.metadata.uid })}
                  className="flex w-full items-center gap-2.5 rounded-md px-2 py-1.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50"
                >
                  <span className="min-w-0 flex-1 truncate font-mono font-medium">{pod.metadata.name}</span>
                  {mem !== null && <span className="shrink-0 font-mono text-muted-foreground">{formatBytesValue(mem)}</span>}
                  <span className="w-24 shrink-0 truncate text-right text-muted-foreground">{pod.metadata.namespace}</span>
                </button>
              </li>
            ))}
          </ul>
        </DrawerSection>
      )}

      {conditions.length > 0 && (
        <DrawerSection title="Conditions">
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {conditions.map((cond) => {
              const text = CONDITION_TEXT[cond.type];
              const healthy = conditionHealthy(cond);
              return (
                <li key={cond.type} className="flex items-center gap-2.5 px-3 py-2.5 text-2xs">
                  <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[healthy ? "ok" : "failing"])} />
                  <span className="w-24 shrink-0 font-semibold">{text?.label ?? cond.type}</span>
                  <span className="min-w-0 flex-1 text-muted-foreground" title={cond.message}>
                    {text ? (healthy ? text.ok : text.bad) : cond.status === "True" ? "Yes" : "No"}
                  </span>
                </li>
              );
            })}
          </ul>
        </DrawerSection>
      )}

      <DrawerSection title="Details">
        <FactList>
          <Fact label="Internal IP">
            <span className="font-mono font-medium">{internalIP(node)}</span>
          </Fact>
          <Fact label="OS">
            <span className="font-medium">{[info?.osImage, info?.kernelVersion && `kernel ${info.kernelVersion}`].filter(Boolean).join(", ") || "—"}</span>
          </Fact>
          <Fact label="Runtime">
            <span className="font-medium">{info?.containerRuntimeVersion ?? "—"}</span>
          </Fact>
          <Fact label="Kubelet">
            <span className="font-medium">{[info?.kubeletVersion, info?.architecture].filter(Boolean).join(", ") || "—"}</span>
          </Fact>
          {node.metadata.labels?.["topology.kubernetes.io/zone"] && (
            <Fact label="Zone">
              <span className="font-medium">{node.metadata.labels["topology.kubernetes.io/zone"]}</span>
            </Fact>
          )}
          {node.spec?.podCIDR && (
            <Fact label="Pod addresses">
              <span className="font-mono font-medium">{node.spec.podCIDR}</span>
            </Fact>
          )}
        </FactList>
      </DrawerSection>

      <DrawerCollapsible title="Taints" count={taints.length}>
        {taints.length === 0 ? (
          <p className="pb-2 text-2xs text-muted-foreground">Any pod can run here.</p>
        ) : (
          <dl className="divide-y divide-[var(--border-subtle)] font-mono text-2xs">
            {taints.map((t) => (
              <div key={`${t.key}-${t.effect}`} className="flex justify-between gap-3 py-2">
                <dt className="min-w-0 break-all text-muted-foreground">
                  {t.key}
                  {t.value ? `=${t.value}` : ""}
                </dt>
                <dd className="shrink-0 font-semibold">{t.effect}</dd>
              </div>
            ))}
          </dl>
        )}
      </DrawerCollapsible>
      <LabelsSection labels={node.metadata.labels} />
      <AnnotationsSection annotations={node.metadata.annotations} />
      <SpecSection kind="node" name={node.metadata.name} version={node.metadata.uid} />
    </DetailDrawer>
  );
}
