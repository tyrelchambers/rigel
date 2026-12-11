// Typed manifest edits — take the change the operator asked for as an intent
// ("set this annotation", "use this image") and produce the edited file, rather
// than asking a model to retype a whole manifest. Pure: files in, one edited
// file out, so the caller does the cloning and the committing (repoFix.ts) and
// this unit-tests with no I/O.
//
// Every failure is a sentence the assistant can speak as-is. Nothing here
// guesses: an ambiguous target refuses and names the candidates.

import { isCollection, isMap, parseAllDocuments, type Document } from "yaml";

export type ManifestEdit =
  | { op: "annotate"; annotations: Record<string, string | null> }
  | { op: "label"; labels: Record<string, string | null> }
  | { op: "setImage"; container?: string; image: string }
  | { op: "scale"; replicas: number }
  | { op: "setResources"; container?: string; requests?: ResourceValues; limits?: ResourceValues };

export interface ResourceValues {
  cpu?: string;
  memory?: string;
}

export interface ManifestFile {
  /** Path within the repo, used in messages and returned as the file to change. */
  path: string;
  content: string;
}

/** The live object the edit targets, plus where it was looked for (messages
 *  only). `dir` is "." when the source carries no manifest path, which means
 *  the whole repository was searched. */
export interface ManifestTarget {
  kind: string;
  name: string;
  namespace: string;
  dir: string;
}

export type ManifestEditPlan =
  | { ok: true; filePath: string; content: string }
  | { ok: false; message: string };

/** Where a pod template's containers live, in the order they are tried. */
const CONTAINER_PATHS = [
  ["spec", "template", "spec", "containers"],
  ["spec", "containers"],
  ["spec", "jobTemplate", "spec", "template", "spec", "containers"],
];

const refuse = (message: string): ManifestEditPlan => ({ ok: false, message });

function matches(doc: Document, target: ManifestTarget): boolean {
  const obj = doc.toJSON() as { kind?: unknown; metadata?: { name?: unknown; namespace?: unknown } } | null;
  if (!obj || typeof obj.kind !== "string") return false;
  if (obj.kind.toLowerCase() !== target.kind.toLowerCase()) return false;
  if (obj.metadata?.name !== target.name) return false;
  const ns = obj.metadata?.namespace;
  return ns === undefined || ns === null || ns === target.namespace;
}

/**
 * Find the one document defining `target` across `files` and apply `edit` to it.
 * Zero matches, several matches, or an edit that would change nothing all
 * refuse with the reason; nothing is ever edited on a guess.
 */
export function planManifestEdit(
  files: ManifestFile[],
  target: ManifestTarget,
  edit: ManifestEdit,
): ManifestEditPlan {
  const unparsed: string[] = [];
  const hits: { file: ManifestFile; docs: Document[]; index: number }[] = [];

  for (const file of files) {
    const docs = parseAllDocuments(file.content);
    if (docs.some((d) => d.errors.length > 0)) {
      unparsed.push(file.path);
      continue;
    }
    docs.forEach((doc, index) => {
      if (matches(doc, target)) hits.push({ file, docs, index });
    });
  }

  const named = `${target.kind} ${target.name} in namespace ${target.namespace}`;
  const searched = target.dir === "." ? "in the repository" : `under ${target.dir}`;
  if (hits.length === 0) {
    const templated = unparsed.length
      ? ` Some files could not be read as YAML (${unparsed.join(", ")}), so these manifests may be templated, and Rigel cannot edit templated manifests.`
      : "";
    return refuse(`No manifest ${searched} defines ${named}.${templated}`);
  }
  if (hits.length > 1) {
    const where = hits.map((h) => h.file.path).join(", ");
    return refuse(`More than one manifest defines ${named} (${where}), so Rigel will not guess which one to change.`);
  }

  const hit = hits[0]!;
  const doc = hit.docs[hit.index]!;
  const failure = applyEdit(doc, edit, named);
  if (failure) return refuse(failure);

  return { ok: true, filePath: hit.file.path, content: hit.docs.map((d) => d.toString()).join("") };
}

