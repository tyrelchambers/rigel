import { tmpdir } from "node:os";
import { test, expect, describe } from "vitest";
import { spawn } from "node:child_process";
import { readdir, readFile, stat } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { guardVerdict, runGuard, provisionGuardBin, wrapperScript, isShimEntry } from "./guardedKubectl.js";

const SPOOL = join(tmpdir(), `rigel-guard-test-${process.pid}`);
const GUARD_ENTRY = fileURLToPath(new URL("./guardedKubectl.ts", import.meta.url));

function runEntry(args: string[]): Promise<{ code: number; stdout: string; stderr: string }> {
  return new Promise((resolve) => {
    const child = spawn("node", ["--import", "tsx", GUARD_ENTRY, ...args], {
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env, RIGEL_SPOOL: SPOOL },
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (d) => (stdout += d));
    child.stderr.on("data", (d) => (stderr += d));
    child.on("exit", (code) => resolve({ code: code ?? -1, stdout, stderr }));
  });
}

const quiet = { now: () => 0, recentCount: () => 0, snapshot: () => null, writeSnapshot: () => "", journal: () => {}, origin: "test" };

describe("guardVerdict — the operator policy, same as the Claude hook", () => {
  test("reads and ordinary changes run", () => {
    expect(guardVerdict("kubectl", ["get", "pods"], quiet).decision).toBe("allow");
    expect(guardVerdict("kubectl", ["delete", "pod", "x"], quiet).decision).toBe("allow");
    expect(guardVerdict("helm", ["uninstall", "x"], quiet).decision).toBe("allow");
  });
  test("the fixed floor waits for a yes", () => {
    expect(guardVerdict("kubectl", ["delete", "pvc", "data", "-n", "db"], quiet).decision).toBe("deny");
    expect(guardVerdict("kubectl", ["delete", "namespace", "x"], quiet).decision).toBe("deny");
  });
  test("the loop guard applies", () => {
    expect(guardVerdict("kubectl", ["rollout", "restart", "deploy/api"], { ...quiet, recentCount: () => 3 }).decision).toBe("deny");
  });
});

describe("runGuard — dispatch (fake real binary = /bin/echo, never a cluster)", () => {
  test("allowed read execs the real binary and forwards exit 0", async () => {
    const r = await runEntry(["kubectl", "/bin/echo", "get", "pods"]);
    expect(r.code).toBe(0);
    expect(r.stdout).toContain("get pods");
  });
  test("a floor command does NOT exec the real binary; stderr carries the reason", async () => {
    const r = await runEntry(["kubectl", "/bin/echo", "delete", "pvc", "x"]);
    expect(r.code).not.toBe(0);
    expect(r.stderr).toMatch(/operator's yes/i);
    expect(r.stdout).not.toContain("delete");
  });
  test("runGuard rejects malformed argv", async () => {
    expect(await runGuard(["kubectl"])).toBe(2);
  });
});

describe("provisionGuardBin — materializes executable wrappers", () => {
  test("writes an executable kubectl wrapper referencing the real binary + guard entry", async () => {
    const dir = await provisionGuardBin();
    const entries = await readdir(dir);
    expect(entries).toContain("kubectl");
    const info = await stat(join(dir, "kubectl"));
    expect(info.mode & 0o111).not.toBe(0);
    const text = await readFile(join(dir, "kubectl"), "utf8");
    expect(text).toContain("guardedKubectl");
    expect(text).toMatch(/exec .*'kubectl' '\/.*kubectl' "\$@"/);
  });
});

describe("wrapperScript", () => {
  const runner = `node --import tsx '${GUARD_ENTRY}'`;
  test("single-quotes logicalName + realBinaryPath", () => {
    const text = wrapperScript(runner, "kubectl", "/usr/local/bin/kubectl");
    expect(text).toContain(`'kubectl' '/usr/local/bin/kubectl'`);
    expect(text).toMatch(/"\$@"\s*$/m);
  });
});

describe("isShimEntry (bundling-safe self-exec detection)", () => {
  test("true only when THIS file is the process entry", () => {
    expect(isShimEntry("/app/dist/guardedKubectl.js")).toBe(true);
    expect(isShimEntry("/repo/agent/src/guardedKubectl.ts")).toBe(true);
    expect(isShimEntry("guardedKubectl.js")).toBe(true);
  });
  test("false when this module is bundled into another entry (the crash we shipped)", () => {
    // esbuild inlines this module into dist/index.js + dist/fixRunner.js (the
    // bridges import provisionGuardBin). The self-exec must NOT fire for them,
    // otherwise `node dist/index.js` runs the shim with no args and exits 2.
    expect(isShimEntry("/app/dist/index.js")).toBe(false);
    expect(isShimEntry("/app/dist/fixRunner.js")).toBe(false);
  });
  test("false for missing / unrelated entries", () => {
    expect(isShimEntry(undefined)).toBe(false);
    expect(isShimEntry("")).toBe(false);
    expect(isShimEntry("/node_modules/.bin/vitest")).toBe(false);
    expect(isShimEntry("/app/dist/guardedKubectlHelper.js")).toBe(false);
  });
});
