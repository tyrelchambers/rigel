import { useNavigate } from "react-router";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import { faArrowRight } from "@awesome.me/kit-6050953220/icons/classic/solid";
import { goToResource } from "@/lib/resourceNav";
import { cn } from "@/lib/utils";
import { RestartCount } from "@/panels/components/health/RestartCount";
import { TONE_DOT, TONE_LABEL, type Tone } from "@/panels/components/health/tones";
import type { Pod } from "./types";
import { relativeAge, restartCount } from "./podDisplay";

export function PodList({ pods }: { pods: { pod: Pod; tone: Tone }[] }) {
  const navigate = useNavigate();
  return (
    <ul className="-mx-2 grid grid-cols-[auto_minmax(0,1fr)_auto_minmax(0,auto)_auto_auto]">
      {pods.map(({ pod, tone }) => {
        const { name, namespace, uid, creationTimestamp } = pod.metadata;
        return (
          <li key={uid} className="col-span-full grid grid-cols-subgrid">
            <button
              type="button"
              onClick={() => goToResource(navigate, { kind: "pods", name, namespace, uid })}
              className="group/pod col-span-full grid grid-cols-subgrid items-center gap-x-2.5 rounded-md px-2 py-1.5 text-left text-2xs outline-none hover:bg-white/[0.06] focus-visible:ring-2 focus-visible:ring-ring/50"
            >
              <span
                role="img"
                aria-label={TONE_LABEL[tone]}
                title={TONE_LABEL[tone]}
                className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[tone])}
              />
              <span className="min-w-0 truncate font-mono font-medium" title={name}>
                {name}
              </span>
              <RestartCount count={restartCount(pod)} />
              <span className="truncate text-right text-muted-foreground" title={pod.spec.nodeName}>
                {pod.spec.nodeName ?? "—"}
              </span>
              <span className="text-right font-mono text-muted-foreground">{relativeAge(creationTimestamp)}</span>
              <FontAwesomeIcon icon={faArrowRight} className="size-3 shrink-0 text-[var(--fg-tertiary)] group-hover/pod:text-foreground" />
            </button>
          </li>
        );
      })}
    </ul>
  );
}
