import { useEffect, useMemo, useState, type ReactNode } from "react";
import { useNavigate } from "react-router";
import { useQuery } from "@tanstack/react-query";
import { formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import {
  faArrowRight,
  faBracketsCurly,
  faCheck,
  faCircleExclamation,
  faClockRotateLeft,
  faCodeBranch,
  faCopy,
  faCubes,
  faEllipsis,
  faGlobe,
  faPencil,
  faRotateRight,
  faScroll,
  faSliders,
  faSparkles,
  faXmark,
} from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { fetchResourceYaml } from "@/lib/api";
import { goToResource } from "@/lib/resourceNav";
import { compactAge } from "@/lib/time";
import { useCopyToClipboard } from "@/lib/useCopyToClipboard";
import { cn } from "@/lib/utils";
import { subscribe, unsubscribe } from "@/lib/ws";
import { useCluster } from "@/store/cluster";
import type { GitDeployment } from "@/panels/gitops/gitApi";
import { parseAnnotationValue } from "@/panels/components/annotationValue";
import { JsonHighlight } from "@/panels/components/jsonHighlight";
import { useRelatedGroups } from "@/panels/components/RelatedResources";
import type { Deployment } from "./types";
import {
  annotationLabel,
  deploymentEndpoints,
  deploymentRevision,
  firstImage,
  imageTag,
  previousRelease,
  specFromManifest,
  strategyDescription,
  type ReplicaSet,
} from "./deploymentDisplay";
import type { DeploymentSummary } from "./deploymentHealth";
import { DeploymentMenuItems, type DeploymentActions } from "./DeploymentMenuItems";
import { DrawerCollapsible, DrawerPill, DrawerSection } from "./DrawerParts";
import { HEALTH_CHIP, HEALTH_DOT, HEALTH_TEXT, POD_DOT } from "./healthStyles";
import { ReplicaBar } from "./ReplicaBar";

interface DeploymentDrawerProps {
  d: Deployment;
  summary: DeploymentSummary;
  actions: DeploymentActions;
  linkTargets: { repo: string; dep: GitDeployment }[];
  onLink: (dep: GitDeployment) => void;
  onClose: () => void;
}

const SPEC_PREVIEW_LINES = 12;

export function DeploymentDrawer({ d, summary, actions, linkTargets, onLink, onClose }: DeploymentDrawerProps) {
  const navigate = useNavigate();
  const resources = useCluster((s) => s.resources);

  useEffect(() => {
    subscribe("replicasets", "*");
    return () => unsubscribe("replicasets", "*");
  }, []);

  const previous = useMemo(
    () => previousRelease(d, Object.values((resources["replicasets"] ?? {}) as Record<string, ReplicaSet>)),
    [d, resources],
  );
  const endpoints = useMemo(
    () => deploymentEndpoints(d, resources["services"] ?? {}, resources["ingresses"] ?? {}),
    [d, resources],
  );
  const related = useRelatedGroups("deployment", d)
    .filter((g) => g.kind !== "pods")
    .flatMap((g) => g.items.map((item) => ({ item, singular: g.singular })));

  const tag = imageTag(firstImage(d));
  const revision = deploymentRevision(d);
  const namespace = d.metadata.namespace ?? "default";
  const { group, status, problem, desired, ready, failing, pods } = summary;
  const starting = group === "rolling" ? Math.max(0, desired - ready - failing) : 0;
  const labels = Object.entries(d.metadata.labels ?? {});
  const annotations = Object.entries(d.metadata.annotations ?? {});
  const selector = Object.entries(d.spec?.selector?.matchLabels ?? {});
  const images = [...new Set((d.spec?.template?.spec?.containers ?? []).map((c) => c.image).filter(Boolean))];

  return (
    <aside
      aria-label={`${d.metadata.name} details`}
      className="absolute inset-y-0 right-0 z-20 w-full max-w-120 overflow-y-auto border-l border-[var(--border-subtle)] bg-card shadow-2xl @5xl:static @5xl:w-120 @5xl:shrink-0 @5xl:shadow-none"
    >
      <header className="border-b border-[var(--border-subtle)] px-4.5 pt-4 pb-3.5">
        <div className="flex items-start gap-2.5">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <span aria-hidden className={cn("size-2 shrink-0 rounded-full", HEALTH_DOT[group])} />
              <h2 className="font-mono text-base font-bold break-all">{d.metadata.name}</h2>
              <span className="rounded-sm border border-[var(--border-subtle)] bg-[var(--surface-sunken)] px-1.5 py-px font-mono text-3xs font-medium text-muted-foreground">
                {namespace}
              </span>
              {status && (
                <span className={cn("rounded-sm border px-1.5 py-px text-3xs font-medium", HEALTH_CHIP[group], HEALTH_TEXT[group])}>
                  {status}
                </span>
              )}
            </div>
            <p className="mt-1.5 text-xs text-muted-foreground">
              {tag}
              {summary.deployedAt && `, deployed ${formatDistanceToNow(summary.deployedAt, { addSuffix: true })}`}
            </p>
          </div>
          <Button variant="ghost" size="icon-sm" aria-label="Close details" onClick={onClose}>
            <FontAwesomeIcon icon={faXmark} />
          </Button>
        </div>

        <div className="mt-3 flex flex-wrap items-center gap-1.5">
          <Button variant="muted" size="sm" onClick={actions.restart}>
            <FontAwesomeIcon icon={faRotateRight} /> Restart
          </Button>
          <Button variant="muted" size="sm" onClick={actions.scale}>
            <FontAwesomeIcon icon={faSliders} /> Scale
          </Button>
          <Button variant="muted" size="sm" onClick={actions.rollback}>
            <FontAwesomeIcon icon={faClockRotateLeft} /> Roll back
          </Button>
          <Button variant="muted" size="sm" onClick={actions.logs}>
            <FontAwesomeIcon icon={faScroll} /> Logs
          </Button>
          <DropdownMenu>
            <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" className="ml-auto" aria-label="More actions" />}>
              <FontAwesomeIcon icon={faEllipsis} />
            </DropdownMenuTrigger>
            <DropdownMenuContent className="min-w-56 text-xs">
              <DeploymentMenuItems actions={actions} omitToolbar Item={DropdownMenuItem} Separator={DropdownMenuSeparator} />
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </header>

      {problem && (
        <div className="border-b border-[var(--border-subtle)] px-4.5 py-3.5">
          <div className="rounded-lg border border-destructive/25 bg-destructive/10 p-3.5">
            <p className="flex items-center gap-2 text-sm font-bold">
              <FontAwesomeIcon icon={faCircleExclamation} className="size-3.5 shrink-0 text-destructive" />
              {problem.headline}
            </p>
            <p className="mt-2.5 text-xs leading-normal break-words text-muted-foreground">{problem.detail}</p>
            <div className="mt-2.5 flex flex-wrap gap-2">
              <Button size="sm" onClick={actions.ask}>
                <FontAwesomeIcon icon={faSparkles} /> Ask Rigel why
              </Button>
              {previous && (
                <Button variant="muted" size="sm" onClick={actions.rollback}>
                  <FontAwesomeIcon icon={faClockRotateLeft} />
                  {previous.tag === tag ? `Roll back to revision ${previous.revision}` : `Roll back to ${previous.tag}`}
                </Button>
              )}
            </div>
          </div>
        </div>
      )}

      <DrawerSection
        title="Replicas"
        action={
          <DrawerPill icon={faSliders} onClick={actions.scale}>
            Scale
          </DrawerPill>
        }
      >
        <ReplicaBar summary={summary} className="h-2.5 w-full" />
        <div className="mt-2.5 flex flex-wrap items-center gap-x-3.5 gap-y-1 text-2xs font-semibold">
          <Legend dot="bg-[var(--status-running)]" label={`${ready} ready`} />
          {failing > 0 && <Legend dot="bg-[var(--status-failed)]" label={`${failing} failing`} />}
          {starting > 0 && <Legend dot="bg-[var(--accent-primary)]" label={`${starting} starting`} />}
          <span className="ml-auto font-normal text-[var(--fg-tertiary)]">
            {desired} desired · {d.status?.updatedReplicas ?? 0} on latest revision
          </span>
        </div>
      </DrawerSection>

      {pods.length > 0 && (
        <DrawerSection
          title="Pods"
          action={
            <DrawerPill
              icon={faCubes}
              internal
              onClick={() => {
                const first = pods[0].pod.metadata;
                navigate("/pods");
                useCluster.getState().setFocusRequest({
                  route: "/pods",
                  kind: "pod",
                  key: first.uid,
                  search: d.metadata.name,
                });
              }}
            >
              Open in Pods
            </DrawerPill>
          }
        >
          <ul className="-mx-2 grid grid-cols-[auto_minmax(0,1fr)_auto_minmax(0,auto)_auto_auto]">
            {pods.map(({ pod, tone, restarts }) => (
              <li key={pod.metadata.uid} className="col-span-full grid grid-cols-subgrid">
                <button
                  type="button"
                  onClick={() => goToResource(navigate, { kind: "pods", name: pod.metadata.name, namespace, uid: pod.metadata.uid })}
                  className="group/pod col-span-full grid grid-cols-subgrid items-center gap-x-2.5 rounded-md px-2 py-1.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50"
                >
                  <span role="img" aria-label={tone} title={tone} className={cn("size-1.5 shrink-0 rounded-full", POD_DOT[tone])} />
                  <span className="min-w-0 truncate font-mono font-medium" title={pod.metadata.name}>
                    {pod.metadata.name}
                  </span>
                  <span
                    title={`${restarts} ${restarts === 1 ? "restart" : "restarts"}`}
                    className={cn(
                      "flex items-center justify-end gap-1 font-mono",
                      restarts > 0 ? "text-[var(--status-pending)]" : "text-[var(--fg-tertiary)]",
                    )}
                  >
                    <FontAwesomeIcon icon={faRotateRight} className="size-2.5" />
                    {restarts}
                  </span>
                  <span className="truncate text-right text-muted-foreground" title={pod.spec.nodeName}>
                    {pod.spec.nodeName ?? "—"}
                  </span>
                  <span className="text-right font-mono text-muted-foreground">
                    {compactAge(pod.metadata.creationTimestamp, { clampFuture: true })}
                  </span>
                  <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/pod:text-foreground" />
                </button>
              </li>
            ))}
          </ul>
        </DrawerSection>
      )}

      <DrawerSection title="Release">
        <dl className="grid grid-cols-[7rem_minmax(0,1fr)] items-center gap-x-2 gap-y-2.5 text-2xs">
          <Fact label={images.length > 1 ? "Images" : "Image"}>
            {images.map((image) => (
              <div key={image} className="font-mono font-medium break-all">
                {image}
              </div>
            ))}
          </Fact>
          <Fact label="Current">
            <span className="font-mono font-medium break-all">{[tag, revision && `revision ${revision}`].filter(Boolean).join(" · ")}</span>
          </Fact>
          {previous && (
            <Fact label="Previous">
              <span className="font-mono font-medium break-all">
                {previous.tag} · revision {previous.revision}
              </span>
            </Fact>
          )}
          <Fact label="Strategy">
            <span className="font-medium">{strategyDescription(d)}</span>
          </Fact>
          {(actions.linkedSource || linkTargets.length > 0) && (
            <Fact label="GitOps source">
              {actions.linkedSource ? (
                <DrawerPill icon={faCodeBranch} mono internal onClick={() => navigate("/gitops")}>
                  {actions.linkedSource}
                </DrawerPill>
              ) : (
                <select
                  value=""
                  aria-label="Link to GitOps source"
                  onChange={(e) => {
                    const target = linkTargets.find((t) => t.dep.name === e.target.value);
                    if (target) onLink(target.dep);
                  }}
                  className="h-6 max-w-full rounded-md border border-[var(--border-strong)] bg-white/[0.04] px-2 text-2xs font-semibold outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                >
                  <option value="">Link to GitOps…</option>
                  {linkTargets.map((t) => (
                    <option key={`${t.repo}/${t.dep.name}`} value={t.dep.name}>
                      {t.repo}/{t.dep.name}
                    </option>
                  ))}
                </select>
              )}
            </Fact>
          )}
          {endpoints.length > 0 && (
            <Fact label={endpoints.length > 1 ? "Endpoints" : "Endpoint"}>
              <div className="flex flex-col items-start gap-1">
                {endpoints.map((e) => (
                  <DrawerPill key={e.host} icon={faGlobe} mono href={e.url}>
                    {e.host}
                  </DrawerPill>
                ))}
              </div>
            </Fact>
          )}
        </dl>
      </DrawerSection>

      {related.length > 0 && (
        <DrawerCollapsible title="Related resources" count={related.length}>
          <ul className="divide-y divide-[var(--border-subtle)]">
            {related.map(({ item, singular }) => {
              const missing = item.status === "missing";
              return (
                <li key={`${item.kind}/${item.key}`}>
                  <button
                    type="button"
                    disabled={missing}
                    onClick={() => goToResource(navigate, item)}
                    className="group/ref flex w-full items-center gap-3 py-2 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                  >
                    <span className="min-w-0 flex-1">
                      <span className={cn("block truncate font-mono text-xs font-semibold", missing && "text-muted-foreground line-through")}>
                        {item.name}
                      </span>
                      <span className={cn("block text-3xs", missing ? "text-destructive" : "text-muted-foreground")}>
                        {missing ? `${singular} not found` : singular}
                      </span>
                    </span>
                    {!missing && (
                      <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-muted-foreground group-hover/ref:text-foreground" />
                    )}
                  </button>
                </li>
              );
            })}
          </ul>
        </DrawerCollapsible>
      )}

      {labels.length > 0 && (
        <DrawerCollapsible title="Labels" count={labels.length}>
          <dl className="divide-y divide-[var(--border-subtle)] font-mono text-2xs">
            {labels.map(([k, v]) => (
              <div key={k} className="flex justify-between gap-3 py-2">
                <dt className="min-w-0 break-all text-muted-foreground">{k}</dt>
                <dd className="max-w-1/2 shrink-0 text-right font-semibold break-all">{v}</dd>
              </div>
            ))}
          </dl>
        </DrawerCollapsible>
      )}

      {annotations.length > 0 && (
        <DrawerCollapsible title="Annotations" count={annotations.length}>
          <div className="divide-y divide-[var(--border-subtle)]">
            {annotations.map(([k, v]) => (
              <AnnotationRow key={k} name={k} value={v} />
            ))}
          </div>
        </DrawerCollapsible>
      )}

      <DrawerCollapsible title="Selector & raw spec" count={selector.length}>
        <div className="flex flex-col gap-3.5 pb-2">
          {selector.length > 0 && (
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-2xs text-muted-foreground">Selects pods</span>
              {selector.map(([k, v]) => (
                <span
                  key={k}
                  className="rounded-sm border border-[var(--border-strong)] bg-white/[0.04] px-1.5 py-0.5 font-mono text-2xs font-medium break-all"
                >
                  {k}={v}
                </span>
              ))}
            </div>
          )}
          <SpecBlock d={d} onEdit={actions.editYaml} />
        </div>
      </DrawerCollapsible>
    </aside>
  );
}

function Legend({ dot, label }: { dot: string; label: string }) {
  return (
    <span className="flex items-center gap-1.5">
      <span aria-hidden className={cn("size-1.5 rounded-full", dot)} />
      {label}
    </span>
  );
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <>
      <dt className="text-[var(--fg-tertiary)]">{label}</dt>
      <dd className="min-w-0">{children}</dd>
    </>
  );
}

