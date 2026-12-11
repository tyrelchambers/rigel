import { useNavigate } from "react-router";
import { formatDistanceToNow, formatDistanceToNowStrict } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import {
  faArrowRight,
  faArrowUpRight,
  faEye,
  faGlobe,
  faKey,
  faLock,
  faPencil,
} from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import type { RelatedRef } from "@/lib/relatedResources";
import { goToResource } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { AnnotationsSection, LabelsSection, RelatedSection, SpecSection } from "@/panels/components/health/ResourceSections";
import { TONE_DOT, TONE_LABEL, TONE_TEXT } from "@/panels/components/health/tones";
import { useRelatedGroups } from "@/panels/components/RelatedResources";
import type { Ingress } from "./types";
import { className, externalAddress, hostUrl, hosts } from "./ingressesDisplay";
import type { CertificateHealth, IngressSummary, RouteHealth } from "./ingressHealth";
import { ingressMenu, type IngressActions } from "./ingressMenu";

interface IngressDrawerProps {
  ingress: Ingress;
  summary: IngressSummary;
  actions: IngressActions;
  onClose: () => void;
}

const SHOWN_ABOVE = new Set(["services", "secrets"]);

export function IngressDrawer({ ingress, summary, actions, onClose }: IngressDrawerProps) {
  const groups = useRelatedGroups("ingress", ingress);
  const related = groups.filter((g) => !SHOWN_ABOVE.has(g.kind));
  const secrets = groups.find((g) => g.kind === "secrets")?.items ?? [];
  const { name, namespace = "default", creationTimestamp } = ingress.metadata;
  const [firstHost, ...otherHosts] = hosts(ingress);
  const hostText = firstHost && (otherHosts.length > 0 ? `${firstHost} and ${otherHosts.length} more` : firstHost);
  const ageText = creationTimestamp && `created ${formatDistanceToNow(creationTimestamp, { addSuffix: true })}`;
  const routeHosts = [...new Set(summary.routes.map((r) => r.host))];

  return (
    <DetailDrawer
      name={name}
      namespace={namespace}
      summary={summary}
      subtitle={[hostText ?? "Any host", ageText].filter(Boolean).join(", ")}
      menu={ingressMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      toolbar={
        <>
          {actions.openSite && (
            <Button variant="muted" size="sm" onClick={actions.openSite}>
              <FontAwesomeIcon icon={faArrowUpRight} /> Open site
            </Button>
          )}
          <Button variant="muted" size="sm" onClick={actions.edit}>
            <FontAwesomeIcon icon={faPencil} /> Edit
          </Button>
          <Button variant="muted" size="sm" onClick={actions.viewYaml}>
            <FontAwesomeIcon icon={faEye} /> View YAML
          </Button>
        </>
      }
    >
      <DrawerSection title="Routes">
        {routeHosts.length === 0 && <p className="text-2xs text-muted-foreground">No routes yet</p>}
        <div className="flex flex-col gap-2.5">
          {routeHosts.map((host) => (
            <HostRoutes
              key={host}
              host={host}
              url={hostUrl(ingress, host)}
              namespace={namespace}
              routes={summary.routes.filter((r) => r.host === host)}
            />
          ))}
        </div>
      </DrawerSection>

      <DrawerSection title="HTTPS">
        {summary.certificates.length === 0 && <p className="text-2xs text-muted-foreground">Not set up here</p>}
        <div className="flex flex-col gap-4">
          {summary.certificates.map((c, i) => (
            <CertificateFacts
              key={c.secretName ?? i}
              health={c}
              secret={secrets.find((s) => s.name === c.secretName)}
              showHosts={summary.certificates.length > 1}
            />
          ))}
        </div>
      </DrawerSection>

      <DrawerSection title="Details">
        <FactList>
          <Fact label="Class">
            <span className="font-mono font-medium">{className(ingress) === "—" ? "Cluster default" : className(ingress)}</span>
          </Fact>
          <Fact label="Address">
            <span className="font-mono font-medium break-all">{externalAddress(ingress) ?? "Not assigned"}</span>
          </Fact>
        </FactList>
      </DrawerSection>

      <RelatedSection groups={related} />
      <LabelsSection labels={ingress.metadata.labels} />
      <AnnotationsSection annotations={ingress.metadata.annotations} />
      <SpecSection kind="ingress" name={name} namespace={namespace} version={ingress.metadata.resourceVersion} onEdit={actions.editYaml} />
    </DetailDrawer>
  );
}

interface HostRoutesProps {
  host: string;
  url: string | null;
  namespace: string;
  routes: RouteHealth[];
}

function HostRoutes({ host, url, namespace, routes }: HostRoutesProps) {
  const navigate = useNavigate();
  const label = host === "*" ? "Any host" : host;
  const header = (
    <>
      <FontAwesomeIcon icon={faGlobe} className="size-3 shrink-0 text-muted-foreground" />
      <span className="min-w-0 flex-1 truncate font-mono font-semibold" title={label}>
        {label}
      </span>
    </>
  );
  const headerClass = "flex items-center gap-2 bg-white/[0.03] px-3 py-2 text-2xs";
  return (
    <div className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
      {url ? (
        <a
          href={url}
          target="_blank"
          rel="noreferrer"
          className={cn(headerClass, "group/host outline-none hover:bg-white/[0.08] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset")}
        >
          {header}
          <FontAwesomeIcon icon={faArrowUpRight} className="size-3 shrink-0 text-muted-foreground group-hover/host:text-foreground" />
        </a>
      ) : (
        <div className={headerClass}>{header}</div>
      )}
      {routes.map((r, i) => {
        const target = r.port ? `${r.service}:${r.port}` : r.service;
        return (
          <button
            key={`${r.path}-${i}`}
            type="button"
            disabled={!r.serviceUid}
            onClick={() => goToResource(navigate, { kind: "services", name: r.service, namespace, uid: r.serviceUid })}
            className="group/route flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs outline-none hover:enabled:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
          >
            <span
              role="img"
              aria-label={r.tone === "ok" ? "Working" : TONE_LABEL[r.tone]}
              className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[r.tone])}
            />
            <span className="w-24 shrink-0 truncate font-mono font-medium" title={r.path}>
              {r.path}
            </span>
            <span className="min-w-0 flex-1 truncate font-mono font-medium" title={target}>
              {target}
            </span>
            {r.state && (
              <span className={cn("shrink-0", r.tone === "ok" ? "text-muted-foreground" : TONE_TEXT[r.tone])}>{r.state}</span>
            )}
            <FontAwesomeIcon
              icon={faArrowRight}
              className={cn(
                "size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/route:text-foreground",
                !r.serviceUid && "invisible",
              )}
            />
          </button>
        );
      })}
    </div>
  );
}

