import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRightArrowLeft } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { Service } from "./types";
import { externalAddress, portSummaries, typeLabel } from "./servicesDisplay";
import type { ServiceSummary } from "./serviceHealth";
import { serviceMenu, type ServiceActions } from "./serviceMenu";

interface ServiceRowProps {
  service: Service;
  rowKey: string;
  summary: ServiceSummary;
  forwarding: boolean;
  selected: boolean;
  actions: ServiceActions;
  onSelect: () => void;
}

export function ServiceRow({ service, rowKey, summary, forwarding, selected, actions, onSelect }: ServiceRowProps) {
  const ports = portSummaries(service.spec?.ports);
  const clusterIP = service.spec?.clusterIP;
  const address = externalAddress(service) ?? (clusterIP === "None" ? "Headless" : clusterIP);

  return (
    <ResourceRow
      rowKey={rowKey}
      name={service.metadata.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={serviceMenu(actions)}
      quickActions={actions.forward ? [{ icon: faArrowRightArrowLeft, label: "Forward port", onClick: actions.forward }] : []}
      badge={
        forwarding && (
          <span title="Forwarding" className="relative shrink-0">
            <FontAwesomeIcon icon={faArrowRightArrowLeft} className="size-3 text-[var(--accent-primary)]" />
          </span>
        )
      }
    >
      <span className="hidden w-24 shrink-0 text-xs text-muted-foreground @3xl:block">{typeLabel(service)}</span>

      <span className="hidden w-36 shrink-0 items-center gap-2 font-mono text-2xs @2xl:flex" title={ports.join("\n")}>
        <span className="truncate">{ports[0] ?? "No ports"}</span>
        {ports.length > 1 && <span className="shrink-0 text-muted-foreground">+{ports.length - 1}</span>}
      </span>

      <span className="hidden w-36 shrink-0 truncate font-mono text-2xs text-muted-foreground @5xl:block" title={address}>
        {address}
      </span>

      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{service.metadata.namespace ?? "default"}</NamespaceChip>
      </span>

      <span
        title={summary.pods ? `${summary.ready} of ${summary.pods.length} pods ready` : "Not tied to any pods"}
        className="w-8 shrink-0 text-right font-mono text-2xs font-semibold text-muted-foreground tabular-nums"
      >
        {summary.pods ? `${summary.ready}/${summary.pods.length}` : "—"}
      </span>
    </ResourceRow>
  );
}
