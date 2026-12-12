import { faEye, faFilter, faSparkles, faTrash } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface NamespaceActions {
  ask: () => void;
  focus: () => void;
  viewYaml: () => void;
  remove: () => void;
}

export function namespaceMenu(a: NamespaceActions, { omitToolbar = false } = {}): MenuEntry[][] {
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: a.ask }],
    ...(omitToolbar
      ? []
      : [
          [
            { icon: faFilter, label: "Show only this namespace", onClick: a.focus },
            { icon: faEye, label: "View YAML…", onClick: a.viewYaml },
          ],
        ]),
    [{ icon: faTrash, label: "Delete…", onClick: a.remove, destructive: true }],
  ];
}
