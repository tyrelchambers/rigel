//! Port of packages/k8s/src/manifestEdit.ts: find the one manifest document that
//! defines a workload and apply a typed edit (annotate, label, setImage, scale,
//! setResources) to it.
//!
//! The edit is textual and minimal: only the lines that hold the changed values
//! are rewritten or inserted, so comments, key order, quoting and every other
//! line of the file stay byte-for-byte the same and the pull request diff shows
//! just the change. Block-style YAML only; a value the edit needs to reach that
//! is written in flow style (`{a: b}`) refuses with the reason instead of
//! guessing.

use serde_json::Value;

pub struct Target<'a> {
    pub kind: &'a str,
    pub name: &'a str,
    pub namespace: &'a str,
    /// Where the files were looked for, for messages: "." is the whole repo.
    pub dir: &'a str,
}

/// (path, content) pairs.
pub type Files = [(String, String)];

/// Where a pod template's containers live, in the order they are tried.
const CONTAINER_PATHS: [&[&str]; 3] = [
    &["spec", "template", "spec", "containers"],
    &["spec", "containers"],
    &["spec", "jobTemplate", "spec", "template", "spec", "containers"],
];

/// The file to change and its whole new content, or the refusal sentence.
pub fn plan(files: &Files, target: &Target, edit: &Value) -> Result<(String, String), String> {
    let (fi, s, e) = locate(files, target)?;
    let named = named(target);
    let (path, content) = &files[fi];
    let mut doc = Doc { lines: content.lines().map(String::from).collect(), start: s, end: e };
    apply(&mut doc, edit, &named)?;
    let mut out = doc.lines.join("\n");
    if content.ends_with('\n') {
        out.push('\n');
    }
    Ok((path.clone(), out))
}

/// The file that defines `target` and that document's text, for reading it
/// (Compare's Git copy). Refuses like `plan` when none or several match.
pub fn find(files: &Files, target: &Target) -> Result<(String, String), String> {
    let (fi, s, e) = locate(files, target)?;
    let (path, content) = &files[fi];
    Ok((path.clone(), content.lines().skip(s).take(e - s).collect::<Vec<_>>().join("\n")))
}

fn named(target: &Target) -> String {
    format!("{} {} in namespace {}", target.kind, target.name, target.namespace)
}

/// (file index, doc start, doc end) of the one document defining `target`.
fn locate(files: &Files, target: &Target) -> Result<(usize, usize, usize), String> {
    let mut unparsed: Vec<&str> = Vec::new();
    let mut hits: Vec<(usize, usize, usize)> = Vec::new(); // file, doc start, doc end
    let mut any_manifest = false;
    for (fi, (path, content)) in files.iter().enumerate() {
        // CI workflows and other non-Kubernetes YAML are neither targets nor templated manifests.
        if path.starts_with(".github/") || !content.contains("kind:") {
            continue;
        }
        any_manifest = true;
        if content.contains("{{") {
            unparsed.push(path);
            continue;
        }
        let lines: Vec<&str> = content.lines().collect();
        for (s, e) in docs(&lines) {
            if matches(&lines, s, e, target) {
                hits.push((fi, s, e));
            }
        }
    }
    let named = named(target);
    let searched = if target.dir == "." || target.dir.is_empty() { "in the repository".to_string() } else { format!("under {}", target.dir) };
    if hits.is_empty() && !any_manifest {
        return Err(format!("There are no Kubernetes manifests {searched}, so a pull request has nothing to change for {named}."));
    }
    if hits.is_empty() {
        let templated = if unparsed.is_empty() {
            String::new()
        } else {
            format!(
                " Some files could not be read as YAML ({}), so these manifests may be templated, and Rigel cannot edit templated manifests.",
                unparsed.join(", ")
            )
        };
        return Err(format!("No manifest {searched} defines {named}.{templated}"));
    }
    if hits.len() > 1 {
        let where_: Vec<&str> = hits.iter().map(|h| files[h.0].0.as_str()).collect();
        return Err(format!("More than one manifest defines {named} ({}), so Rigel will not guess which one to change.", where_.join(", ")));
    }
    Ok(hits[0])
}

