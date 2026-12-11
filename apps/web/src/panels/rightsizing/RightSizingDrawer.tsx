import { useNavigate } from "react-router";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faCheck, faEye, faLayerGroup, faSparkles } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToResource } from "@/lib/resourceNav";
import { spelledSeconds } from "@/lib/time";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { CopyPill, DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { SpecSection } from "@/panels/components/health/ResourceSections";
import { MIN_HOURS, formatCpuCores, formatMemBytes, suggestionYaml } from "./displayHelper";
import { rightSizingMenu, type RightSizingActions } from "./rightSizingMenu";
import { KIND_LABEL } from "./RightSizingRow";
import type { RightSizingResult, WorkloadRightSizing } from "./types";
import { UsageBar } from "./UsageBar";
import type { FitSummary } from "./workloadFit";

interface RightSizingDrawerProps {
  workload: WorkloadRightSizing;
  summary: FitSummary;
  actions: RightSizingActions;
  onClose: () => void;
}

const HOUR_SECONDS = 3600;

export function RightSizingDrawer({ workload, summary, actions, onClose }: RightSizingDrawerProps) {
  const navigate = useNavigate();
  const { kind, name, namespace, containers } = workload;
  const hours = Math.max(...containers.map((c) => c.hoursCovered));
  const basis = hours > 0 ? `based on ${spelledSeconds(hours * HOUR_SECONDS)} of usage` : "no usage recorded yet";
  const several = containers.length > 1;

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
            <FontAwesomeIcon icon={faCheck} /> Apply suggestion
          </Button>
        )
      }
    >
      {containers.map((c) => (
        <ContainerSections
          key={c.container}
          container={c}
          prefix={several ? `${c.container} ` : ""}
          onApply={() => actions.apply(c)}
        />
      ))}

      <DrawerSection title="Details">
        <FactList>
          <Fact label={KIND_LABEL[kind]}>
            <DrawerPill icon={faLayerGroup} mono internal onClick={() => goToResource(navigate, { kind: `${kind}s`, name, namespace, uid: workload.uid })}>
              {name}
            </DrawerPill>
          </Fact>
        </FactList>
      </DrawerSection>

      <SpecSection kind={kind} name={name} namespace={namespace} version={workload.generation} onEdit={actions.editYaml} />
    </DetailDrawer>
  );
}

function ContainerSections({ container: c, prefix, onApply }: { container: RightSizingResult; prefix: string; onApply: () => void }) {
  const gathering = c.verdict === "insufficientData";
  const title = (text: string) => (prefix ? `${prefix}${text.toLowerCase()}` : text);
  const over = c.verdict === "overProvisioned";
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
            overReserved={over && c.cpuRequest !== undefined && c.cpuRequest > c.cpuPeak}
            nearLimit={c.verdict === "atRisk" && c.resource === "cpu"}
          />
          <UsageBar
            label="Memory"
            typical={c.memTypical}
            peak={c.memPeak}
            reserved={c.memRequest}
            limit={c.memLimit}
            format={formatMemBytes}
            overReserved={over && c.memRequest !== undefined && c.memRequest > c.memPeak}
            nearLimit={c.verdict === "atRisk" && c.resource === "memory"}
          />
        </div>
      </DrawerSection>

      <DrawerSection title={title("Suggestion")}>
        {gathering ? (
          <p className="text-2xs text-muted-foreground">
            Ready once there are {MIN_HOURS} hours of usage. {c.hoursCovered} collected so far.
          </p>
        ) : (
          <Suggestion container={c} onApply={onApply} />
        )}
      </DrawerSection>
    </>
  );
}

function Suggestion({ container: c, onApply }: { container: RightSizingResult; onApply: () => void }) {
  const rows = [
    { label: "CPU reserved", now: c.cpuRequest, suggested: c.suggestedCpuRequest, format: formatCpuCores },
    { label: "CPU limit", now: c.cpuLimit, suggested: c.suggestedCpuLimit, format: formatCpuCores },
    { label: "Memory reserved", now: c.memRequest, suggested: c.suggestedMemRequest, format: formatMemBytes },
    { label: "Memory limit", now: c.memLimit, suggested: c.suggestedMemLimit, format: formatMemBytes },
  ].map(({ label, now, suggested, format }) => ({
    label,
    now: now === undefined ? "none" : format(now),
    suggested: format(suggested ?? 0),
  }));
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
            {rows.map((r) => (
              <tr key={r.label}>
                <th scope="row" className="px-3 py-2 text-left font-normal text-muted-foreground">
                  {r.label}
                </th>
                <td className="px-3 py-2 text-right font-mono text-muted-foreground">{r.now}</td>
                <td className={cn("px-3 py-2 text-right font-mono", r.now === r.suggested ? "text-muted-foreground" : "font-semibold")}>
                  {r.suggested}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="mt-3 flex items-center gap-2">
        <Button variant={c.verdict === "ok" ? "muted" : "default"} size="sm" onClick={onApply}>
          <FontAwesomeIcon icon={faCheck} /> Apply
        </Button>
        <CopyPill text={suggestionYaml(c)} label="Copy YAML" />
      </div>
    </>
  );
}
