import { useNavigate } from "react-router";
import { format, formatDistanceStrict, formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRotateLeft, faDatabase, faHardDrive } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToResource } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { useCluster } from "@/store/cluster";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { CopyPill, DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { SpecSection } from "@/panels/components/health/ResourceSections";
import { TONE_DOT, type HealthSummary } from "@/panels/components/health/tones";
import { whenText } from "@/panels/databases/databaseHealth";
import { eventTime, keptUntil, summarizeBackup, type BackupItem, type BackupResultGroup } from "./backupHealth";
import { backupMenu, type BackupActions } from "./backupMenu";
import { methodLabel } from "./backupsDisplay";

interface BackupDrawerProps {
  item: BackupItem;
  summary: HealthSummary<BackupResultGroup>;
  /** Newer runs of the same database, newest first. */
  newer: { key: string; item: BackupItem }[];
  actions: BackupActions;
  onSelect: (key: string) => void;
  onClose: () => void;
}

export function BackupDrawer({ item, summary, newer, actions, onSelect, onClose }: BackupDrawerProps) {
  const navigate = useNavigate();
  const e = item.event;
  const backup = e.kind === "cnpgBackup" ? e : null;
  const snap = e.kind === "volumeSnapshot" ? e : null;
  const until = keptUntil(item);
  const primary = item.cluster?.status?.currentPrimary;
  const wal = item.cluster?.status?.conditions?.find((c) => c.type === "ContinuousArchiving")?.status === "True";

  let subtitle = "";
  if (backup?.status === "completed" && backup.finishedAt)
    subtitle = `Completed ${format(backup.finishedAt, "MMM d 'at' H:mm")}${backup.durationSec ? ` in ${formatDistanceStrict(0, backup.durationSec * 1000)}` : ""}`;
  else if (backup?.status === "failed") subtitle = `Failed ${whenText(eventTime(e)).toLowerCase()}`;
  else if (snap) subtitle = `Snapshot of ${snap.sourcePvc ?? "a volume"}${snap.restoreSize ? `, ${snap.restoreSize}` : ""}`;
  else subtitle = summary.reason ?? "";

  function openDatabase() {
    useCluster.getState().setNamespaceFilter(e.namespace);
    navigate("/databases");
  }

  return (
    <DetailDrawer
      name={e.name}
      namespace={e.namespace}
      summary={summary}
      subtitle={subtitle}
      menu={backupMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      problemAction={
        actions.backupNow ? (
          <Button variant="muted" size="sm" onClick={actions.backupNow}>
            <FontAwesomeIcon icon={faDatabase} /> Back up again
          </Button>
        ) : undefined
      }
      toolbar={
        <>
          {actions.restore && (
            <Button variant="muted" size="sm" onClick={actions.restore}>
              <FontAwesomeIcon icon={faArrowRotateLeft} /> Restore
            </Button>
          )}
          {backup?.location && <CopyPill text={backup.location} label="Copy location" ariaLabel="Copy backup location" />}
        </>
      }
    >
      <DrawerSection title={backup ? "Backup" : "Snapshot"}>
        <FactList>
          {backup && (
            <>
              <Fact label="Database">
                <DrawerPill icon={faDatabase} mono internal onClick={openDatabase}>
                  {item.database}
                </DrawerPill>
              </Fact>
              {backup.takenFrom && (
                <Fact label="Taken from">
                  {backup.takenFrom}
                  {primary ? (backup.takenFrom === primary ? ", the primary" : ", a replica") : ""}
                </Fact>
              )}
              <Fact label="Method">{backup.method === "objectStore" ? "Object storage (Barman)" : methodLabel(backup.method)}</Fact>
              {backup.location && (
                <Fact label="Saved to">
                  <span className="font-mono break-all">{backup.location}</span>
                </Fact>
              )}
              {backup.status === "completed" && backup.finishedAt && wal && (
                <Fact label="Can restore to">Any point from {format(backup.finishedAt, "MMM d, H:mm")} to now</Fact>
              )}
              {until && <Fact label="Kept until">{format(until, "MMM d")}, then deleted</Fact>}
            </>
          )}
          {snap && (
            <>
              {snap.sourcePvc && (
                <Fact label="Volume claim">
                  <DrawerPill icon={faHardDrive} mono internal onClick={() => goToResource(navigate, { kind: "persistentvolumeclaims", name: snap.sourcePvc!, namespace: snap.namespace })}>
                    {snap.sourcePvc}
                  </DrawerPill>
                </Fact>
              )}
              {snap.snapshotClass && <Fact label="Snapshot class">{snap.snapshotClass}</Fact>}
              {snap.restoreSize && <Fact label="Size">{snap.restoreSize}</Fact>}
              {snap.createdAt && <Fact label="Taken">{formatDistanceToNow(snap.createdAt, { addSuffix: true })}</Fact>}
            </>
          )}
        </FactList>
      </DrawerSection>

      {actions.restore && (
        <DrawerSection title="Restoring">
          <p className="text-xs leading-normal text-muted-foreground">
            Restore creates a new database from this backup and leaves {item.database} as it is, so you can check the copy before switching apps to it. You'll see the
            manifest before anything is created.
          </p>
        </DrawerSection>
      )}

      {newer.length > 0 && (
        <DrawerSection title={`Newer backups of ${item.database}`}>
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {newer.slice(0, 5).map(({ key, item: n }) => {
              const s = summarizeBackup(n);
              return (
                <li key={key}>
                  <button
                    type="button"
                    onClick={() => onSelect(key)}
                    className="group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
                  >
                    <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[s.tone])} />
                    <span className="w-28 shrink-0 font-semibold">{whenText(eventTime(n.event))}</span>
                    <span className="min-w-0 flex-1 truncate text-muted-foreground">{s.status ?? "Completed"}</span>
                  </button>
                </li>
              );
            })}
          </ul>
        </DrawerSection>
      )}

      <SpecSection kind={backup ? "backup.postgresql.cnpg.io" : "volumesnapshot.snapshot.storage.k8s.io"} name={e.name} namespace={e.namespace} />
    </DetailDrawer>
  );
}