/** Mutates `doc` in place. Returns a refusal sentence, or null when it changed something. */
function applyEdit(doc: Document, edit: ManifestEdit, named: string): string | null {
  switch (edit.op) {
    case "annotate":
      return applyMetadata(doc, "annotations", edit.annotations, named);
    case "label":
      return applyMetadata(doc, "labels", edit.labels, named);
    case "setImage":
      return applyImage(doc, edit, named);
    case "scale":
      return applyReplicas(doc, edit.replicas, named);
    case "setResources":
      return applyResources(doc, edit, named);
  }
}

function applyMetadata(
  doc: Document,
  field: "annotations" | "labels",
  values: Record<string, string | null>,
  named: string,
): string | null {
  const keys = Object.keys(values);
  if (keys.length === 0) return `That edit names no ${field} to change.`;

  const singular = field === "annotations" ? "annotation" : "label";
  let changed = false;
  for (const key of keys) {
    const value = values[key]!;
    const current = doc.getIn(["metadata", field, key]);
    if (value === null) {
      if (current === undefined) return `The ${named} has no ${singular} "${key}", so there is nothing to remove.`;
      doc.deleteIn(["metadata", field, key]);
      changed = true;
      continue;
    }
    if (current === value) continue;
    doc.setIn(["metadata", field, key], value);
    changed = true;
  }
  if (!changed) return `The ${named} already carries those ${field}, so there is nothing to change.`;

  const map = doc.getIn(["metadata", field]);
  if (isCollection(map) && map.items.length === 0) doc.deleteIn(["metadata", field]);
  return null;
}

function locateContainer(
  doc: Document,
  container: string | undefined,
  named: string,
  what: string,
): { path: (string | number)[] } | string {
  const path = CONTAINER_PATHS.find((p) => isCollection(doc.getIn(p)));
  if (!path) return `The ${named} declares no containers in its manifest, so its ${what} cannot be set.`;

  const containers = doc.getIn(path) as { items: unknown[] };
  const names = containers.items.map((_, i) => doc.getIn([...path, i, "name"]));
  const readable = names.filter((n) => typeof n === "string").join(", ");

  if (container === undefined) {
    if (containers.items.length !== 1) {
      return `The ${named} has more than one container (${readable}), so name the one whose ${what} should change.`;
    }
    return { path: [...path, 0] };
  }
  const index = names.indexOf(container);
  if (index === -1) return `The ${named} has no container called "${container}", its containers are ${readable}.`;
  return { path: [...path, index] };
}

function applyImage(doc: Document, edit: { container?: string; image: string }, named: string): string | null {
  const found = locateContainer(doc, edit.container, named, "image");
  if (typeof found === "string") return found;
  const { path } = found;

  if (doc.getIn([...path, "image"]) === edit.image) {
    return `That container already runs ${edit.image}, so there is nothing to change.`;
  }
  doc.setIn([...path, "image"], edit.image);
  return null;
}

function applyResources(
  doc: Document,
  edit: { container?: string; requests?: ResourceValues; limits?: ResourceValues },
  named: string,
): string | null {
  const values = [
    ...Object.entries(edit.requests ?? {}).map(([k, v]) => ["requests", k, v] as const),
    ...Object.entries(edit.limits ?? {}).map(([k, v]) => ["limits", k, v] as const),
  ].filter(([, , v]) => typeof v === "string" && v !== "");
  if (values.length === 0) return "That edit names no requests or limits to change.";

  const found = locateContainer(doc, edit.container, named, "resources");
  if (typeof found === "string") return found;

  let changed = false;
  for (const [group, key, value] of values) {
    const at = [...found.path, "resources", group, key];
    if (String(doc.getIn(at)) === value) continue;
    doc.setIn(at, value);
    changed = true;
  }
  if (!changed) return "That container already has those requests and limits, so there is nothing to change.";
  return null;
}

function applyReplicas(doc: Document, replicas: number, named: string): string | null {
  if (!Number.isInteger(replicas) || replicas < 0) return `A replica count must be a whole number of zero or more.`;
  if (!isMap(doc.getIn(["spec"]))) return `The ${named} has no spec in its manifest, so its replicas cannot be set.`;
  if (doc.getIn(["spec", "replicas"]) === replicas) {
    return `The ${named} is already set to ${replicas} replicas, so there is nothing to change.`;
  }
  doc.setIn(["spec", "replicas"], replicas);
  return null;
}