interface CertificateFactsProps {
  health: CertificateHealth;
  secret: RelatedRef | undefined;
  showHosts: boolean;
}

function CertificateFacts({ health, secret, showHosts }: CertificateFactsProps) {
  const navigate = useNavigate();
  const { certificate, secretName, tone, label } = health;
  const notAfter = certificate?.status?.notAfter;
  const issuer = certificate?.spec?.issuerRef;
  return (
    <FactList>
      {showHosts && health.hosts.length > 0 && (
        <Fact label="Covers">
          <span className="font-mono font-medium break-all">{health.hosts.join(", ")}</span>
        </Fact>
      )}
      {certificate && (
        <Fact label="Certificate">
          <DrawerPill
            icon={faLock}
            mono
            internal
            onClick={() =>
              goToResource(navigate, {
                kind: "certificates.cert-manager.io",
                name: certificate.metadata.name,
                namespace: certificate.metadata.namespace,
                uid: certificate.metadata.uid,
              })
            }
          >
            {certificate.metadata.name}
          </DrawerPill>
        </Fact>
      )}
      {!certificate && secret && (
        <Fact label="Secret">
          {secret.status === "missing" ? (
            <span className={cn("font-mono font-medium break-all", TONE_TEXT.failing)}>{secretName} doesn't exist</span>
          ) : (
            <DrawerPill icon={faKey} mono internal onClick={() => goToResource(navigate, secret)}>
              {secretName}
            </DrawerPill>
          )}
        </Fact>
      )}
      {certificate && tone === "progressing" && <Fact label="Status">Being issued</Fact>}
      {certificate && label === "Not ready" && (
        <Fact label="Status">
          <span className={TONE_TEXT.failing}>Not ready</span>
        </Fact>
      )}
      {notAfter && (
        <Fact label="Expires">
          <span className={cn("font-medium", tone === "failing" && TONE_TEXT.failing)}>
            {formatDistanceToNowStrict(notAfter, { addSuffix: true, unit: "day" })}
          </span>
        </Fact>
      )}
      {issuer?.name && (
        <Fact label="Issued by">
          <span className="font-mono font-medium break-all">{issuer.name}</span>
        </Fact>
      )}
    </FactList>
  );
}
