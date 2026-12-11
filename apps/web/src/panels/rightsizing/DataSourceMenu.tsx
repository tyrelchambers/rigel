import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faCheck, faChevronDown, faDatabase, faPlus, faTrash } from "@awesome.me/kit-6050953220/icons/classic/solid";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { backendValue } from "./backendChoice";
import type { UsageBackend } from "./useRightSizing";

interface DataSourceMenuProps {
  options: UsageBackend[];
  selected: UsageBackend | null;
  onPick: (backend: UsageBackend) => void;
  onSetUp: () => void;
  onRemove: (() => void) | null;
}

export function DataSourceMenu({ options, selected, onPick, onSetUp, onRemove }: DataSourceMenuProps) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        aria-label="Data source"
        className="flex items-center gap-2 rounded-[6px] border border-[var(--border-subtle)] bg-[var(--surface-sunken)] py-[9px] pr-[11px] pl-[13px] text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
      >
        <FontAwesomeIcon icon={faDatabase} className="size-3 text-muted-foreground" />
        <span className="max-w-32 truncate">{selected?.flavor ?? "No data source"}</span>
        <FontAwesomeIcon icon={faChevronDown} className="size-[11px] text-[var(--fg-tertiary)]" />
      </DropdownMenuTrigger>
      <DropdownMenuContent className="min-w-56 text-xs">
        {options.map((b) => {
          const current = selected !== null && backendValue(b) === backendValue(selected);
          return (
            <DropdownMenuItem key={backendValue(b)} onClick={() => onPick(b)}>
              <FontAwesomeIcon icon={current ? faCheck : faDatabase} className={current ? undefined : "text-muted-foreground"} />
              <span>
                {b.flavor}
                <span className="block text-2xs text-muted-foreground">
                  {b.service} in {b.namespace}
                </span>
              </span>
            </DropdownMenuItem>
          );
        })}
        {options.length > 0 && <DropdownMenuSeparator />}
        <DropdownMenuItem onClick={onSetUp}>
          <FontAwesomeIcon icon={faPlus} className="text-muted-foreground" />
          Set up a data source…
        </DropdownMenuItem>
        {onRemove && selected && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem variant="destructive" onClick={onRemove}>
              <FontAwesomeIcon icon={faTrash} />
              Remove {selected.flavor}…
            </DropdownMenuItem>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
