import { useState } from "react";
import { useNavigate } from "react-router";
import { formatDistanceToNow, isToday, isYesterday, format } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight, faEye, faEyeSlash, faKey, faLayerGroup, faPlay } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToResource } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { useCluster } from "@/store/cluster";
import type { BackupRow } from "@/panels/backups/types";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { CopyPill, DrawerCollapsible, DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { MeterRow } from "@/panels/components/health/MeterBar";
import { LabelsSection, SpecSection } from "@/panels/components/health/ResourceSections";
import { TONE_DOT, type HealthSummary, type Tone } from "@/panels/components/health/tones";
import { formatBytesValue } from "@/panels/nodes/nodeDisplay";
import type { ConnectionInfo, DatabaseInstance, DatabasePod, DatabaseSecret } from "./types";
import { backupResult, engineName, type DatabaseGroup } from "./databaseHealth";
import { ACTION_ICON, TOOLBAR_ACTIONS, databaseActionLabel, databaseMenu, enabledAction, type DatabaseActions } from "./databaseMenu";

export interface DatabaseVolume {
  claim: string;
  used: number | null;
  size: number;
}

interface DatabaseDrawerProps {
  instance: DatabaseInstance;
  summary: HealthSummary<DatabaseGroup>;
  pods: (DatabasePod & { uid?: string })[];
  backups: BackupRow[];
  volumes: DatabaseVolume[];
  connection?: ConnectionInfo;
  credentials?: DatabaseSecret;
  parameters?: Record<string, string>;
  labels?: Record<string, string>;
  actions: DatabaseActions;
  onClose: () => void;
}

const BACKUP_TONE: Record<string, Tone> = { completed: "ok", failed: "failing", running: "progressing" };

export function whenText(iso: string | undefined): string {
  if (!iso) return "—";
  if (isToday(iso)) return `Today ${format(iso, "H:mm")}`;
  if (isYesterday(iso)) return `Yesterday ${format(iso, "H:mm")}`;
  return format(iso, "MMM d, H:mm");
}

function decode(b64: string): string | null {
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(atob(b64), (c) => c.charCodeAt(0)));
  } catch {
    return null;
  }
}

