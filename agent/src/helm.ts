import { spawn } from "node:child_process";

/** Run `helm` and parse its JSON output. Null when helm is missing, fails or
 *  prints something that isn't JSON: the caller treats that as "not checked". */
export function helmJson(args: string[], timeoutMs = 30_000): Promise<unknown | null> {
  return new Promise((resolve) => {
    let out = "";
    let settled = false;
    const done = (v: unknown | null) => {
      if (settled) return;
      settled = true;
      resolve(v);
    };
    let child;
    try {
      child = spawn("helm", args, { stdio: ["ignore", "pipe", "ignore"], env: process.env });
    } catch {
      return done(null);
    }
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      done(null);
    }, timeoutMs);
    child.stdout.on("data", (d) => (out += d.toString()));
    child.on("error", () => {
      clearTimeout(timer);
      done(null);
    });
    child.on("close", (code) => {
      clearTimeout(timer);
      if (code !== 0) return done(null);
      try {
        done(JSON.parse(out));
      } catch {
        done(null);
      }
    });
  });
}
