import { formatDistanceToNowStrict } from "date-fns";
import { faPencil, faPlus } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { usedByText } from "@/panels/components/health/configUsage";
import { NamespaceChip, ResourceRow } from "@/panels/components/health/ResourceRow";
import type { HealthSummary } from "@/panels/components/health/tones";
import type { Secret } from "@rigel/k8s";
import { secretCert, type SecretGroup, type SecretItem } from "./secretHealth";
import { secretMenu, type SecretActions } from "./secretMenu";
import { keysSorted, registryHosts, secretTypeDisplayName } from "./secretsDisplay";

interface SecretRowProps {
  item: SecretItem;
  rowKey: string;
  summary: HealthSummary<SecretGroup>;
  selected: boolean;
  actions: SecretActions;
  onSelect: () => void;
}

/** The one detail that tells Secrets of the same type apart. */
export function secretDetail(secret: Secret): { text: string; mono: boolean } {
  const cert = secretCert(secret);
  if (cert) {
    const host = cert.dnsNames[0] ?? cert.commonName ?? "certificate";
    const more = cert.dnsNames.length > 1 ? ` +${cert.dnsNames.length - 1}` : "";
    return { text: `${host}${more}, expires in ${formatDistanceToNowStrict(cert.notAfter)}`, mono: false };
  }
  const hosts = registryHosts(secret);
  if (hosts.length) return { text: hosts.join(", "), mono: true };
  const keys = keysSorted(secret);
  if (secret.type === "kubernetes.io/basic-auth") return { text: keys.join(", "), mono: false };
  return { text: `${keys.length} ${keys.length === 1 ? "key" : "keys"}`, mono: false };
}

export function SecretRow({ item, rowKey, summary, selected, actions, onSelect }: SecretRowProps) {
  const secret = item.object;
  const detail = secret ? secretDetail(secret) : null;
  return (
    <ResourceRow
      rowKey={rowKey}
      name={item.name}
      summary={summary}
      selected={selected}
      onSelect={onSelect}
      menu={secret ? secretMenu(actions) : [[{ icon: faPlus, label: "Create it…", onClick: actions.edit }]]}
      quickActions={[secret ? { icon: faPencil, label: "Edit", onClick: actions.edit } : { icon: faPlus, label: "Create", onClick: actions.edit }]}
    >
      <span className="hidden w-32 shrink-0 truncate text-xs text-muted-foreground @3xl:block">{secret ? secretTypeDisplayName(secret.type) : "—"}</span>
      <span
        className={`hidden w-52 shrink-0 truncate text-2xs text-muted-foreground @4xl:block ${detail?.mono ? "font-mono" : ""}`}
        title={detail?.text}
      >
        {detail?.text}
      </span>
      <span className="hidden w-36 shrink-0 truncate text-xs text-muted-foreground @2xl:block">
        {usedByText(item.consumers, secret ? "Used" : "Needed")}
      </span>
      <span className="flex w-28 shrink-0 justify-end @3xl:justify-start">
        <NamespaceChip>{item.namespace}</NamespaceChip>
      </span>
    </ResourceRow>
  );
}
