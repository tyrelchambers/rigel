import type { ReactNode } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import type { IconDefinition } from "@fortawesome/fontawesome-svg-core";
import { faEllipsis } from "@awesome.me/kit-6050953220/icons/classic/solid";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { ActionMenuItems, type MenuEntry } from "./ActionMenuItems";
import { TONE_DOT, TONE_TEXT, type HealthSummary } from "./tones";

interface ResourceRowProps {
  rowKey: string;
  name: string;
  summary: HealthSummary;
  selected: boolean;
  onSelect: () => void;
  menu: MenuEntry[][];
  quickActions: { icon: IconDefinition; label: string; onClick: () => void }[];
  badge?: ReactNode;
  /** Names are identifiers by default; pass false for a sentence (an event message). */
  mono?: boolean;
  children: ReactNode;
}

export function ResourceRow({ rowKey, name, summary, selected, onSelect, menu, quickActions, badge, mono = true, children }: ResourceRowProps) {
  function openContextMenu(e: React.MouseEvent<HTMLButtonElement>) {
    const r = e.currentTarget.getBoundingClientRect();
    e.currentTarget
      .closest('[data-slot="context-menu-trigger"]')
      ?.dispatchEvent(
        new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: r.right, clientY: r.bottom }),
      );
  }

  return (
    <ContextMenu>
      <ContextMenuTrigger
        data-row-key={rowKey}
        className={cn(
          "group/row relative flex items-center gap-3 rounded-md px-3 hover:bg-card",
          summary.reason ? "py-2" : "py-2.5",
          selected && "bg-[var(--accent-dim)] ring-1 ring-[var(--accent-primary)] ring-inset hover:bg-[var(--accent-dim)]",
        )}
      >
        <span aria-hidden className={cn("size-2 shrink-0 rounded-full", TONE_DOT[summary.tone])} />

        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onSelect}
              aria-pressed={selected}
              title={mono ? undefined : name}
              className={cn(
                "min-w-0 truncate text-left text-xs font-semibold outline-none after:absolute after:inset-0 after:rounded-md focus-visible:after:ring-2 focus-visible:after:ring-ring/50",
                mono && "font-mono",
              )}
            >
              {name}
            </button>
            {badge}
          </div>
          {summary.reason && (
            <p title={summary.reason} className={cn("mt-0.5 truncate text-2xs", TONE_TEXT[summary.tone])}>
              {summary.reason}
            </p>
          )}
        </div>

        <div className="relative hidden shrink-0 items-center opacity-0 group-hover/row:opacity-100 focus-within:opacity-100 @2xl:flex">
          {quickActions.map((a) => (
            <Button key={a.label} variant="ghost" size="icon-xs" aria-label={`${a.label} ${name}`} title={a.label} onClick={a.onClick}>
              <FontAwesomeIcon icon={a.icon} />
            </Button>
          ))}
          <Button variant="ghost" size="icon-xs" aria-label={`More actions for ${name}`} title="More" onClick={openContextMenu}>
            <FontAwesomeIcon icon={faEllipsis} />
          </Button>
        </div>

        {children}
      </ContextMenuTrigger>
      <ContextMenuContent>
        <ActionMenuItems groups={menu} Item={ContextMenuItem} Separator={ContextMenuSeparator} />
      </ContextMenuContent>
    </ContextMenu>
  );
}

export function NamespaceChip({ children }: { children: ReactNode }) {
  return (
    <span className="max-w-full truncate rounded-sm border border-[var(--border-subtle)] bg-[var(--surface-sunken)] px-1.5 py-px font-mono text-3xs font-medium text-muted-foreground">
      {children}
    </span>
  );
}
