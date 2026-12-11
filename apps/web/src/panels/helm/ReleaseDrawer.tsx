import { useNavigate } from "react-router";
import { formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight, faArrowRotateLeft, faCircleArrowUp } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { HelmRelease } from "@rigel/k8s/src/helm";
import { Button } from "@/components/ui/button";
import { compactAge } from "@/lib/time";
import { routeForKind } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { useCluster } from "@/store/cluster";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerCollapsible, DrawerSection } from "@/panels/components/health/DrawerParts";
import { TONE_DOT, type HealthSummary, type Tone } from "@/panels/components/health/tones";
import { latestRevision, leafCount, manifestKinds, revisionText, type ReleaseGroup } from "./helmHealth";
import { releaseMenu, type ReleaseActions } from "./releaseMenu";

interface ReleaseDrawerProps {
  release: HelmRelease;
  summary: HealthSummary<ReleaseGroup>;
  actions: ReleaseActions;
  onRollbackTo: (revision: number) => void;
  onClose: () => void;
}

/** Manifest kinds grouped the way the sidebar groups pages. */
const INSTALLED: { label: string; kinds: string[]; storeKind: string }[] = [
  { label: "Deployments", kinds: ["Deployment"], storeKind: "deployments" },
  { label: "StatefulSets and DaemonSets", kinds: ["StatefulSet", "DaemonSet"], storeKind: "statefulsets" },
  { label: "Jobs and CronJobs", kinds: ["Job", "CronJob"], storeKind: "jobs" },
  { label: "Services", kinds: ["Service"], storeKind: "services" },
  { label: "Ingresses", kinds: ["Ingress"], storeKind: "ingresses" },
  { label: "ConfigMaps", kinds: ["ConfigMap"], storeKind: "configmaps" },
  { label: "Secrets", kinds: ["Secret"], storeKind: "secrets" },
  { label: "Volume claims", kinds: ["PersistentVolumeClaim"], storeKind: "persistentvolumeclaims" },
];

const REV_TONE = (status: string): Tone =>
  status === "failed" ? "failing" : status === "deployed" || status === "superseded" ? "ok" : status.startsWith("pending") ? "progressing" : "inactive";

const yamlOf = (v: unknown) => (v && typeof v === "object" && Object.keys(v).length ? JSON.stringify(v, null, 2) : "# no values set");

export function ReleaseDrawer({ release, summary, actions, onRollbackTo, onClose }: ReleaseDrawerProps) {
  const navigate = useNavigate();
  const current = release.revisions.find((r) => r.revision === release.currentRevision) ?? latestRevision(release);
  const kinds = manifestKinds(current.manifest);
  const installed = INSTALLED.map((g) => ({ ...g, count: g.kinds.reduce((n, k) => n + (kinds.get(k) ?? 0), 0) })).filter((g) => g.count > 0);
  const other = [...kinds.entries()].filter(([k]) => !INSTALLED.some((g) => g.kinds.includes(k)));

  function open(storeKind: string) {
    const route = routeForKind(storeKind);
    if (!route) return;
    useCluster.getState().setNamespaceFilter(release.namespace);
    navigate(route);
  }

  return (
    <DetailDrawer
      name={release.name}
      namespace={release.namespace}
      summary={summary}
      subtitle={[`${release.chartName} ${release.chartVersion}`, `revision ${release.currentRevision}`, release.updated && `deployed ${formatDistanceToNow(release.updated, { addSuffix: true })}`]
        .filter(Boolean)
        .join(", ")}
      menu={releaseMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      problemAction={
        actions.rollback ? (
          <Button variant="muted" size="sm" onClick={actions.rollback}>
            <FontAwesomeIcon icon={faArrowRotateLeft} /> Roll back to revision {actions.rollbackTo}
          </Button>
        ) : undefined
      }
      toolbar={
        <>
          <Button variant="muted" size="sm" onClick={actions.upgrade}>
            <FontAwesomeIcon icon={faCircleArrowUp} /> Upgrade
          </Button>
          {actions.rollback && (
            <Button variant="muted" size="sm" onClick={actions.rollback}>
              <FontAwesomeIcon icon={faArrowRotateLeft} /> Roll back to {actions.rollbackTo}
            </Button>
          )}
        </>
      }
    >
      <DrawerSection title="History">
        <ol className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
          {release.revisions.map((rv, i) => {
            const restorable = rv.revision !== release.currentRevision && (rv.status === "superseded" || rv.status === "deployed");
            return (
              <li key={rv.revision} className="flex min-h-10 items-center gap-2.5 px-3 py-1.5 text-2xs">
                <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[REV_TONE(rv.status)])} />
                <span className="w-6 shrink-0 font-mono font-semibold">{rv.revision}</span>
                <span className="min-w-0 flex-1 truncate text-muted-foreground" title={rv.description}>
                  {revisionText(rv, release.revisions[i + 1])}
                  {rv.revision === release.currentRevision && <span className="ml-1.5 text-[var(--fg-tertiary)]">(running)</span>}
                </span>
                <span className="shrink-0 text-[var(--fg-tertiary)]">{compactAge(rv.updated, { suffix: true })}</span>
                {restorable && (
                  <Button variant="muted" size="xs" onClick={() => onRollbackTo(rv.revision)} aria-label={`Roll back to revision ${rv.revision}`}>
                    <FontAwesomeIcon icon={faArrowRotateLeft} /> Roll back
                  </Button>
                )}
              </li>
            );
          })}
        </ol>
      </DrawerSection>

      {kinds.size > 0 && (
        <DrawerSection title="What it installed">
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {installed.map((g) => (
              <li key={g.label}>
                <button
                  type="button"
                  onClick={() => open(g.storeKind)}
                  className="group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
                >
                  <span className="min-w-0 flex-1">{g.label}</span>
                  <span className="font-mono font-semibold">{g.count}</span>
                  <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/item:text-foreground" />
                </button>
              </li>
            ))}
            {other.length > 0 && (
              <li className="flex items-center gap-2.5 px-3 py-2.5 text-2xs text-muted-foreground">
                <span className="min-w-0 flex-1 truncate" title={other.map(([k, n]) => `${k} ×${n}`).join(", ")}>
                  {other.map(([k]) => k).join(", ")}
                </span>
                <span className="font-mono font-semibold text-foreground">{other.reduce((n, [, c]) => n + c, 0)}</span>
              </li>
            )}
          </ul>
        </DrawerSection>
      )}

      <DrawerCollapsible title="Values you set" count={current.config && typeof current.config === "object" ? leafCount(current.config) : 0}>
        <pre className="max-h-96 overflow-auto rounded-md bg-black/20 p-2.5 font-mono text-2xs leading-relaxed text-[var(--fg-secondary)] select-text">{yamlOf(current.config)}</pre>
      </DrawerCollapsible>
      <DrawerCollapsible title="Manifest">
        <pre className="max-h-96 overflow-auto rounded-md bg-black/20 p-2.5 font-mono text-2xs leading-relaxed text-[var(--fg-secondary)] select-text">{current.manifest || "# empty"}</pre>
      </DrawerCollapsible>
    </DetailDrawer>
  );
}
