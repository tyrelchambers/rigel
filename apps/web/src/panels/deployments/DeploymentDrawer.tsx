import { useEffect, useMemo } from "react";
import { useNavigate } from "react-router";
import { formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import {
  faClockRotateLeft,
  faCodeBranch,
  faCubes,
  faGlobe,
  faRotateRight,
  faScroll,
  faSliders,
} from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { subscribe, unsubscribe } from "@/lib/ws";
import { useCluster } from "@/store/cluster";
import type { GitDeployment } from "@/panels/gitops/gitApi";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { AnnotationsSection, LabelsSection, RelatedSection, SpecSection } from "@/panels/components/health/ResourceSections";
import { PodList } from "@/panels/pods/PodList";
import { useRelatedGroups } from "@/panels/components/RelatedResources";
import type { Deployment } from "./types";
import {
  deploymentEndpoints,
  deploymentRevision,
  firstImage,
  imageTag,
  previousRelease,
  strategyDescription,
  type ReplicaSet,
} from "./deploymentDisplay";
import type { DeploymentSummary } from "./deploymentHealth";
import { deploymentMenu, type DeploymentActions } from "./deploymentMenu";
import { ReplicaBar } from "./ReplicaBar";

interface DeploymentDrawerProps {
  d: Deployment;
  summary: DeploymentSummary;
  actions: DeploymentActions;
  linkTargets: { repo: string; dep: GitDeployment }[];
  onLink: (dep: GitDeployment) => void;
  onClose: () => void;
}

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
  const related = useRelatedGroups("deployment", d).filter((g) => g.kind !== "pods");

  const tag = imageTag(firstImage(d));
  const revision = deploymentRevision(d);
  const namespace = d.metadata.namespace ?? "default";
  const { group, desired, ready, failing, pods } = summary;
  const starting = group === "rolling" ? Math.max(0, desired - ready - failing) : 0;
  const images = [...new Set((d.spec?.template?.spec?.containers ?? []).map((c) => c.image).filter(Boolean))];

  return (
    <DetailDrawer
      name={d.metadata.name}
      namespace={namespace}
      summary={summary}
      subtitle={[tag, summary.deployedAt && `deployed ${formatDistanceToNow(summary.deployedAt, { addSuffix: true })}`]
        .filter(Boolean)
        .join(", ")}
      menu={deploymentMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      toolbar={
        <>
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
        </>
      }
      problemAction={
        previous && (
          <Button variant="muted" size="sm" onClick={actions.rollback}>
            <FontAwesomeIcon icon={faClockRotateLeft} />
            {previous.tag === tag ? `Roll back to revision ${previous.revision}` : `Roll back to ${previous.tag}`}
          </Button>
        )
      }
    >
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
          <PodList pods={pods} />
        </DrawerSection>
      )}

      <DrawerSection title="Release">
        <FactList>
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
        </FactList>
      </DrawerSection>

      <RelatedSection groups={related} />
      <LabelsSection labels={d.metadata.labels} />
      <AnnotationsSection annotations={d.metadata.annotations} />
      <SpecSection
        kind="deployment"
        name={d.metadata.name}
        namespace={d.metadata.namespace}
        version={d.metadata.generation}
        selector={d.spec?.selector?.matchLabels ?? {}}
        onEdit={actions.editYaml}
      />
    </DetailDrawer>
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
