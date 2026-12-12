import { describe, expect, test } from "vitest";
import { mkdtemp, writeFile, chmod, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { runClaude, type ChatEvent } from "./claudeBridge";

// A fake `claude` that fails any --resume like the real CLI does when the session
// is gone, and answers normally on a fresh turn.
const FAKE_CLAUDE = `#!/bin/sh
for a in "$@"; do
  if [ "$a" = "--resume" ]; then
    echo '{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["No conversation found with session ID: stale"],"startup_failure_reason":"resume_target_not_found","permission_denials":[]}'
    echo 'No conversation found with session ID: stale' >&2
    exit 1
  fi
done
echo '{"type":"system","subtype":"init","session_id":"fresh-1"}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"hello"}]}}'
echo '{"type":"result","subtype":"success","is_error":false,"permission_denials":[]}'
`;

async function collect(sessionId?: string): Promise<ChatEvent[]> {
  const dir = await mkdtemp(join(tmpdir(), "rigel-fake-claude-"));
  await writeFile(join(dir, "claude"), FAKE_CLAUDE);
  await chmod(join(dir, "claude"), 0o755);
  const prevPath = process.env.PATH;
  process.env.PATH = `${dir}${delimiter}${prevPath ?? ""}`;
  try {
    const events: ChatEvent[] = [];
    for await (const e of runClaude("hi", null, undefined, { sessionId })) events.push(e);
    return events;
  } finally {
    process.env.PATH = prevPath;
    await rm(dir, { recursive: true, force: true });
  }
}

describe("runClaude (fake claude on PATH)", () => {
  test("a stale session id starts a fresh session instead of failing silently", async () => {
    const events = await collect("stale");
    expect(events.some((e) => e.type === "error")).toBe(false);
    expect(events.find((e) => e.type === "session")?.sessionId).toBe("fresh-1");
    const texts = events.filter((e) => e.type === "text").map((e) => e.text);
    expect(texts[0]).toMatch(/new one/);
    expect(texts).toContain("hello");
    expect(events.at(-1)?.type).toBe("done");
  });

  test("a fresh turn runs once", async () => {
    const events = await collect();
    expect(events.map((e) => e.type)).toEqual(["session", "text", "done"]);
  });
});
