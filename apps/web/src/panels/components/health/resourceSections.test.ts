import { describe, expect, test } from "vitest";
import { annotationLabel } from "./annotationLabels";
import { specFromManifest } from "./manifestSpec";

describe("annotationLabel", () => {
  test("names well-known annotations only", () => {
    expect(annotationLabel("prometheus.io/port")).toBe("Prometheus port");
    expect(annotationLabel("example.com/custom")).toBeUndefined();
  });
});

describe("specFromManifest", () => {
  test("returns the dedented spec block", () => {
    const yaml = "kind: Deployment\nspec:\n  replicas: 3\n  template:\n    spec: {}\nstatus:\n  ready: 1\n";
    expect(specFromManifest(yaml)).toEqual(["replicas: 3", "template:", "  spec: {}"]);
  });
  test("empty when there is no spec", () => {
    expect(specFromManifest("")).toEqual([]);
  });
});