// ── reading ─────────────────────────────────────────────────────────────────

fn docs(lines: &[&str]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut s = 0;
    for (i, l) in lines.iter().enumerate() {
        if l.starts_with("---") && (l.len() == 3 || l.as_bytes()[3] == b' ') {
            if i > s {
                out.push((s, i));
            }
            s = i + 1;
        } else if l.starts_with("...") && l.trim_end() == "..." {
            if i > s {
                out.push((s, i));
            }
            s = i + 1;
        }
    }
    if lines.len() > s {
        out.push((s, lines.len()));
    }
    out
}

fn indent(l: &str) -> usize {
    l.len() - l.trim_start_matches(' ').len()
}

fn is_content(l: &str) -> bool {
    let t = l.trim();
    !t.is_empty() && !t.starts_with('#')
}

/// The scalar on a line after `key:`, without a trailing comment or quotes.
fn scalar(rest: &str) -> String {
    let r = rest.trim();
    if let Some(q) = r.strip_prefix('"') {
        if let Some(end) = q.find('"') {
            return serde_json::from_str::<String>(&format!("\"{}\"", &q[..end])).unwrap_or_else(|_| q[..end].to_string());
        }
    }
    if let Some(q) = r.strip_prefix('\'') {
        if let Some(end) = q.find('\'') {
            return q[..end].to_string();
        }
    }
    let r = match r.find(" #") {
        Some(i) => &r[..i],
        None => r,
    };
    r.trim().to_string()
}

/// A mapping: its keys sit at column `col` within lines [start, end). The
/// first line of a sequence item carries a "- " before its first key.
#[derive(Clone, Copy, Debug)]
struct Node {
    start: usize,
    end: usize,
    col: usize,
}

/// A key found in a node.
#[derive(Clone, Copy, Debug)]
struct Key {
    line: usize,
    col: usize,
    /// Byte offset just after the colon.
    after: usize,
}

/// The key that begins at `col` on this line, if any.
fn key_at(line: &str, col: usize) -> Option<(String, usize)> {
    if line.len() <= col || !line.is_char_boundary(col) {
        return None;
    }
    let pre = line[..col].trim();
    if !(pre.is_empty() || pre == "-") {
        return None;
    }
    if pre.is_empty() && indent(line) != col {
        return None;
    }
    let body = &line[col..];
    if body.starts_with(' ') || body.starts_with('#') || body.starts_with('-') && (body.len() == 1 || body.as_bytes()[1] == b' ') {
        return None;
    }
    let (key, colon) = if let Some(q) = body.strip_prefix('"') {
        let end = q.find('"')?;
        (q[..end].to_string(), 1 + end + 1)
    } else if let Some(q) = body.strip_prefix('\'') {
        let end = q.find('\'')?;
        (q[..end].to_string(), 1 + end + 1)
    } else {
        let mut at = None;
        let b = body.as_bytes();
        for i in 0..b.len() {
            if b[i] == b':' && (i + 1 == b.len() || b[i + 1] == b' ') {
                at = Some(i);
                break;
            }
        }
        let i = at?;
        (body[..i].trim_end().to_string(), i)
    };
    if body.as_bytes().get(colon) != Some(&b':') {
        return None;
    }
    Some((key, col + colon + 1))
}

struct Doc {
    lines: Vec<String>,
    start: usize,
    end: usize,
}

impl Doc {
    fn root(&self) -> Node {
        Node { start: self.start, end: self.end, col: 0 }
    }

    fn find(&self, n: Node, key: &str) -> Option<Key> {
        let mut i = n.start;
        while i < n.end {
            let l = &self.lines[i];
            if is_content(l) {
                if let Some((k, after)) = key_at(l, n.col) {
                    if k == key {
                        return Some(Key { line: i, col: n.col, after });
                    }
                }
            }
            i += 1;
        }
        None
    }

