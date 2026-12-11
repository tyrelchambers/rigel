import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogBody, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { formatBytesValue } from "@/panels/nodes/nodeDisplay";

const GIB = 1024 ** 3;

/** A suggested new size: half again as big, rounded up to a whole GiB. */
export function suggestedSize(bytes: number): number {
  return Math.max(Math.ceil((bytes * 1.5) / GIB), Math.ceil(bytes / GIB) + 1);
}

/** Pick a bigger size for a claim. Claims can only grow, never shrink. */
export function ExpandDialog({
  name,
  currentBytes,
  open,
  onOpenChange,
  onConfirm,
}: {
  name: string;
  currentBytes: number;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onConfirm: (gib: number) => void;
}) {
  const [gib, setGib] = useState(String(suggestedSize(currentBytes)));
  const value = Number(gib);
  const valid = Number.isInteger(value) && value * GIB > currentBytes;
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Expand {name}</DialogTitle>
        </DialogHeader>
        <DialogBody className="space-y-3">
          <DialogDescription>
            It's {formatBytesValue(currentBytes)} now. Claims can grow but never shrink, and some storage drivers only resize once the pod restarts.
          </DialogDescription>
          <label className="flex items-center gap-2 text-sm">
            New size
            <input
              type="number"
              min={1}
              value={gib}
              onChange={(e) => setGib(e.target.value)}
              aria-label="New size in GiB"
              className="w-24 rounded-md border bg-background px-2 py-1 font-mono text-sm outline-none focus:ring-2 focus:ring-ring"
            />
            GiB
          </label>
        </DialogBody>
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button disabled={!valid} onClick={() => onConfirm(value)}>
            Expand
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
