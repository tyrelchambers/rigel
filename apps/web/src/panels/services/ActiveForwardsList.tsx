import { useState } from "react";
import { GroupCard } from "@/panels/components/health/GroupCard";
import { ForwardRow } from "./ForwardRow";
import type { ActiveForward } from "./portForward";

export function ActiveForwardsList({ forwards }: { forwards: ActiveForward[] }) {
  const [open, setOpen] = useState(true);
  if (forwards.length === 0) return null;
  return (
    <GroupCard title="Forwarded ports" count={forwards.length} open={open} onOpenChange={setOpen}>
      <ul>
        {forwards.map((f) => (
          <ForwardRow key={f.id} forward={f} />
        ))}
      </ul>
    </GroupCard>
  );
}