    fn rest(&self, k: Key) -> &str {
        &self.lines[k.line][k.after..]
    }

    /// The first content line after `k` inside `limit`, if it belongs to k's value.
    fn first_child(&self, k: Key, limit: usize) -> Option<usize> {
        let j = (k.line + 1..limit).find(|&j| is_content(&self.lines[j]))?;
        let l = &self.lines[j];
        let ind = indent(l);
        if ind > k.col || ind == k.col && l[ind..].starts_with('-') {
            Some(j)
        } else {
            None
        }
    }

    /// The end of k's block: the first content line that is not part of its value.
    fn block_end(&self, k: Key, limit: usize) -> usize {
        let compact_seq = self.first_child(k, limit).is_some_and(|j| indent(&self.lines[j]) == k.col);
        let mut last = k.line;
        for j in k.line + 1..limit {
            let l = &self.lines[j];
            if !is_content(l) {
                continue;
            }
            let ind = indent(l);
            if ind > k.col || ind == k.col && compact_seq && l[ind..].starts_with('-') {
                last = j;
            } else {
                break;
            }
        }
        last + 1
    }

    /// k's value as a mapping, if it has one written in block style.
    fn map(&self, k: Key, limit: usize) -> Option<Node> {
        let j = self.first_child(k, limit)?;
        let l = &self.lines[j];
        if l.trim_start().starts_with('-') {
            return None;
        }
        Some(Node { start: j, end: self.block_end(k, limit), col: indent(l) })
    }

    /// k's value as a sequence of mappings: one node per item.
    fn items(&self, k: Key, limit: usize) -> Vec<Node> {
        let Some(j) = self.first_child(k, limit) else { return Vec::new() };
        let d = indent(&self.lines[j]);
        if !self.lines[j][d..].starts_with('-') {
            return Vec::new();
        }
        let end = self.block_end(k, limit);
        let mut starts: Vec<usize> = (j..end).filter(|&i| is_content(&self.lines[i]) && indent(&self.lines[i]) == d && self.lines[i][d..].starts_with('-')).collect();
        starts.push(end);
        starts
            .windows(2)
            .map(|w| {
                let l = &self.lines[w[0]];
                let after_dash = &l[d + 1..];
                let col = d + 1 + (after_dash.len() - after_dash.trim_start_matches(' ').len());
                Node { start: w[0], end: w[1], col }
            })
            .collect()
    }

    fn node_at(&self, path: &[&str]) -> Option<Node> {
        let mut n = self.root();
        for p in path {
            let k = self.find(n, p)?;
            n = self.map(k, n.end)?;
        }
        Some(n)
    }

    fn get(&self, path: &[&str]) -> Option<String> {
        let (last, parents) = path.split_last()?;
        let n = self.node_at(parents)?;
        let k = self.find(n, last)?;
        Some(scalar(self.rest(k)))
    }

    // ── writing ──

    fn last_content(&self, n: Node) -> usize {
        (n.start..n.end).rev().find(|&i| is_content(&self.lines[i])).unwrap_or(n.start)
    }

    fn insert(&mut self, at: usize, new: Vec<String>) {
        let count = new.len();
        self.lines.splice(at..at, new);
        self.end += count;
    }

    /// Set the scalar at `path` below node `n`, creating any missing mappings.
    fn set(&mut self, n: Node, path: &[&str], value: &str) -> Result<(), String> {
        let (first, rest) = path.split_first().expect("path");
        match self.find(n, first) {
            Some(k) if rest.is_empty() => {
                let l = &self.lines[k.line];
                let comment = trailing_comment(&l[k.after..]);
                self.lines[k.line] = format!("{} {value}{comment}", &l[..k.after]);
                Ok(())
            }
            Some(k) => {
                let r = scalar(self.rest(k));
                if r == "{}" || r == "null" || r == "~" || r.is_empty() && self.first_child(k, n.end).is_none() {
                    // An empty value: write the rest of the path beneath it.
                    let l = &self.lines[k.line];
                    let comment = trailing_comment(&l[k.after..]);
                    self.lines[k.line] = format!("{}{comment}", &l[..k.after]);
                    self.insert(k.line + 1, nested(k.col + 2, rest, value));
                    return Ok(());
                }
                if !r.is_empty() {
                    return Err(format!("\"{first}\" is written inline ({r}), which Rigel will not rewrite; ask for the complete new file instead."));
                }
                let child = self.map(k, n.end).ok_or_else(|| format!("\"{first}\" is not a mapping in that manifest."))?;
                self.set(child, rest, value)
            }
            None => {
                let at = self.last_content(n) + 1;
                self.insert(at, nested(n.col, path, value));
                Ok(())
            }
        }
    }

