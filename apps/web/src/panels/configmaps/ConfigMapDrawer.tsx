import { useState } from "react";
import { formatDistanceToNow } from "date-fns";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faCheck, faCopy, faDownload, faEye, faPencil, faPlus } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { fetchResourceYaml } from "@/lib/api";
import { downloadText } from "@/lib/download";
import { useCopyToClipboard } from "@/lib/useCopyToClipboard";
import { ConsumersSection } from "@/panels/components/health/ConsumersSection";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { CopyPill, DrawerPill, DrawerSection } from "@/panels/components/health/DrawerParts";
import { AnnotationsSection, LabelsSection, SpecSection } from "@/panels/components/health/ResourceSections";
import type { HealthSummary } from "@/panels/components/health/tones";
import type { ConfigMap } from "./types";
import type { ConfigMapGroup, ConfigMapItem } from "./configMapHealth";
import { configMapMenu, type ConfigMapActions } from "./configMapMenu";
import { binaryBytes, humanBytes, isBinaryKey, keyCount, keysSorted, totalBytes, valueLines } from "./configmapsDisplay";

interface ConfigMapDrawerProps {
  item: ConfigMapItem;
  summary: HealthSummary<ConfigMapGroup>;
  actions: ConfigMapActions;
  onClose: () => void;
}

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

export function ConfigMapDrawer({ item, summary, actions, onClose }: ConfigMapDrawerProps) {
  const cm = item.configMap;
  if (!cm) {
    return (
      <DetailDrawer
        name={item.name}
        namespace={item.namespace}
        summary={summary}
        subtitle={`Needed by ${plural(item.consumers.length, "app")}`}
        menu={[[{ icon: faPlus, label: "Create it…", onClick: actions.edit }]]}
        onAsk={actions.ask}
        onClose={onClose}
        problemAction={
          <Button variant="muted" size="sm" onClick={actions.edit}>
            <FontAwesomeIcon icon={faPlus} /> Create it
          </Button>
        }
        toolbar={null}
      >
        <ConsumersSection title="Needed by" namespace={item.namespace} consumers={item.consumers} tone="failing" />
      </DetailDrawer>
    );
  }
  return <ExistingDrawer cm={cm} item={item} summary={summary} actions={actions} onClose={onClose} />;
}

function ExistingDrawer({ cm, item, summary, actions, onClose }: ConfigMapDrawerProps & { cm: ConfigMap }) {
  const { copied, copy } = useCopyToClipboard();
  const [err, setErr] = useState<string | null>(null);
  const { name, namespace, creationTimestamp } = cm.metadata;
  const keys = keysSorted(cm);
  const envReaders = item.consumers.filter((c) => c.via.includes("env")).map((c) => c.name);
  const fileReaders = item.consumers.filter((c) => !c.via.includes("env")).map((c) => c.name);

  async function withYaml(run: (yaml: string) => void) {
    setErr(null);
    try {
      run(await fetchResourceYaml("configmap", name, namespace));
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    }
  }

  return (
    <DetailDrawer
      name={name}
      namespace={item.namespace}
      summary={summary}
      subtitle={[
        plural(keyCount(cm), "key"),
        humanBytes(totalBytes(cm)),
        creationTimestamp && `created ${formatDistanceToNow(creationTimestamp, { addSuffix: true })}`,
      ]
        .filter(Boolean)
        .join(", ")}
      menu={configMapMenu(actions, { omitToolbar: true })}
      onAsk={actions.ask}
      onClose={onClose}
      toolbar={
        <>
          <Button variant="muted" size="sm" onClick={actions.edit}>
            <FontAwesomeIcon icon={faPencil} /> Edit
          </Button>
          <Button variant="muted" size="sm" onClick={() => void withYaml(copy)}>
            <FontAwesomeIcon icon={copied ? faCheck : faCopy} /> {copied ? "Copied" : "Copy as YAML"}
          </Button>
          <Button variant="muted" size="sm" onClick={() => void withYaml((yaml) => downloadText(`${name}.yaml`, yaml))}>
            <FontAwesomeIcon icon={faDownload} /> Download
          </Button>
        </>
      }
    >
      {err && <p className="px-4.5 pt-3 font-mono text-2xs text-destructive">{err}</p>}

      <DrawerSection title="Keys" action={<span className="text-2xs text-[var(--fg-tertiary)]">{plural(keys.length, "key")}</span>}>
        {keys.length === 0 ? (
          <p className="text-xs text-muted-foreground">No keys</p>
        ) : (
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {keys.map((k) => (
              <KeyRow key={k} cm={cm} keyName={k} />
            ))}
          </ul>
        )}
      </DrawerSection>

      <ConsumersSection title="Used by" namespace={item.namespace} consumers={item.consumers} />

      {item.consumers.length > 0 && (
        <DrawerSection title="After you edit">
          <p className="text-xs leading-normal text-muted-foreground">
            {envReaders.length > 0 &&
              `Pods only read environment variables when they start. Restart ${envReaders.join(", ")} after saving so ${envReaders.length === 1 ? "it picks" : "they pick"} up the change. `}
            {fileReaders.length > 0 &&
              `Mounted files update on their own within a minute or two, but ${fileReaders.join(", ")} may need a restart to reread them.`}
          </p>
        </DrawerSection>
      )}

      <LabelsSection labels={cm.metadata.labels} />
      <AnnotationsSection annotations={cm.metadata.annotations} />
      <SpecSection kind="configmap" name={name} namespace={namespace} version={cm.metadata.resourceVersion} onEdit={actions.editYaml} />
    </DetailDrawer>
  );
}

function KeyRow({ cm, keyName }: { cm: ConfigMap; keyName: string }) {
  const [open, setOpen] = useState(false);
  const binary = isBinaryKey(cm, keyName);
  const value = cm.data?.[keyName] ?? "";
  const lines = valueLines(value);
  const short = !binary && lines.length === 1 && value.length <= 60;
  return (
    <li className="px-3 py-2">
      <div className="flex min-h-7 items-center gap-3 text-2xs">
        <span className="w-36 shrink-0 truncate font-mono font-semibold" title={keyName}>
          {keyName}
        </span>
        <span className="min-w-0 flex-1 truncate font-mono text-muted-foreground" title={short ? value : undefined}>
          {binary
            ? `Binary, ${humanBytes(binaryBytes(cm.binaryData?.[keyName] ?? ""))}`
            : short
              ? value || "(empty)"
              : plural(lines.length, "line")}
        </span>
        {short ? (
          <CopyPill text={value} label="Copy" />
        ) : (
          !binary && (
            <DrawerPill icon={faEye} expanded={open} onClick={() => setOpen((o) => !o)} ariaLabel={`${open ? "Hide" : "View"} ${keyName}`}>
              {open ? "Hide" : "View"}
            </DrawerPill>
          )
        )}
      </div>
      {open && (
        <div className="mt-2 flex flex-col gap-1.5">
          <pre className="max-h-80 overflow-auto rounded-md bg-black/20 p-2.5 font-mono text-2xs leading-relaxed whitespace-pre text-[var(--fg-secondary)] select-text">
            {value}
          </pre>
          <div className="flex justify-end">
            <CopyPill text={value} label="Copy" />
          </div>
        </div>
      )}
    </li>
  );
}
