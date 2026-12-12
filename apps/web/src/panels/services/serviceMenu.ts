import {
  faArrowRightArrowLeft,
  faEye,
  faFileCode,
  faSparkles,
  faTrash,
} from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface ServiceActions {
  ask: () => void;
  forward: (() => void) | null;
  editYaml: () => void;
  viewYaml: () => void;
  remove: () => void;
}

export function serviceMenu(actions: ServiceActions, { omitToolbar = false } = {}): MenuEntry[][] {
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: actions.ask }],
    ...(actions.forward && !omitToolbar
      ? [[{ icon: faArrowRightArrowLeft, label: "Forward port…", onClick: actions.forward }]]
      : []),
    [
      { icon: faFileCode, label: "Edit YAML…", onClick: actions.editYaml },
      ...(omitToolbar ? [] : [{ icon: faEye, label: "View YAML…", onClick: actions.viewYaml }]),
    ],
    [{ icon: faTrash, label: "Delete…", onClick: actions.remove, destructive: true }],
  ];
}