    /// Remove `key` and its block from node `n`. Returns true when n is left empty.
    fn delete(&mut self, n: Node, key: &str) -> bool {
        let Some(k) = self.find(n, key) else { return false };
        let end = self.block_end(k, n.end);
        let count = end - k.line;
        self.lines.drain(k.line..end);
        self.end -= count;
        let left = Node { start: n.start, end: n.end - count, col: n.col };
        !(left.start..left.end).any(|i| is_content(&self.lines[i]) && indent(&self.lines[i]) >= n.col)
    }
}

fn trailing_comment(rest: &str) -> String {
    match rest.find(" #") {
        Some(i) if !rest.trim_start().starts_with('"') && !rest.trim_start().starts_with('\'') => rest[i..].to_string(),
        _ => String::new(),
    }
}

fn nested(col: usize, path: &[&str], value: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, p) in path.iter().enumerate() {
        let pad = " ".repeat(col + 2 * i);
        if i + 1 == path.len() {
            out.push(format!("{pad}{}: {value}", quote_key(p)));
        } else {
            out.push(format!("{pad}{}:", quote_key(p)));
        }
    }
    out
}

fn quote_key(k: &str) -> String {
    if k.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c)) && !k.is_empty() {
        k.to_string()
    } else {
        serde_json::to_string(k).unwrap()
    }
}

