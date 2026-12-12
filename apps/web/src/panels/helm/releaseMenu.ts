import { faArrowRotateLeft, faCircleArrowUp, faSparkles, faTrashCan } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface ReleaseActions {
  ask: () => void;
  upgrade: () => void;
  /** Present when an earlier revision deployed cleanly; rolls back to `rollbackTo`. */
  rollback?: () => void;
  rollbackTo?: number;
  uninstall: () => void;
}

export function releaseMenu(a: ReleaseActions, { omitToolbar = false } = {}): MenuEntry[][] {
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: a.ask }],
    ...(omitToolbar
      ? []
      : [
          [
            { icon: faCircleArrowUp, label: "Upgrade…", onClick: a.upgrade },
            ...(a.rollback ? [{ icon: faArrowRotateLeft, label: "Roll back…", onClick: a.rollback }] : []),
          ],
        ]),
    [{ icon: faTrashCan, label: "Uninstall…", onClick: a.uninstall, destructive: true }],
  ];
}
