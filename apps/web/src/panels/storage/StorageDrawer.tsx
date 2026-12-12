import { useNavigate } from "react-router";
import { formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight, faEye, faHardDrive, faUpRightAndDownLeftFromCenter } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToResource } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { MeterRow } from "@/panels/components/health/MeterBar";
import { AnnotationsSection, LabelsSection, SpecSection } from "@/panels/components/health/ResourceSections";
import { TONE_DOT, type HealthSummary } from "@/panels/components/health/tones";
import { formatBytesValue, parseBytes } from "@/panels/nodes/nodeDisplay";
import type { PersistentVolume, StorageClass } from "./types";
import { itemName, usedByText } from "./StorageRow";
import {
  accessInWords,
  claimFill,
  claimKey,
  claimSize,
  classOf,
  volumeNode,
  type ClaimMount,
  type ClaimUsage,
  type StorageGroup,
  type StorageItem,
} from "./storageHealth";
import { storageMenu, type StorageActions } from "./storageMenu";
import { claimRef, isDefaultStorageClass } from "./storageDisplay";
import { suggestedSize } from "./ExpandDialog";

interface StorageDrawerProps {
  item: StorageItem;
  summary: HealthSummary<StorageGroup>;
  mounts: Map<string, ClaimMount[]>;
  usage: Map<string, ClaimUsage>;
  classes: StorageClass[];
  volumes: PersistentVolume[];
  claimsPerClass: Map<string, number>;
  actions: StorageActions;
  onClose: () => void;
}

const RECLAIM_TEXT: Record<string, string> = {
  Delete: "The data is deleted too",
  Retain: "The volume and its data are kept",
  Recycle: "The volume is wiped and reused",
};

function canExpandText(sc: StorageClass | undefined): { text: string; warn: boolean } {
  if (!sc) return { text: "Unknown, its storage class isn't here", warn: true };
  return sc.allowVolumeExpansion ? { text: "Yes", warn: false } : { text: `No, ${sc.metadata.name} doesn't allow it`, warn: true };
}

