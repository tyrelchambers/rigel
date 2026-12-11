import { useState } from "react";
import { useNavigate } from "react-router";
import { format, formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faEye, faEyeSlash, faLock, faPencil } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { Secret } from "@rigel/k8s";
import { Button } from "@/components/ui/button";
import { goToResource } from "@/lib/resourceNav";
import { ConsumersSection } from "@/panels/components/health/ConsumersSection";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { CopyPill, DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { MissingConfigDrawer } from "@/panels/components/health/MissingConfigDrawer";
import { AnnotationsSection, LabelsSection } from "@/panels/components/health/ResourceSections";
import type { HealthSummary } from "@/panels/components/health/tones";
import { secretCert, type SecretGroup, type SecretItem } from "./secretHealth";
import { secretMenu, type SecretActions } from "./secretMenu";
import { decoded, keysSorted, rawBytes, registryHosts, secretTypeDisplayName } from "./secretsDisplay";

interface SecretDrawerProps {
  item: SecretItem;
  summary: HealthSummary<SecretGroup>;
  actions: SecretActions;
  onClose: () => void;
}

const MASK = "••••••••••••";

export function SecretDrawer({ item, summary, actions, onClose }: SecretDrawerProps) {
  if (!item.object) return <MissingConfigDrawer item={item} summary={summary} onAsk={actions.ask} onCreate={actions.edit} onClose={onClose} />;
  return <ExistingDrawer secret={item.object} item={item} summary={summary} actions={actions} onClose={onClose} />;
}

/** Who keeps this Secret up to date, when something other than a person does. */
function managedBy(secret: Secret): { label: string; to?: { kind: string; name: string } } | null {
  const a = secret.metadata.annotations ?? {};
  const l = secret.metadata.labels ?? {};
  const cert = a["cert-manager.io/certificate-name"];
  if (cert) return { label: `cert-manager Certificate ${cert}`, to: { kind: "certificates.cert-manager.io", name: cert } };
  if (a["meta.helm.sh/release-name"]) return { label: `Helm release ${a["meta.helm.sh/release-name"]}` };
  if (a["sealedsecrets.bitnami.com/managed"]) return { label: "Sealed Secrets" };
  if (l["reconcile.external-secrets.io/managed"] || a["reconcile.external-secrets.io/data-hash"]) return { label: "External Secrets" };
  if (l["app.kubernetes.io/managed-by"]) return { label: l["app.kubernetes.io/managed-by"] };
  return null;
}

function ExistingDrawer({ secret, item, summary, actions, onClose }: SecretDrawerProps & { secret: Secret }) {
  const navigate = useNavigate();
  const [shown, setShown] = useState(false);
  const { name, creationTimestamp } = secret.metadata;
  const keys = keysSorted(secret);
  const cert = secretCert(secret);
  const registries = registryHosts(secret);
  const typeName = secretTypeDisplayName(secret.type);
  const rawType = secret.type || "Opaque";
  const manager = managedBy(secret);

  return (
    <DetailDrawer
      name={name}
      namespace={item.namespace}
      summary={summary}
      subtitle={[
        `${keys.length} ${keys.length === 1 ? "key" : "keys"}`,
        creationTimestamp && `created ${formatDistanceToNow(creationTimestamp, { addSuffix: true })}`,
      ]
        .filter(Boolean)
        .join(", ")}
      menu={secretMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      problemAction={
        summary.status === "Rejected" ? (
          <Button variant="muted" size="sm" onClick={actions.edit}>
            <FontAwesomeIcon icon={faPencil} /> Update login
          </Button>
        ) : undefined
      }
      toolbar={
        <>
          <Button variant="muted" size="sm" onClick={actions.edit}>
            <FontAwesomeIcon icon={faPencil} /> Edit
          </Button>
          <Button variant="muted" size="sm" aria-pressed={shown} onClick={() => setShown((s) => !s)}>
            <FontAwesomeIcon icon={shown ? faEyeSlash : faEye} /> {shown ? "Hide values" : "Show values"}
          </Button>
        </>
      }
    >
      <DrawerSection
        title="Keys"
        action={<span className="text-2xs text-[var(--fg-tertiary)]">{shown ? `${keys.length} ${keys.length === 1 ? "key" : "keys"}` : "Hidden until you show them"}</span>}
      >
        {keys.length === 0 ? (
          <p className="text-xs text-muted-foreground">No keys</p>
        ) : (
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {keys.map((k) => (
              <SecretKeyRow key={k} secret={secret} keyName={k} shown={shown} />
            ))}
          </ul>
        )}
      </DrawerSection>

      {cert && (
        <DrawerSection title="Certificate">
          <FactList>
            <Fact label="Covers">
              <span className="font-mono">{cert.dnsNames.join(", ") || cert.commonName || "—"}</span>
            </Fact>
            {cert.issuer && <Fact label="Issued by">{cert.issuer}</Fact>}
            <Fact label="Expires">
              {format(cert.notAfter, "MMM d, yyyy")}, {formatDistanceToNow(cert.notAfter, { addSuffix: true })}
            </Fact>
          </FactList>
        </DrawerSection>
      )}

      <ConsumersSection title="Used by" namespace={item.namespace} consumers={item.consumers} />

      <DrawerSection title="Details">
        <FactList>
          <Fact label="Type">{typeName === rawType ? rawType : `${typeName} (${rawType})`}</Fact>
          {registries.length > 0 && (
            <Fact label="Registries">
              <span className="font-mono">{registries.join(", ")}</span>
            </Fact>
          )}
          {manager && (
            <Fact label="Managed by">
              {manager.to ? (
                <DrawerPill
                  icon={faLock}
                  internal
                  onClick={() => goToResource(navigate, { kind: manager.to!.kind, name: manager.to!.name, namespace: item.namespace })}
                >
                  {manager.label}
                </DrawerPill>
              ) : (
                manager.label
              )}
            </Fact>
          )}
          {creationTimestamp && <Fact label="Created">{formatDistanceToNow(creationTimestamp, { addSuffix: true })}</Fact>}
        </FactList>
      </DrawerSection>

      <LabelsSection labels={secret.metadata.labels} />
      <AnnotationsSection annotations={secret.metadata.annotations} />
    </DetailDrawer>
  );
}

function SecretKeyRow({ secret, keyName, shown }: { secret: Secret; keyName: string; shown: boolean }) {
  const value = decoded(secret, keyName);
  const multiline = value !== null && (value.includes("\n") || value.length > 60);
  return (
    <li className="px-3 py-2">
      <div className="flex min-h-7 items-center gap-3 text-2xs">
        <span className="w-36 shrink-0 truncate font-mono font-semibold" title={keyName}>
          {keyName}
        </span>
        <span className="min-w-0 flex-1 truncate font-mono text-muted-foreground">
          {value === null
            ? `Binary, ${rawBytes(secret, keyName)} bytes`
            : !shown
              ? MASK
              : multiline
                ? `${value.split("\n").length} lines`
                : value || "(empty)"}
        </span>
        {value !== null && <CopyPill text={value} label="Copy" ariaLabel={`Copy ${keyName}`} />}
      </div>
      {shown && multiline && (
        <pre className="mt-2 max-h-60 overflow-auto rounded-md bg-black/20 p-2.5 font-mono text-2xs leading-relaxed break-all whitespace-pre-wrap text-[var(--fg-secondary)] select-text">
          {value}
        </pre>
      )}
    </li>
  );
}
