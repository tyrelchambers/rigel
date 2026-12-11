import { faArrowsRotate } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { cn } from "@/lib/utils";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import { TONE_TEXT, type HealthSummary } from "@/panels/components/health/tones";
import type { CertView } from "./types";
import { daysLeftText, type CertificateGroup } from "./certificateHealth";
import { certificateMenu, type CertificateActions } from "./certificateMenu";

interface CertificateRowProps {
  view: CertView;
  rowKey: string;
  summary: HealthSummary<CertificateGroup>;
  selected: boolean;
  actions: CertificateActions;
  onSelect: () => void;
}

export function domainsText(v: CertView): string {
  const names = v.dnsNames.length ? v.dnsNames : v.cert.spec?.commonName ? [v.cert.spec.commonName] : [];
  if (names.length === 0) return "—";
  return names.length > 1 ? `${names[0]} +${names.length - 1}` : names[0];
}

export function CertificateRow({ view, rowKey, summary, selected, actions, onSelect }: CertificateRowProps) {
  const left = daysLeftText(view);
  return (
    <ResourceRow
      rowKey={rowKey}
      name={view.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={certificateMenu(actions)}
      quickActions={actions.retry && summary.group === "attention" ? [{ icon: faArrowsRotate, label: "Retry", onClick: actions.retry }] : []}
    >
      <span className="hidden w-44 shrink-0 truncate font-mono text-2xs text-muted-foreground @3xl:block" title={view.dnsNames.join(", ")}>
        {domainsText(view)}
      </span>
      <span className="hidden w-36 shrink-0 truncate text-xs text-muted-foreground @4xl:block">{view.cert.spec?.issuerRef?.name ?? "—"}</span>
      <span className={cn("hidden w-24 shrink-0 text-xs @2xl:block", summary.group === "attention" ? TONE_TEXT.failing : "text-muted-foreground")}>{left}</span>
      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{view.namespace ?? "default"}</NamespaceChip>
      </span>
    </ResourceRow>
  );
}