function AnnotationRow({ name, value }: { name: string; value: string }) {
  const [open, setOpen] = useState(false);
  const parsed = useMemo(() => parseAnnotationValue(value), [value]);
  const label = annotationLabel(name);
  return (
    <div className="py-2">
      <div className="flex items-center justify-between gap-3">
        <div className="min-w-0">
          {label && <div className="text-xs font-semibold">{label}</div>}
          <div className="font-mono text-3xs break-all text-muted-foreground">{name}</div>
        </div>
        {parsed.kind === "json" ? (
          <div className="shrink-0">
            <DrawerPill icon={faBracketsCurly} expanded={open} onClick={() => setOpen((o) => !o)}>
              {open ? "Hide JSON" : "View JSON"}
            </DrawerPill>
          </div>
        ) : (
          <span className="max-w-1/2 shrink-0 text-right font-mono text-2xs font-semibold break-all">{parsed.text}</span>
        )}
      </div>
      {open && parsed.kind === "json" && (
        <div className="mt-2 max-h-80 overflow-auto rounded-lg border border-[var(--border-strong)] bg-white/[0.03] p-3 break-all">
          <JsonHighlight data={parsed.data} />
        </div>
      )}
    </div>
  );
}

function SpecLine({ line }: { line: string }) {
  const keyEnd = line.search(/:(\s|$)/) + 1;
  return (
    <span className="whitespace-pre">
      <span className="text-muted-foreground">{line.slice(0, keyEnd)}</span>
      {line.slice(keyEnd)}
    </span>
  );
}

