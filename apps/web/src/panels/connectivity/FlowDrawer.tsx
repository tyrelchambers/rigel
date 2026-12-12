import { useNavigate } from "react-router";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight, faArrowUpRightFromSquare, faSparkles } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToResource } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerSection } from "@/panels/components/health/DrawerParts";
import { TONE_DOT, TONE_TEXT, type HealthSummary, type Tone } from "@/panels/components/health/tones";
import type { Ingress } from "../ingresses/types";
import type { Flow } from "./types";
import { flowName, podsText, type FlowGroup } from "./connectivityHealth";

export interface HostRoute {
  host: string;
  path: string;
  flow: Flow;
  port: string;
}

interface FlowDrawerProps {
  flow: Flow;
  summary: HealthSummary<FlowGroup>;
  ingresses: Ingress[];
  /** The route(s) on these hosts that reach this flow's service. */
  routes: HostRoute[];
  /** Other routes on the same hosts. */
  others: HostRoute[];
  onAsk: () => void;
  onSelectFlow: (id: string) => void;
  onClose: () => void;
}

interface Step {
  label: string;
  tone: Tone;
  detail: string;
  bad?: boolean;
  onClick?: () => void;
}

export function FlowDrawer({ flow, summary, ingresses, routes, others, onAsk, onSelectFlow, onClose }: FlowDrawerProps) {
  const navigate = useNavigate();
  const ns = flow.namespace;
  const host = flow.hosts[0];
  const tlsFor = (h: string) => ingresses.flatMap((i) => i.spec?.tls ?? []).find((t) => t.hosts?.includes(h))?.secretName;
  const tls = host ? tlsFor(host) : undefined;
  const port = routes[0]?.port;
  const podsOk = flow.totalPods > 0 && flow.readyPods > 0;

  const steps: Step[] = [
    ...(flow.isExternal && host ? [{ label: "Visitor", tone: "ok" as Tone, detail: `${tls ? "https" : "http"}://${host}${routes[0]?.path && routes[0].path !== "/" ? routes[0].path : ""}` }] : []),
    ...(flow.isExternal
      ? [
          {
            label: "Ingress",
            tone: "ok" as Tone,
            detail: [flow.ingressNames.join(", "), ingresses[0]?.spec?.ingressClassName, tls && `TLS from ${tls}`].filter(Boolean).join(", "),
            onClick: ingresses[0] ? () => goToResource(navigate, { kind: "ingresses", name: ingresses[0].metadata.name, namespace: ns, uid: ingresses[0].metadata.uid }) : undefined,
          },
        ]
      : []),
    flow.serviceExists
      ? {
          label: "Service",
          tone: "ok",
          detail: `${flow.serviceName}${port ? `:${port}` : ""}, ${flow.serviceType}`,
          onClick: () => goToResource(navigate, { kind: "services", name: flow.serviceName, namespace: ns }),
        }
      : { label: "Service", tone: "failing", detail: `${flow.serviceName}${port ? `:${port}` : ""} doesn't exist`, bad: true },
    {
      label: "Pods",
      tone: !flow.serviceExists ? "inactive" : podsOk ? (flow.readyPods < flow.totalPods ? "progressing" : "ok") : "failing",
      detail: !flow.serviceExists ? "Nothing to send traffic to" : flow.totalPods === 0 ? "No pods match the service" : podsText(flow),
      bad: flow.serviceExists && !podsOk,
    },
  ];

  return (
    <DetailDrawer
      name={flowName(flow)}
      namespace={ns}
      summary={summary}
      subtitle={flow.isExternal ? `Public, through ingress ${flow.ingressNames.join(", ")} in ${ns}` : `Internal only, service ${flow.serviceName} in ${ns}`}
      menu={[[{ icon: faSparkles, label: "Ask Rigel", onClick: onAsk }]]}
      onAsk={onAsk}
      onClose={onClose}
      toolbar={
        <>
          {flow.isExternal && host && (
            <Button variant="muted" size="sm" onClick={() => window.open(`${tls ? "https" : "http"}://${host}`, "_blank", "noreferrer")}>
              <FontAwesomeIcon icon={faArrowUpRightFromSquare} /> Open site
            </Button>
          )}
          <Button variant="muted" size="sm" onClick={onAsk}>
            <FontAwesomeIcon icon={faSparkles} /> Ask Rigel
          </Button>
        </>
      }
    >
      <DrawerSection title="Path">
        <ol className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
          {steps.map((s) => {
            const body = (
              <>
                <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[s.tone])} />
                <span className="w-20 shrink-0 font-semibold">{s.label}</span>
                <span className={cn("min-w-0 flex-1 truncate font-mono", s.bad ? TONE_TEXT.failing : "text-muted-foreground")} title={s.detail}>
                  {s.detail}
                </span>
                {s.onClick && <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/item:text-foreground" />}
              </>
            );
            const cls = "group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs";
            return (
              <li key={s.label}>
                {s.onClick ? (
                  <button type="button" onClick={s.onClick} className={cn(cls, "outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset")}>
                    {body}
                  </button>
                ) : (
                  <div className={cls}>{body}</div>
                )}
              </li>
            );
          })}
        </ol>
      </DrawerSection>

      {flow.pods.length > 0 && (
        <DrawerSection title="Pods">
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {flow.pods.map((p) => (
              <li key={p.name}>
                <button
                  type="button"
                  onClick={() => goToResource(navigate, { kind: "pods", name: p.name, namespace: ns })}
                  className="group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
                >
                  <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[p.ready ? "ok" : "failing"])} />
                  <span className="min-w-0 flex-1 truncate font-mono font-semibold">{p.name}</span>
                  <span className="shrink-0 text-muted-foreground">{p.ready ? "Ready" : p.phase}</span>
                  <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/item:text-foreground" />
                </button>
              </li>
            ))}
          </ul>
        </DrawerSection>
      )}

      {others.length > 0 && (
        <DrawerSection title="Other routes on this host">
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {others.map((r) => (
              <li key={`${r.host}${r.path}${r.flow.id}`}>
                <button
                  type="button"
                  onClick={() => onSelectFlow(r.flow.id)}
                  className="group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
                >
                  <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[r.flow.health === "ok" ? "ok" : "failing"])} />
                  <span className="w-24 shrink-0 truncate font-mono font-semibold">{r.path}</span>
                  <span className="min-w-0 flex-1 truncate font-mono text-muted-foreground">
                    {r.flow.serviceName}
                    {r.port ? `:${r.port}` : ""}, {podsText(r.flow)}
                  </span>
                  <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/item:text-foreground" />
                </button>
              </li>
            ))}
          </ul>
        </DrawerSection>
      )}
    </DetailDrawer>
  );
}
