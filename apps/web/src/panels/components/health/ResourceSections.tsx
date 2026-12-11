import { useMemo, useState } from "react";
import { useNavigate } from "react-router";
import { useQuery } from "@tanstack/react-query";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight, faBracketsCurly, faCheck, faCopy, faPencil } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { fetchResourceYaml } from "@/lib/api";
import type { RelatedGroup } from "@/lib/relatedResources";
import { goToResource } from "@/lib/resourceNav";
import { useCopyToClipboard } from "@/lib/useCopyToClipboard";
import { cn } from "@/lib/utils";
import { useCluster } from "@/store/cluster";
import { parseAnnotationValue } from "@/panels/components/annotationValue";
import { JsonHighlight } from "@/panels/components/jsonHighlight";
import { annotationLabel } from "./annotationLabels";
import { DrawerCollapsible, DrawerPill } from "./DrawerParts";
import { specFromManifest } from "./manifestSpec";

const SPEC_PREVIEW_LINES = 12;

interface ManifestRef {
  kind: string;
  name: string;
  namespace?: string;
  version?: string | number;
}

export function RelatedSection({ groups }: { groups: RelatedGroup[] }) {
  const navigate = useNavigate();
  const related = groups.flatMap((g) => g.items.map((item) => ({ item, singular: g.singular })));
  if (related.length === 0) return null;
  return (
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
  );
}

export function LabelsSection({ labels }: { labels: Record<string, string> | null | undefined }) {
  const entries = Object.entries(labels ?? {});
  if (entries.length === 0) return null;
  return (
    <DrawerCollapsible title="Labels" count={entries.length}>
      <dl className="divide-y divide-[var(--border-subtle)] font-mono text-2xs">
        {entries.map(([k, v]) => (
          <div key={k} className="flex justify-between gap-3 py-2">
            <dt className="min-w-0 break-all text-muted-foreground">{k}</dt>
            <dd className="max-w-1/2 shrink-0 text-right font-semibold break-all">{v}</dd>
          </div>
        ))}
      </dl>
    </DrawerCollapsible>
  );
}

export function AnnotationsSection({ annotations }: { annotations: Record<string, string> | null | undefined }) {
  const entries = Object.entries(annotations ?? {});
  if (entries.length === 0) return null;
  return (
    <DrawerCollapsible title="Annotations" count={entries.length}>
      <div className="divide-y divide-[var(--border-subtle)]">
        {entries.map(([k, v]) => (
          <AnnotationRow key={k} name={k} value={v} />
        ))}
      </div>
    </DrawerCollapsible>
  );
}

export function SpecSection({
  selector,
  onEdit,
  ...manifest
}: ManifestRef & { selector?: Record<string, string>; onEdit?: () => void }) {
  const entries = Object.entries(selector ?? {});
  return (
    <DrawerCollapsible title={selector ? "Selector & raw spec" : "Raw spec"} count={selector && entries.length}>
      <div className="flex flex-col gap-3.5 pb-2">
        {entries.length > 0 && (
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-2xs text-muted-foreground">Selects pods</span>
            {entries.map(([k, v]) => (
              <span
                key={k}
                className="rounded-sm border border-[var(--border-strong)] bg-white/[0.04] px-1.5 py-0.5 font-mono text-2xs font-medium break-all"
              >
                {k}={v}
              </span>
            ))}
          </div>
        )}
        <SpecBlock {...manifest} onEdit={onEdit} />
      </div>
    </DrawerCollapsible>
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

function SpecBlock({ kind, name, namespace, version, onEdit }: ManifestRef & { onEdit?: () => void }) {
  const activeContext = useCluster((s) => s.activeContext);
  const [showAll, setShowAll] = useState(false);
  const { copied, copy } = useCopyToClipboard();
  const { data, isLoading, error } = useQuery({
    queryKey: [activeContext, "resource-yaml", kind, name, namespace, true, version],
    queryFn: () => fetchResourceYaml(kind, name, namespace, true),
  });
  const lines = specFromManifest(data ?? "");

  return (
    <div className="overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
      <div className="flex items-center gap-1.5 border-b border-[var(--border-strong)] py-1.5 pr-2 pl-3">
        <span className="flex-1 text-xs font-semibold">Spec</span>
        <DrawerPill icon={copied ? faCheck : faCopy} onClick={() => copy(lines.join("\n"))}>
          {copied ? "Copied" : "Copy"}
        </DrawerPill>
        {onEdit && (
          <DrawerPill icon={faPencil} onClick={onEdit}>
            Edit YAML
          </DrawerPill>
        )}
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
