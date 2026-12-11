import { faGlobe } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { Button } from "@/components/ui/button";
import { useStopForward } from "@/lib/api";
import { cn } from "@/lib/utils";
import { CopyPill, DrawerPill } from "@/panels/components/health/DrawerParts";
import { NamespaceChip } from "@/panels/components/health/ResourceRow";
import { TONE_DOT, type Tone } from "@/panels/components/health/tones";
import { formatForwardLabel, type ActiveForward, type ForwardStatus } from "./portForward";

const STATUS: Record<ForwardStatus, { tone: Tone; label: string }> = {
  running: { tone: "ok", label: "Running" },
  starting: { tone: "progressing", label: "Starting" },
  failed: { tone: "failing", label: "Failed" },
};

export function ForwardRow({ forward, compact = false }: { forward: ActiveForward; compact?: boolean }) {
  const stop = useStopForward();
  const { tone, label } = STATUS[forward.status];
  const address = `localhost:${forward.localPort}`;

  return (
    <li className="flex items-center gap-2.5 px-3 py-2 text-2xs">
      <span role="img" aria-label={label} title={label} className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[tone])} />
      <span className="min-w-0 truncate font-mono font-medium">
        {compact ? `Port ${forward.remotePort}` : formatForwardLabel(forward)}
      </span>
      {!compact && <NamespaceChip>{forward.namespace}</NamespaceChip>}
      <span className="min-w-0 flex-1 truncate text-destructive" title={forward.failureMessage}>
        {forward.status === "failed" && forward.failureMessage}
      </span>
      {forward.status === "starting" && <span className="text-muted-foreground">Starting…</span>}
      {forward.status === "running" && (
        <>
          <DrawerPill icon={faGlobe} mono href={`http://${address}`}>
            {address}
          </DrawerPill>
          <CopyPill text={address} label="Copy" />
        </>
      )}
      <Button variant="muted" size="xs" onClick={() => stop.mutate(forward.id)} disabled={stop.isPending}>
        {forward.status === "failed" ? "Dismiss" : "Stop"}
      </Button>
    </li>
  );
}
