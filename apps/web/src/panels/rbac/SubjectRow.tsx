import { faSparkles } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { HealthSummary } from "@/panels/components/health/tones";
import type { Grant, ListSubject } from "./types";
import { KIND_LABEL, scopeText, strongestGrant, type PowerGroup } from "./accessHealth";

interface SubjectRowProps {
  subject: ListSubject;
  grants: Grant[];
  rowKey: string;
  summary: HealthSummary<PowerGroup>;
  selected: boolean;
  onAsk: () => void;
  onSelect: () => void;
}

export function SubjectRow({ subject, grants, rowKey, summary, selected, onAsk, onSelect }: SubjectRowProps) {
  const scope = scopeText(grants);
  return (
    <ResourceRow
      rowKey={rowKey}
      name={subject.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={[[{ icon: faSparkles, label: "Ask Rigel about this access", onClick: onAsk }]]}
      quickActions={summary.group === "anything" ? [{ icon: faSparkles, label: "Ask Rigel", onClick: onAsk }] : []}
    >
      <span className="hidden w-28 shrink-0 text-xs text-muted-foreground @3xl:block">{KIND_LABEL[subject.kind] ?? subject.kind}</span>
      <span className="hidden w-40 shrink-0 truncate font-mono text-2xs text-muted-foreground @4xl:block">{strongestGrant(grants)?.roleRef.name ?? "—"}</span>
      <span className="hidden w-20 shrink-0 text-xs text-muted-foreground @2xl:block">
        {grants.length} {grants.length === 1 ? "binding" : "bindings"}
      </span>
      <span className="flex w-28 shrink-0 justify-end text-xs text-muted-foreground @3xl:justify-start">
        {scope.namespace ? <NamespaceChip>{scope.namespace}</NamespaceChip> : scope.text}
      </span>
    </ResourceRow>
  );
}
