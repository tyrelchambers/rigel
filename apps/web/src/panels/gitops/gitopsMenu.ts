import { faArrowsRotate, faFileCode, faFolderPlus, faLink, faSparkles, faTrashCan } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface GitOpsActions {
  ask: () => void;
  sync?: () => void;
  editFiles?: () => void;
  linkWorkload?: () => void;
  addFolder?: () => void;
  removeFolder?: () => void;
  removeRepo?: () => void;
  openDeployment?: () => void;
}

export function gitopsMenu(a: GitOpsActions, { omitToolbar = false } = {}): MenuEntry[][] {
  const opt = (cond: unknown, e: MenuEntry) => (cond ? [e] : []);
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: a.ask }],
    [
      ...opt(!omitToolbar && a.sync, { icon: faArrowsRotate, label: "Sync now…", onClick: a.sync! }),
      ...opt(!omitToolbar && a.editFiles, { icon: faFileCode, label: "Edit files…", onClick: a.editFiles! }),
      ...opt(a.linkWorkload, { icon: faLink, label: "Link a workload…", onClick: a.linkWorkload! }),
      ...opt(a.addFolder, { icon: faFolderPlus, label: "Add a folder from this repo…", onClick: a.addFolder! }),
      ...opt(a.openDeployment, { icon: faLink, label: "Open deployment", onClick: a.openDeployment! }),
    ],
    [
      ...opt(a.removeFolder, { icon: faTrashCan, label: "Stop syncing this folder", onClick: a.removeFolder!, destructive: true }),
      ...opt(a.removeRepo, { icon: faTrashCan, label: "Remove repo", onClick: a.removeRepo!, destructive: true }),
    ],
  ].filter((g) => g.length > 0);
}
