import {
  faEye,
  faPause,
  faPlay,
  faRotateRight,
  faScroll,
  faSliders,
  faSparkles,
  faTrash,
} from "@awesome.me/kit-6050953220/icons/classic/solid";
import type { MenuEntry } from "@/panels/components/health/ActionMenuItems";

export interface WorkloadActions {
  ask: () => void;
  viewYaml: () => void;
  remove: () => void;
  logs: (() => void) | null;
  restart: (() => void) | null;
  scale: (() => void) | null;
  run: (() => void) | null;
  togglePause: (() => void) | null;
  paused: boolean;
}

export function workloadMenu(a: WorkloadActions, { omitToolbar = false } = {}): MenuEntry[][] {
  const toolbar: MenuEntry[] = [
    ...(a.run ? [{ icon: faPlay, label: "Run now…", onClick: a.run }] : []),
    ...(a.togglePause ? [{ icon: a.paused ? faPlay : faPause, label: a.paused ? "Resume…" : "Suspend…", onClick: a.togglePause }] : []),
    ...(a.restart ? [{ icon: faRotateRight, label: "Restart…", onClick: a.restart }] : []),
    ...(a.scale ? [{ icon: faSliders, label: "Scale…", onClick: a.scale }] : []),
    ...(a.logs ? [{ icon: faScroll, label: "View logs", onClick: a.logs }] : []),
  ];
  return [
    [{ icon: faSparkles, label: "Ask Rigel", onClick: a.ask }],
    ...(!omitToolbar && toolbar.length > 0 ? [toolbar] : []),
    [{ icon: faEye, label: "View YAML…", onClick: a.viewYaml }],
    [{ icon: faTrash, label: "Delete…", onClick: a.remove, destructive: true }],
  ];
}
