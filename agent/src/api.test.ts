import { afterEach, beforeEach, describe, expect, test } from "vitest";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { AddressInfo } from "node:net";
import type { Server } from "node:http";
import { createApiServer, ensureApiToken, listMemory, readMemory, type ApiDeps } from "./api.js";

let dir: string;
let server: Server;
let base: string;
let token: string | null;
let alerts: unknown[];
let steers: unknown[];

beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "rigel-api-"));
  mkdirSync(join(dir, "runbooks"));
  writeFileSync(join(dir, "INDEX.md"), "# index\n");
  writeFileSync(join(dir, "runbooks", "oom.md"), "raise the limit\n");
  token = "s3cret";
  alerts = [];
  steers = [];
  const deps: ApiDeps = {
    token: () => token,
    overview: async () => ({ cases: [{ id: "c-1" }] }),
    chat: async (thread, message, onProgress) => {
      if (message === "boom") throw new Error("model down");
      onProgress("Checking the api pods.");
      return `[${thread}] you said: ${message}`;
    },
    steer: async (id, note, leave) => { steers.push([id, note, leave]); return id === "c-1" ? "ok" : "gone"; },
    alerts: (p) => { alerts.push(p); return 2; },
    memoryDir: () => dir,
    log: () => {},
  };
  server = createApiServer(deps);
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});
afterEach(async () => {
  await new Promise((r) => server.close(r));
  rmSync(dir, { recursive: true, force: true });
});

const auth = { "x-rigel-token": "s3cret" };

describe("auth", () => {
  test("the health check is open; everything else needs the token", async () => {
    expect((await fetch(`${base}/healthz`)).status).toBe(200);
    expect((await fetch(`${base}/v1/overview`)).status).toBe(401);
    expect((await fetch(`${base}/v1/overview`, { headers: { "x-rigel-token": "wrong" } })).status).toBe(401);
    expect((await fetch(`${base}/v1/chat`, { method: "POST", body: "{}" })).status).toBe(401);
    expect((await fetch(`${base}/v1/overview`, { headers: auth })).status).toBe(200);
    expect((await fetch(`${base}/v1/overview`, { headers: { authorization: "Bearer s3cret" } })).status).toBe(200);
  });
  test("with no token the API refuses everything", async () => {
    token = null;
    expect((await fetch(`${base}/v1/overview`, { headers: auth })).status).toBe(503);
  });
});

describe("routes", () => {
  test("a case is steered by id; a missing note is refused unless it is to be left alone", async () => {
    const post = async (body: unknown) => {
      const r = await fetch(`${base}/v1/cases/steer`, { method: "POST", headers: auth, body: JSON.stringify(body) });
      return [r.status, ((await r.json()) as { result?: string }).result];
    };
    expect(await post({ id: "c-1", note: " roll it back " })).toEqual([200, "ok"]);
    expect(await post({ id: "c-1", leave: true })).toEqual([200, "ok"]);
    expect(await post({ id: "nope", note: "x" })).toEqual([200, "gone"]);
    expect((await post({ id: "c-1" }))[0]).toBe(400);
    expect(steers.slice(0, 2)).toEqual([["c-1", "roll it back", false], ["c-1", "Leave this alone.", true]]);
  });

  test("overview", async () => {
    expect(await (await fetch(`${base}/v1/overview`, { headers: auth })).json()).toEqual({ cases: [{ id: "c-1" }] });
  });

  test("chat streams progress lines, then the reply", async () => {
    const res = await fetch(`${base}/v1/chat`, { method: "POST", headers: auth, body: JSON.stringify({ thread: "main", message: "why is api down?" }) });
    expect(res.headers.get("content-type")).toBe("application/x-ndjson");
    const lines = (await res.text()).trim().split("\n").map((l) => JSON.parse(l));
    expect(lines).toEqual([
      { type: "progress", text: "Checking the api pods." },
      { type: "reply", text: "[main] you said: why is api down?" },
    ]);
  });

  test("a failed turn ends the stream with an error line, and a bad thread name falls back", async () => {
    const res = await fetch(`${base}/v1/chat`, { method: "POST", headers: auth, body: JSON.stringify({ thread: "../x y", message: "boom" }) });
    expect((await res.text()).trim().split("\n").map((l) => JSON.parse(l))).toEqual([{ type: "error", text: "model down" }]);
    expect((await fetch(`${base}/v1/chat`, { method: "POST", headers: auth, body: JSON.stringify({ message: " " }) })).status).toBe(400);
  });

  test("an Alertmanager webhook is handed over", async () => {
    const res = await fetch(`${base}/v1/alertmanager`, { method: "POST", headers: { authorization: "Bearer s3cret" }, body: JSON.stringify({ alerts: [{}, {}] }) });
    expect(await res.json()).toEqual({ accepted: 2 });
    expect(alerts).toEqual([{ alerts: [{}, {}] }]);
    expect((await fetch(`${base}/v1/alertmanager`, { method: "POST", headers: auth, body: "nope" })).status).toBe(400);
  });

  test("memory is listed and read, and a path can't escape the directory", async () => {
    const list = (await (await fetch(`${base}/v1/memory`, { headers: auth })).json()) as { available: boolean; files: { path: string }[] };
    expect(list.available).toBe(true);
    expect(list.files.map((f) => f.path).sort()).toEqual(["INDEX.md", "runbooks/oom.md"]);
    expect(await (await fetch(`${base}/v1/memory/file?path=runbooks/oom.md`, { headers: auth })).text()).toBe("raise the limit\n");
    expect((await fetch(`${base}/v1/memory/file?path=../../etc/passwd`, { headers: auth })).status).toBe(404);
    expect(await readMemory(dir, "../outside")).toBeNull();
    expect(await listMemory(join(dir, "missing"))).toEqual([]);
  });
});

describe("ensureApiToken", () => {
  test("prefers the environment, then the Secret, then makes one", async () => {
    const calls: string[][] = [];
    const none = { kubectl: async (args: string[]) => { calls.push(args); return { stdout: "", code: 1 }; } };
    expect(await ensureApiToken("ns", { ...none, env: " from-env " })).toBe("from-env");
    expect(calls).toEqual([]);

    const existing = { kubectl: async () => ({ stdout: JSON.stringify({ data: { token: Buffer.from("stored").toString("base64") } }), code: 0 }) };
    expect(await ensureApiToken("ns", existing)).toBe("stored");

    let applied = "";
    const create = { kubectl: async (args: string[], stdin?: string) => { if (args[0] === "apply") { applied = stdin ?? ""; return { stdout: "", code: 0 }; } return { stdout: "", code: 1 }; }, random: () => "fresh" };
    expect(await ensureApiToken("ns", create)).toBe("fresh");
    expect(JSON.parse(applied)).toMatchObject({ kind: "Secret", metadata: { name: "rigel-assistant-api", namespace: "ns" }, stringData: { token: "fresh" } });
  });
  test("null when it can neither read nor create one", async () => {
    expect(await ensureApiToken("ns", { kubectl: async () => ({ stdout: "", code: 1 }) })).toBeNull();
    expect(await ensureApiToken("ns", { kubectl: async () => { throw new Error("x"); } })).toBeNull();
  });
});
