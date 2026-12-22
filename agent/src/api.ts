/**
 * The assistant's in-cluster API. The desktop app reaches it through the
 * Kubernetes API server's Service proxy, so the app talks to the SAME assistant
 * (same cases, same memory, same threads) that answers on Signal and Matrix,
 * instead of running a second one on the desktop. Alertmanager posts here too.
 *
 * Any pod in the cluster can reach a ClusterIP Service, and this assistant has
 * full access to the cluster, so every route but the health check requires the
 * shared token. With no token the API refuses everything.
 */
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { randomBytes, timingSafeEqual } from "node:crypto";
import { readdir, readFile, stat } from "node:fs/promises";
import { join, relative, resolve, sep } from "node:path";

export interface MemoryFile {
  path: string;
  bytes: number;
  updatedAt: string;
}

/** `gone`: no open case has that id. `paused`: the assistant is switched off. */
export type SteerResult = "ok" | "gone" | "paused";

export interface ApiDeps {
  /** The shared token, or null when none could be established. */
  token(): string | null;
  /** Cases, what is waiting on the operator, and the assistant's status. */
  overview(): Promise<unknown>;
  /** One chat turn. `onProgress` receives interim lines as they are written. */
  chat(thread: string, message: string, onProgress: (text: string) => void): Promise<string>;
  /** The operator told a case what to do, or to leave it alone. */
  steer(id: string, note: string, leave: boolean): Promise<SteerResult>;
  /** Take an Alertmanager webhook payload; returns how many alerts it held. */
  alerts(payload: unknown): number;
  /** The assistant's memory directory, or undefined when it has no volume. */
  memoryDir(): string | undefined;
  log(msg: string): void;
}

const MAX_BODY = 1024 * 1024;
const MAX_MEMORY_FILES = 300;
const MAX_MEMORY_BYTES = 256 * 1024;
export const TOKEN_HEADER = "x-rigel-token";

function sameToken(given: string, expected: string): boolean {
  const a = Buffer.from(given);
  const b = Buffer.from(expected);
  return a.length === b.length && timingSafeEqual(a, b);
}

/** The token a request carries: the app's header, or a Bearer token (what
 *  Alertmanager's webhook config can send). */
function tokenOf(req: IncomingMessage): string {
  const header = req.headers[TOKEN_HEADER];
  if (typeof header === "string" && header) return header;
  const auth = req.headers.authorization;
  return typeof auth === "string" && auth.startsWith("Bearer ") ? auth.slice(7).trim() : "";
}

function send(res: ServerResponse, status: number, body: unknown): void {
  const text = typeof body === "string" ? body : JSON.stringify(body);
  res.writeHead(status, { "content-type": typeof body === "string" ? "text/plain; charset=utf-8" : "application/json" });
  res.end(text);
}

function readBody(req: IncomingMessage): Promise<string> {
  return new Promise((resolveBody, reject) => {
    let size = 0;
    const chunks: Buffer[] = [];
    req.on("data", (c: Buffer) => {
      size += c.length;
      if (size > MAX_BODY) {
        reject(new Error("body too large"));
        req.destroy();
        return;
      }
      chunks.push(c);
    });
    req.on("end", () => resolveBody(Buffer.concat(chunks).toString("utf8")));
    req.on("error", reject);
  });
}

/** Every file under the memory directory, newest first. */
export async function listMemory(dir: string): Promise<MemoryFile[]> {
  const out: MemoryFile[] = [];
  const walk = async (d: string, depth: number): Promise<void> => {
    if (depth > 4 || out.length >= MAX_MEMORY_FILES) return;
    let entries;
    try {
      entries = await readdir(d, { withFileTypes: true });
    } catch {
      return;
    }
    for (const e of entries) {
      if (e.name.startsWith(".")) continue;
      const full = join(d, e.name);
      if (e.isDirectory()) await walk(full, depth + 1);
      else if (e.isFile() && out.length < MAX_MEMORY_FILES) {
        const st = await stat(full).catch(() => null);
        if (st) out.push({ path: relative(dir, full).split(sep).join("/"), bytes: st.size, updatedAt: st.mtime.toISOString() });
      }
    }
  };
  await walk(dir, 0);
  return out.sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
}

/** One memory file's text, or null when the path is missing or escapes the directory. */
export async function readMemory(dir: string, path: string): Promise<string | null> {
  const root = resolve(dir);
  const full = resolve(root, path);
  if (full !== root && !full.startsWith(root + sep)) return null;
  try {
    const st = await stat(full);
    if (!st.isFile()) return null;
    const text = await readFile(full, "utf8");
    return text.length > MAX_MEMORY_BYTES ? `${text.slice(0, MAX_MEMORY_BYTES)}\n… (truncated)` : text;
  } catch {
    return null;
  }
}

