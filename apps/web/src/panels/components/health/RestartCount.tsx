import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faRotateRight } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { cn } from "@/lib/utils";

export function RestartCount({ count, className }: { count: number; className?: string }) {
  return (
    <span
      title={`${count} ${count === 1 ? "restart" : "restarts"}`}
      className={cn(
        "flex shrink-0 items-center justify-end gap-1 font-mono text-2xs",
        count > 0 ? "text-[var(--status-pending)]" : "text-[var(--fg-tertiary)]",
        className,
      )}
    >
      <FontAwesomeIcon icon={faRotateRight} className="size-2.5" />
      {count}
    </span>
  );
}
