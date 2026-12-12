import { faArrowUpRight, faEye, faFileCode, faPencil, faSparkles, faTrash } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface IngressActions {
  ask: () => void;
  openSite: (() => void) | null;
  edit: () => void;
  editYaml: () => void;
  viewYaml: () => void;
  remove: () => void;
}

export function ingressMenu(actions: IngressActions, { omitToolbar = false } = {}): MenuEntry[][] {
  const site = actions.openSite ? [{ icon: faArrowUpRight, label: "Open site", onClick: actions.openSite }] : [];
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: actions.ask }],
    [
      ...(omitToolbar ? [] : [...site, { icon: faPencil, label: "Edit…", onClick: actions.edit }]),
      { icon: faFileCode, label: "Edit YAML…", onClick: actions.editYaml },
      ...(omitToolbar ? [] : [{ icon: faEye, label: "View YAML…", onClick: actions.viewYaml }]),
    ],
    [{ icon: faTrash, label: "Delete…", onClick: actions.remove, destructive: true }],
  ];
}
