import { faPencil, faPlus } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { usedByText } from "@/panels/components/health/configUsage";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { HealthSummary } from "@/panels/components/health/tones";
import type { ConfigMapGroup, ConfigMapItem } from "./configMapHealth";
import { configMapMenu, type ConfigMapActions } from "./configMapMenu";
import { humanBytes, keyCount, totalBytes } from "./configmapsDisplay";

interface ConfigMapRowProps {
  item: ConfigMapItem;
  rowKey: string;
  summary: HealthSummary<ConfigMapGroup>;
  selected: boolean;
  actions: ConfigMapActions;
  onSelect: () => void;
}

export function ConfigMapRow({ item, rowKey, summary, selected, actions, onSelect }: ConfigMapRowProps) {
  const cm = item.configMap;
  const keys = cm ? keyCount(cm) : null;
  return (
    <ResourceRow
      rowKey={rowKey}
      name={item.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={cm ? configMapMenu(actions) : [[{ icon: faPlus, label: "Create it…", onClick: actions.edit }]]}
      quickActions={[cm ? { icon: faPencil, label: "Edit", onClick: actions.edit } : { icon: faPlus, label: "Create", onClick: actions.edit }]}
    >
      <span className="hidden w-20 shrink-0 text-xs text-muted-foreground @2xl:block">
        {keys === null ? "—" : `${keys} ${keys === 1 ? "key" : "keys"}`}
      </span>
      <span className="hidden w-44 shrink-0 truncate text-xs text-muted-foreground @3xl:block">
        {usedByText(item.consumers, cm ? "Used" : "Needed")}
      </span>
      <span className="hidden w-16 shrink-0 font-mono text-2xs text-muted-foreground @4xl:block">{cm ? humanBytes(totalBytes(cm)) : ""}</span>
      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{item.namespace}</NamespaceChip>
      </span>
    </ResourceRow>
  );
}
