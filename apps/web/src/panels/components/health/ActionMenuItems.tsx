import { Fragment, type ComponentType, type ReactNode } from "react";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import type { IconDefinition } from "@fortawesome/fontawesome-svg-core";

export interface MenuEntry {
  icon: IconDefinition;
  label: string;
  onClick: () => void;
  destructive?: boolean;
}

interface ActionMenuItemsProps {
  groups: MenuEntry[][];
  Item: ComponentType<{ onClick: () => void; variant?: "default" | "destructive"; children: ReactNode }>;
  Separator: ComponentType;
}

export function ActionMenuItems({ groups, Item, Separator }: ActionMenuItemsProps) {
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
