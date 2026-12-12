import { useNavigate } from "react-router";
import { formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight, faEye, faFilter } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToResource, routeForKind } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { useCluster } from "@/store/cluster";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerSection } from "@/panels/components/health/DrawerParts";
import { MeterRow } from "@/panels/components/health/MeterBar";
import { AnnotationsSection, LabelsSection, SpecSection } from "@/panels/components/health/ResourceSections";
import { TONE_DOT, TONE_TEXT } from "@/panels/components/health/tones";
import type { Namespace } from "./types";
import type { NamespaceSummary, QuotaLine } from "./namespaceHealth";
import { namespaceMenu, type NamespaceActions } from "./namespaceMenu";

export interface ContentCount {
  kind: string;
  label: string;
  count: number;
}

interface NamespaceDrawerProps {
  namespace: Namespace;
  summary: NamespaceSummary;
  quota: QuotaLine[];
  contents: ContentCount[];
  actions: NamespaceActions;
  onClose: () => void;
}

export function NamespaceDrawer({ namespace, summary, quota, contents, actions, onClose }: NamespaceDrawerProps) {
  const navigate = useNavigate();
  const { name, creationTimestamp } = namespace.metadata;
  const apps = contents.filter((c) => ["deployments", "statefulsets", "daemonsets"].includes(c.kind)).reduce((s, c) => s + c.count, 0);
  const pods = contents.find((c) => c.kind === "pods")?.count ?? 0;

  function open(kind: string) {
    const route = routeForKind(kind);
    if (!route) return;
    useCluster.getState().setNamespaceFilter(name);
    navigate(route);
  }

  return (
    <DetailDrawer
      name={name}
      namespace="namespace"
      summary={summary}
      subtitle={[creationTimestamp && `Created ${formatDistanceToNow(creationTimestamp, { addSuffix: true })}`, `${apps} ${apps === 1 ? "app" : "apps"} and ${pods} ${pods === 1 ? "pod" : "pods"}`]
        .filter(Boolean)
        .join(", ")}
      menu={namespaceMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      toolbar={
        <>
          <Button variant="muted" size="sm" onClick={actions.focus}>
            <FontAwesomeIcon icon={faFilter} /> Show only {name}
          </Button>
          <Button variant="muted" size="sm" onClick={actions.viewYaml}>
            <FontAwesomeIcon icon={faEye} /> View YAML
          </Button>
        </>
      }
    >
      {summary.problems.length > 0 && (
        <DrawerSection title="Needs attention">
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {summary.problems.map((p) => (
              <li key={`${p.kind}/${p.name}`}>
                <button
                  type="button"
                  onClick={() => goToResource(navigate, { kind: p.kind, name: p.name, namespace: name, uid: p.uid })}
                  className="group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
                >
                  <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT.failing)} />
                  <span className="w-36 shrink-0 truncate font-mono font-semibold">{p.name}</span>
                  <span className={cn("min-w-0 flex-1 truncate", TONE_TEXT.failing)} title={p.reason}>
                    {p.reason}
                  </span>
                  <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/item:text-foreground" />
                </button>
              </li>
            ))}
          </ul>
        </DrawerSection>
      )}

      {quota.length > 0 && (
        <DrawerSection title="Quota">
          <div className="flex flex-col gap-3.5">
            {quota.map((q) => (
              <MeterRow key={q.label} label={q.label} value={q.value} fraction={q.fraction} />
            ))}
          </div>
        </DrawerSection>
      )}

      <DrawerSection title="What's in it">
        <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
          {contents.map((c) => (
            <li key={c.kind}>
              <button
                type="button"
                onClick={() => open(c.kind)}
                className="group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
              >
                <span className="min-w-0 flex-1">{c.label}</span>
                <span className="font-mono font-semibold">{c.count}</span>
                <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/item:text-foreground" />
              </button>
            </li>
          ))}
        </ul>
      </DrawerSection>

      <LabelsSection labels={namespace.metadata.labels} />
      <AnnotationsSection annotations={namespace.metadata.annotations} />
      <SpecSection kind="namespace" name={name} version={namespace.metadata.resourceVersion} />
    </DetailDrawer>
  );
}
