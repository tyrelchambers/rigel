import { format, formatDistanceToNow, formatDistanceToNowStrict } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faEye, faPause, faPlay, faRotateRight, faScroll, faSliders } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { AnnotationsSection, LabelsSection, RelatedSection, SpecSection } from "@/panels/components/health/ResourceSections";
import { TONE_DOT, TONE_TEXT } from "@/panels/components/health/tones";
import { useRelatedGroups } from "@/panels/components/RelatedResources";
import { PodList } from "@/panels/pods/PodList";
import type { CronJob, DaemonSet, Job, StatefulSet, Workload, WorkloadKind } from "./types";
import { KIND_SINGULAR } from "./WorkloadRow";
import { jobOutcome, nextRun, scheduleInWords, type WorkloadSummary } from "./workloadHealth";
import { workloadMenu, type WorkloadActions } from "./workloadMenu";
import {
  daemonSetDesired,
  formatSelector,
  jobCompletionsLabel,
  statefulSetDesired,
  volumeClaimTemplateSummaries,
  workloadContainers,
  workloadUpdateStrategy,
} from "./workloadsDisplay";

interface WorkloadDrawerProps {
  workload: Workload;
  kind: WorkloadKind;
  summary: WorkloadSummary;
  actions: WorkloadActions;
  onClose: () => void;
}

const SOURCE_KIND: Record<WorkloadKind, string> = {
  statefulsets: "statefulset",
  daemonsets: "daemonset",
  jobs: "job",
  cronjobs: "cronjob",
};

const CONCURRENCY: Record<string, string> = {
  Allow: "Let them overlap",
  Forbid: "Skip a run if the last one is still going",
  Replace: "Stop the last run and start the new one",
};

function subtitle(w: Workload, kind: WorkloadKind): string {
  const created = w.metadata.creationTimestamp ? `created ${formatDistanceToNow(w.metadata.creationTimestamp, { addSuffix: true })}` : "";
  if (kind === "cronjobs") {
    const c = w as CronJob;
    const next = nextRun(c);
    return [`CronJob, ${scheduleInWords(c.spec?.schedule).toLowerCase()}`, next && `next run ${formatDistanceToNowStrict(next, { addSuffix: true })}`]
      .filter(Boolean)
      .join(", ");
  }
  if (kind === "statefulsets") return `StatefulSet, ${statefulSetDesired(w as StatefulSet)} replicas, ${created}`;
  if (kind === "daemonsets") return `DaemonSet, on ${daemonSetDesired(w as DaemonSet)} nodes, ${created}`;
  return `Job, ${created}`;
}

