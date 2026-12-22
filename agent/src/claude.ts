import { spawn } from "node:child_process";

/**
 * Wrapper around `claude -p --output-format json`. Authenticates via the
 * subscription using the CLAUDE_CODE_OAUTH_TOKEN env var (set from a k8s Secret
 * minted with `claude setup-token`). NEVER passes `--bare` — bare mode skips
 * OAuth and would demand an API key.
 */

export interface ClaudeResult {
  text: string;
  costUsd: number;
  isError: boolean;
  /** The CLI session this call belongs to; pass back via resumeSessionId to continue the thread. */
  sessionId?: string;
  /** Present when the call used --json-schema (the validated structured output). */
  structuredOutput?: unknown;
}

/** Parse the single JSON envelope `claude -p --output-format json` prints.
 * Tolerates leading noise by scanning for the first balanced JSON object. */
export function parseClaudeResult(stdout: string): ClaudeResult {
  const obj = extractJsonObject(stdout);
  return {
    text: typeof obj.result === "string" ? obj.result : "",
    costUsd: typeof obj.total_cost_usd === "number" ? obj.total_cost_usd : 0,
    isError: obj.is_error === true,
    sessionId: typeof obj.session_id === "string" ? obj.session_id : undefined,
    structuredOutput: "structured_output" in obj ? obj.structured_output : undefined,
  };
}

function extractJsonObject(stdout: string): Record<string, any> {
  const trimmed = stdout.trim();
  try {
    return JSON.parse(trimmed) as Record<string, any>;
  } catch {
    // Fall back to the substring from the first "{" to the last "}".
    const start = trimmed.indexOf("{");
    const end = trimmed.lastIndexOf("}");
    if (start === -1 || end === -1 || end <= start) {
      throw new Error("claude output was not valid JSON");
    }
    return JSON.parse(trimmed.slice(start, end + 1)) as Record<string, any>;
  }
}

export interface RunClaudeOptions {
  model: string;
  effort?: string;
  prompt: string;
  /** Read-only tool allowlist passed via repeated --allowedTools flags. */
  allowedTools?: string[];
  appendSystemPrompt?: string;
  /** JSON Schema string for --json-schema (structured output). */
  jsonSchema?: string;
  /** When set, continue this prior CLI session via --resume instead of starting fresh. */
  resumeSessionId?: string;
  /** Inline --settings JSON (e.g. a PreToolUse permission hook). */
  settingsJson?: string;
  cwd?: string;
  /** Extra environment for this one turn (and the hook it spawns). */
  env?: Record<string, string>;
  timeoutMs?: number;
  /** When set, the turn streams (`--output-format stream-json`) and every piece
   *  of text the model writes BEFORE its final answer is handed here as it
   *  appears, so a chat can relay progress while the turn is still running. */
  onInterimText?: (text: string) => void;
}

const EFFORTS = new Set(["low", "medium", "high", "xhigh", "max"]);

export function buildClaudeArgs(opts: RunClaudeOptions): string[] {
  const args = ["-p", opts.prompt, "--model", opts.model];
  if (opts.effort && EFFORTS.has(opts.effort)) args.push("--effort", opts.effort);
  if (opts.onInterimText) args.push("--output-format", "stream-json", "--verbose");
  else args.push("--output-format", "json");
  for (const tool of opts.allowedTools ?? []) args.push("--allowedTools", tool);
  if (opts.appendSystemPrompt) args.push("--append-system-prompt", opts.appendSystemPrompt);
  if (opts.jsonSchema) args.push("--json-schema", opts.jsonSchema);
  if (opts.settingsJson) args.push("--settings", opts.settingsJson);
  if (opts.resumeSessionId) args.push("--resume", opts.resumeSessionId);
  return args;
}

/**
 * Incremental reader for `--output-format stream-json`: one JSON event per line.
 * Text the model writes is interim when something else follows it (a tool call
 * or more text) and is handed to `onInterim` at that point; the text of the last
 * message is the answer and arrives in the `result` event instead, so it is
 * never relayed twice.
 */
export class ClaudeStreamReader {
  private buf = "";
  private pending: string | null = null;
  private resultLine: string | null = null;

  constructor(private readonly onInterim: (text: string) => void) {}

  push(chunk: string): void {
    this.buf += chunk;
    let nl: number;
    while ((nl = this.buf.indexOf("\n")) !== -1) {
      const line = this.buf.slice(0, nl).trim();
      this.buf = this.buf.slice(nl + 1);
      if (line) this.line(line);
    }
  }

  /** The final envelope, in the same shape `--output-format json` prints. */
  result(): ClaudeResult {
    const rest = this.buf.trim();
    this.buf = "";
    if (rest) this.line(rest);
    if (this.resultLine === null) throw new Error("claude stream ended without a result");
    return parseClaudeResult(this.resultLine);
  }

  private line(line: string): void {
    let ev: Record<string, any>;
    try {
      ev = JSON.parse(line) as Record<string, any>;
    } catch {
      return; // not an event (stray log line)
    }
    if (ev.type === "result") {
      this.resultLine = line;
      this.pending = null;
      return;
    }
    if (ev.type !== "assistant" || ev.parent_tool_use_id) return;
    const blocks: unknown = ev.message?.content;
    if (!Array.isArray(blocks)) return;
    for (const b of blocks as Record<string, any>[]) {
      if (b?.type === "text" && typeof b.text === "string" && b.text.trim()) {
        this.flush();
        this.pending = b.text;
      } else if (b?.type === "tool_use") {
        this.flush();
      }
    }
  }

  private flush(): void {
    if (this.pending === null) return;
    const text = this.pending;
    this.pending = null;
    try {
      this.onInterim(text);
    } catch {
      // a relay failure must never break the turn
    }
  }
}

/** Invoke claude non-interactively and return the parsed envelope. Rejects on a
 * non-zero exit, a timeout, or an error envelope — callers treat any failure as
 * fail-closed (do not act). */
export async function runClaude(opts: RunClaudeOptions): Promise<ClaudeResult> {
  const args = buildClaudeArgs(opts);

  const stream = opts.onInterimText ? new ClaudeStreamReader(opts.onInterimText) : null;
  const stdout = await new Promise<string>((resolve, reject) => {
    const child = spawn("claude", args, {
      cwd: opts.cwd,
      env: opts.env ? { ...process.env, ...opts.env } : process.env,
      stdio: ["ignore", "pipe", "pipe"],
    });
    let out = "";
    let err = "";
    const timer = opts.timeoutMs
      ? setTimeout(() => {
          child.kill("SIGTERM");
          reject(new Error(`claude timed out after ${opts.timeoutMs}ms`));
        }, opts.timeoutMs)
      : undefined;
    child.stdout.on("data", (d) => {
      if (stream) stream.push(d.toString());
      else out += d.toString();
    });
    child.stderr.on("data", (d) => (err += d.toString()));
    child.on("error", (e) => {
      if (timer) clearTimeout(timer);
      reject(e);
    });
    child.on("close", (code) => {
      if (timer) clearTimeout(timer);
      if (code !== 0) {
        const detail = err.trim() || out.trim().slice(0, 600) || "(no output)";
        reject(new Error(`claude exited ${code}: ${detail}`));
      } else resolve(out);
    });
  });

  const result = stream ? stream.result() : parseClaudeResult(stdout);
  if (result.isError) throw new Error(`claude returned an error result: ${result.text}`);
  return result;
}
