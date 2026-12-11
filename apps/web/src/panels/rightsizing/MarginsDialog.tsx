import { useState } from "react";
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { Segmented } from "@/components/ui/segmented";
import type { Margins } from "./types";

export type MarginScope = "workload" | "namespace";

interface MarginsDialogProps {
  open: boolean;
  workload: string;
  namespace: string;
  margins: Margins;
  onClose: () => void;
  onSave: (margins: Margins, scope: MarginScope) => void;
}

const MIN = 1;
const MAX = 10;

function parse(value: string): number | null {
  const n = Number(value);
  return Number.isFinite(n) && n >= MIN && n <= MAX ? n : null;
}

export function MarginsDialog({ open, workload, namespace, margins, onClose, onSave }: MarginsDialogProps) {
  return (
    <Dialog open={open} onOpenChange={(o) => !o && onClose()}>
      {open && <MarginsForm workload={workload} namespace={namespace} margins={margins} onClose={onClose} onSave={onSave} />}
    </Dialog>
  );
}

function MarginsForm({ workload, namespace, margins, onClose, onSave }: Omit<MarginsDialogProps, "open">) {
  const [cpu, setCpu] = useState(String(margins.cpu));
  const [memory, setMemory] = useState(String(margins.memory));
  const [scope, setScope] = useState<MarginScope>("workload");
  const cpuValue = parse(cpu);
  const memoryValue = parse(memory);
  const valid = cpuValue !== null && memoryValue !== null;

  return (
    <DialogContent>
      <DialogHeader>
        <DialogTitle>Safety margin</DialogTitle>
      </DialogHeader>
      <DialogBody className="space-y-4">
        <DialogDescription>
          Suggested limits are the highest use Rigel has seen, times this margin. A bigger margin leaves more room for spikes.
        </DialogDescription>
        <div className="grid grid-cols-2 gap-3">
          {[
            { label: "CPU", value: cpu, set: setCpu, ok: cpuValue !== null },
            { label: "Memory", value: memory, set: setMemory, ok: memoryValue !== null },
          ].map((f) => (
            <label key={f.label} className="block space-y-1">
              <span className="text-sm text-muted-foreground">{f.label}</span>
              <span className="flex items-center gap-2">
                <input
                  type="number"
                  step="0.1"
                  min={MIN}
                  max={MAX}
                  value={f.value}
                  onChange={(e) => f.set(e.target.value)}
                  aria-invalid={!f.ok}
                  className="w-full rounded-md border bg-background px-3 py-1.5 font-mono text-sm outline-none focus:ring-2 focus:ring-ring aria-[invalid=true]:border-destructive"
                />
                <span className="text-sm text-muted-foreground">×</span>
              </span>
            </label>
          ))}
        </div>
        {!valid && <p className="text-xs text-destructive">Use a number from {MIN} to {MAX}.</p>}
        <div className="space-y-1.5">
          <span className="text-sm text-muted-foreground">Apply to</span>
          <Segmented
            value={scope}
            onChange={setScope}
            ariaLabel="Apply to"
            segmentClassName="flex-1 px-3"
            options={[
              { value: "workload", label: workload },
              { value: "namespace", label: `Everything in ${namespace}` },
            ]}
          />
        </div>
      </DialogBody>
      <DialogFooter>
        <Button variant="outline" onClick={onClose}>
          Cancel
        </Button>
        <Button disabled={!valid} onClick={() => valid && onSave({ cpu: cpuValue, memory: memoryValue }, scope)}>
          Save
        </Button>
      </DialogFooter>
    </DialogContent>
  );
}
