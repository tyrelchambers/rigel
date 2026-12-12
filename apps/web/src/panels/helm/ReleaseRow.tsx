import { compactAge } from "@/lib/time";
import { faArrowRotateLeft, faCircleArrowUp } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { HelmRelease } from "@rigel/k8s/src/helm";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { HealthSummary } from "@/panels/components/health/tones";
import type { ReleaseGroup } from "./helmHealth";
import { releaseMenu, type ReleaseActions } from "./releaseMenu";

interface ReleaseRowProps {
  release: HelmRelease;
  rowKey: string;
  summary: HealthSummary<ReleaseGroup>;
  selected: boolean;
  actions: ReleaseActions;
  onSelect: () => void;
}

export function ReleaseRow({ release, rowKey, summary, selected, actions, onSelect }: ReleaseRowProps) {
  return (
    <ResourceRow
      rowKey={rowKey}
      name={release.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={releaseMenu(actions)}
      quickActions={[
        summary.group === "attention" && actions.rollback
          ? { icon: faArrowRotateLeft, label: "Roll back", onClick: actions.rollback }
          : { icon: faCircleArrowUp, label: "Upgrade", onClick: actions.upgrade },
      ]}
    >
      <span className="hidden w-52 shrink-0 truncate font-mono text-2xs text-muted-foreground @3xl:block">
        {release.chartName} {release.chartVersion}
      </span>
      <span className="hidden w-24 shrink-0 text-xs text-muted-foreground @2xl:block">Revision {release.currentRevision}</span>
      <span className="hidden w-16 shrink-0 text-xs text-muted-foreground @4xl:block">
        {compactAge(release.updated, { suffix: true })}
      </span>
      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{release.namespace}</NamespaceChip>
      </span>
    </ResourceRow>
  );
}
