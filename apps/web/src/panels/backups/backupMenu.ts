import { faArrowRotateLeft, faDatabase, faEye, faSparkles } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface BackupActions {
  ask: () => void;
  viewYaml: () => void;
  /** Present when the plugin is available: runs a new backup of the same database. */
  backupNow?: () => void;
  /** Present for a completed backup a new cluster can be bootstrapped from. */
  restore?: () => void;
}

export function backupMenu(a: BackupActions, { omitToolbar = false } = {}): MenuEntry[][] {
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: a.ask }],
    [
      ...(!omitToolbar && a.restore ? [{ icon: faArrowRotateLeft, label: "Restore to a new database…", onClick: a.restore }] : []),
      ...(a.backupNow ? [{ icon: faDatabase, label: "Back up this database now…", onClick: a.backupNow }] : []),
      { icon: faEye, label: "View YAML…", onClick: a.viewYaml },
    ],
  ];
}
