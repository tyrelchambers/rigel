import { useNavigate } from "react-router";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { goToResource } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { consumerHow, type ConfigConsumer } from "./configUsage";
import { DrawerSection } from "./DrawerParts";
import { TONE_DOT, type Tone } from "./tones";

/** The "Used by" / "Needed by" list on the ConfigMap and Secret drawers. */
export function ConsumersSection({
  title,
  namespace,
  consumers,
  tone = "ok",
}: {
  title: string;
  namespace: string;
  consumers: ConfigConsumer[];
  tone?: Tone;
}) {
  const navigate = useNavigate();
  return (
    <DrawerSection title={title}>
      {consumers.length === 0 ? (
        <p className="text-xs text-muted-foreground">No app mounts or reads it.</p>
      ) : (
        <ul className="divide-y divide-[var(--border-strong)] overflow-hidden rounded-lg border border-[var(--border-strong)] bg-white/[0.03]">
          {consumers.map((c) => (
            <li key={`${c.kind}/${c.name}`}>
              <button
                type="button"
                onClick={() => goToResource(navigate, { kind: c.kind, name: c.name, namespace, uid: c.uid })}
                className="group/item flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
              >
                <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[tone])} />
                <span className="min-w-0 shrink truncate font-mono font-semibold">{c.name}</span>
                <span className="min-w-0 flex-1 text-right text-muted-foreground">{consumerHow(c)}</span>
                <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/item:text-foreground" />
              </button>
            </li>
          ))}
        </ul>
      )}
    </DrawerSection>
  );
}
