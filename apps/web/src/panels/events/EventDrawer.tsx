import { useNavigate } from "react-router";
import { formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faBox, faLayerGroup, faScroll, faSparkles } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToIssueSubject, goToLogs, type LogFocusKind } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { SpecSection } from "@/panels/components/health/ResourceSections";
import { TONE_DOT, type HealthSummary } from "@/panels/components/health/tones";
import type { K8sEvent } from "./types";
import { reporter, summarizeEvent, type EventGroup } from "./eventHealth";
import { when } from "./eventsDisplay";
import { eventTitle } from "./eventHealth";

interface EventDrawerProps {
  event: K8sEvent;
  summary: HealthSummary<EventGroup>;
  /** The workload a pod belongs to, when the pod is known. */
  owner?: { kind: string; name: string };
  /** Other events about the same object, newest first. */
  related: { key: string; event: K8sEvent }[];
  onAsk: () => void;
  onSelect: (key: string) => void;
  onClose: () => void;
}

const LOG_KINDS: Record<string, LogFocusKind> = { Pod: "pod", Deployment: "deployment", StatefulSet: "statefulset", DaemonSet: "daemonset" };

export function EventDrawer({ event: e, summary, owner, related, onAsk, onSelect, onClose }: EventDrawerProps) {
  const navigate = useNavigate();
  const obj = e.involvedObject;
  const ns = obj?.namespace ?? e.metadata.namespace ?? "";
  const logKind = obj?.kind ? LOG_KINDS[obj.kind] : undefined;
  const n = e.count ?? 1;
  const first = e.firstTimestamp ?? e.metadata.creationTimestamp;
  const last = when(e);

  return (
    <DetailDrawer
      name={eventTitle(e)}
      mono={false}
      namespace={ns || "cluster"}
      summary={summary}
      subtitle={[`${e.reason ?? "Event"} on ${obj?.kind?.toLowerCase() ?? "object"} ${obj?.name ?? ""}`.trim(), n > 1 ? `${n} times` : null, first && n > 1 ? `since ${formatDistanceToNow(first, { addSuffix: true })}` : null]
        .filter(Boolean)
        .join(", ")
        .replace(", since", " since")}
      menu={[[{ icon: faSparkles, label: "Ask Rigel", onClick: onAsk }]]}
      onAsk={onAsk}
      onClose={onClose}
      toolbar={
        <>
          <Button variant="muted" size="sm" onClick={onAsk}>
            <FontAwesomeIcon icon={faSparkles} /> Ask Rigel
          </Button>
          {logKind && obj?.name && (
            <Button variant="muted" size="sm" onClick={() => goToLogs(navigate, { kind: logKind, name: obj.name!, namespace: ns })}>
              <FontAwesomeIcon icon={faScroll} /> {obj.kind} logs
            </Button>
          )}
        </>
      }
    >
      {e.message && (
        <DrawerSection title="Message">
          <p className="text-xs leading-normal break-words text-[var(--fg-secondary)] select-text">{e.message}</p>
        </DrawerSection>
      )}

      <DrawerSection title="About">
        <FactList>
          {obj?.name && (
            <Fact label="Object">
              <DrawerPill icon={faBox} mono internal onClick={() => goToIssueSubject(navigate, { kind: obj.kind ?? "", name: obj.name!, namespace: ns })}>
                {obj.name}
              </DrawerPill>
            </Fact>
          )}
          {owner && (
            <Fact label="Belongs to">
              <DrawerPill icon={faLayerGroup} mono internal onClick={() => goToIssueSubject(navigate, { kind: owner.kind, name: owner.name, namespace: ns })}>
                {owner.name}
              </DrawerPill>
            </Fact>
          )}
          {reporter(e) && <Fact label="Reported by">{reporter(e)}</Fact>}
          {first && <Fact label="First seen">{formatDistanceToNow(first, { addSuffix: true })}</Fact>}
          {last && last !== first && <Fact label="Last seen">{formatDistanceToNow(last, { addSuffix: true })}</Fact>}
          <Fact label="Times">{n}</Fact>
        </FactList>
      </DrawerSection>

      {related.length > 0 && (
        <DrawerSection title={`Other events for this ${obj?.kind?.toLowerCase() ?? "object"}`}>
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {related.slice(0, 6).map(({ key, event: r }) => (
              <li key={key}>
                <button
                  type="button"
                  onClick={() => onSelect(key)}
                  className="group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
                >
                  <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[summarizeEvent(r).tone])} />
                  <span className="w-28 shrink-0 truncate font-mono font-semibold">{r.reason}</span>
                  <span className="min-w-0 flex-1 truncate text-muted-foreground">{eventTitle(r)}</span>
                </button>
              </li>
            ))}
          </ul>
        </DrawerSection>
      )}

      <SpecSection kind="event" name={e.metadata.name} namespace={e.metadata.namespace} />
    </DetailDrawer>
  );
}
