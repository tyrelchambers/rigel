import { faEye, faSparkles, faUpRightAndDownLeftFromCenter } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface StorageActions {
  ask: () => void;
  viewYaml: () => void;
  /** Present only for a bound claim whose storage class can grow it. */
  expand?: () => void;
}

export function storageMenu(a: StorageActions, { omitToolbar = false } = {}): MenuEntry[][] {
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: a.ask }],
    ...(omitToolbar
      ? []
      : [
          [
            ...(a.expand ? [{ icon: faUpRightAndDownLeftFromCenter, label: "Expand…", onClick: a.expand }] : []),
            { icon: faEye, label: "View YAML…", onClick: a.viewYaml },
          ],
        ]),
  ];
}
