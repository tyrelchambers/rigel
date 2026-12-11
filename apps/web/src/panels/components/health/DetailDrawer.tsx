import type { ReactNode } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faCircleExclamation, faEllipsis, faSparkles, faXmark } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { cn } from "@/lib/utils";
import { ActionMenuItems, type MenuEntry } from "./ActionMenuItems";
import { NamespaceChip } from "./ResourceRow";
import { TONE_CHIP, TONE_DOT, TONE_TEXT, type HealthSummary } from "./tones";

interface DetailDrawerProps {
  name: string;
  namespace: string;
  summary: HealthSummary;
  subtitle: string;
  toolbar: ReactNode;
  menu: MenuEntry[][];
  problemAction?: ReactNode;
  /** Names are identifiers by default; pass false for a sentence (an event message). */
  mono?: boolean;
  onAsk: () => void;
  onClose: () => void;
  children: ReactNode;
}

export function DetailDrawer({
  name,
  namespace,
  summary,
  subtitle,
  toolbar,
  menu,
  problemAction,
  mono = true,
  onAsk,
  onClose,
  children,
}: DetailDrawerProps) {
  const { tone, status, problem } = summary;
  return (
    <aside
      aria-label={`${name} details`}
      className="absolute inset-y-0 right-0 z-20 w-full max-w-120 overflow-y-auto border-l border-[var(--border-subtle)] bg-card shadow-2xl @5xl:static @5xl:w-120 @5xl:shrink-0 @5xl:shadow-none"
    >
      <header className="border-b border-[var(--border-subtle)] px-4.5 pt-4 pb-3.5">
        <div className="flex items-start gap-2.5">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <span aria-hidden className={cn("size-2 shrink-0 rounded-full", TONE_DOT[tone])} />
              <h2 className={cn("text-base font-bold", mono ? "font-mono break-all" : "break-words")}>{name}</h2>
              <NamespaceChip>{namespace}</NamespaceChip>
              {status && (
                <span className={cn("rounded-sm border px-1.5 py-px text-3xs font-medium", TONE_CHIP[tone], TONE_TEXT[tone])}>
                  {status}
                </span>
              )}
            </div>
            <p className="mt-1.5 text-xs text-muted-foreground">{subtitle}</p>
          </div>
          <Button variant="ghost" size="icon-sm" aria-label="Close details" onClick={onClose}>
            <FontAwesomeIcon icon={faXmark} />
          </Button>
        </div>

        <div className="mt-3 flex flex-wrap items-center gap-1.5">
          {toolbar}
          <DropdownMenu>
            <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" className="ml-auto" aria-label="More actions" />}>
              <FontAwesomeIcon icon={faEllipsis} />
            </DropdownMenuTrigger>
            <DropdownMenuContent className="min-w-56 text-xs">
              <ActionMenuItems groups={menu} Item={DropdownMenuItem} Separator={DropdownMenuSeparator} />
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </header>

      {problem && (
        <div className="border-b border-[var(--border-subtle)] px-4.5 py-3.5">
          <div className="rounded-lg border border-destructive/25 bg-destructive/10 p-3.5">
            <p className="flex items-center gap-2 text-sm font-bold">
              <FontAwesomeIcon icon={faCircleExclamation} className="size-3.5 shrink-0 text-destructive" />
              {problem.headline}
            </p>
            <p className="mt-2.5 text-xs leading-normal break-words text-muted-foreground">{problem.detail}</p>
            <div className="mt-2.5 flex flex-wrap gap-2">
              <Button size="sm" onClick={onAsk}>
                <FontAwesomeIcon icon={faSparkles} /> Ask Rigel why
              </Button>
              {problemAction}
            </div>
          </div>
        </div>
      )}

      {children}
    </aside>
  );
}
