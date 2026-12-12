import { faBan, faEye, faPlay, faRightFromBracket, faSparkles } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface NodeActions {
  ask: () => void;
  cordoned: boolean;
  toggleCordon: () => void;
  drain: () => void;
  viewYaml: () => void;
}

export function nodeMenu(a: NodeActions, { omitToolbar = false } = {}): MenuEntry[][] {
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: a.ask }],
    ...(omitToolbar
      ? []
      : [
          [
            { icon: a.cordoned ? faPlay : faBan, label: a.cordoned ? "Uncordon…" : "Cordon…", onClick: a.toggleCordon },
            { icon: faEye, label: "View YAML…", onClick: a.viewYaml },
          ],
        ]),
    [{ icon: faRightFromBracket, label: "Drain…", onClick: a.drain, destructive: true }],
  ];
}