export function WorkloadDrawer({ workload, kind, summary, actions, onClose }: WorkloadDrawerProps) {
  const related = useRelatedGroups(SOURCE_KIND[kind], workload as unknown as Record<string, unknown>).filter((g) => g.kind !== "pods");
  const { name, namespace = "default" } = workload.metadata;
  const images = [...new Set(workloadContainers(workload, kind).map((c) => c.image).filter(Boolean))];

  return (
    <DetailDrawer
      name={name}
      namespace={namespace}
      summary={summary}
      subtitle={subtitle(workload, kind)}
      menu={workloadMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      toolbar={
        <>
          {actions.run && (
            <Button variant="muted" size="sm" onClick={actions.run}>
              <FontAwesomeIcon icon={faPlay} /> Run now
            </Button>
          )}
          {actions.togglePause && (
            <Button variant="muted" size="sm" onClick={actions.togglePause}>
              <FontAwesomeIcon icon={actions.paused ? faPlay : faPause} /> {actions.paused ? "Resume" : "Suspend"}
            </Button>
          )}
          {actions.restart && (
            <Button variant="muted" size="sm" onClick={actions.restart}>
              <FontAwesomeIcon icon={faRotateRight} /> Restart
            </Button>
          )}
          {actions.scale && (
            <Button variant="muted" size="sm" onClick={actions.scale}>
              <FontAwesomeIcon icon={faSliders} /> Scale
            </Button>
          )}
          {actions.logs && (
            <Button variant="muted" size="sm" onClick={actions.logs}>
              <FontAwesomeIcon icon={faScroll} /> Logs
            </Button>
          )}
          <Button variant="muted" size="sm" onClick={actions.viewYaml}>
            <FontAwesomeIcon icon={faEye} /> View YAML
          </Button>
        </>
      }
    >
      {kind === "cronjobs" && <CronJobSections cron={workload as CronJob} runs={summary.runs} />}
      {kind === "jobs" && <JobProgress job={workload as Job} />}

      {summary.pods.length > 0 && (
        <DrawerSection title="Pods">
          <PodList pods={summary.pods} />
        </DrawerSection>
      )}

      {kind === "statefulsets" && <Storage sts={workload as StatefulSet} />}

      <DrawerSection title="Details">
        <FactList>
          {images.length > 0 && (
            <Fact label={images.length > 1 ? "Images" : "Image"}>
              {images.map((i) => (
                <div key={i} className="font-mono font-medium break-all">
                  {i}
                </div>
              ))}
            </Fact>
          )}
          {kind === "statefulsets" && (
            <Fact label="Service">
              <span className="font-mono font-medium">{(workload as StatefulSet).spec?.serviceName ?? "None"}</span>
            </Fact>
          )}
          {kind === "daemonsets" && (
            <Fact label="Runs on">
              <span className="font-mono font-medium break-all">
                {formatSelector((workload as DaemonSet).spec?.template?.spec?.nodeSelector) === "—"
                  ? "Every node"
                  : formatSelector((workload as DaemonSet).spec?.template?.spec?.nodeSelector)}
              </span>
            </Fact>
          )}
          {(kind === "statefulsets" || kind === "daemonsets") && (
            <Fact label="Updates">
              <span className="font-medium">
                {workloadUpdateStrategy(workload as StatefulSet | DaemonSet) === "OnDelete" ? "When you delete a pod" : "One pod at a time"}
              </span>
            </Fact>
          )}
          <Fact label="Kind">
            <span className="font-medium">{KIND_SINGULAR[kind]}</span>
          </Fact>
        </FactList>
      </DrawerSection>

      <RelatedSection groups={related} />
      <LabelsSection labels={workload.metadata.labels} />
      <AnnotationsSection annotations={workload.metadata.annotations} />
      <SpecSection
        kind={SOURCE_KIND[kind]}
        name={name}
        namespace={namespace}
        version={workload.metadata.generation}
        selector={kind === "cronjobs" ? undefined : (workload as StatefulSet).spec?.selector?.matchLabels}
      />
    </DetailDrawer>
  );
}

function CronJobSections({ cron, runs }: { cron: CronJob; runs: Job[] }) {
  const next = nextRun(cron);
  const keeps = `${cron.spec?.successfulJobsHistoryLimit ?? 3} successful and ${cron.spec?.failedJobsHistoryLimit ?? 1} failed runs`;
  return (
    <>
      <DrawerSection title="Recent runs">
        {runs.length === 0 ? (
          <p className="text-2xs text-muted-foreground">No runs yet</p>
        ) : (
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {runs.slice(0, 6).map((run) => {
              const outcome = jobOutcome(run);
              const at = run.status?.startTime ?? run.metadata.creationTimestamp;
              return (
                <li key={run.metadata.uid ?? run.metadata.name} className="flex items-center gap-2.5 px-3 py-2.5 text-2xs">
                  <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[outcome.tone])} />
                  <span className="w-28 shrink-0 font-semibold">{at ? format(at, "MMM d, HH:mm") : "Not started"}</span>
                  <span className={cn("min-w-0 flex-1 truncate", outcome.tone === "failing" ? TONE_TEXT.failing : "text-muted-foreground")} title={outcome.text}>
                    {outcome.text}
                  </span>
                </li>
              );
            })}
          </ul>
        )}
      </DrawerSection>
      <DrawerSection title="Schedule">
        <FactList>
          <Fact label="Runs">
            <span className="font-medium">
              {scheduleInWords(cron.spec?.schedule)} <span className="font-mono text-muted-foreground">({cron.spec?.schedule})</span>
            </span>
          </Fact>
          <Fact label="Time zone">
            <span className="font-medium">{cron.spec?.timeZone ?? "The cluster's time zone"}</span>
          </Fact>
          <Fact label="Next run">
            <span className="font-medium">
              {next ? `${format(next, "MMM d, HH:mm")}, ${formatDistanceToNowStrict(next, { addSuffix: true })}` : cron.spec?.suspend ? "Suspended" : "Not scheduled"}
            </span>
          </Fact>
          <Fact label="If one is still going">
            <span className="font-medium">{CONCURRENCY[cron.spec?.concurrencyPolicy ?? "Allow"] ?? cron.spec?.concurrencyPolicy}</span>
          </Fact>
          <Fact label="Keeps">
            <span className="font-medium">{keeps}</span>
          </Fact>
        </FactList>
      </DrawerSection>
    </>
  );
}

function JobProgress({ job }: { job: Job }) {
  const outcome = jobOutcome(job);
  return (
    <DrawerSection title="Progress">
      <FactList>
        <Fact label="Result">
          <span className={cn("font-medium", outcome.tone === "failing" && TONE_TEXT.failing)}>{outcome.text}</span>
        </Fact>
        <Fact label="Completions">
          <span className="font-medium">{jobCompletionsLabel(job).replace("/", " of ")}</span>
        </Fact>
        <Fact label="Failed attempts">
          <span className="font-medium">
            {job.status?.failed ?? 0} of {job.spec?.backoffLimit ?? 6} allowed
          </span>
        </Fact>
        {job.status?.startTime && (
          <Fact label="Started">
            <span className="font-medium">{formatDistanceToNow(job.status.startTime, { addSuffix: true })}</span>
          </Fact>
        )}
      </FactList>
    </DrawerSection>
  );
}

function Storage({ sts }: { sts: StatefulSet }) {
  const claims = volumeClaimTemplateSummaries(sts);
  if (claims.length === 0) return null;
  return (
    <DrawerSection title="Storage per pod">
      <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
        {claims.map((c) => (
          <li key={c.name} className="flex items-center gap-2.5 px-3 py-2.5 text-2xs">
            <span className="w-32 shrink-0 truncate font-mono font-semibold">{c.name}</span>
            <span className="min-w-0 flex-1 text-muted-foreground">{c.storageClass === "—" ? "Default storage class" : c.storageClass}</span>
            <span className="shrink-0 font-mono">{c.storage}</span>
          </li>
        ))}
      </ul>
    </DrawerSection>
  );
}