/// A string as a YAML scalar: plain when it reads back as the same string,
/// double-quoted otherwise.
pub fn quote(s: &str) -> String {
    let plain_ok = !s.is_empty()
        && !s.starts_with(|c: char| " -?:,[]{}#&*!|>'\"%@`~".contains(c))
        && !s.ends_with(' ')
        && !s.contains(": ")
        && !s.contains(" #")
        && !s.contains('\n')
        && !matches!(s.to_lowercase().as_str(), "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "y" | "n")
        && s.parse::<f64>().is_err()
        && !s.starts_with("0x")
        && !s.starts_with("0o");
    if plain_ok {
        s.to_string()
    } else {
        serde_json::to_string(s).unwrap()
    }
}

fn matches(lines: &[&str], s: usize, e: usize, t: &Target) -> bool {
    let doc = Doc { lines: lines[s..e].iter().map(|l| l.to_string()).collect(), start: 0, end: e - s };
    let Some(kind) = doc.get(&["kind"]) else { return false };
    if !kind.eq_ignore_ascii_case(t.kind) {
        return false;
    }
    if doc.get(&["metadata", "name"]).as_deref() != Some(t.name) {
        return false;
    }
    match doc.get(&["metadata", "namespace"]) {
        None => true,
        Some(ns) => ns.is_empty() || ns == "~" || ns == "null" || ns == t.namespace,
    }
}

// ── edits ───────────────────────────────────────────────────────────────────

fn apply(doc: &mut Doc, edit: &Value, named: &str) -> Result<(), String> {
    match edit["op"].as_str().unwrap_or_default() {
        "annotate" => metadata(doc, "annotations", &edit["annotations"], named),
        "label" => metadata(doc, "labels", &edit["labels"], named),
        "setImage" => image(doc, edit, named),
        "scale" => replicas(doc, &edit["replicas"], named),
        "setResources" => resources(doc, edit, named),
        "apiVersion" => api_version(doc, &edit["to"], named),
        other => Err(format!("Unknown manifest edit \"{other}\".")),
    }
}

fn metadata(doc: &mut Doc, field: &str, values: &Value, named: &str) -> Result<(), String> {
    let Some(values) = values.as_object().filter(|m| !m.is_empty()) else {
        return Err(format!("That edit names no {field} to change."));
    };
    let singular = if field == "annotations" { "annotation" } else { "label" };
    let mut changed = false;
    for (key, value) in values {
        let current = doc.get(&["metadata", field, key]);
        if value.is_null() {
            if current.is_none() {
                return Err(format!("The {named} has no {singular} \"{key}\", so there is nothing to remove."));
            }
            let n = doc.node_at(&["metadata", field]).ok_or("metadata not found")?;
            if doc.delete(n, key) {
                let m = doc.node_at(&["metadata"]).ok_or("metadata not found")?;
                doc.delete(m, field);
            }
            changed = true;
            continue;
        }
        let v = value.as_str().map(String::from).unwrap_or_else(|| value.to_string());
        if current.as_deref() == Some(v.as_str()) {
            continue;
        }
        let root = doc.root();
        doc.set(root, &["metadata", field, key], &quote(&v))?;
        changed = true;
    }
    if !changed {
        return Err(format!("The {named} already carries those {field}, so there is nothing to change."));
    }
    Ok(())
}

fn container(doc: &Doc, name: Option<&str>, named: &str, what: &str) -> Result<Node, String> {
    let found = CONTAINER_PATHS.iter().find_map(|p| {
        let (last, parents) = p.split_last().unwrap();
        let n = doc.node_at(parents)?;
        let k = doc.find(n, last)?;
        let items = doc.items(k, n.end);
        (!items.is_empty()).then_some(items)
    });
    let Some(items) = found else {
        return Err(format!("The {named} declares no containers in its manifest, so its {what} cannot be set."));
    };
    let names: Vec<String> = items.iter().map(|n| doc.find(*n, "name").map(|k| scalar(doc.rest(k))).unwrap_or_default()).collect();
    let readable = names.iter().filter(|n| !n.is_empty()).cloned().collect::<Vec<_>>().join(", ");
    match name {
        None if items.len() != 1 => Err(format!("The {named} has more than one container ({readable}), so name the one whose {what} should change.")),
        None => Ok(items[0]),
        Some(c) => match names.iter().position(|n| n == c) {
            Some(i) => Ok(items[i]),
            None => Err(format!("The {named} has no container called \"{c}\", its containers are {readable}.")),
        },
    }
}

fn image(doc: &mut Doc, edit: &Value, named: &str) -> Result<(), String> {
    let img = edit["image"].as_str().filter(|s| !s.is_empty()).ok_or("That edit names no image.")?;
    let n = container(doc, edit["container"].as_str(), named, "image")?;
    if doc.find(n, "image").map(|k| scalar(doc.rest(k))).as_deref() == Some(img) {
        return Err(format!("That container already runs {img}, so there is nothing to change."));
    }
    doc.set(n, &["image"], &quote(img))
}

fn resources(doc: &mut Doc, edit: &Value, named: &str) -> Result<(), String> {
    let mut values: Vec<(&str, String, String)> = Vec::new();
    for group in ["requests", "limits"] {
        if let Some(m) = edit[group].as_object() {
            for (k, v) in m {
                if let Some(s) = v.as_str().filter(|s| !s.is_empty()) {
                    values.push((group, k.clone(), s.to_string()));
                }
            }
        }
    }
    if values.is_empty() {
        return Err("That edit names no requests or limits to change.".into());
    }
    let name = edit["container"].as_str();
    container(doc, name, named, "resources")?;
    let mut changed = false;
    for (group, key, value) in values {
        // Re-locate each time: an earlier insert moves the lines below it.
        let n = container(doc, name, named, "resources")?;
        let current = doc.find(n, "resources").and_then(|k| {
            let r = doc.map(k, n.end)?;
            let g = doc.find(r, group)?;
            let gm = doc.map(g, r.end)?;
            doc.find(gm, &key).map(|kk| scalar(doc.rest(kk)))
        });
        if current.as_deref() == Some(value.as_str()) {
            continue;
        }
        doc.set(n, &["resources", group, &key], &quote(&value))?;
        changed = true;
    }
    if !changed {
        return Err("That container already has those requests and limits, so there is nothing to change.".into());
    }
    Ok(())
}

fn replicas(doc: &mut Doc, v: &Value, named: &str) -> Result<(), String> {
    let Some(r) = v.as_u64() else { return Err("A replica count must be a whole number of zero or more.".into()) };
    let root = doc.root();
    let Some(spec) = doc.find(root, "spec") else {
        return Err(format!("The {named} has no spec in its manifest, so its replicas cannot be set."));
    };
    if doc.map(spec, root.end).is_none() {
        return Err(format!("The {named} has no spec in its manifest, so its replicas cannot be set."));
    }
    if doc.get(&["spec", "replicas"]).as_deref() == Some(r.to_string().as_str()) {
        return Err(format!("The {named} is already set to {r} replicas, so there is nothing to change."));
    }
    doc.set(root, &["spec", "replicas"], &r.to_string())
}

/// Move the document to another apiVersion (for an API a Kubernetes release
/// stops serving). Only the apiVersion line changes.
fn api_version(doc: &mut Doc, v: &Value, named: &str) -> Result<(), String> {
    let Some(to) = v.as_str().filter(|s| !s.is_empty()) else { return Err("An apiVersion edit needs the version to move to.".into()) };
    let root = doc.root();
    if doc.get(&["apiVersion"]).as_deref() == Some(to) {
        return Err(format!("The {named} already uses {to}, so there is nothing to change."));
    }
    doc.set(root, &["apiVersion"], &quote(to))
}

/// Every .yaml/.yml file under `base/dir`, as (path relative to base, content).
pub fn read_tree(base: &std::path::Path, dir: &str) -> Vec<(String, String)> {
    fn walk(base: &std::path::Path, at: &std::path::Path, out: &mut Vec<(String, String)>) {
        let Ok(rd) = std::fs::read_dir(at) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if name == ".git" || name == "node_modules" {
                continue;
            }
            if p.is_dir() {
                walk(base, &p, out);
            } else if name.ends_with(".yaml") || name.ends_with(".yml") {
                if let Ok(c) = std::fs::read_to_string(&p) {
                    let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                    out.push((rel, c));
                }
            }
        }
    }
    let mut out = Vec::new();
    let d = dir.trim_matches('/');
    let start = if d.is_empty() || d == "." { base.to_path_buf() } else { base.join(d) };
    walk(base, &start, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DEP: &str = "# app\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web # the site\n  namespace: prod\n  labels:\n    app: web\nspec:\n  replicas: 2\n  template:\n    spec:\n      containers:\n      - name: web\n        image: nginx:1.25 # pinned\n        ports:\n        - containerPort: 80\n        resources:\n          requests:\n            cpu: 100m\n      - name: side\n        image: busybox\n---\nkind: Service\nmetadata:\n  name: web\n";

    fn run(edit: Value) -> Result<String, String> {
        let files = vec![("k8s/web.yaml".to_string(), DEP.to_string()), ("k8s/other.yaml".to_string(), "kind: Deployment\nmetadata:\n  name: other\n".to_string())];
        plan(&files, &Target { kind: "deployment", name: "web", namespace: "prod", dir: "k8s" }, &edit).map(|(p, c)| {
            assert_eq!(p, "k8s/web.yaml");
            c
        })
    }

    fn changed(a: &str, b: &str) -> Vec<String> {
        let al: Vec<&str> = a.lines().collect();
        b.lines().filter(|l| !al.contains(l)).map(String::from).collect()
    }

    #[test]
    fn set_resources_minimal() {
        let out = run(json!({"op":"setResources","container":"web","requests":{"cpu":"250m","memory":"300Mi"},"limits":{"memory":"615Mi"}})).unwrap();
        assert_eq!(changed(DEP, &out), vec!["            cpu: 250m", "            memory: 300Mi", "          limits:", "            memory: 615Mi"]);
        assert_eq!(DEP.lines().count() + 3, out.lines().count());
        assert!(out.contains("image: nginx:1.25 # pinned") && out.contains("- containerPort: 80") && out.ends_with("name: web\n"));
        // The sidecar container is untouched and comes after.
        assert!(out.find("615Mi").unwrap() < out.find("- name: side").unwrap());
        // Re-applying changes nothing.
        let files = vec![("k8s/web.yaml".to_string(), out)];
        let again = plan(&files, &Target { kind: "Deployment", name: "web", namespace: "prod", dir: "k8s" }, &json!({"op":"setResources","container":"web","limits":{"memory":"615Mi"}}));
        assert!(again.unwrap_err().contains("already has those"));
    }

    #[test]
    fn other_ops() {
        let out = run(json!({"op":"setImage","container":"side","image":"busybox:1.36"})).unwrap();
        assert_eq!(changed(DEP, &out), vec!["        image: busybox:1.36"]);
        let out = run(json!({"op":"apiVersion","to":"apps/v2"})).unwrap();
        assert_eq!(changed(DEP, &out), vec!["apiVersion: apps/v2"]);
        assert!(run(json!({"op":"apiVersion","to":"apps/v1"})).unwrap_err().contains("already uses apps/v1"));
        let out = run(json!({"op":"scale","replicas":3})).unwrap();
        assert_eq!(changed(DEP, &out), vec!["  replicas: 3"]);
        let out = run(json!({"op":"annotate","annotations":{"rigel.dev/cpu-margin":"30"}})).unwrap();
        assert_eq!(changed(DEP, &out), vec!["  annotations:", "    rigel.dev/cpu-margin: \"30\""]);
        let out = run(json!({"op":"label","labels":{"app":null}})).unwrap();
        assert!(!out.contains("labels:") && !out.contains("app: web") && out.contains("  namespace: prod\nspec:"));
        assert!(run(json!({"op":"setImage","image":"x"})).unwrap_err().contains("more than one container (web, side)"));
        assert!(run(json!({"op":"scale","replicas":2})).unwrap_err().contains("already set to 2"));
    }

    #[test]
    fn refusals_and_new_resources() {
        let files = vec![("a.yaml".to_string(), "kind: Deployment\nmetadata:\n  name: x\nspec:\n  template:\n    spec:\n      containers:\n        - name: x\n          image: x\n".to_string())];
        let t = Target { kind: "Deployment", name: "x", namespace: "default", dir: "." };
        let (_, out) = plan(&files, &t, &json!({"op":"setResources","limits":{"cpu":"1"}})).unwrap();
        assert!(out.ends_with("          image: x\n          resources:\n            limits:\n              cpu: \"1\"\n"), "{out}");
        let t2 = Target { kind: "Deployment", name: "y", namespace: "default", dir: "." };
        assert!(plan(&files, &t2, &json!({"op":"scale","replicas":1})).unwrap_err().starts_with("No manifest in the repository defines Deployment y"));
        let tpl = vec![("c.yaml".to_string(), "kind: Deployment\nmetadata:\n  name: {{ .Values.name }}\n".to_string())];
        assert!(plan(&tpl, &t, &json!({"op":"scale","replicas":1})).unwrap_err().contains("templated"));
        let dup = vec![files[0].clone(), ("b.yaml".to_string(), files[0].1.clone())];
        assert!(plan(&dup, &t, &json!({"op":"scale","replicas":1})).unwrap_err().contains("More than one manifest"));
        let flow = vec![("f.yaml".to_string(), "kind: Deployment\nmetadata:\n  name: x\n  annotations: {}\n".to_string())];
        let (_, out) = plan(&flow, &t, &json!({"op":"annotate","annotations":{"a":"b"}})).unwrap();
        assert_eq!(out, "kind: Deployment\nmetadata:\n  name: x\n  annotations:\n    a: b\n");
    }
}
