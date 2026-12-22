import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { cloneStage, fixStage, parseFixSpec, parseOutcome, publishStage, serializeResult } from "./fixRunner.js";
import type { FixSpec } from "./fixJob.js";
import type { ProviderResult } from "./providers/types.js";

const MODEL = { provider: "claude", model: "claude-opus-5-6" } as FixSpec["model"];
const SPEC: FixSpec = {
  app: "default/memos", repoURL: "https://github.com/me/memos", branch: "", path: ".",
  title: "Null user crashes the feed", brief: "TypeError at feed.js:1", model: MODEL, legacyModel: MODEL,
};

describe("parseFixSpec", () => {
  test("round-trips a valid spec", () => {
    expect(parseFixSpec(JSON.stringify(SPEC))).toEqual(SPEC);
  });

  test("no branch or path means the defaults", () => {
    expect(parseFixSpec(JSON.stringify({ ...SPEC, branch: undefined, path: undefined }))).toEqual(SPEC);
  });

  test("throws on invalid JSON", () => {
    expect(() => parseFixSpec("{not json")).toThrow(/not valid JSON/);
  });

  test.each(["app", "repoURL", "title", "brief", "model"])("throws when %s is missing", (field) => {
    expect(() => parseFixSpec(JSON.stringify({ ...SPEC, [field]: undefined }))).toThrow(new RegExp(field));
  });
});

describe("serializeResult", () => {
  test("emits ok + prUrl + branch on success", () => {
    const json = serializeResult({ ok: true, prUrl: "https://github.com/me/infra/pull/7", branch: "rigel/fix-x" });
    expect(JSON.parse(json)).toEqual({ ok: true, prUrl: "https://github.com/me/infra/pull/7", branch: "rigel/fix-x" });
  });

  test("omits absent optional fields", () => {
    expect(JSON.parse(serializeResult({ ok: false }))).toEqual({ ok: false });
  });

  test("truncates a huge message so the JSON stays under the byte cap", () => {
    const json = serializeResult({ ok: false, branch: "b", message: "x".repeat(20_000) }, 3500);
    expect(Buffer.byteLength(json, "utf8")).toBeLessThanOrEqual(3500);
    const parsed = JSON.parse(json) as { ok: boolean; branch: string; message: string };
    // The non-message fields survive intact and a truncation marker is present.
    expect(parsed.ok).toBe(false);
    expect(parsed.branch).toBe("b");
    expect(parsed.message.endsWith("…")).toBe(true);
  });

  test("does not corrupt multi-byte characters when truncating", () => {
    const json = serializeResult({ ok: false, message: "你好".repeat(5000) }, 200);
    expect(() => JSON.parse(json)).not.toThrow();
    expect(Buffer.byteLength(json, "utf8")).toBeLessThanOrEqual(200);
  });
});

describe("parseOutcome", () => {
  test("takes the last result block and rejects anything else", () => {
    const block = (o: unknown) => "```result\n" + JSON.stringify(o) + "\n```";
    expect(parseOutcome(`${block({ outcome: "fixed", summary: "a" })}\n${block({ outcome: "declined", summary: "b" })}`))
      .toEqual({ outcome: "declined", title: "", summary: "b", tests: "" });
    expect(parseOutcome(block({ outcome: "maybe", summary: "a" }))).toBeNull();
    expect(parseOutcome(block({ outcome: "fixed" }))).toBeNull();
    expect(parseOutcome("I fixed it.")).toBeNull();
  });
});

