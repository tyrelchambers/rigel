import { faCheck, faEye, faFileCode, faSliders, faSparkles } from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";
import type { RightSizingResult } from "./types";

export interface RightSizingActions {
  ask: () => void;
  apply: (container: RightSizingResult) => void;
  applySole: (() => void) | null;
  applyLabel: string;
  editMargins: () => void;
  editYaml: () => void;
  viewYaml: () => void;
}

export function rightSizingMenu(actions: RightSizingActions, { omitToolbar = false } = {}): MenuEntry[][] {
  const view: MenuEntry[] = [
    { icon: faSliders, label: "Safety margin…", onClick: actions.editMargins },
    { icon: faFileCode, label: "Edit YAML…", onClick: actions.editYaml },
    ...(omitToolbar ? [] : [{ icon: faEye, label: "View YAML…", onClick: actions.viewYaml }]),
  ];
  return [
    ...(omitToolbar ? [] : [[{ icon: faSparkles, label: "Ask Rigel", onClick: actions.ask }]]),
    ...(actions.applySole && !omitToolbar ? [[{ icon: faCheck, label: `${actions.applyLabel}…`, onClick: actions.applySole }]] : []),
    view,
  ];
}
