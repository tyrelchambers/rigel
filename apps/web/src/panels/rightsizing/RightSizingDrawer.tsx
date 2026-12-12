import { useNavigate } from "react-router";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import {
  faCheck,
  faCodePullRequest,
  faEye,
  faLayerGroup,
  faSliders,
  faSparkles,
} from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToResource } from "@/lib/resourceNav";
import { spelledSeconds } from "@/lib/time";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { CopyPill, DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { SpecSection } from "@/panels/components/health/ResourceSections";
import { MIN_HOURS, MIN_HOURS_TO_LOWER, formatCpuCores, formatMemBytes, hasChanges, suggestionYaml } from "./displayHelper";
import { rightSizingMenu, type RightSizingActions } from "./rightSizingMenu";
import { KIND_LABEL, freeText } from "./RightSizingRow";
import type { ResourceField, RightSizingResult, WorkloadRightSizing } from "./types";
import { UsageBar } from "./UsageBar";
import type { FitSummary } from "./workloadFit";

interface RightSizingDrawerProps {
  workload: WorkloadRightSizing;
  summary: FitSummary;
  actions: RightSizingActions;
  onClose: () => void;
}

const HOUR_SECONDS = 3600;

const MARGIN_SOURCE = {
  default: "Rigel's default",
  namespace: "set for its namespace",
  workload: "set for this app",
} as const;

export function RightSizingDrawer({ workload, summary, actions, onClose }: RightSizingDrawerProps) {
  const navigate = useNavigate();
  const { kind, name, namespace, containers, replicas, margins } = workload;
  const hours = Math.max(...containers.map((c) => c.hoursCovered));
  const basis = hours > 0 ? `based on ${spelledSeconds(hours * HOUR_SECONDS)} of usage` : "no usage recorded yet";
  const several = containers.length > 1;
  const free = freeText(workload);

  return (
    <DetailDrawer
      name={name}
      namespace={namespace}
      summary={summary}
      subtitle={`${KIND_LABEL[kind]}, ${basis}`}
      menu={rightSizingMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      toolbar={
        <>
          <Button variant="muted" size="sm" onClick={actions.ask}>
            <FontAwesomeIcon icon={faSparkles} /> Ask Rigel
          </Button>
          <Button variant="muted" size="sm" onClick={actions.viewYaml}>
            <FontAwesomeIcon icon={faEye} /> View YAML
          </Button>
        </>
      }
      problemAction={
        actions.applySole && (
          <Button variant="muted" size="sm" onClick={actions.applySole}>
            <FontAwesomeIcon icon={workload.linkedSource ? faCodePullRequest : faCheck} /> {actions.applyLabel}
          </Button>
        )
      }
    >
      {containers.map((c) => (
        <ContainerSections
          key={c.container}
          container={c}
          prefix={several ? `${c.container} ` : ""}
          applyLabel={workload.linkedSource ? "Open pull request" : "Apply"}
          onApply={() => actions.apply(c)}
        />
      ))}

      <DrawerSection title="Details">
        <FactList>
          <Fact label={KIND_LABEL[kind]}>
            <DrawerPill
              icon={faLayerGroup}
              mono
              internal
              onClick={() => goToResource(navigate, { kind: `${kind}s`, name, namespace, uid: workload.uid })}
            >
              {name}
            </DrawerPill>
          </Fact>
          <Fact label={kind === "daemonset" ? "Nodes" : "Pods"}>
            <span className="font-medium">{replicas}</span>
          </Fact>
          {free && (
            <Fact label="Could free">
              <span className="font-medium text-[var(--status-pending)]">{free.replace(/ to free$/, "")} across all pods</span>
            </Fact>
          )}
          <Fact label="Safety margin">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-medium">
                CPU {margins.cpu}×, memory {margins.memory}×
                <span className="font-normal text-muted-foreground">, {MARGIN_SOURCE[workload.marginsSource]}</span>
              </span>
              <DrawerPill icon={faSliders} onClick={actions.editMargins}>
                Change
              </DrawerPill>
            </div>
          </Fact>
          {workload.linkedSource && (
            <Fact label="Changes go to">
              <span className="font-medium">
                A pull request on <span className="font-mono">{workload.linkedSource}</span>
              </span>
            </Fact>
          )}
        </FactList>
      </DrawerSection>

      <SpecSection kind={kind} name={name} namespace={namespace} version={workload.generation} onEdit={actions.editYaml} />
    </DetailDrawer>
  );
}

interface ContainerSectionsProps {
  container: RightSizingResult;
  prefix: string;
  applyLabel: string;
  onApply: () => void;
}

function ContainerSections({ container: c, prefix, applyLabel, onApply }: ContainerSectionsProps) {
  const title = (text: string) => (prefix ? `${prefix}${text.toLowerCase()}` : text);
  const over = c.verdict === "overProvisioned" || c.waitingToLower;
  return (
    <>
      <DrawerSection title={title("Usage")}>
        <div className="flex flex-col gap-4">
          <UsageBar
            label="CPU"
            typical={c.cpuTypical}
            peak={c.cpuPeak}
            reserved={c.cpuRequest}
            limit={c.cpuLimit}
            format={formatCpuCores}
            overReserved={over && c.resource === "cpu"}
            nearLimit={c.verdict === "atRisk" && c.resource === "cpu"}
          />
          <UsageBar
            label="Memory"
            typical={c.memTypical}
            peak={c.memPeak}
            reserved={c.memRequest}
            limit={c.memLimit}
            format={formatMemBytes}
            overReserved={over && c.resource === "memory"}
            nearLimit={c.verdict === "atRisk" && c.resource === "memory"}
          />
        </div>
      </DrawerSection>

      <DrawerSection title={title("Suggestion")}>
        {hasChanges(c) ? (
          <Suggestion container={c} applyLabel={applyLabel} onApply={onApply} />
        ) : (
          <p className="text-xs leading-normal text-muted-foreground">{waitingText(c)}</p>
        )}
      </DrawerSection>
    </>
  );
}

function waitingText(c: RightSizingResult): string {
  if (c.waitingToLower) {
    return `${c.rationale} ${Math.floor(c.hoursCovered / 24)} of ${MIN_HOURS_TO_LOWER / 24} days collected so far.`;
  }
  if (c.verdict === "insufficientData") {
    return `Ready once there are ${MIN_HOURS} hours of usage. ${c.hoursCovered} collected so far.`;
  }
  return `${c.rationale} Nothing to change.`;
}

const ROWS: { label: string; field: ResourceField; format: (v: number) => string }[] = [
  { label: "CPU reserved", field: "cpuRequest", format: formatCpuCores },
  { label: "CPU limit", field: "cpuLimit", format: formatCpuCores },
  { label: "Memory reserved", field: "memRequest", format: formatMemBytes },
  { label: "Memory limit", field: "memLimit", format: formatMemBytes },
];

function Suggestion({ container: c, applyLabel, onApply }: { container: RightSizingResult; applyLabel: string; onApply: () => void }) {
  return (
    <>
      <p className="mb-3 text-xs leading-normal text-muted-foreground">{c.rationale}</p>
      <div className="overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
        <table className="w-full text-2xs">
          <thead>
            <tr className="border-b border-[var(--border-strong)] bg-white/[0.03]">
              <th className="px-3 py-2">
                <span className="sr-only">Setting</span>
              </th>
              <th className="px-3 py-2 text-right font-semibold text-muted-foreground">Now</th>
              <th className="px-3 py-2 text-right font-semibold">Suggested</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-[var(--border-strong)]">
            {ROWS.map(({ label, field, format }) => {
              const now = c[field];
              const next = c.changes[field];
              return (
                <tr key={field}>
                  <th scope="row" className="px-3 py-2 text-left font-normal text-muted-foreground">
                    {label}
                  </th>
                  <td className="px-3 py-2 text-right font-mono text-muted-foreground">{now === undefined ? "none" : format(now)}</td>
                  <td className={cn("px-3 py-2 text-right", next === undefined ? "text-muted-foreground" : "font-mono font-semibold")}>
                    {next === undefined ? "No change" : format(next)}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <div className="mt-3 flex items-center gap-2">
        <Button size="sm" onClick={onApply}>
          <FontAwesomeIcon icon={applyLabel === "Apply" ? faCheck : faCodePullRequest} /> {applyLabel}
        </Button>
        <CopyPill text={suggestionYaml(c)} label="Copy YAML" />
      </div>
    </>
  );
}
