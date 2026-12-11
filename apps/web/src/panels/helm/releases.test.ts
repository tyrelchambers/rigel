import { test, expect } from "vitest";
import { gzipSync, strToU8 } from "fflate";
import { matchesRelease, releasesFromSecrets } from "./releases";

function encode(payload: unknown): string {
  let bin = "";
  for (const b of gzipSync(strToU8(JSON.stringify(payload)))) bin += String.fromCharCode(b);
  return btoa(btoa(bin));
}
function sec(name: string, namespace: string, version: number, status: string) {
  return {
    metadata: { name, namespace },
    data: { release: encode({ name: name.replace(/^sh\.helm\.release\.v1\.|\.v\d+$/g, ""), namespace, version, info: { status }, chart: { metadata: { name: "c", version: "1.0.0" } } }) },
  };
}

test("releasesFromSecrets derives releases from store secrets, ignoring non-helm secrets", () => {
  const map = {
    "apps/sh.helm.release.v1.web.v1": sec("sh.helm.release.v1.web.v1", "apps", 1, "superseded"),
    "apps/sh.helm.release.v1.web.v2": sec("sh.helm.release.v1.web.v2", "apps", 2, "deployed"),
    "apps/regular-secret": { metadata: { name: "regular-secret", namespace: "apps" }, data: { foo: btoa("bar") } },
  };
  const releases = releasesFromSecrets(Object.values(map));
  expect(releases).toHaveLength(1);
  expect(releases[0].name).toBe("web");
  expect(releases[0].currentRevision).toBe(2);
});

test("matchesRelease searches release, namespace and chart", () => {
  const [r] = releasesFromSecrets([sec("sh.helm.release.v1.web.v1", "apps", 1, "deployed")]);
  expect(matchesRelease(r, "web")).toBe(true);
  expect(matchesRelease(r, "apps")).toBe(true);
  expect(matchesRelease(r, "nope")).toBe(false);
});
