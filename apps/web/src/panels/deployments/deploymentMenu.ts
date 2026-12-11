import {
  faClockRotateLeft,
  faEye,
  faFileCode,
  faFolderOpen,
  faLinkSlash,
  faPause,
  faPencil,
  faPlay,
  faRotateRight,
  faScroll,
  faSliders,
  faSparkles,
  faTrash,
} from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface DeploymentActions {
  paused: boolean;
  linkedSource: string | null;
  ask: () => void;
  logs: () => void;
  restart: () => void;
  scale: () => void;
  rollback: () => void;
  togglePause: () => void;
  edit: () => void;
  editYaml: () => void;
  viewYaml: () => void;
  move: () => void;
  unlink: () => void;
  remove: () => void;
}

export function deploymentMenu(actions: DeploymentActions, { omitToolbar = false } = {}): MenuEntry[][] {
  const toolbar: MenuEntry[] = [
    { icon: faScroll, label: "View logs", onClick: actions.logs },
    { icon: faRotateRight, label: "Restart…", onClick: actions.restart },
    { icon: faSliders, label: "Scale…", onClick: actions.scale },
    { icon: faClockRotateLeft, label: "Roll back…", onClick: actions.rollback },
  ];
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: actions.ask }],
    ...(omitToolbar ? [] : [toolbar]),
    [
      {
        icon: actions.paused ? faPlay : faPause,
        label: actions.paused ? "Resume rollout…" : "Pause rollout…",
        onClick: actions.togglePause,
      },
      { icon: faPencil, label: "Edit config…", onClick: actions.edit },
      { icon: faFileCode, label: "Edit YAML…", onClick: actions.editYaml },
      { icon: faEye, label: "View YAML…", onClick: actions.viewYaml },
    ],
    [
      { icon: faFolderOpen, label: "Move to namespace…", onClick: actions.move },
      ...(actions.linkedSource
        ? [{ icon: faLinkSlash, label: `Unlink from ${actions.linkedSource}`, onClick: actions.unlink }]
        : []),
    ],
    [{ icon: faTrash, label: "Delete…", onClick: actions.remove, destructive: true }],
  ];
}
