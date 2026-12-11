import { faUpRightAndDownLeftFromCenter } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { MeterBar } from "@/panels/components/health/MeterBar";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { HealthSummary } from "@/panels/components/health/tones";
import { formatBytesValue, parseBytes } from "@/panels/nodes/nodeDisplay";
import { claimFill, claimKey, claimSize, type ClaimMount, type ClaimUsage, type StorageGroup, type StorageItem } from "./storageHealth";
import { storageMenu, type StorageActions } from "./storageMenu";
import { claimRef, isDefaultStorageClass } from "./storageDisplay";

interface StorageRowProps {
  item: StorageItem;
  rowKey: string;
  summary: HealthSummary<StorageGroup>;
  mounts: Map<string, ClaimMount[]>;
  usage: Map<string, ClaimUsage>;
  claimsPerClass: Map<string, number>;
  selected: boolean;
  actions: StorageActions;
  onSelect: () => void;
}

export function itemName(item: StorageItem): string {
  return item.kind === "pvc" ? item.pvc.metadata.name : item.kind === "pv" ? item.pv.metadata.name : item.sc.metadata.name;
}

export function usedByText(mounts: ClaimMount[]): string {
  if (mounts.length === 0) return "Not used";
  if (mounts.length === 1) return `Used by ${mounts[0].pod}`;
  return `Used by ${mounts.length} pods`;
}

function Space({ item, usage }: { item: StorageItem; usage: Map<string, ClaimUsage> }) {
  if (item.kind === "class") return <>{item.sc.provisioner}</>;
  if (item.kind === "pv") return <>{formatBytesValue(parseBytes(item.pv.spec?.capacity?.storage))}</>;
  const pvc = item.pvc;
  if ((pvc.status?.phase ?? "Pending") === "Pending") return <>Asking for {formatBytesValue(claimSize(pvc))}</>;
  const fill = claimFill(pvc, usage.get(claimKey(pvc.metadata.namespace, pvc.metadata.name)));
  if (!fill) return <>{formatBytesValue(claimSize(pvc))}</>;
  return (
    <>
      <MeterBar fraction={fill.fraction} className="h-1.5 w-12" />
      <span className="font-mono text-2xs">
        {formatBytesValue(fill.used).replace(/ \S+$/, "")} of {formatBytesValue(fill.size)}
      </span>
    </>
  );
}

export function StorageRow({ item, rowKey, summary, mounts, usage, claimsPerClass, selected, actions, onSelect }: StorageRowProps) {
  const name = itemName(item);
  const cls = item.kind === "pvc" ? item.pvc.spec?.storageClassName : item.kind === "pv" ? item.pv.spec?.storageClassName : undefined;
  let who = "";
  if (item.kind === "pvc") who = usedByText(mounts.get(claimKey(item.pvc.metadata.namespace, name)) ?? []);
  if (item.kind === "pv") who = claimRef(item.pv) ? `Bound to ${claimRef(item.pv)}` : "No claim";
  if (item.kind === "class") {
    const n = claimsPerClass.get(name) ?? 0;
    who = `${n} ${n === 1 ? "claim" : "claims"}${isDefaultStorageClass(item.sc) ? ", default" : ""}`;
  }
  return (
    <ResourceRow
      rowKey={rowKey}
      name={name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={storageMenu(actions)}
      quickActions={actions.expand ? [{ icon: faUpRightAndDownLeftFromCenter, label: "Expand", onClick: actions.expand }] : []}
    >
      <span className="hidden w-40 shrink-0 items-center gap-2 truncate text-xs text-muted-foreground @2xl:flex">
        <Space item={item} usage={usage} />
      </span>
      <span className="hidden w-28 shrink-0 truncate font-mono text-2xs text-muted-foreground @4xl:block">
        {item.kind === "class" ? (item.sc.allowVolumeExpansion ? "Can expand" : "Fixed size") : (cls ?? "—")}
      </span>
      <span className="hidden w-40 shrink-0 truncate text-xs text-muted-foreground @3xl:block" title={who}>
        {who}
      </span>
      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        {item.kind === "pvc" && <NamespaceChip>{item.pvc.metadata.namespace ?? "default"}</NamespaceChip>}
      </span>
    </ResourceRow>
  );
}
