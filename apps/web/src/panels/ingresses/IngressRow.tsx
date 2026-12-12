import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight, faArrowUpRight, faLock, faLockOpen, faPencil } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { cn } from "@/lib/utils";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import { TONE_TEXT } from "@/panels/components/health/tones";
import type { Ingress } from "./types";
import { flattenRoutes } from "./ingressesDisplay";
import { mostUrgentCertificate, type IngressSummary } from "./ingressHealth";
import { ingressMenu, type IngressActions } from "./ingressMenu";

interface IngressRowProps {
  ingress: Ingress;
  rowKey: string;
  summary: IngressSummary;
  selected: boolean;
  actions: IngressActions;
  onSelect: () => void;
}

export function IngressRow({ ingress, rowKey, summary, selected, actions, onSelect }: IngressRowProps) {
  const routes = flattenRoutes(ingress);
  const [primary] = routes;
  const hosts = [...new Set(routes.map((r) => r.host))].map((h) => (h === "*" ? "Any host" : h));
  const services = [...new Set(routes.map((r) => r.service))];
  const certificate = mostUrgentCertificate(summary.certificates);

  return (
    <ResourceRow
      rowKey={rowKey}
      name={ingress.metadata.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={ingressMenu(actions)}
      quickActions={[
        ...(actions.openSite ? [{ icon: faArrowUpRight, label: "Open site", onClick: actions.openSite }] : []),
        { icon: faPencil, label: "Edit", onClick: actions.edit },
      ]}
    >
      <span className="hidden w-40 shrink-0 items-center gap-2 font-mono text-2xs @xl:flex @3xl:w-48 @5xl:w-60" title={hosts.join("\n")}>
        <span className="truncate">{hosts[0] ?? "No routes"}</span>
        {hosts.length > 1 && <span className="shrink-0 text-muted-foreground">+{hosts.length - 1}</span>}
      </span>

      <span
        className="hidden w-52 shrink-0 items-center gap-2 font-mono text-2xs text-muted-foreground @5xl:flex"
        title={services.join("\n")}
      >
        {primary && (
          <>
            <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)]" />
            <span className="truncate">
              {primary.service}
              {primary.port && `:${primary.port}`}
            </span>
            {services.length > 1 && <span className="shrink-0">+{services.length - 1}</span>}
          </>
        )}
      </span>

      <span
        className={cn(
          "hidden w-24 shrink-0 items-center gap-1.5 text-xs @3xl:flex",
          certificate && certificate.tone !== "ok" ? TONE_TEXT[certificate.tone] : "text-muted-foreground",
        )}
      >
        <FontAwesomeIcon icon={certificate ? faLock : faLockOpen} className="size-3 shrink-0" />
        {certificate?.label ?? "No HTTPS"}
      </span>

      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{ingress.metadata.namespace ?? "default"}</NamespaceChip>
      </span>
    </ResourceRow>
  );
}