describe("the stages, against a real repository", () => {
  let root: string, work: string, bare: string;
  const git = (dir: string, ...args: string[]) => execFileSync("git", ["-C", dir, ...args], { encoding: "utf8" });
  const says = (o: unknown): ProviderResult => ({ isError: false, text: "Done.\n```result\n" + JSON.stringify(o) + "\n```" }) as ProviderResult;
  const FIXED = { outcome: "fixed", title: "Handle a missing user", summary: "The feed read a null user.", tests: "npm test passed" };
  /** A model that edits the checkout, then answers. */
  const model = (edit: (dir: string) => void, answer: unknown = FIXED) => vi.fn(async (o: { projectDir?: string }) => { edit(o.projectDir!); return says(answer); }) as never;
  const edit = (dir: string) => writeFileSync(join(dir, "feed.js"), "module.exports = (u) => u?.name;\n");
  const pulls = vi.fn();

  beforeEach(() => {
    root = mkdtempSync(join(tmpdir(), "fix-"));
    work = join(root, "work");
    mkdirSync(work);
    bare = join(root, "memos.git");
    const seed = join(root, "seed");
    execFileSync("git", ["init", "-q", "-b", "trunk", seed]);
    writeFileSync(join(seed, "feed.js"), "module.exports = (u) => u.name;\n");
    git(seed, "add", ".");
    git(seed, "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "init");
    execFileSync("git", ["clone", "-q", "--bare", seed, bare]);
    // GitHub, with and without a token in the URL, is the bare repository above.
    vi.stubEnv("GIT_CONFIG_COUNT", "2");
    ["https://github.com/me/memos.git", "https://x-access-token:ghp_token@github.com/me/memos.git"].forEach((url, i) => {
      vi.stubEnv(`GIT_CONFIG_KEY_${i}`, `url.file://${bare}.insteadOf`);
      vi.stubEnv(`GIT_CONFIG_VALUE_${i}`, url);
    });
    vi.stubEnv("ANTHROPIC_API_KEY", "sk-ant-secret-value");
    pulls.mockReset();
    vi.stubGlobal("fetch", vi.fn(async (url: string, init?: { body?: string }) => {
      if (String(url).endsWith("/pulls")) pulls(JSON.parse(init!.body!));
      return new Response(JSON.stringify({ number: 7, html_url: "https://github.com/me/memos/pull/7" }), { status: 201 });
    }));
  });
  afterEach(() => {
    vi.unstubAllEnvs();
    vi.unstubAllGlobals();
    rmSync(root, { recursive: true, force: true });
  });

  test("clones, lets the model edit, and opens the pull request against the default branch", async () => {
    await cloneStage(SPEC, work, "ghp_token");
    expect(existsSync(join(work, "failure.txt")) && readFileSync(join(work, "failure.txt"), "utf8")).toBe(false);
    expect(readFileSync(join(work, "repo/.git/config"), "utf8")).not.toContain("ghp_token");
    const run = model((dir) => { edit(dir); writeFileSync(join(dir, "feed.test.js"), "// new\n"); });
    await fixStage(SPEC, work, run);
    const r = await publishStage(SPEC, work, "ghp_token");
    expect(r).toMatchObject({ ok: true, prUrl: "https://github.com/me/memos/pull/7", message: FIXED.summary });
    expect(pulls.mock.calls[0]![0]).toMatchObject({ base: "trunk", title: FIXED.title, head: r.branch, body: expect.stringContaining("npm test passed") });
    expect(git(bare, "show", `${r.branch}:feed.js`)).toContain("u?.name");
    expect(git(bare, "show", "--name-only", "--format=", r.branch!).trim().split("\n")).toEqual(["feed.js", "feed.test.js"]);
    expect(git(bare, "show", "trunk:feed.js")).toContain("u.name");
  });

  test("a fix committed by the model is still picked up", async () => {
    await cloneStage(SPEC, work, "ghp_token");
    await fixStage(SPEC, work, model((dir) => { edit(dir); git(dir, "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qam", "x"); }));
    expect((await publishStage(SPEC, work, "ghp_token")).ok).toBe(true);
  });

  test("a model that isn't confident opens nothing and says why", async () => {
    await cloneStage(SPEC, work, "ghp_token");
    await fixStage(SPEC, work, model(edit, { outcome: "declined", summary: "The bad data comes from another service." }));
    expect(await publishStage(SPEC, work, "ghp_token")).toEqual({ ok: false, declined: true, message: "The bad data comes from another service." });
    expect(pulls).not.toHaveBeenCalled();
  });

  test.each([
    ["claiming a fix without a change", () => {}, FIXED, /changed nothing/],
    ["writing the model credential into the code", (d: string) => writeFileSync(join(d, "x"), "sk-ant-secret-value"), FIXED, /credential/],
    ["writing the model credential into the text", edit, { ...FIXED, summary: "key sk-ant-secret-value" }, /credential/],
    ["changing CI", (d: string) => { mkdirSync(join(d, ".github/workflows"), { recursive: true }); writeFileSync(join(d, ".github/workflows/ci.yml"), "on: push\n"); }, FIXED, /CI setup/],
  ])("%s opens nothing", async (_name, change, answer, why) => {
    await cloneStage(SPEC, work, "ghp_token");
    await fixStage(SPEC, work, model(change, answer));
    const r = await publishStage(SPEC, work, "ghp_token");
    expect(r.ok).toBe(false);
    expect(r.message).toMatch(why);
    expect(r.message).not.toContain("sk-ant-secret-value");
    expect(pulls).not.toHaveBeenCalled();
    expect(git(bare, "branch", "--list").trim()).toBe("* trunk");
  });

  test("a repository that can't be downloaded is reported and the model never runs", async () => {
    rmSync(bare, { recursive: true });
    await cloneStage(SPEC, work, "ghp_token");
    const run = vi.fn();
    await fixStage(SPEC, work, run as never);
    expect(run).not.toHaveBeenCalled();
    const r = await publishStage(SPEC, work, "ghp_token");
    expect(r.message).toMatch(/couldn't be downloaded/);
    expect(JSON.stringify(r)).not.toContain("ghp_token");
  });

  test("a link left where the result should be is not followed", async () => {
    symlinkSync("/etc/hostname", join(work, "outcome.json"));
    await expect(publishStage(SPEC, work, "ghp_token")).rejects.toThrow(/unexpected/);
  });

  test("a stage that was killed is reported", async () => {
    expect((await publishStage(SPEC, work, "ghp_token")).message).toMatch(/cut short/);
  });
});
