import { faFilter } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { MeterBar } from "@/panels/components/health/MeterBar";
import { ResourceRow } from "@/panels/components/health/ResourceRow";
import type { Namespace } from "./types";
import { relativeAge } from "./namespaceDisplay";
import type { NamespaceSummary } from "./namespaceHealth";
import { namespaceMenu, type NamespaceActions } from "./namespaceMenu";

export interface NamespaceCounts {
  apps: number;
  pods: number;
  quota: number | null;
}

interface NamespaceRowProps {
  namespace: Namespace;
  rowKey: string;
  summary: NamespaceSummary;
  counts: NamespaceCounts;
  selected: boolean;
  actions: NamespaceActions;
  onSelect: () => void;
}

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

export function NamespaceRow({ namespace, rowKey, summary, counts, selected, actions, onSelect }: NamespaceRowProps) {
  return (
    <ResourceRow
      rowKey={rowKey}
      name={namespace.metadata.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={namespaceMenu(actions)}
      quickActions={[{ icon: faFilter, label: "Show only", onClick: actions.focus }]}
    >
      <span className="hidden w-20 shrink-0 text-xs text-muted-foreground @2xl:block">{plural(counts.apps, "app")}</span>
      <span className="hidden w-20 shrink-0 text-xs text-muted-foreground @2xl:block">{plural(counts.pods, "pod")}</span>
      <span className="hidden w-40 shrink-0 items-center gap-2 text-xs text-muted-foreground @3xl:flex">
        {counts.quota === null ? (
          "No quota"
        ) : (
          <>
            <MeterBar fraction={counts.quota} className="h-1.5 w-12" />
            {Math.round(counts.quota * 100)}% of quota
          </>
        )}
      </span>
      <span className="w-12 shrink-0 text-right text-xs text-muted-foreground">{relativeAge(namespace.metadata.creationTimestamp)}</span>
    </ResourceRow>
  );
}
