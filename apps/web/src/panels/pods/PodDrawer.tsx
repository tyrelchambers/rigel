import { useNavigate } from "react-router";
import { formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faEye, faLayerGroup, faScroll, faServer } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { parseQuantity } from "@rigel/k8s";
import { Button } from "@/components/ui/button";
import { Sparkline } from "@/components/Sparkline";
import { goToResource } from "@/lib/resourceNav";
import type { PodMetricsEntry } from "@/lib/useMetricsHistory";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { AnnotationsSection, LabelsSection, RelatedSection, SpecSection } from "@/panels/components/health/ResourceSections";
import { RestartCount } from "@/panels/components/health/RestartCount";
import { TONE_DOT, TONE_LABEL, TONE_TEXT } from "@/panels/components/health/tones";
import { useRelatedGroups } from "@/panels/components/RelatedResources";
import type { Pod } from "./types";
import { containerState } from "./podDisplay";
import type { PodSummary } from "./podHealth";
import { podMenu, type PodActions } from "./podMenu";

interface PodDrawerProps {
  pod: Pod;
  summary: PodSummary;
  metrics: PodMetricsEntry | undefined;
  actions: PodActions;
  onClose: () => void;
}

const OWNER_KINDS = new Set(["deployments", "statefulsets", "daemonsets"]);

const MIB = 1024 ** 2;

function memoryLimitMi(pod: Pod): number | null {
  const limits = pod.spec.containers.map((c) => c.resources?.limits?.memory);
  if (limits.length === 0 || limits.some((l) => !l)) return null;
  return Math.round(limits.reduce((sum, l) => sum + parseQuantity(l!, "memory"), 0) / MIB);
}

export function PodDrawer({ pod, summary, metrics, actions, onClose }: PodDrawerProps) {
  const navigate = useNavigate();
  const groups = useRelatedGroups("pod", pod);
  const owners = groups.filter((g) => OWNER_KINDS.has(g.kind)).flatMap((g) => g.items.map((item) => ({ item, kind: g.singular })));
  const related = groups.filter((g) => !OWNER_KINDS.has(g.kind) && g.kind !== "nodes");
  const { name, namespace, creationTimestamp } = pod.metadata;
  const nodeName = pod.spec.nodeName;
  const node = groups.find((g) => g.kind === "nodes")?.items[0];
  const memoryLimit = memoryLimitMi(pod);

  return (
    <DetailDrawer
      name={name}
      namespace={namespace ?? "default"}
      summary={summary}
      subtitle={[
        creationTimestamp && `Created ${formatDistanceToNow(creationTimestamp, { addSuffix: true })}`,
        nodeName && `on ${nodeName}`,
      ]
        .filter(Boolean)
        .join(" ")}
      menu={podMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      toolbar={
        <>
          <Button variant="muted" size="sm" onClick={actions.logs}>
            <FontAwesomeIcon icon={faScroll} /> Logs
          </Button>
          <Button variant="muted" size="sm" onClick={actions.viewYaml}>
            <FontAwesomeIcon icon={faEye} /> View YAML
          </Button>
        </>
      }
    >
      {metrics && (
        <DrawerSection title="Usage">
          <div className="grid grid-cols-2 gap-6">
            <Usage label="CPU" value={`${metrics.cpuNow}m`} series={metrics.cpuSeries} color="var(--chart-1)" />
            <Usage
              label="Memory"
              value={memoryLimit ? `${metrics.memNow}Mi of ${memoryLimit}Mi` : `${metrics.memNow}Mi`}
              series={metrics.memSeries}
              color="var(--chart-2)"
            />
          </div>
        </DrawerSection>
      )}

      <DrawerSection title={pod.spec.containers.length > 1 ? "Containers" : "Container"}>
        <ul className="flex flex-col gap-2.5">
          {pod.spec.containers.map((c) => {
            const status = pod.status?.containerStatuses?.find((s) => s.name === c.name);
            const state = containerState(status);
            return (
              <li key={c.name} className="flex items-center gap-2 text-2xs">
                <span
                  role="img"
                  aria-label={TONE_LABEL[state.tone]}
                  title={TONE_LABEL[state.tone]}
                  className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[state.tone])}
                />
                <div className="min-w-0 flex-1">
                  <div className="truncate font-mono font-medium">{c.name}</div>
                  {state.label && <div className={cn("text-3xs", TONE_TEXT[state.tone])}>{state.label}</div>}
                  <div className="font-mono text-3xs break-all text-muted-foreground">{c.image}</div>
                </div>
                <RestartCount count={status?.restartCount ?? 0} />
              </li>
            );
          })}
        </ul>
      </DrawerSection>

      <DrawerSection title="Details">
        <FactList>
          {owners.map(({ item, kind }) => (
            <Fact key={item.key} label={kind}>
              <DrawerPill icon={faLayerGroup} mono internal onClick={() => goToResource(navigate, item)}>
                {item.name}
              </DrawerPill>
            </Fact>
          ))}
          {node && (
            <Fact label="Node">
              <DrawerPill icon={faServer} mono internal onClick={() => goToResource(navigate, node)}>
                {node.name}
              </DrawerPill>
            </Fact>
          )}
          <Fact label="Pod IP">
            <span className="font-mono font-medium">{pod.status?.podIP ?? "Not assigned"}</span>
          </Fact>
        </FactList>
      </DrawerSection>

      <RelatedSection groups={related} />
      <LabelsSection labels={pod.metadata.labels} />
      <AnnotationsSection annotations={pod.metadata.annotations} />
      <SpecSection kind="pod" name={name} namespace={namespace} version={pod.metadata.uid} />
    </DetailDrawer>
  );
}

function Usage({ label, value, series, color }: { label: string; value: string; series: number[]; color: string }) {
  return (
    <div className="min-w-0">
      <div className="mb-2 flex items-baseline justify-between gap-2 text-2xs">
        <span className="text-muted-foreground">{label}</span>
        <span className="font-mono font-semibold">{value}</span>
      </div>
      <Sparkline values={series} color={color} width={200} height={28} className="h-7 w-full" />
    </div>
  );
}
