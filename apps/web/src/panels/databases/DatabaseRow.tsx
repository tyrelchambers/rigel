import { MeterBar } from "@/panels/components/health/MeterBar";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { HealthSummary } from "@/panels/components/health/tones";
import { formatBytesValue } from "@/panels/nodes/nodeDisplay";
import type { DatabaseInstance } from "./types";
import { engineLabel, type DatabaseGroup } from "./databaseHealth";
import { ACTION_ICON, databaseMenu, enabledAction, type DatabaseActions } from "./databaseMenu";

/** Space used across a database's data volumes; null when none is mounted. */
export interface DatabaseSpace {
  used: number | null;
  size: number;
}

interface DatabaseRowProps {
  instance: DatabaseInstance;
  rowKey: string;
  summary: HealthSummary<DatabaseGroup>;
  space: DatabaseSpace | null;
  selected: boolean;
  actions: DatabaseActions;
  onSelect: () => void;
}

export function DatabaseRow({ instance, rowKey, summary, space, selected, actions, onSelect }: DatabaseRowProps) {
  const backup = enabledAction(actions, "backupNow");
  return (
    <ResourceRow
      rowKey={rowKey}
      name={instance.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={databaseMenu(actions)}
      quickActions={backup ? [{ icon: ACTION_ICON.backupNow, label: "Back up now", onClick: () => actions.run(backup) }] : []}
    >
      <span className="hidden w-48 shrink-0 truncate text-xs text-muted-foreground @3xl:block" title={instance.image}>
        {engineLabel(instance)}
      </span>
      <span className="hidden w-24 shrink-0 text-xs text-muted-foreground @2xl:block">
        {instance.readyReplicas} of {instance.desiredReplicas} ready
      </span>
      <span className="hidden w-40 shrink-0 items-center gap-2 text-xs text-muted-foreground @4xl:flex">
        {!space ? (
          "No volume"
        ) : space.used === null ? (
          formatBytesValue(space.size)
        ) : (
          <>
            <MeterBar fraction={space.used / space.size} className="h-1.5 w-12" />
            <span className="font-mono text-2xs">
              {formatBytesValue(space.used).replace(/ \S+$/, "")} of {formatBytesValue(space.size)}
            </span>
          </>
        )}
      </span>
      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{instance.namespace}</NamespaceChip>
      </span>
    </ResourceRow>
  );
}
