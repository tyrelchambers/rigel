import { Fragment, type ComponentType, type ReactNode } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import type { IconDefinition } from "@fortawesome/fontawesome-svg-core";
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

interface MenuEntry {
  icon: IconDefinition;
  label: string;
  onClick: () => void;
  destructive?: boolean;
}

interface DeploymentMenuItemsProps {
  actions: DeploymentActions;
  omitToolbar?: boolean;
  Item: ComponentType<{ onClick: () => void; variant?: "default" | "destructive"; children: ReactNode }>;
  Separator: ComponentType;
}

export function DeploymentMenuItems({ actions, omitToolbar = false, Item, Separator }: DeploymentMenuItemsProps) {
  const toolbar: MenuEntry[] = [
    { icon: faScroll, label: "View logs", onClick: actions.logs },
    { icon: faRotateRight, label: "Restart…", onClick: actions.restart },
    { icon: faSliders, label: "Scale…", onClick: actions.scale },
    { icon: faClockRotateLeft, label: "Roll back…", onClick: actions.rollback },
  ];
  const groups: MenuEntry[][] = [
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

  return groups.map((group, i) => (
    <Fragment key={group[0].label}>
      {i > 0 && <Separator />}
      {group.map((entry) => (
        <Item key={entry.label} onClick={entry.onClick} variant={entry.destructive ? "destructive" : "default"}>
          <FontAwesomeIcon icon={entry.icon} className={entry.destructive ? undefined : "text-muted-foreground"} />
          {entry.label}
        </Item>
      ))}
    </Fragment>
  ));
}
