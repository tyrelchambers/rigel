import { faCode, faEye, faPencil, faSparkles, faTrash } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface ConfigMapActions {
  ask: () => void;
  edit: () => void;
  viewYaml: () => void;
  editYaml: () => void;
  remove: () => void;
}

export function configMapMenu(a: ConfigMapActions, { omitToolbar = false } = {}): MenuEntry[][] {
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: a.ask }],
    [
      ...(omitToolbar ? [] : [{ icon: faPencil, label: "Edit…", onClick: a.edit }]),
      { icon: faEye, label: "View YAML…", onClick: a.viewYaml },
      { icon: faCode, label: "Edit YAML…", onClick: a.editYaml },
    ],
    [{ icon: faTrash, label: "Delete…", onClick: a.remove, destructive: true }],
  ];
}
