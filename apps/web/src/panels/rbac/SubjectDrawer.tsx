import { useState } from "react";
import { useNavigate } from "react-router";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faBox, faCode, faPencil, faShieldCheck, faSparkles, faTrash } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { goToIssueSubject } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { DetailDrawer } from "@/panels/components/health/DetailDrawer";
import { DrawerPill, DrawerSection, Fact, FactList } from "@/panels/components/health/DrawerParts";
import { TONE_DOT, type HealthSummary, type Tone } from "@/panels/components/health/tones";
import type { Grant, ListSubject } from "./types";
import { KIND_LABEL, capabilities, scopeText, strongestGrant, type PowerGroup } from "./accessHealth";
import { rulesToChecks } from "./canI";
import { AccessTest } from "./components/AccessTest";

interface SubjectDrawerProps {
  subject: ListSubject;
  grants: Grant[];
  summary: HealthSummary<PowerGroup>;
  /** Workloads whose pods run as this service account. */
  usedBy: { kind: string; name: string }[];
  onAsk: () => void;
  onEditBinding: (g: Grant) => void;
  onEditBindingYaml: (g: Grant) => void;
  onDeleteBinding: (g: Grant) => void;
  onClose: () => void;
}

const SEVERITY_TONE: Record<string, Tone> = { high: "failing", medium: "paused", low: "ok" };

export function SubjectDrawer({ subject, grants, summary, usedBy, onAsk, onEditBinding, onEditBindingYaml, onDeleteBinding, onClose }: SubjectDrawerProps) {
  const navigate = useNavigate();
  const [checking, setChecking] = useState(false);
  const top = strongestGrant(grants);
  const scope = scopeText(grants);
  const kind = KIND_LABEL[subject.kind] ?? subject.kind;
  const caps = capabilities(grants);

  return (
    <DetailDrawer
      name={subject.name}
      namespace={subject.namespace ?? (subject.kind === "Group" ? "group" : "user")}
      summary={summary}
      subtitle={`${kind}, bound to ${top?.roleRef.name ?? "nothing"}${scope.text === "Cluster-wide" ? " across the whole cluster" : ` in ${scope.text}`}`}
      menu={[[{ icon: faSparkles, label: "Ask Rigel about this access", onClick: onAsk }]]}
      onAsk={onAsk}
      onClose={onClose}
      toolbar={
        <>
          <Button variant="muted" size="sm" onClick={onAsk}>
            <FontAwesomeIcon icon={faSparkles} /> Ask Rigel
          </Button>
          <Button variant="muted" size="sm" aria-pressed={checking} onClick={() => setChecking((v) => !v)}>
            <FontAwesomeIcon icon={faShieldCheck} /> Check a permission
          </Button>
        </>
      }
    >
      {checking && (
        <DrawerSection title="Check a permission">
          <AccessTest subject={{ kind: subject.kind, name: subject.name, namespace: subject.namespace }} checks={rulesToChecks(grants.flatMap((g) => g.rules))} />
        </DrawerSection>
      )}

      <DrawerSection title="What it can do">
        {caps.length === 0 ? (
          <p className="text-xs text-muted-foreground">Its roles don't grant anything.</p>
        ) : (
          <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
            {caps.map((c) => (
              <li key={c.area} className="flex items-center gap-2.5 px-3 py-2.5 text-2xs">
                <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[SEVERITY_TONE[c.severity]])} />
                <span className="w-28 shrink-0 font-semibold">{c.area}</span>
                <span className="min-w-0 flex-1 text-muted-foreground">{c.text}</span>
              </li>
            ))}
          </ul>
        )}
      </DrawerSection>

      <DrawerSection title="Why">
        <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
          {grants.map((g) => (
            <li key={`${g.bindingKind}/${g.scope.kind === "Namespaced" ? g.scope.namespace : ""}/${g.bindingName}`} className="flex items-center gap-2 px-3 py-2 text-2xs">
              <span className="w-36 shrink-0 truncate font-mono font-semibold" title={g.bindingName}>
                {g.bindingName}
              </span>
              <span className="min-w-0 flex-1 truncate text-muted-foreground">
                {g.scope.kind === "Cluster" ? "Cluster binding" : `Binding in ${g.scope.namespace}`} to {g.roleRef.name}
              </span>
              <Button variant="ghost" size="icon-xs" aria-label={`Edit ${g.bindingName}`} title="Edit" onClick={() => onEditBinding(g)}>
                <FontAwesomeIcon icon={faPencil} />
              </Button>
              <Button variant="ghost" size="icon-xs" aria-label={`Edit YAML of ${g.bindingName}`} title="Edit YAML" onClick={() => onEditBindingYaml(g)}>
                <FontAwesomeIcon icon={faCode} />
              </Button>
              <Button variant="ghost" size="icon-xs" aria-label={`Delete ${g.bindingName}`} title="Delete" onClick={() => onDeleteBinding(g)}>
                <FontAwesomeIcon icon={faTrash} />
              </Button>
            </li>
          ))}
        </ul>
      </DrawerSection>

      {usedBy.length > 0 && (
        <DrawerSection title="Details">
          <FactList>
            <Fact label="Used by">
              <span className="flex flex-wrap gap-1.5">
                {usedBy.map((u) => (
                  <DrawerPill key={`${u.kind}/${u.name}`} icon={faBox} mono internal onClick={() => goToIssueSubject(navigate, { kind: u.kind, name: u.name, namespace: subject.namespace ?? "" })}>
                    {u.name}
                  </DrawerPill>
                ))}
              </span>
            </Fact>
          </FactList>
        </DrawerSection>
      )}
    </DetailDrawer>
  );
}