export function StorageDrawer(props: StorageDrawerProps) {
  const { item, summary, actions, onClose } = props;
  const navigate = useNavigate();
  const name = itemName(item);
  const meta = item.kind === "pvc" ? item.pvc.metadata : item.kind === "pv" ? item.pv.metadata : item.sc.metadata;
  const kindName = item.kind === "pvc" ? "persistentvolumeclaim" : item.kind === "pv" ? "persistentvolume" : "storageclass";

  let subtitle = "";
  let body: React.ReactNode = null;
  if (item.kind === "pvc") {
    const pvc = item.pvc;
    const key = claimKey(pvc.metadata.namespace, name);
    const mounts = props.mounts.get(key) ?? [];
    const sc = classOf(pvc, props.classes);
    const pv = props.volumes.find((v) => v.metadata.name === pvc.spec?.volumeName);
    const fill = claimFill(pvc, props.usage.get(key));
    const expand = canExpandText(sc);
    subtitle = `${formatBytesValue(claimSize(pvc))} claim on ${sc?.metadata.name ?? pvc.spec?.storageClassName ?? "no storage class"}, ${usedByText(mounts).toLowerCase()}`;
    body = (
      <>
        <DrawerSection title="Space">
          {fill ? (
            <MeterRow label="Used" value={`${formatBytesValue(fill.used)} of ${formatBytesValue(fill.size)}`} fraction={fill.fraction} />
          ) : (
            <p className="text-xs text-muted-foreground">
              {formatBytesValue(claimSize(pvc))}. How much is used shows up once a pod mounts it and the kubelet reports it.
            </p>
          )}
        </DrawerSection>
        <DrawerSection title="Used by">
          {mounts.length === 0 ? (
            <p className="text-xs text-muted-foreground">No pod mounts it.</p>
          ) : (
            <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
              {mounts.map((m) => (
                <li key={m.pod}>
                  <button
                    type="button"
                    onClick={() => goToResource(navigate, { kind: "pods", name: m.pod, namespace: pvc.metadata.namespace, uid: m.uid })}
                    className="group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
                  >
                    <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[summary.tone])} />
                    <span className="min-w-0 shrink truncate font-mono font-semibold">{m.pod}</span>
                    <span className="min-w-0 flex-1 text-right text-muted-foreground">
                      {m.path ? `Mounted at ${m.path}, ` : ""}
                      {m.readOnly ? "read only" : "read and write"}
                    </span>
                    <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/item:text-foreground" />
                  </button>
                </li>
              ))}
            </ul>
          )}
        </DrawerSection>
        <DrawerSection title="Volume">
          <FactList>
            {pvc.spec?.volumeName && (
              <Fact label="Volume">
                <DrawerPill icon={faHardDrive} mono internal onClick={() => goToResource(navigate, { kind: "persistentvolumes", name: pvc.spec!.volumeName! })}>
                  {pvc.spec.volumeName}
                </DrawerPill>
              </Fact>
            )}
            <Fact label="Storage class">{sc?.metadata.name ?? pvc.spec?.storageClassName ?? "—"}</Fact>
            {volumeNode(pv) && <Fact label="Lives on">{volumeNode(pv)}</Fact>}
            <Fact label="Access">{accessInWords(pvc.status?.accessModes ?? pvc.spec?.accessModes)}</Fact>
            {pv?.spec?.persistentVolumeReclaimPolicy && (
              <Fact label="When deleted">{RECLAIM_TEXT[pv.spec.persistentVolumeReclaimPolicy] ?? pv.spec.persistentVolumeReclaimPolicy}</Fact>
            )}
            <Fact label="Can expand">
              <span className={cn(expand.warn && "text-[var(--status-pending)]")}>{expand.text}</span>
            </Fact>
          </FactList>
        </DrawerSection>
      </>
    );
  } else if (item.kind === "pv") {
    const pv = item.pv;
    const ref = claimRef(pv);
    subtitle = `${formatBytesValue(parseBytes(pv.spec?.capacity?.storage))} volume${pv.spec?.storageClassName ? ` on ${pv.spec.storageClassName}` : ""}`;
    body = (
      <DrawerSection title="Volume">
        <FactList>
          <Fact label="Claim">
            {ref ? (
              <DrawerPill
                icon={faHardDrive}
                mono
                internal
                onClick={() => goToResource(navigate, { kind: "persistentvolumeclaims", name: pv.spec!.claimRef!.name!, namespace: pv.spec!.claimRef!.namespace })}
              >
                {ref}
              </DrawerPill>
            ) : (
              "None"
            )}
          </Fact>
          <Fact label="Storage class">{pv.spec?.storageClassName ?? "—"}</Fact>
          {volumeNode(pv) && <Fact label="Lives on">{volumeNode(pv)}</Fact>}
          <Fact label="Access">{accessInWords(pv.spec?.accessModes)}</Fact>
          <Fact label="When its claim is deleted">
            {RECLAIM_TEXT[pv.spec?.persistentVolumeReclaimPolicy ?? ""] ?? pv.spec?.persistentVolumeReclaimPolicy ?? "—"}
          </Fact>
        </FactList>
      </DrawerSection>
    );
  } else {
    const sc = item.sc;
    const n = props.claimsPerClass.get(name) ?? 0;
    subtitle = `${n} ${n === 1 ? "claim" : "claims"}${isDefaultStorageClass(sc) ? ", the default for claims that don't name a class" : ""}`;
    body = (
      <DrawerSection title="Class">
        <FactList>
          <Fact label="Provisioner">
            <span className="font-mono">{sc.provisioner ?? "—"}</span>
          </Fact>
          <Fact label="Makes volumes">{sc.volumeBindingMode === "WaitForFirstConsumer" ? "When a pod first uses the claim" : "As soon as a claim asks"}</Fact>
          <Fact label="When deleted">{RECLAIM_TEXT[sc.reclaimPolicy ?? "Delete"]}</Fact>
          <Fact label="Can expand">{sc.allowVolumeExpansion ? "Yes" : "No"}</Fact>
        </FactList>
      </DrawerSection>
    );
  }

  return (
    <DetailDrawer
      name={name}
      namespace={item.kind === "pvc" ? (item.pvc.metadata.namespace ?? "default") : item.kind === "pv" ? "volume" : "storage class"}
      summary={summary}
      subtitle={subtitle || (meta.creationTimestamp ? `Created ${formatDistanceToNow(meta.creationTimestamp, { addSuffix: true })}` : "")}
      menu={storageMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      problemAction={
        actions.expand && item.kind === "pvc" && summary.status === "Almost full" ? (
          <Button variant="muted" size="sm" onClick={actions.expand}>
            <FontAwesomeIcon icon={faUpRightAndDownLeftFromCenter} /> Expand to {suggestedSize(claimSize(item.pvc))} GiB
          </Button>
        ) : undefined
      }
      toolbar={
        <>
          {actions.expand && (
            <Button variant="muted" size="sm" onClick={actions.expand}>
              <FontAwesomeIcon icon={faUpRightAndDownLeftFromCenter} /> Expand
            </Button>
          )}
          <Button variant="muted" size="sm" onClick={actions.viewYaml}>
            <FontAwesomeIcon icon={faEye} /> View YAML
          </Button>
        </>
      }
    >
      {body}
      <LabelsSection labels={meta.labels} />
      <AnnotationsSection annotations={meta.annotations} />
      <SpecSection kind={kindName} name={name} namespace={item.kind === "pvc" ? item.pvc.metadata.namespace : undefined} version={meta.resourceVersion} />
    </DetailDrawer>
  );
}
