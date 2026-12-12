import { faEye, faScroll, faSparkles, faTrash } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface PodActions {
  ask: () => void;
  logs: () => void;
  viewYaml: () => void;
  remove: () => void;
}

export function podMenu(actions: PodActions, { omitToolbar = false } = {}): MenuEntry[][] {
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: actions.ask }],
    ...(omitToolbar
      ? []
      : [
          [
            { icon: faScroll, label: "View logs", onClick: actions.logs },
            { icon: faEye, label: "View YAML…", onClick: actions.viewYaml },
          ],
        ]),
    [{ icon: faTrash, label: "Delete…", onClick: actions.remove, destructive: true }],
  ];
}
