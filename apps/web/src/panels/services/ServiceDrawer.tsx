import { useMemo } from "react";
import { useNavigate } from "react-router";
import { formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRightArrowLeft, faEye, faGlobe, faLayerGroup } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToResource } from "@/lib/resourceNav";
import { useCluster } from "@/store/cluster";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { CopyPill, DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { AnnotationsSection, LabelsSection, SpecSection } from "@/panels/components/health/ResourceSections";
import { serviceEndpoints } from "@/panels/ingresses/ingressesDisplay";
import type { Ingress } from "@/panels/ingresses/types";
import { PodList } from "@/panels/pods/PodList";
import type { Service, ServicePort } from "./types";
import { ForwardRow } from "./ForwardRow";
import type { ActiveForward } from "./portForward";
import { canForward, externalAddress, isExternalName, portSummary, typeLabel } from "./servicesDisplay";
import type { ServiceSummary } from "./serviceHealth";
import { serviceMenu, type ServiceActions } from "./serviceMenu";

interface ServiceDrawerProps {
  service: Service;
  summary: ServiceSummary;
  forwards: ActiveForward[];
  actions: ServiceActions;
  onForward: (port: ServicePort) => void;
  onClose: () => void;
}

const CARD = "divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]";

export function ServiceDrawer({ service, summary, forwards, actions, onForward, onClose }: ServiceDrawerProps) {
  const navigate = useNavigate();
  const ingresses = useCluster((s) => s.resources["ingresses"]);
  const { name, namespace = "default", creationTimestamp } = service.metadata;
  const ports = service.spec?.ports ?? [];
  const clusterIP = service.spec?.clusterIP;
  const external = externalAddress(service);
  const endpoints = useMemo(
    () => serviceEndpoints(new Set([name]), namespace, Object.values((ingresses ?? {}) as Record<string, Ingress>)),
    [name, namespace, ingresses],
  );

  return (
    <DetailDrawer
      name={name}
      namespace={namespace}
      summary={summary}
      subtitle={[typeLabel(service), creationTimestamp && `created ${formatDistanceToNow(creationTimestamp, { addSuffix: true })}`]
        .filter(Boolean)
        .join(", ")}
      menu={serviceMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      toolbar={
        <>
          {actions.forward && (
            <Button variant="muted" size="sm" onClick={actions.forward}>
              <FontAwesomeIcon icon={faArrowRightArrowLeft} /> Forward port
            </Button>
          )}
          <Button variant="muted" size="sm" onClick={actions.viewYaml}>
            <FontAwesomeIcon icon={faEye} /> View YAML
          </Button>
        </>
      }
    >
      {forwards.length > 0 && (
        <DrawerSection title="Forwarded ports">
          <ul className={CARD}>
            {forwards.map((f) => (
              <ForwardRow key={f.id} forward={f} compact />
            ))}
          </ul>
        </DrawerSection>
      )}

      {ports.length > 0 && (
        <DrawerSection title={ports.length > 1 ? "Ports" : "Port"}>
          <ul className={CARD}>
            {ports.map((p) => (
              <li key={`${p.port}/${p.protocol ?? "TCP"}`} className="flex min-h-10 items-center gap-2.5 px-3 py-1.5 text-2xs">
                {p.name && (
                  <span className="w-24 shrink-0 truncate font-mono font-medium" title={p.name}>
                    {p.name}
                  </span>
                )}
                <span className="min-w-0 flex-1 truncate font-mono font-medium" title={portSummary(p)}>
                  {portSummary(p)}
                </span>
                <span className="shrink-0 text-muted-foreground">{p.protocol ?? "TCP"}</span>
                {canForward(service, p) && (
                  <div className="shrink-0">
                    <DrawerPill icon={faArrowRightArrowLeft} ariaLabel={`Forward port ${p.port}`} onClick={() => onForward(p)}>
                      Forward
                    </DrawerPill>
                  </div>
                )}
              </li>
            ))}
          </ul>
        </DrawerSection>
      )}

      {summary.pods && summary.pods.length > 0 && (
        <DrawerSection
          title="Pods"
          action={
            <span className="text-2xs text-muted-foreground">
              {summary.ready} of {summary.pods.length} ready
            </span>
          }
        >
          <PodList pods={summary.pods} />
        </DrawerSection>
      )}

      <DrawerSection title="Details">
        <FactList>
          {summary.owners.map((owner) => (
            <Fact key={`${owner.kind}/${owner.key}`} label={owner.label}>
              <DrawerPill icon={faLayerGroup} mono internal onClick={() => goToResource(navigate, owner)}>
                {owner.name}
              </DrawerPill>
            </Fact>
          ))}
          {endpoints.length > 0 && (
            <Fact label={endpoints.length > 1 ? "Public addresses" : "Public address"}>
              <div className="flex flex-col items-start gap-1">
                {endpoints.map((e) => (
                  <DrawerPill key={e.host} icon={faGlobe} mono href={e.url}>
                    {e.host}
                  </DrawerPill>
                ))}
              </div>
            </Fact>
          )}
          {external && (
            <Fact label={isExternalName(service) ? "Points to" : "External IP"}>
              <CopyPill text={external} />
            </Fact>
          )}
          <Fact label="In-cluster name">
            <CopyPill text={`${name}.${namespace}.svc`} />
          </Fact>
          {clusterIP && (
            <Fact label="Cluster IP">
              {clusterIP === "None" ? <span className="font-medium">None (headless)</span> : <CopyPill text={clusterIP} />}
            </Fact>
          )}
        </FactList>
      </DrawerSection>

      <LabelsSection labels={service.metadata.labels} />
      <AnnotationsSection annotations={service.metadata.annotations} />
      <SpecSection
        kind="service"
        name={name}
        namespace={namespace}
        version={service.metadata.resourceVersion}
        selector={service.spec?.selector}
        onEdit={actions.editYaml}
      />
    </DetailDrawer>
  );
}
