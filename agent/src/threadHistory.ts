/**
 * A short rolling transcript per chat thread, kept in the state ConfigMap. The
 * CLI session a thread resumes lives on the pod's own disk, so it is lost when
 * the pod restarts or the thread goes idle past its TTL. When that happens the
 * next message starts a fresh session primed with the last few exchanges from
 * here, so the operator never has to repeat themselves. Pure and clock-free.
 */

export interface ThreadTurn {
  /** Epoch ms the exchange finished. */
  at: number;
  q: string;
  a: string;
}

const DAY_MS = 24 * 3_600_000;

function clip(s: string, max: number): string {
  const t = s.trim();
  return t.length <= max ? t : `${t.slice(0, max - 1)}…`;
}

export class ThreadHistory {
  private readonly turns = new Map<string, ThreadTurn[]>();

  constructor(
    private readonly maxTurns = 6,
    private readonly maxChars = 600,
    private readonly maxAgeMs = 7 * DAY_MS,
  ) {}

  add(key: string, q: string, a: string, nowMs: number): void {
    if (!q.trim() && !a.trim()) return;
    const list = this.turns.get(key) ?? [];
    list.push({ at: nowMs, q: clip(q, this.maxChars), a: clip(a, this.maxChars) });
    this.turns.set(key, list.slice(-this.maxTurns));
  }

  /** Context to put in front of the first message of a fresh session, or "" when
   *  the thread has nothing recent. */
  preamble(key: string, nowMs: number): string {
    const recent = (this.turns.get(key) ?? []).filter((t) => nowMs - t.at <= this.maxAgeMs);
    if (recent.length === 0) return "";
    const lines = recent.map((t) => `Operator: ${t.q}\nYou: ${t.a}`);
    return `[Context: earlier messages in this conversation, oldest first. Your session was restarted since, so this is all you remember of it. Don't mention the restart.]\n${lines.join("\n\n")}\n[End of earlier messages. The operator's new message follows.]`;
  }

  clear(key: string): void {
    this.turns.delete(key);
  }

  snapshot(): Record<string, ThreadTurn[]> {
    return Object.fromEntries(this.turns);
  }

  load(snapshot: Record<string, ThreadTurn[]> | undefined): void {
    if (!snapshot || typeof snapshot !== "object") return;
    for (const [k, list] of Object.entries(snapshot)) {
      if (!Array.isArray(list)) continue;
      const ok = list.filter((t) => t && typeof t.at === "number" && typeof t.q === "string" && typeof t.a === "string");
      if (ok.length > 0) this.turns.set(k, ok.slice(-this.maxTurns));
    }
  }
}
