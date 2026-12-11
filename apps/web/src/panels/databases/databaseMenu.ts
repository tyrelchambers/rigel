import type { IconDefinition } from "@fortawesome/fontawesome-svg-core";
import {
  faArrowRightArrowLeft,
  faCopy,
  faDatabase,
  faEye,
  faKey,
  faMoon,
  faPlay,
  faPlug,
  faSliders,
  faSparkles,
} from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";
import type { DatabaseAction, DatabaseActionItem } from "./types";
import { actionLabel } from "./databasesDisplay";

export interface DatabaseActions {
  ask: () => void;
  viewYaml: () => void;
  /** Every action the database's operator offers, enabled or not. */
  items: DatabaseActionItem[];
  run: (action: DatabaseAction) => void;
}

export const ACTION_ICON: Record<DatabaseAction["type"], IconDefinition> = {
  backupNow: faDatabase,
  switchover: faArrowRightArrowLeft,
  hibernate: faMoon,
  scale: faSliders,
  portForward: faPlug,
  revealCredentials: faKey,
  copyDSN: faCopy,
};

/** The label a reader sees, which for hibernate depends on direction. */
export function databaseActionLabel(a: DatabaseAction): string {
  if (a.type === "backupNow") return "Back up now";
  if (a.type === "switchover") return "Switch primary";
  if (a.type === "revealCredentials") return "Show login";
  return actionLabel(a);
}

export function enabledAction(a: DatabaseActions, type: DatabaseAction["type"]): DatabaseAction | undefined {
  return a.items.find((i) => i.enabled && i.action.type === type)?.action;
}

/** Toolbar actions sit in the drawer header; everything else goes in the menu. */
export const TOOLBAR_ACTIONS: DatabaseAction["type"][] = ["backupNow", "switchover", "hibernate"];

export function databaseMenu(a: DatabaseActions, { omitToolbar = false } = {}): MenuEntry[][] {
  const ops = a.items
    .filter((i) => i.enabled && i.action.type !== "revealCredentials" && !(omitToolbar && TOOLBAR_ACTIONS.includes(i.action.type)))
    .map((i) => ({
      icon: i.action.type === "hibernate" && !i.action.on ? faPlay : ACTION_ICON[i.action.type],
      label: `${databaseActionLabel(i.action)}${["copyDSN", "portForward"].includes(i.action.type) ? "" : "…"}`,
      onClick: () => a.run(i.action),
    }));
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: a.ask }],
    ops,
    [{ icon: faEye, label: "View YAML…", onClick: a.viewYaml }],
  ].filter((g) => g.length > 0);
}