function SpecBlock({ d, onEdit }: { d: Deployment; onEdit: () => void }) {
  const activeContext = useCluster((s) => s.activeContext);
  const [showAll, setShowAll] = useState(false);
  const { copied, copy } = useCopyToClipboard();
  const { name, namespace, generation } = d.metadata;
  const { data, isLoading, error } = useQuery({
    queryKey: [activeContext, "resource-yaml", "deployment", name, namespace, true, generation],
    queryFn: () => fetchResourceYaml("deployment", name, namespace, true),
  });
  const lines = specFromManifest(data ?? "");

  return (
    <div className="overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
      <div className="flex items-center gap-1.5 border-b border-[var(--border-strong)] py-1.5 pr-2 pl-3">
        <span className="flex-1 text-xs font-semibold">Spec</span>
        <DrawerPill icon={copied ? faCheck : faCopy} onClick={() => copy(lines.join("\n"))}>
          {copied ? "Copied" : "Copy"}
        </DrawerPill>
        <DrawerPill icon={faPencil} onClick={onEdit}>
          Edit YAML
        </DrawerPill>
      </div>
      {isLoading && <p className="px-3 py-2.5 text-2xs text-muted-foreground">Loading…</p>}
      {error && <p className="px-3 py-2.5 text-2xs text-destructive">{error.message}</p>}
      {lines.length > 0 && (
        <ol className="max-h-120 overflow-auto px-3 py-2.5 font-mono text-2xs">
          {(showAll ? lines : lines.slice(0, SPEC_PREVIEW_LINES)).map((line, i) => (
            <li key={i} className="flex">
              <span aria-hidden className="w-8 shrink-0 text-[var(--fg-tertiary)] select-none">
                {i + 1}
              </span>
              <SpecLine line={line} />
            </li>
          ))}
        </ol>
      )}
      {lines.length > SPEC_PREVIEW_LINES && (
        <button
          type="button"
          onClick={() => setShowAll((s) => !s)}
          className="w-full border-t border-[var(--border-strong)] px-3 py-2 text-left text-2xs font-semibold text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
        >
          {showAll ? "Show fewer lines" : `Show all ${lines.length} lines`}
        </button>
      )}
    </div>
  );
}
