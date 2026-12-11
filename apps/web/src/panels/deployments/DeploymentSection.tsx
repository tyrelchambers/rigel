import type { ReactNode } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faChevronDown } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";

interface DeploymentSectionProps {
  title: string;
  count: number;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  children: ReactNode;
}

export function DeploymentSection({ title, count, open, onOpenChange, children }: DeploymentSectionProps) {
  return (
    <Collapsible
      open={open}
      onOpenChange={onOpenChange}
      className="shrink-0 overflow-hidden rounded-xl border border-[var(--border-subtle)]"
    >
      <CollapsibleTrigger className="group flex w-full items-center gap-2 bg-card px-4 py-3 text-left outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset data-[panel-open]:border-b data-[panel-open]:border-[var(--border-subtle)]">
        <FontAwesomeIcon
          icon={faChevronDown}
          className="size-3 -rotate-90 text-muted-foreground transition-transform group-data-[panel-open]:rotate-0"
        />
        <span className="text-sm font-semibold">{title}</span>
        <span className="font-mono text-2xs font-medium text-muted-foreground">{count}</span>
      </CollapsibleTrigger>
      <CollapsibleContent>
        <div className="flex flex-col gap-0.5 p-1.5">{children}</div>
      </CollapsibleContent>
    </Collapsible>
  );
}
