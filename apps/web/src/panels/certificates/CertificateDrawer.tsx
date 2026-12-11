import { useNavigate } from "react-router";
import { format, formatDistanceToNow, sub } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight, faArrowsRotate, faEye, faGlobe, faKey } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToResource } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { AnnotationsSection, LabelsSection, SpecSection } from "@/panels/components/health/ResourceSections";
import { TONE_DOT, type HealthSummary, type Tone } from "@/panels/components/health/tones";
import type { CertView } from "./types";
import { issuanceSteps, latestRequest, type CertificateGroup, type StepState } from "./certificateHealth";
import { certificateMenu, type CertificateActions } from "./certificateMenu";

interface CertificateDrawerProps {
  view: CertView;
  summary: HealthSummary<CertificateGroup>;
  /** Ingresses in the same namespace that serve this certificate's Secret. */
  ingresses: { name: string; uid?: string }[];
  actions: CertificateActions;
  onClose: () => void;
}

const STEP_TONE: Record<StepState, Tone> = { done: "ok", active: "progressing", failed: "failing", waiting: "inactive" };

/** "Mar 3, 2027, in 30 days" from renewalTime, or the renewBefore window. */
function renewsText(v: CertView): string {
  const at = v.cert.status?.renewalTime;
  if (at) return `${format(at, "MMM d, yyyy")}, ${formatDistanceToNow(at, { addSuffix: true })}`;
  const before = v.cert.spec?.renewBefore;
  if (before && v.notAfter) {
    const h = Number(/(\d+)h/.exec(before)?.[1] ?? 0);
    return `${format(sub(v.notAfter, { hours: h }), "MMM d, yyyy")}`;
  }
  return "30 days before it expires";
}

export function CertificateDrawer({ view, summary, ingresses, actions, onClose }: CertificateDrawerProps) {
  const navigate = useNavigate();
  const steps = issuanceSteps(view);
  const req = latestRequest(view);
  const ns = view.namespace ?? "default";
  const domains = view.dnsNames.length ? view.dnsNames : view.cert.spec?.commonName ? [view.cert.spec.commonName] : [];
  const issuer = view.cert.spec?.issuerRef?.name;

  return (
    <DetailDrawer
      name={view.name}
      namespace={ns}
      summary={summary}
      subtitle={[domains.join(", ") || null, issuer && `from ${issuer}`, req?.createdAt && `requested ${formatDistanceToNow(req.createdAt, { addSuffix: true })}`]
        .filter(Boolean)
        .join(", ")}
      menu={certificateMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      problemAction={
        actions.retry ? (
          <Button variant="muted" size="sm" onClick={actions.retry}>
            <FontAwesomeIcon icon={faArrowsRotate} /> Retry
          </Button>
        ) : undefined
      }
      toolbar={
        <>
          {actions.retry && (
            <Button variant="muted" size="sm" onClick={actions.retry}>
              <FontAwesomeIcon icon={faArrowsRotate} /> Retry
            </Button>
          )}
          <Button variant="muted" size="sm" onClick={actions.viewYaml}>
            <FontAwesomeIcon icon={faEye} /> View YAML
          </Button>
        </>
      }
    >
      <DrawerSection title="Progress">
        <ol className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
          {steps.map((s) => {
            const content = (
              <>
                <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[STEP_TONE[s.state]])} />
                <span className="w-32 shrink-0 font-semibold">{s.label}</span>
                <span className="min-w-0 flex-1 truncate text-muted-foreground" title={s.detail}>
                  {s.detail}
                </span>
                {s.link && <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/item:text-foreground" />}
              </>
            );
            const cls = "group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs";
            return (
              <li key={s.label}>
                {s.link ? (
                  <button
                    type="button"
                    onClick={() => goToResource(navigate, { kind: s.link!.kind, name: s.link!.name, namespace: ns })}
                    className={cn(cls, "outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset")}
                  >
                    {content}
                  </button>
                ) : (
                  <div className={cls}>{content}</div>
                )}
              </li>
            );
          })}
        </ol>
      </DrawerSection>

      <DrawerSection title="Certificate">
        <FactList>
          <Fact label="Domains">
            <span className="font-mono">{domains.join(", ") || "—"}</span>
          </Fact>
          <Fact label="Issuer">{view.issuer}</Fact>
          {view.secretName && (
            <Fact label="Saved to">
              <DrawerPill icon={faKey} mono internal onClick={() => goToResource(navigate, { kind: "secrets", name: view.secretName, namespace: ns })}>
                {view.secretName}
              </DrawerPill>
            </Fact>
          )}
          {ingresses.length > 0 && (
            <Fact label="Used by">
              <span className="flex flex-wrap gap-1.5">
                {ingresses.map((i) => (
                  <DrawerPill key={i.name} icon={faGlobe} mono internal onClick={() => goToResource(navigate, { kind: "ingresses", name: i.name, namespace: ns, uid: i.uid })}>
                    {i.name}
                  </DrawerPill>
                ))}
              </span>
            </Fact>
          )}
          {view.notAfter && <Fact label="Expires">{`${format(view.notAfter, "MMM d, yyyy")}, ${formatDistanceToNow(view.notAfter, { addSuffix: true })}`}</Fact>}
          <Fact label="Renews">{renewsText(view)}</Fact>
        </FactList>
      </DrawerSection>

      <LabelsSection labels={view.cert.metadata.labels} />
      <AnnotationsSection annotations={view.cert.metadata.annotations} />
      <SpecSection kind="certificate" name={view.name} namespace={view.namespace} version={view.cert.metadata.resourceVersion} />
    </DetailDrawer>
  );
}
