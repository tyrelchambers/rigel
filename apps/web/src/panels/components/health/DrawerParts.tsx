import type { ReactNode } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import type { IconDefinition } from "@fortawesome/fontawesome-svg-core";
import { faArrowRight, faArrowUpRight, faCheck, faChevronDown, faCopy } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { useCopyToClipboard } from "@/lib/useCopyToClipboard";
import { cn } from "@/lib/utils";

export function DrawerSection({ title, action, children }: { title: string; action?: ReactNode; children: ReactNode }) {
  return (
    <section className="border-b border-[var(--border-subtle)] px-4.5 py-3.5">
      <div className="mb-2 flex min-h-6 items-center justify-between gap-2">
        <h3 className="text-3xs font-bold tracking-wider text-[var(--fg-tertiary)] uppercase">{title}</h3>
        {action}
      </div>
      {children}
    </section>
  );
}

export function DrawerCollapsible({ title, count, children }: { title: string; count?: number; children: ReactNode }) {
  return (
    <Collapsible className="border-b border-[var(--border-subtle)]">
      <CollapsibleTrigger className="group flex w-full items-center gap-2 px-4.5 py-2.5 text-left text-xs font-semibold text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset data-[panel-open]:text-foreground">
        <FontAwesomeIcon
          icon={faChevronDown}
          className="size-3 -rotate-90 transition-transform group-data-[panel-open]:rotate-0"
        />
        {title}
        {count !== undefined && <span className="font-mono text-2xs text-[var(--fg-tertiary)]">{count}</span>}
      </CollapsibleTrigger>
      <CollapsibleContent className="px-4.5 pb-2">{children}</CollapsibleContent>
    </Collapsible>
  );
}

const PILL =
  "inline-flex max-w-full items-center gap-1.5 rounded-md border border-[var(--border-strong)] bg-white/[0.04] px-2 py-1 text-2xs font-semibold outline-none hover:bg-white/[0.08] focus-visible:ring-2 focus-visible:ring-ring/50 [&_svg]:size-3 [&_svg]:shrink-0 [&_svg]:text-muted-foreground";

interface DrawerPillProps {
  icon: IconDefinition;
  mono?: boolean;
  href?: string;
  internal?: boolean;
  onClick?: () => void;
  expanded?: boolean;
  ariaLabel?: string;
  children: ReactNode;
}

export function DrawerPill({ icon, mono, href, internal, onClick, expanded, ariaLabel, children }: DrawerPillProps) {
  const className = cn(PILL, mono && "font-mono font-medium");
  const content = (
    <>
      <FontAwesomeIcon icon={icon} />
      <span className="truncate">{children}</span>
      {(href || internal) && <FontAwesomeIcon icon={href ? faArrowUpRight : faArrowRight} />}
    </>
  );
  if (href) {
    return (
      <a href={href} target="_blank" rel="noreferrer" className={className}>
        {content}
      </a>
    );
  }
  return (
    <button type="button" onClick={onClick} aria-expanded={expanded} aria-label={ariaLabel} className={className}>
      {content}
    </button>
  );
}

export function FactList({ children }: { children: ReactNode }) {
  return <dl className="grid grid-cols-[7rem_minmax(0,1fr)] items-center gap-x-2 gap-y-2.5 text-2xs">{children}</dl>;
}

export function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <>
      <dt className="text-[var(--fg-tertiary)]">{label}</dt>
      <dd className="min-w-0">{children}</dd>
    </>
  );
}

/** `ariaLabel` overrides the default "Copy <text>", which must never carry a secret value. */
export function CopyPill({ text, label, ariaLabel }: { text: string; label?: string; ariaLabel?: string }) {
  const { copied, copy } = useCopyToClipboard();
  return (
    <DrawerPill
      icon={copied ? faCheck : faCopy}
      mono={label === undefined}
      ariaLabel={ariaLabel ?? (text.includes("\n") ? label : `Copy ${text}`)}
      onClick={() => copy(text)}
    >
      {label === undefined ? text : copied ? "Copied" : label}
    </DrawerPill>
  );
}