async function route(deps: ApiDeps, req: IncomingMessage, res: ServerResponse): Promise<void> {
  const url = new URL(req.url ?? "/", "http://assistant");
  const path = url.pathname.replace(/\/+$/, "") || "/";
  if (req.method === "GET" && path === "/healthz") return send(res, 200, "ok");

  const expected = deps.token();
  if (!expected) return send(res, 503, { error: "the assistant API has no token yet" });
  if (!sameToken(tokenOf(req), expected)) return send(res, 401, { error: "missing or wrong token" });

  if (req.method === "GET" && path === "/v1/overview") return send(res, 200, await deps.overview());

  if (req.method === "GET" && path === "/v1/memory") {
    const dir = deps.memoryDir();
    return send(res, 200, { available: !!dir, files: dir ? await listMemory(dir) : [] });
  }
  if (req.method === "GET" && path === "/v1/memory/file") {
    const dir = deps.memoryDir();
    const text = dir ? await readMemory(dir, url.searchParams.get("path") ?? "") : null;
    return text === null ? send(res, 404, { error: "no such note" }) : send(res, 200, text);
  }

  if (req.method === "POST" && path === "/v1/cases/steer") {
    let body: { id?: unknown; note?: unknown; leave?: unknown };
    try {
      body = JSON.parse(await readBody(req)) as typeof body;
    } catch {
      return send(res, 400, { error: "expected JSON" });
    }
    const id = typeof body?.id === "string" ? body.id : "";
    const note = typeof body?.note === "string" ? body.note.trim() : "";
    const leave = body?.leave === true;
    if (!id || (!note && !leave)) return send(res, 400, { error: "id and note are required" });
    const result = await deps.steer(id, note || "Leave this alone.", leave);
    // Always 200: the app tells "case gone" from "this agent has no such route" (404).
    return send(res, 200, { result });
  }

  if (req.method === "POST" && path === "/v1/alertmanager") {
    let payload: unknown;
    try {
      payload = JSON.parse(await readBody(req));
    } catch {
      return send(res, 400, { error: "expected an Alertmanager webhook JSON body" });
    }
    return send(res, 200, { accepted: deps.alerts(payload) });
  }

  if (req.method === "POST" && path === "/v1/chat") {
    let body: { thread?: unknown; message?: unknown };
    try {
      body = JSON.parse(await readBody(req)) as typeof body;
    } catch {
      return send(res, 400, { error: "expected JSON" });
    }
    const message = typeof body.message === "string" ? body.message.trim() : "";
    const thread = typeof body.thread === "string" && /^[A-Za-z0-9_.:-]{1,80}$/.test(body.thread) ? body.thread : "default";
    if (!message) return send(res, 400, { error: "message is required" });
    // One JSON object per line: progress as it happens, then the reply.
    res.writeHead(200, { "content-type": "application/x-ndjson", "cache-control": "no-cache", "x-accel-buffering": "no" });
    const line = (o: unknown): void => {
      if (!res.writableEnded) res.write(JSON.stringify(o) + "\n");
    };
    // A blank line now and then keeps proxies from closing a quiet stream.
    const beat = setInterval(() => line({ type: "working" }), 15_000);
    try {
      const reply = await deps.chat(thread, message, (text) => line({ type: "progress", text }));
      line({ type: "reply", text: reply });
    } catch (e) {
      line({ type: "error", text: e instanceof Error ? e.message : String(e) });
    } finally {
      clearInterval(beat);
      res.end();
    }
    return;
  }

  send(res, 404, { error: "not found" });
}

export function createApiServer(deps: ApiDeps): Server {
  return createServer((req, res) => {
    route(deps, req, res).catch((e) => {
      deps.log(`api error: ${String(e)}`);
      if (!res.headersSent) send(res, 500, { error: "internal error" });
      else res.end();
    });
  });
}

export const API_SECRET_NAME = "rigel-assistant-api";

export interface TokenDeps {
  kubectl(args: string[], stdin?: string): Promise<{ stdout: string; code: number }>;
  env?: string;
  random?: () => string;
}

/**
 * The API token: taken from the environment when the install provided one,
 * otherwise read from (or created in) the `rigel-assistant-api` Secret, which is
 * where the desktop app looks it up. Null when it can be neither read nor made.
 */
export async function ensureApiToken(namespace: string, deps: TokenDeps): Promise<string | null> {
  if (deps.env && deps.env.trim()) return deps.env.trim();
  try {
    const got = await deps.kubectl(["get", "secret", API_SECRET_NAME, "-n", namespace, "-o", "json"]);
    if (got.code === 0) {
      const b64 = (JSON.parse(got.stdout) as { data?: Record<string, string> }).data?.token;
      const token = b64 ? Buffer.from(b64, "base64").toString("utf8").trim() : "";
      if (token) return token;
    }
    const token = (deps.random ?? (() => randomBytes(32).toString("hex")))();
    const made = await deps.kubectl(["apply", "-f", "-"], JSON.stringify({
      apiVersion: "v1", kind: "Secret", type: "Opaque",
      metadata: { name: API_SECRET_NAME, namespace, labels: { "app.kubernetes.io/managed-by": "rigel-assistant" } },
      stringData: { token },
    }));
    return made.code === 0 ? token : null;
  } catch {
    return null;
  }
}