export function DatabaseDrawer(props: DatabaseDrawerProps) {
  const { instance: inst, summary, pods, backups, volumes, connection, credentials, parameters, labels, actions, onClose } = props;
  const navigate = useNavigate();
  const [showLogin, setShowLogin] = useState(false);
  const cnpg = inst.source === "cnpg";
  const toolbar = TOOLBAR_ACTIONS.map((t) => enabledAction(actions, t)).filter((a) => a !== undefined);
  const backupNow = enabledAction(actions, "backupNow");
  const host = (target: string) => `${target}.${inst.namespace}${cnpg ? ".svc" : ""}:${connection?.port ?? 5432}`;
  const data = volumes.filter((v) => !v.claim.endsWith("-wal"));
  const wal = volumes.filter((v) => v.claim.endsWith("-wal"));
  // Each instance has its own copy, so show the fullest one.
  const fullest = (vs: DatabaseVolume[]) => vs.reduce((a, b) => ((b.used ?? -1) / b.size > (a.used ?? -1) / a.size ? b : a));

  function openBackups() {
    useCluster.getState().setNamespaceFilter(inst.namespace);
    navigate(`/backups?q=${encodeURIComponent(inst.name)}`);
  }

  return (
    <DetailDrawer
      name={inst.name}
      namespace={inst.namespace}
      summary={summary}
      subtitle={[
        `${engineName(inst)}${cnpg ? " on CloudNativePG" : ""}`,
        `${inst.desiredReplicas} ${inst.desiredReplicas === 1 ? "instance" : "instances"}`,
        inst.creationTimestamp && `created ${formatDistanceToNow(inst.creationTimestamp, { addSuffix: true })}`,
      ]
        .filter(Boolean)
        .join(", ")}
      menu={databaseMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      problemAction={
        backupNow && /backup/i.test(summary.status ?? "") ? (
          <Button variant="muted" size="sm" onClick={() => actions.run(backupNow)}>
            <FontAwesomeIcon icon={ACTION_ICON.backupNow} /> Back up now
          </Button>
        ) : undefined
      }
      toolbar={toolbar.map((a) => (
        <Button key={a.type} variant="muted" size="sm" onClick={() => actions.run(a)}>
          <FontAwesomeIcon icon={a.type === "hibernate" && !a.on ? faPlay : ACTION_ICON[a.type]} /> {databaseActionLabel(a)}
        </Button>
      ))}
    >
      <DrawerSection title="Instances">
        {pods.length === 0 ? (
          <p className="text-xs text-muted-foreground">No pods running.</p>
        ) : (
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {pods.map((p) => {
              const ready = p.phase === "Running" && p.readyContainers === p.totalContainers && p.totalContainers > 0;
              return (
                <li key={p.name}>
                  <button
                    type="button"
                    onClick={() => goToResource(navigate, { kind: "pods", name: p.name, namespace: inst.namespace, uid: p.uid })}
                    className="group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
                  >
                    <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[ready ? "ok" : "failing"])} />
                    <span className="w-36 shrink-0 truncate font-mono font-semibold">{p.name}</span>
                    <span className="min-w-0 flex-1 truncate text-muted-foreground">
                      {[cnpg ? (p.isPrimary ? "Primary" : "Replica") : null, p.node].filter(Boolean).join(", ")}
                    </span>
                    <span className="shrink-0 text-muted-foreground">{ready ? "Ready" : p.phase}</span>
                    <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/item:text-foreground" />
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </DrawerSection>

      {cnpg && (
        <DrawerSection
          title="Backups"
          action={
            <DrawerPill icon={faLayerGroup} internal onClick={openBackups}>
              All backups
            </DrawerPill>
          }
        >
          {backups.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              No backups yet{inst.scheduledBackup ? `. Scheduled ${inst.scheduledBackup}.` : ", and none scheduled."}
            </p>
          ) : (
            <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
              {backups.slice(0, 3).map((b) => (
                <li key={b.id} className="flex items-center gap-2.5 px-3 py-2.5 text-2xs">
                  <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[BACKUP_TONE[b.status] ?? "inactive"])} />
                  <span className="w-28 shrink-0 font-semibold">{whenText(b.startedAt ?? b.finishedAt)}</span>
                  <span className="min-w-0 flex-1 truncate text-muted-foreground" title={b.error}>
                    {backupResult(b)}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </DrawerSection>
      )}

      {volumes.length > 0 && (
        <DrawerSection title="Storage">
          <div className="flex flex-col gap-3.5">
            {[
              { label: "Data", vs: data },
              { label: "Write-ahead log", vs: wal },
            ]
              .filter((g) => g.vs.length > 0)
              .map((g) => {
                const v = fullest(g.vs);
                return (
                  <MeterRow
                    key={g.label}
                    label={g.vs.length > 1 ? `${g.label}, fullest of ${g.vs.length}` : g.label}
                    value={v.used === null ? formatBytesValue(v.size) : `${formatBytesValue(v.used)} of ${formatBytesValue(v.size)}`}
                    fraction={v.used === null ? null : v.used / v.size}
                  />
                );
              })}
          </div>
        </DrawerSection>
      )}

      {connection && (
        <DrawerSection title="Connect">
          <FactList>
            <Fact label={cnpg ? "Read and write" : "Address"}>
              <CopyPill text={host(connection.targetName)} />
            </Fact>
            {cnpg && (
              <Fact label="Read only">
                <CopyPill text={host(`${inst.name}-ro`)} />
              </Fact>
            )}
            {connection.secretName && (
              <Fact label="Login">
                <span className="flex flex-wrap items-center gap-1.5">
                  <DrawerPill icon={faKey} mono internal onClick={() => goToResource(navigate, { kind: "secrets", name: connection.secretName!, namespace: inst.namespace })}>
                    {connection.secretName}
                  </DrawerPill>
                  {credentials && (
                    <DrawerPill icon={showLogin ? faEyeSlash : faEye} expanded={showLogin} onClick={() => setShowLogin((v) => !v)}>
                      {showLogin ? "Hide" : "Show"}
                    </DrawerPill>
                  )}
                </span>
              </Fact>
            )}
          </FactList>
          {showLogin && credentials && (
            <dl className="mt-3 grid grid-cols-[7rem_minmax(0,1fr)] gap-x-2 gap-y-1.5 rounded-md bg-black/20 p-2.5 font-mono text-2xs">
              {Object.entries(credentials.data ?? {})
                .sort(([a], [b]) => a.localeCompare(b))
                .map(([k, v]) => (
                  <div key={k} className="contents">
                    <dt className="truncate text-[var(--fg-tertiary)]">{k}</dt>
                    <dd className="break-all select-text">{decode(v) ?? "<binary>"}</dd>
                  </div>
                ))}
            </dl>
          )}
        </DrawerSection>
      )}

      {parameters && Object.keys(parameters).length > 0 && (
        <DrawerCollapsible title="Settings" count={Object.keys(parameters).length}>
          <dl className="grid grid-cols-[minmax(0,1fr)_auto] gap-x-3 gap-y-1.5 pb-2 font-mono text-2xs">
            {Object.entries(parameters)
              .sort(([a], [b]) => a.localeCompare(b))
              .map(([k, v]) => (
                <div key={k} className="contents">
                  <dt className="truncate text-[var(--fg-tertiary)]">{k}</dt>
                  <dd className="text-right">{v}</dd>
                </div>
              ))}
          </dl>
        </DrawerCollapsible>
      )}
      <LabelsSection labels={labels} />
      <SpecSection kind={cnpg ? "cluster.postgresql.cnpg.io" : inst.source} name={inst.name} namespace={inst.namespace} />
    </DetailDrawer>
  );
}
