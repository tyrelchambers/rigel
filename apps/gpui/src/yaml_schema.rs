//! Schema-aware YAML editing: the live cluster's Kubernetes schema behind key
//! and enum completion, hover docs and validation in every YAML editor.
//!
//! Electron gets this from monaco-yaml fed by `useClusterYamlSchema`: the
//! server runs `kubectl get --raw /openapi/v2` for the active context, turns
//! it into one JSON Schema (`oneOf` over every GroupVersionKind, core kinds and
//! CRDs; packages/k8s/src/openapiSchema.ts), caches it per context, and has
//! no static fallback, so with no cluster the editor is a plain editor. This
//! module does the same fetch and cache, then answers from the OpenAPI
//! definitions directly: a document's apiVersion/kind picks its definition,
//! and the cursor's key path (found by indentation, so a half-typed line still
//! works) walks `properties`/`items`/`additionalProperties` from there.
//!
//! The fetch and the JSON parse run on a background thread; until the schema
//! is ready, or when it can't be had, every answer is empty.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

// ── Schema ──────────────────────────────────────────────────────────────────

/// The cluster's OpenAPI v2 definitions, indexed by apiVersion and kind.
pub struct Schema {
    defs: Map<String, Value>,
    /// (apiVersion, kind) → definition name.
    gvks: HashMap<(String, String), String>,
}

/// "v1" for the core group, else "group/version" (gvkApiVersion).
fn api_version(group: &str, version: &str) -> String {
    if group.is_empty() { version.to_string() } else { format!("{group}/{version}") }
}

impl Schema {
    /// From a parsed `/openapi/v2` document; None when it has no kinds, like
    /// openapiV2ToYamlSchema.
    pub fn from_openapi_v2(mut doc: Value) -> Option<Schema> {
        let Some(Value::Object(defs)) = doc.get_mut("definitions").map(Value::take) else { return None };
        let mut gvks = HashMap::new();
        for (name, def) in &defs {
            let Some(list) = def.get("x-kubernetes-group-version-kind").and_then(Value::as_array) else { continue };
            for g in list {
                let s = |k: &str| g.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                let (group, version, kind) = (s("group"), s("version"), s("kind"));
                if kind.is_empty() || version.is_empty() {
                    continue;
                }
                gvks.insert((api_version(&group, &version), kind), name.clone());
            }
        }
        if gvks.is_empty() {
            return None;
        }
        Some(Schema { defs, gvks })
    }

    fn root(&self, api: &str, kind: &str) -> Option<&Value> {
        self.gvks.get(&(api.to_string(), kind.to_string())).and_then(|n| self.defs.get(n))
    }

    /// Follow `$ref`s (and a lone `allOf`) to the node that carries the type.
    /// Also returns the last definition name passed through.
    fn deref<'a>(&'a self, mut v: &'a Value) -> (&'a Value, Option<&'a str>) {
        let mut name = None;
        for _ in 0..32 {
            if let Some(r) = v.get("$ref").and_then(Value::as_str) {
                let n = r.trim_start_matches("#/definitions/");
                match self.defs.get_key_value(n) {
                    Some((k, d)) => {
                        name = Some(k.as_str());
                        v = d;
                        continue;
                    }
                    None => break,
                }
            }
            if v.get("type").is_none() && v.get("properties").is_none() {
                if let Some([one]) = v.get("allOf").and_then(Value::as_array).map(Vec::as_slice) {
                    v = one;
                    continue;
                }
            }
            break;
        }
        (v, name)
    }

    fn ty(&self, v: &Value) -> Ty {
        let (s, name) = self.deref(v);
        if s.get("x-kubernetes-preserve-unknown-fields").and_then(Value::as_bool) == Some(true) {
            return Ty::Any;
        }
        if s.get("x-kubernetes-int-or-string").and_then(Value::as_bool) == Some(true)
            || s.get("format").and_then(Value::as_str) == Some("int-or-string")
            || name.is_some_and(|n| n.ends_with(".resource.Quantity"))
        {
            return Ty::IntOrString;
        }
        match s.get("type").and_then(Value::as_str) {
            Some("object") => Ty::Object,
            Some("array") => Ty::Array,
            Some("string") => Ty::String,
            Some("integer") => Ty::Integer,
            Some("number") => Ty::Number,
            Some("boolean") => Ty::Boolean,
            _ if s.get("properties").is_some() || s.get("additionalProperties").is_some() => Ty::Object,
            _ => Ty::Any,
        }
    }

    /// The schema of `seg` inside `v` (not dereferenced, so its own
    /// description stays reachable).
    fn child<'a>(&'a self, v: &'a Value, seg: &Seg) -> Option<&'a Value> {
        let (s, _) = self.deref(v);
        match seg {
            Seg::Key(k) => s
                .get("properties")
                .and_then(|p| p.get(k.as_str()))
                .or_else(|| s.get("additionalProperties").filter(|a| a.is_object())),
            Seg::Item => s.get("items"),
        }
    }

    fn at_path<'a>(&'a self, root: &'a Value, path: &[Seg]) -> Option<&'a Value> {
        path.iter().try_fold(root, |v, seg| self.child(v, seg))
    }

    /// Short type label: "string", "[]Container", "map[string]string", "ObjectMeta".
    fn type_label(&self, v: &Value) -> String {
        let (s, name) = self.deref(v);
        match self.ty(v) {
            Ty::IntOrString if name.is_some_and(|n| n.ends_with(".resource.Quantity")) => "Quantity".into(),
            Ty::IntOrString => "int-or-string".into(),
            Ty::Array => format!("[]{}", s.get("items").map(|i| self.type_label(i)).unwrap_or_else(|| "any".into())),
            Ty::Object => {
                if let (Some(n), true) = (name, s.get("properties").is_some()) {
                    return n.rsplit('.').next().unwrap_or(n).to_string();
                }
                match s.get("additionalProperties").filter(|a| a.is_object()) {
                    Some(a) => format!("map[string]{}", self.type_label(a)),
                    None => "object".into(),
                }
            }
            Ty::String => "string".into(),
            Ty::Integer => "integer".into(),
            Ty::Number => "number".into(),
            Ty::Boolean => "boolean".into(),
            Ty::Any => "any".into(),
        }
    }

    fn description<'a>(&'a self, v: &'a Value) -> Option<&'a str> {
        v.get("description").or_else(|| self.deref(v).0.get("description")).and_then(Value::as_str)
    }

    fn enum_values(&self, v: &Value) -> Vec<String> {
        let (s, _) = self.deref(v);
        s.get("enum")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    }

    /// Every apiVersion that serves `kind` (or every apiVersion), sorted.
    fn api_versions(&self, kind: Option<&str>) -> Vec<String> {
        let set: BTreeSet<&String> = self.gvks.keys().filter(|(_, k)| kind.is_none_or(|kind| kind == k)).map(|(a, _)| a).collect();
        set.into_iter().cloned().collect()
    }

    fn kinds(&self, api: Option<&str>) -> Vec<String> {
        let set: BTreeSet<&String> = self.gvks.keys().filter(|(a, _)| api.is_none_or(|api| api == a)).map(|(_, k)| k).collect();
        set.into_iter().cloned().collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ty {
    Object,
    Array,
    String,
    Integer,
    Number,
    Boolean,
    IntOrString,
    Any,
}

impl Ty {
    fn name(self) -> &'static str {
        match self {
            Ty::Object => "object",
            Ty::Array => "array",
            Ty::String => "string",
            Ty::Integer => "integer",
            Ty::Number => "number",
            Ty::Boolean => "boolean",
            Ty::IntOrString => "integer | string",
            Ty::Any => "any",
        }
    }
}

/// One step of a key path: a map key or a sequence item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seg {
    Key(String),
    Item,
}

// ── Lines ───────────────────────────────────────────────────────────────────

/// What a line holds, left to right: `- ` markers, then a key (with its
/// inline value, if any) or a bare scalar. Columns are byte offsets.
#[derive(Debug, Default)]
struct Line<'a> {
    /// Blank or comment-only.
    blank: bool,
    /// `---` or `...`: a document boundary.
    sep: bool,
    dashes: Vec<usize>,
    key: Option<Key<'a>>,
    /// A value with no key (a sequence item's scalar, or a half-typed key).
    scalar: Option<(usize, &'a str)>,
}

#[derive(Debug)]
struct Key<'a> {
    col: usize,
    end: usize,
    name: String,
    /// The inline value, comment stripped and trimmed, and its column.
    value: Option<(usize, &'a str)>,
}

impl Line<'_> {
    /// The columns of its elements in order, with whether each is a dash.
    fn elems(&self) -> impl Iterator<Item = (usize, Elem<'_>)> {
        self.dashes
            .iter()
            .map(|&c| (c, Elem::Dash))
            .chain(self.key.iter().map(|k| (k.col, Elem::Key(k))))
            .chain(self.scalar.iter().map(|&(c, _)| (c, Elem::Scalar)))
    }
    fn first_col(&self) -> Option<usize> {
        self.elems().next().map(|(c, _)| c)
    }
}

#[derive(Debug, Clone, Copy)]
enum Elem<'a> {
    Dash,
    Key(&'a Key<'a>),
    Scalar,
}

/// The end of the text before a ` #` comment, outside quotes.
fn strip_comment(s: &str) -> &str {
    let (mut sq, mut dq, mut prev_space) = (false, false, true);
    for (i, ch) in s.char_indices() {
        match ch {
            '\'' if !dq => sq = !sq,
            '"' if !sq => dq = !dq,
            '#' if !sq && !dq && prev_space => return &s[..i],
            _ => {}
        }
        prev_space = ch == ' ' || ch == '\t';
    }
    s
}

fn parse_line(text: &str) -> Line<'_> {
    let mut line = Line::default();
    let trimmed = text.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        line.blank = true;
        return line;
    }
    if text.starts_with("---") || text.starts_with("...") {
        let rest = &text[3..];
        if rest.is_empty() || rest.starts_with([' ', '\t']) {
            line.sep = true;
            return line;
        }
    }
    let mut pos = text.len() - trimmed.len();
    // Sequence markers.
    loop {
        let rest = &text[pos..];
        if rest.starts_with('-') && (rest.len() == 1 || rest[1..].starts_with([' ', '\t'])) {
            line.dashes.push(pos);
            let after = &rest[1..];
            pos += 1 + (after.len() - after.trim_start().len());
        } else {
            break;
        }
    }
    let rest = &text[pos..];
    let body = strip_comment(rest).trim_end();
    if body.is_empty() {
        return line;
    }
    // A key: quoted, or plain up to the first ':' followed by space or end.
    let key_end = if body.starts_with(['"', '\'']) {
        let q = body.as_bytes()[0] as char;
        body[1..].find(q).map(|i| i + 2).filter(|&e| body[e..].trim_start().starts_with(':')).map(|e| (e, e + body[e..].find(':').unwrap()))
    } else if body.starts_with(['{', '[', '|', '>', '&', '*', '!', '%', '@', '`']) {
        None
    } else {
        let b = body.as_bytes();
        (0..b.len()).find(|&i| b[i] == b':' && (i + 1 == b.len() || b[i + 1] == b' ' || b[i + 1] == b'\t')).map(|i| (body[..i].trim_end().len(), i))
    };
    match key_end {
        Some((name_end, colon)) => {
            let raw = &body[..name_end];
            let name = raw.trim_matches(|c| c == '"' || c == '\'').to_string();
            let after = &body[colon + 1..];
            let v = after.trim_start();
            let value = (!v.is_empty()).then(|| (pos + colon + 1 + (after.len() - v.len()), v));
            line.key = Some(Key { col: pos, end: pos + name_end, name, value });
        }
        None => line.scalar = Some((pos, body)),
    }
    line
}

/// The document (by line range) holding `line`.
fn doc_bounds(lines: &[Line], line: usize) -> (usize, usize) {
    let start = (0..=line.min(lines.len().saturating_sub(1))).rev().find(|&i| lines[i].sep).map(|i| i + 1).unwrap_or(0);
    let end = (line + 1..lines.len()).find(|&i| lines[i].sep).unwrap_or(lines.len());
    (start, end)
}

/// A top-level scalar of the document (apiVersion, kind).
fn top_value(lines: &[Line], (start, end): (usize, usize), key: &str) -> Option<String> {
    lines[start..end].iter().find_map(|l| {
        let k = l.key.as_ref().filter(|k| k.col == 0 && l.dashes.is_empty() && k.name == key)?;
        k.value.map(|(_, v)| unquote(v).to_string())
    })
}

fn unquote(v: &str) -> &str {
    let v = v.trim();
    if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) {
        &v[1..v.len() - 1]
    } else {
        v
    }
}

/// The key path of a slot at `col` on `line`: a key (`dash == false`) or a
/// `-` (`dash == true`). Found by indentation alone, so the slot's own line
/// may be half typed. Also returns the line of the slot's parent, if any.
fn path_at(lines: &[Line], doc_start: usize, line: usize, col: usize, dash: bool) -> (Vec<Seg>, Option<usize>) {
    let mut segs = vec![];
    let mut parent_line = None;
    let (mut col, mut dash) = (col, dash);
    let mut l = line;
    loop {
        let found = (|| {
            let info = &lines[l];
            if info.blank {
                return None;
            }
            let elems: Vec<_> = info.elems().collect();
            // A compact sequence sits at its key's own column.
            if dash && l != line {
                if let Some((c, Elem::Key(k))) = elems.iter().rev().find(|(c, _)| *c <= col) {
                    if *c == col && k.value.is_none() {
                        return Some((*c, Elem::Key(k)));
                    }
                }
            }
            elems.into_iter().rev().find(|(c, _)| *c < col)
        })();
        match found {
            Some((c, Elem::Dash)) => {
                segs.push(Seg::Item);
                parent_line.get_or_insert(l);
                (col, dash) = (c, true);
                continue; // look left of the dash on the same line
            }
            Some((c, Elem::Key(k))) => {
                segs.push(Seg::Key(k.name.clone()));
                parent_line.get_or_insert(l);
                (col, dash) = (c, false);
                continue;
            }
            Some((_, Elem::Scalar)) | None => {}
        }
        if l == doc_start || l == 0 {
            break;
        }
        l -= 1;
        if lines[l].sep {
            break;
        }
    }
    segs.reverse();
    (segs, parent_line)
}

/// Keys already present beside a key slot at `col` whose parent is on
/// `parent` (or the document's top level).
fn sibling_keys(lines: &[Line], (start, end): (usize, usize), parent: Option<usize>, line: usize, col: usize) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let from = parent.unwrap_or(start);
    let mut push = |l: &Line| {
        if let Some(k) = l.key.as_ref().filter(|k| k.col == col) {
            out.insert(k.name.clone());
        }
    };
    for (i, l) in lines.iter().enumerate().take(end).skip(from) {
        if i == line {
            continue;
        }
        if i > from && !l.blank {
            let first = l.first_col().unwrap_or(usize::MAX);
            // Past the parent's scope, or at the next item of its sequence.
            if first < col || (i > line && l.dashes.last().is_some_and(|&d| d < col && first <= d)) {
                if i > line {
                    break;
                }
                if parent.is_some() {
                    continue;
                }
            }
        }
        push(l);
    }
    out
}

// ── Completion ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionKind {
    Property,
    Value,
}

#[derive(Debug, Clone)]
pub struct Completion {
    pub label: String,
    /// Text that replaces `range`.
    pub insert: String,
    pub detail: Option<String>,
    pub documentation: Option<String>,
    pub kind: CompletionKind,
    /// (line, start char, end char) to replace.
    pub range: (usize, usize, usize),
}

fn char_col(s: &str, byte: usize) -> usize {
    s[..byte.min(s.len())].chars().count()
}

/// Completions at a byte offset: keys of the object at the cursor's path,
/// or the values (enum, boolean, apiVersion/kind) of the key it follows.
/// `invoked` is an explicit request (an empty word still lists keys).
pub fn complete(schema: &Schema, text: &str, offset: usize, invoked: bool) -> Vec<Completion> {
    let offset = offset.min(text.len());
    let line_no = text[..offset].matches('\n').count();
    let line_start = text[..offset].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = text[offset..].find('\n').map(|i| offset + i).unwrap_or(text.len());
    let full = &text[line_start..line_end];
    let cur = offset - line_start;
    let before = &full[..cur];
    let texts: Vec<&str> = text.split('\n').collect();
    let mut lines: Vec<Line> = texts.iter().map(|t| parse_line(t)).collect();
    // The cursor line as typed so far: what lies after the cursor doesn't
    // change what's being completed.
    lines[line_no] = parse_line(before);
    let bounds = doc_bounds(&lines, line_no);
    let (api, kind) = (top_value(&lines, bounds, "apiVersion"), top_value(&lines, bounds, "kind"));
    let cur_line = &lines[line_no];
    if cur_line.sep {
        return vec![];
    }

    // A value after `key: `.
    if let Some(k) = cur_line.key.as_ref() {
        let (vcol, typed) = match k.value {
            Some((c, v)) => (c, v),
            None if before.trim_end().ends_with(':') && before.ends_with(' ') => (cur, ""),
            None => return vec![],
        };
        if typed.contains([' ', ':', '#']) && !typed.starts_with(['"', '\'']) {
            return vec![];
        }
        let (mut path, _) = path_at(&lines, bounds.0, line_no, k.col, false);
        let values: Vec<(String, Option<String>)> = if path.is_empty() && k.name == "apiVersion" {
            schema.api_versions(kind.as_deref()).into_iter().map(|v| (v, None)).collect()
        } else if path.is_empty() && k.name == "kind" {
            schema.kinds(api.as_deref()).into_iter().map(|v| (v, None)).collect()
        } else {
            let Some(root) = api.as_deref().zip(kind.as_deref()).and_then(|(a, k)| schema.root(a, k)) else { return vec![] };
            path.push(Seg::Key(k.name.clone()));
            let Some(node) = schema.at_path(root, &path) else { return vec![] };
            let doc = schema.description(node).map(str::to_string);
            match schema.ty(node) {
                Ty::Boolean => vec![("true".into(), None), ("false".into(), None)],
                _ => schema.enum_values(node).into_iter().map(|v| (v, doc.clone())).collect(),
            }
        };
        // A value typed out in full has nothing left to offer (and Enter
        // should end the line, not accept it again).
        if values.iter().any(|(v, _)| v == unquote(typed)) {
            return vec![];
        }
        let q = unquote(typed).to_lowercase();
        let range = (line_no, char_col(full, vcol), char_col(full, cur));
        return rank(values, &q, |(v, d)| Completion {
            label: v.clone(),
            insert: v.clone(),
            detail: None,
            documentation: d.clone(),
            kind: CompletionKind::Value,
            range,
        });
    }

    // A key: the word being typed (or nothing, right after indentation or `- `).
    let (col, word) = match cur_line.scalar {
        Some((c, w)) if w.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/')) => (c, w),
        Some(_) => return vec![],
        None => {
            if !invoked && cur_line.dashes.is_empty() {
                return vec![];
            }
            (cur, "")
        }
    };
    let (Some(api), Some(kind_s)) = (api.as_deref(), kind.as_deref()) else { return vec![] };
    let Some(root) = schema.root(api, kind_s) else { return vec![] };
    let (path, parent) = path_at(&lines, bounds.0, line_no, col, false);
    let Some(node) = schema.at_path(root, &path) else { return vec![] };
    let (obj, _) = schema.deref(node);
    let Some(props) = obj.get("properties").and_then(Value::as_object) else { return vec![] };
    let present = sibling_keys(&lines, bounds, parent, line_no, col);
    let required: BTreeSet<&str> = obj.get("required").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let after = &full[cur..];
    let has_colon = after.trim_start().starts_with(':');
    let indent = " ".repeat(char_col(full, col));
    let range = (line_no, char_col(full, col), char_col(full, cur));
    let items: Vec<(String, &Value)> = props.iter().filter(|(k, _)| !present.contains(*k) && !(path.is_empty() && *k == "status")).map(|(k, v)| (k.clone(), v)).collect();
    let mut out = rank(items, &word.to_lowercase(), |(k, v)| {
        let insert = if has_colon {
            k.clone()
        } else {
            match schema.ty(v) {
                Ty::Object if schema.deref(v).0.get("properties").is_some() || schema.deref(v).0.get("additionalProperties").is_some() => format!("{k}:\n{indent}  "),
                Ty::Array => {
                    let item_obj = schema.child(v, &Seg::Item).is_some_and(|i| schema.ty(i) == Ty::Object);
                    if item_obj { format!("{k}:\n{indent}- ") } else { format!("{k}:\n{indent}  - ") }
                }
                _ => format!("{k}: "),
            }
        };
        let mut detail = schema.type_label(v);
        if required.contains(k.as_str()) {
            detail.push_str(" (required)");
        }
        Completion { label: k.clone(), insert, detail: Some(detail), documentation: schema.description(v).map(str::to_string), kind: CompletionKind::Property, range }
    });
    out.truncate(200);
    out
}

/// Items matching `q`: prefix matches first, then substring matches, each
/// alphabetical.
fn rank<T>(items: Vec<T>, q: &str, label_of: impl Fn(&T) -> Completion) -> Vec<Completion> {
    let mut all: Vec<Completion> = items.iter().map(label_of).collect();
    all.retain(|c| q.is_empty() || c.label.to_lowercase().contains(q));
    all.sort_by_key(|c| (!c.label.to_lowercase().starts_with(q), c.label.to_lowercase()));
    all
}

// ── Hover ───────────────────────────────────────────────────────────────────

/// Markdown docs for the key under a byte offset, and its (line, start
/// char, end char).
pub fn hover(schema: &Schema, text: &str, offset: usize) -> Option<(String, (usize, usize, usize))> {
    let offset = offset.min(text.len());
    let line_no = text[..offset].matches('\n').count();
    let line_start = text[..offset].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let cur = offset - line_start;
    let texts: Vec<&str> = text.split('\n').collect();
    let lines: Vec<Line> = texts.iter().map(|t| parse_line(t)).collect();
    let k = lines[line_no].key.as_ref().filter(|k| k.col <= cur && cur <= k.end)?;
    let bounds = doc_bounds(&lines, line_no);
    let root = schema.root(&top_value(&lines, bounds, "apiVersion")?, &top_value(&lines, bounds, "kind")?)?;
    let (mut path, _) = path_at(&lines, bounds.0, line_no, k.col, false);
    path.push(Seg::Key(k.name.clone()));
    let node = schema.at_path(root, &path)?;
    let mut md = format!("**{}** `{}`", k.name, schema.type_label(node));
    if let Some(d) = schema.description(node) {
        md.push_str("\n\n");
        md.push_str(d);
    }
    let vals = schema.enum_values(node);
    if !vals.is_empty() && !schema.description(node).is_some_and(|d| d.contains("Possible enum values")) {
        md.push_str(&format!("\n\nAllowed: {}", vals.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", ")));
    }
    let full = texts[line_no];
    Some((md, (line_no, char_col(full, k.col), char_col(full, k.end))))
}

// ── Validation ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Line, start char, end char.
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub message: String,
    pub severity: Severity,
}

/// A parsed block-YAML value.
#[derive(Debug)]
enum Node {
    Map(Vec<Entry>),
    Seq(Vec<(Span, Node)>),
    Scalar(Span, String, bool),
    /// Empty, an alias, a flow collection or a block scalar: not checked.
    Opaque,
}

#[derive(Debug)]
struct Entry {
    key: String,
    span: Span,
    value: Node,
}

/// (line, start byte, end byte)
type Span = (usize, usize, usize);

struct Parser<'a, 'b> {
    lines: &'b [Line<'a>],
    l: usize,
    /// Element index within line `l`.
    e: usize,
    end: usize,
    dups: Vec<Span>,
}

impl<'a, 'b> Parser<'a, 'b> {
    fn skip_blank(&mut self) {
        if self.e == 0 {
            while self.l < self.end && self.lines[self.l].blank {
                self.l += 1;
            }
        }
    }

    /// The current element and its column.
    fn peek(&mut self) -> Option<(usize, Elem<'b>)> {
        self.skip_blank();
        if self.l >= self.end {
            return None;
        }
        let lines = self.lines;
        lines[self.l].elems().nth(self.e)
    }

    fn next_line(&mut self) {
        self.l += 1;
        self.e = 0;
    }

    /// Skip continuation lines indented past `col`.
    fn skip_deeper(&mut self, col: usize) {
        while self.l < self.end && (self.lines[self.l].blank || self.lines[self.l].first_col().is_some_and(|c| c > col)) {
            self.l += 1;
        }
    }

    fn node(&mut self, min_col: usize) -> Node {
        let Some((c, el)) = self.peek() else { return Node::Opaque };
        if c < min_col {
            return Node::Opaque;
        }
        match el {
            Elem::Dash => self.seq(c),
            Elem::Key(_) => self.map(c),
            Elem::Scalar => {
                // A half-typed key above a key at its column: a map.
                if self.e == 0 {
                    let lines = self.lines;
                    let next = (self.l + 1..self.end).find(|&i| !lines[i].blank).map(|i| &lines[i]);
                    if next.is_some_and(|n| n.dashes.is_empty() && n.key.as_ref().is_some_and(|k| k.col == c)) {
                        return self.map(c);
                    }
                }
                let (sc, s) = self.lines[self.l].scalar.unwrap();
                let line = self.l;
                self.next_line();
                self.skip_deeper(c);
                scalar_node((line, sc, sc + s.len()), s)
            }
        }
    }

    fn map(&mut self, col: usize) -> Node {
        let mut entries: Vec<Entry> = vec![];
        loop {
            let Some((c, el)) = self.peek() else { break };
            if c < col {
                break;
            }
            let key = match el {
                Elem::Key(k) if c == col => k,
                Elem::Dash if c == col => break,
                // A half-typed or over-indented line: skip it.
                _ if self.e == 0 => {
                    self.next_line();
                    self.skip_deeper(col);
                    continue;
                }
                _ => break,
            };
            let line = self.l;
            let span = (line, key.col, key.end);
            let name = key.name.clone();
            let inline = key.value;
            self.next_line();
            let value = match inline {
                Some((vc, raw)) => {
                    let v = strip_props(raw);
                    if v.is_empty() {
                        self.child_value(col)
                    } else {
                        self.skip_deeper(col);
                        scalar_node((line, vc + (raw.len() - v.len()), vc + raw.len()), v)
                    }
                }
                None => self.child_value(col),
            };
            if entries.iter().any(|e| e.key == name) {
                self.dups.push(span);
            }
            entries.push(Entry { key: name, span, value });
        }
        Node::Map(entries)
    }

    /// The value on the lines under a `key:` at `col`.
    fn child_value(&mut self, col: usize) -> Node {
        match self.peek() {
            Some((c, Elem::Dash)) if c == col => self.seq(col),
            Some((c, _)) if c > col => self.node(col + 1),
            _ => Node::Opaque,
        }
    }

    fn seq(&mut self, col: usize) -> Node {
        let mut items = vec![];
        loop {
            match self.peek() {
                Some((c, Elem::Dash)) if c == col => {}
                _ => break,
            }
            let span = (self.l, col, col + 1);
            self.e += 1;
            let has_more = self.lines[self.l].elems().nth(self.e).is_some();
            if !has_more {
                self.next_line();
            }
            let item = if has_more {
                self.node(col + 1)
            } else {
                match self.peek() {
                    Some((c, _)) if c > col => self.node(col + 1),
                    _ => Node::Opaque,
                }
            };
            items.push((span, item));
        }
        Node::Seq(items)
    }
}

/// A value without its anchor (`&a`) and tag (`!t`).
fn strip_props(mut v: &str) -> &str {
    while v.starts_with(['&', '!']) {
        v = v.find([' ', '\t']).map(|i| v[i..].trim_start()).unwrap_or("");
    }
    v
}

fn scalar_node(span: Span, v: &str) -> Node {
    if v.starts_with(['|', '>', '{', '[', '*']) {
        return Node::Opaque;
    }
    let quoted = v.starts_with(['"', '\'']);
    Node::Scalar(span, unquote(v).to_string(), quoted)
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Scalar {
    Null,
    Bool,
    Int,
    Float,
    Str,
}

/// The YAML 1.2 core type of a plain scalar.
fn scalar_type(v: &str, quoted: bool) -> Scalar {
    if quoted {
        return Scalar::Str;
    }
    match v {
        "" | "~" | "null" | "Null" | "NULL" => return Scalar::Null,
        "true" | "True" | "TRUE" | "false" | "False" | "FALSE" => return Scalar::Bool,
        ".inf" | "-.inf" | "+.inf" | ".Inf" | ".INF" | ".nan" | ".NaN" | ".NAN" => return Scalar::Float,
        _ => {}
    }
    let digits = v.strip_prefix(['-', '+']).unwrap_or(v);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return Scalar::Int;
    }
    if let Some(h) = v.strip_prefix("0x").or_else(|| v.strip_prefix("0o")) {
        if !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Scalar::Int;
        }
    }
    if digits.parse::<f64>().is_ok()
        && digits.bytes().next().is_some_and(|b| b.is_ascii_digit() || b == b'.')
        && !digits.contains(|c: char| c.is_alphabetic() && c != 'e' && c != 'E')
    {
        return Scalar::Float;
    }
    Scalar::Str
}

struct Checker<'s, 't> {
    schema: &'s Schema,
    texts: &'t [&'t str],
    out: Vec<Problem>,
}

impl Checker<'_, '_> {
    fn push(&mut self, (line, s, e): Span, message: String, severity: Severity) {
        let t = self.texts.get(line).copied().unwrap_or("");
        self.out.push(Problem { line, start: char_col(t, s), end: char_col(t, e).max(char_col(t, s) + 1), message, severity });
    }

    /// Check `node` against `schema`; `anchor` is where problems with the
    /// value as a whole are shown (its key).
    fn check(&mut self, node: &Node, sch: &Value, anchor: Span) {
        let ty = self.schema.ty(sch);
        if ty == Ty::Any {
            return;
        }
        let (s, _) = self.schema.deref(sch);
        match node {
            Node::Opaque => {}
            Node::Map(entries) => {
                if ty != Ty::Object {
                    self.push(anchor, format!("Incorrect type. Expected \"{}\".", ty.name()), Severity::Error);
                    return;
                }
                let props = s.get("properties").and_then(Value::as_object);
                let extra = s.get("additionalProperties");
                for e in entries {
                    if let Some(p) = props.and_then(|p| p.get(&e.key)) {
                        self.check(&e.value, p, e.span);
                    } else if let Some(a) = extra.filter(|a| a.is_object()) {
                        self.check(&e.value, a, e.span);
                    } else if props.is_some_and(|p| !p.is_empty()) && extra.and_then(Value::as_bool) != Some(true) {
                        self.push(e.span, format!("Property {} is not allowed.", e.key), Severity::Warning);
                    }
                }
                for r in s.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                    if !entries.iter().any(|e| e.key == r) {
                        self.push(anchor, format!("Missing property \"{r}\"."), Severity::Warning);
                    }
                }
            }
            Node::Seq(items) => {
                if ty != Ty::Array {
                    self.push(anchor, format!("Incorrect type. Expected \"{}\".", ty.name()), Severity::Error);
                    return;
                }
                if let Some(it) = s.get("items") {
                    for (span, item) in items {
                        self.check(item, it, *span);
                    }
                }
            }
            Node::Scalar(span, v, quoted) => {
                let st = scalar_type(v, *quoted);
                if st == Scalar::Null {
                    return;
                }
                let ok = match ty {
                    Ty::String => st == Scalar::Str,
                    Ty::Integer => st == Scalar::Int,
                    Ty::Number => matches!(st, Scalar::Int | Scalar::Float),
                    Ty::Boolean => st == Scalar::Bool,
                    Ty::IntOrString => matches!(st, Scalar::Int | Scalar::Float | Scalar::Str),
                    Ty::Object | Ty::Array => false,
                    Ty::Any => true,
                };
                if !ok {
                    self.push(*span, format!("Incorrect type. Expected \"{}\".", ty.name()), Severity::Error);
                    return;
                }
                let vals = self.schema.enum_values(sch);
                if !vals.is_empty() && !vals.iter().any(|x| x == v) {
                    let list = vals.iter().map(|x| format!("\"{x}\"")).collect::<Vec<_>>().join(", ");
                    self.push(*span, format!("Value is not accepted. Valid values: {list}."), Severity::Error);
                }
            }
        }
    }
}

/// Problems in every document of `text` that names an apiVersion and kind.
/// Documents without both (Helm values, Compose files) are left alone.
pub fn validate(schema: &Schema, text: &str) -> Vec<Problem> {
    let texts: Vec<&str> = text.split('\n').collect();
    let lines: Vec<Line> = texts.iter().map(|t| parse_line(t)).collect();
    let mut checker = Checker { schema, texts: &texts, out: vec![] };
    let mut start = 0;
    while start <= lines.len() {
        let end = (start..lines.len()).find(|&i| lines[i].sep).unwrap_or(lines.len());
        let mut p = Parser { lines: &lines, l: start, e: 0, end, dups: vec![] };
        let root = p.node(0);
        if let Node::Map(entries) = &root {
            let get = |k: &str| entries.iter().find(|e| e.key == k);
            let val = |e: &Entry| match &e.value {
                Node::Scalar(_, v, _) => Some(v.clone()),
                _ => None,
            };
            if let (Some(a), Some(k)) = (get("apiVersion"), get("kind")) {
                if let (Some(av), Some(kv)) = (val(a), val(k)) {
                    match schema.root(&av, &kv) {
                        Some(def) => {
                            let anchor = k.span;
                            checker.check(&root, def, anchor);
                        }
                        None => {
                            let versions = schema.api_versions(Some(&kv));
                            let msg = if versions.is_empty() {
                                format!("Unknown kind \"{kv}\": this cluster doesn't serve it.")
                            } else {
                                format!("\"{kv}\" isn't served as {av}. Use apiVersion {}.", versions.join(" or "))
                            };
                            let span = if versions.is_empty() { k.span } else { a.span };
                            checker.push(span, msg, Severity::Warning);
                        }
                    }
                    for d in std::mem::take(&mut p.dups) {
                        checker.push(d, "Map keys must be unique.".into(), Severity::Error);
                    }
                }
            }
        }
        start = end + 1;
    }
    checker.out.sort_by_key(|p| (p.line, p.start));
    checker.out.dedup();
    checker.out
}

// ── Loading ─────────────────────────────────────────────────────────────────

enum Slot {
    Loading,
    Ready(Arc<Schema>),
    /// The fetch or parse failed at this time; retried a minute later.
    Failed(Instant),
}

const RETRY: Duration = Duration::from_secs(60);

static CACHE: LazyLock<Mutex<HashMap<String, Slot>>> = LazyLock::new(Default::default);
/// The kube-context YAML editors validate against; None in the demo.
static ACTIVE: Mutex<Option<String>> = Mutex::new(None);

/// Point the editors at a kube-context ("" is kubectl's current one), or at
/// none (the demo has no cluster). Cheap enough to call on every render.
pub fn set_active(context: Option<String>) {
    let mut a = ACTIVE.lock().unwrap();
    if *a != context {
        *a = context;
    }
}

/// What the active context's schema is doing right now.
pub enum Status {
    Ready(Arc<Schema>),
    Loading,
    Unavailable,
}

/// The active context's schema, starting its fetch on first use.
pub fn active() -> Status {
    let Some(ctx) = ACTIVE.lock().unwrap().clone() else { return Status::Unavailable };
    let mut cache = CACHE.lock().unwrap();
    match cache.get(&ctx) {
        Some(Slot::Ready(s)) => return Status::Ready(s.clone()),
        Some(Slot::Loading) => return Status::Loading,
        Some(Slot::Failed(at)) if at.elapsed() < RETRY => return Status::Unavailable,
        _ => {}
    }
    cache.insert(ctx.clone(), Slot::Loading);
    drop(cache);
    std::thread::spawn(move || {
        let slot = match fetch(&ctx) {
            Some(s) => Slot::Ready(Arc::new(s)),
            None => Slot::Failed(Instant::now()),
        };
        CACHE.lock().unwrap().insert(ctx, slot);
    });
    Status::Loading
}

/// `kubectl get --raw /openapi/v2` for `context`, as clusterSchema.ts runs it.
fn fetch(context: &str) -> Option<Schema> {
    let mut cmd = crate::actions::command("kubectl");
    if !context.is_empty() {
        cmd.args(["--context", context]);
    }
    cmd.args(["get", "--raw", "/openapi/v2", "--request-timeout=30s"]);
    cmd.stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let out = cmd.output().ok()?;
    if !out.status.success() {
        log::info!("yaml schema: kubectl get --raw /openapi/v2 failed for {context:?}");
        return None;
    }
    let doc: Value = serde_json::from_slice(&out.stdout).ok()?;
    Schema::from_openapi_v2(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Schema {
        let doc = json!({ "definitions": {
            "io.k8s.api.apps.v1.Deployment": {
                "type": "object",
                "x-kubernetes-group-version-kind": [{"group": "apps", "version": "v1", "kind": "Deployment"}],
                "properties": {
                    "apiVersion": {"type": "string"},
                    "kind": {"type": "string"},
                    "metadata": {"$ref": "#/definitions/io.k8s.apimachinery.pkg.apis.meta.v1.ObjectMeta", "description": "Standard object's metadata."},
                    "spec": {"$ref": "#/definitions/io.k8s.api.apps.v1.DeploymentSpec", "description": "Specification of the desired behavior of the Deployment."},
                    "status": {"type": "object"}
                }
            },
            "io.k8s.api.apps.v1.DeploymentSpec": {
                "type": "object",
                "required": ["selector", "template"],
                "properties": {
                    "replicas": {"type": "integer", "format": "int32", "description": "Number of desired pods."},
                    "paused": {"type": "boolean"},
                    "selector": {"$ref": "#/definitions/io.k8s.apimachinery.pkg.apis.meta.v1.LabelSelector"},
                    "template": {"$ref": "#/definitions/io.k8s.api.core.v1.PodTemplateSpec"},
                    "minReadySeconds": {"type": "integer"}
                }
            },
            "io.k8s.apimachinery.pkg.apis.meta.v1.LabelSelector": {
                "type": "object",
                "properties": {"matchLabels": {"type": "object", "additionalProperties": {"type": "string"}}}
            },
            "io.k8s.apimachinery.pkg.apis.meta.v1.ObjectMeta": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "namespace": {"type": "string"},
                    "labels": {"type": "object", "additionalProperties": {"type": "string"}}
                }
            },
            "io.k8s.api.core.v1.PodTemplateSpec": {
                "type": "object",
                "properties": {
                    "metadata": {"$ref": "#/definitions/io.k8s.apimachinery.pkg.apis.meta.v1.ObjectMeta"},
                    "spec": {"$ref": "#/definitions/io.k8s.api.core.v1.PodSpec"}
                }
            },
            "io.k8s.api.core.v1.PodSpec": {
                "type": "object",
                "required": ["containers"],
                "properties": {
                    "containers": {"type": "array", "items": {"$ref": "#/definitions/io.k8s.api.core.v1.Container"}},
                    "restartPolicy": {"type": "string", "enum": ["Always", "Never", "OnFailure"]}
                }
            },
            "io.k8s.api.core.v1.Container": {
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": {"type": "string"},
                    "image": {"type": "string"},
                    "imagePullPolicy": {"type": "string", "enum": ["Always", "IfNotPresent", "Never"], "description": "Image pull policy."},
                    "args": {"type": "array", "items": {"type": "string"}},
                    "ports": {"type": "array", "items": {"$ref": "#/definitions/io.k8s.api.core.v1.ContainerPort"}},
                    "resources": {"$ref": "#/definitions/io.k8s.api.core.v1.ResourceRequirements"}
                }
            },
            "io.k8s.api.core.v1.ContainerPort": {
                "type": "object",
                "required": ["containerPort"],
                "properties": {"containerPort": {"type": "integer"}, "protocol": {"type": "string", "enum": ["SCTP", "TCP", "UDP"]}}
            },
            "io.k8s.api.core.v1.ResourceRequirements": {
                "type": "object",
                "properties": {"limits": {"type": "object", "additionalProperties": {"$ref": "#/definitions/io.k8s.apimachinery.pkg.api.resource.Quantity"}}}
            },
            "io.k8s.apimachinery.pkg.api.resource.Quantity": {"type": "string"},
            "io.k8s.api.core.v1.ConfigMap": {
                "type": "object",
                "x-kubernetes-group-version-kind": [{"group": "", "version": "v1", "kind": "ConfigMap"}],
                "properties": {"apiVersion": {"type": "string"}, "kind": {"type": "string"}, "data": {"type": "object", "additionalProperties": {"type": "string"}}}
            },
            "com.example.v1.Widget": {
                "type": "object",
                "x-kubernetes-group-version-kind": [{"group": "example.com", "version": "v1", "kind": "Widget"}],
                "properties": {"apiVersion": {"type": "string"}, "kind": {"type": "string"}, "spec": {"type": "object", "x-kubernetes-preserve-unknown-fields": true}}
            }
        }});
        Schema::from_openapi_v2(doc).unwrap()
    }

    const DEPLOY: &str = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\nspec:\n  replicas: 1\n  template:\n    spec:\n      containers:\n      - name: web\n        image: nginx\n";

    fn lines(t: &str) -> Vec<Line<'_>> {
        t.split('\n').map(parse_line).collect()
    }

    fn keys(s: &[Seg]) -> String {
        s.iter().map(|g| match g { Seg::Key(k) => k.as_str(), Seg::Item => "[]" }).collect::<Vec<_>>().join(".")
    }

    /// `text` with `|` marking the cursor.
    fn at(text: &str) -> (String, usize) {
        let i = text.find('|').unwrap();
        (text.replacen('|', "", 1), i)
    }

    fn labels(c: &[Completion]) -> Vec<&str> {
        c.iter().map(|c| c.label.as_str()).collect()
    }

    #[test]
    fn parses_lines() {
        let l = parse_line("  - name: web # c");
        assert_eq!(l.dashes, vec![2]);
        let k = l.key.unwrap();
        assert_eq!((k.col, k.end, k.name.as_str(), k.value), (4, 8, "name", Some((10, "web"))));
        let l = parse_line("    image: nginx:1.27");
        assert_eq!(l.key.unwrap().value, Some((11, "nginx:1.27")));
        let l = parse_line("  url: http://x");
        assert_eq!(l.key.unwrap().name, "url");
        assert!(parse_line("  http://x").key.is_none());
        assert_eq!(parse_line("  \"a b\": 1").key.unwrap().name, "a b");
        assert!(parse_line("  # only a comment").blank);
        assert!(parse_line("---").sep);
        assert_eq!(parse_line("    ima").scalar, Some((4, "ima")));
        assert_eq!(parse_line("- - x").dashes, vec![0, 2]);
    }

    #[test]
    fn resolves_paths() {
        let ls = lines(DEPLOY);
        // `image` on line 10, col 8: inside the first container.
        assert_eq!(keys(&path_at(&ls, 0, 10, 8, false).0), "spec.template.spec.containers.[]");
        // `name` on the dash line resolves through the dash.
        assert_eq!(keys(&path_at(&ls, 0, 9, 8, false).0), "spec.template.spec.containers.[]");
        // `replicas` sits under spec.
        assert_eq!(keys(&path_at(&ls, 0, 5, 2, false).0), "spec");
        assert_eq!(keys(&path_at(&ls, 0, 0, 0, false).0), "");
        // Indented (not compact) sequences, and the second item.
        let t = "spec:\n  containers:\n    - name: a\n    - name: b\n      image: x\n";
        let ls = lines(t);
        assert_eq!(keys(&path_at(&ls, 0, 4, 6, false).0), "spec.containers.[]");
        // A key after a multi-doc separator sees only its own document.
        let t = "a:\n  b: 1\n---\nc:\n  d: 1\n";
        let ls = lines(t);
        assert_eq!(keys(&path_at(&ls, 3, 4, 2, false).0), "c");
    }

    #[test]
    fn completes_keys_under_spec() {
        let s = schema();
        let (t, o) = at("apiVersion: apps/v1\nkind: Deployment\nspec:\n  paused: true\n  re|\n");
        let c = complete(&s, &t, o, false);
        // Prefix matches first.
        assert_eq!(labels(&c), vec!["replicas", "minReadySeconds"]);
        let (t, o) = at("apiVersion: apps/v1\nkind: Deployment\nspec:\n  replicas: 1\n  p|\n");
        // `replicas` is already there.
        assert_eq!(labels(&complete(&s, &t, o, false)), vec!["paused", "template"]);
        let (t, o) = at("apiVersion: apps/v1\nkind: Deployment\nspec:\n  |\n");
        let c = complete(&s, &t, o, true);
        assert_eq!(labels(&c), vec!["minReadySeconds", "paused", "replicas", "selector", "template"]);
        let sel = c.iter().find(|c| c.label == "selector").unwrap();
        assert_eq!(sel.insert, "selector:\n    ");
        assert_eq!(sel.detail.as_deref(), Some("LabelSelector (required)"));
        let r = c.iter().find(|c| c.label == "replicas").unwrap();
        assert_eq!(r.insert, "replicas: ");
        assert_eq!(r.range, (3, 2, 2));
        // Nothing pops up for bare indentation unless asked.
        assert!(complete(&s, &t, o, false).is_empty());
    }

    #[test]
    fn completes_container_keys_and_enums() {
        let s = schema();
        let base = "apiVersion: apps/v1\nkind: Deployment\nspec:\n  template:\n    spec:\n      containers:\n      - name: web\n";
        let (t, o) = at(&format!("{base}        imagePu|\n"));
        let c = complete(&s, &t, o, false);
        assert_eq!(labels(&c), vec!["imagePullPolicy"]);
        assert_eq!(c[0].range, (7, 8, 15));
        let (t, o) = at(&format!("{base}        imagePullPolicy: |\n"));
        let c = complete(&s, &t, o, false);
        assert_eq!(labels(&c), vec!["Always", "IfNotPresent", "Never"]);
        let (t, o) = at(&format!("{base}        imagePullPolicy: if|\n"));
        let c = complete(&s, &t, o, false);
        assert_eq!(labels(&c), vec!["IfNotPresent"]);
        assert_eq!(c[0].range, (7, 25, 27));
        let (t, o) = at(&format!("{base}        imagePullPolicy: Always|\n"));
        assert!(complete(&s, &t, o, false).is_empty());
        // `- ` starts a new item: its keys, `name` included.
        let (t, o) = at(&format!("{base}      - |\n"));
        assert!(labels(&complete(&s, &t, o, false)).contains(&"name"));
        // Array of objects inserts a compact sequence.
        let (t, o) = at(&format!("{base}        por|\n"));
        assert_eq!(complete(&s, &t, o, false)[0].insert, "ports:\n        - ");
        let (t, o) = at(&format!("{base}        ar|\n"));
        assert_eq!(complete(&s, &t, o, false)[0].insert, "args:\n          - ");
    }

    #[test]
    fn completes_api_version_and_kind() {
        let s = schema();
        let (t, o) = at("apiVersion: apps/v1\nkind: Dep|\n");
        assert_eq!(labels(&complete(&s, &t, o, false)), vec!["Deployment"]);
        let (t, o) = at("apiVersion: |\nkind: ConfigMap\n");
        assert_eq!(labels(&complete(&s, &t, o, false)), vec!["v1"]);
        // No kind, no keys (a Helm values file stays plain).
        let (t, o) = at("replicaCount: 1\nimag|\n");
        assert!(complete(&s, &t, o, false).is_empty());
    }

    #[test]
    fn hovers_keys() {
        let s = schema();
        let (t, o) = at(&DEPLOY.replace("  replicas", "  rep|licas"));
        let (md, range) = hover(&s, &t, o).unwrap();
        assert!(md.starts_with("**replicas** `integer`"));
        assert!(md.contains("Number of desired pods."));
        assert_eq!(range, (5, 2, 10));
        let (t, o) = at(&DEPLOY.replace("spec:\n  replicas", "sp|ec:\n  replicas"));
        assert!(hover(&s, &t, o).unwrap().0.starts_with("**spec** `DeploymentSpec`"));
    }

    fn msgs(p: &[Problem]) -> Vec<String> {
        p.iter().map(|p| format!("{}:{}-{} {}", p.line, p.start, p.end, p.message)).collect()
    }

    #[test]
    fn valid_manifest_is_clean() {
        let s = schema();
        let t = format!("{DEPLOY}  selector:\n    matchLabels:\n      app: web\n");
        assert_eq!(msgs(&validate(&s, &t)), Vec::<String>::new());
    }

    #[test]
    fn flags_unknown_keys_types_and_enums() {
        let s = schema();
        let t = "apiVersion: apps/v1\nkind: Deployment\nspec:\n  replicas: two\n  bogus: 1\n  selector: {}\n  template:\n    spec:\n      restartPolicy: Sometimes\n      containers:\n      - name: web\n        imagePullPolicy: Always\n        ports:\n        - containerPort: \"80\"\n        resources:\n          limits:\n            cpu: 1\n            memory: 1Gi\n";
        assert_eq!(
            msgs(&validate(&s, t)),
            vec![
                "3:12-15 Incorrect type. Expected \"integer\".",
                "4:2-7 Property bogus is not allowed.",
                "8:21-30 Value is not accepted. Valid values: \"Always\", \"Never\", \"OnFailure\".",
                "13:25-29 Incorrect type. Expected \"integer\".",
            ]
        );
        // Missing required keys are reported on their parent key.
        let t = "apiVersion: apps/v1\nkind: Deployment\nspec:\n  template:\n    spec:\n      containers:\n      - image: x\n";
        assert_eq!(
            msgs(&validate(&s, t)),
            vec!["2:0-4 Missing property \"selector\".", "6:6-7 Missing property \"name\"."]
        );
    }

    #[test]
    fn validates_each_document_and_skips_plain_yaml() {
        let s = schema();
        let t = "apiVersion: v1\nkind: ConfigMap\ndata:\n  a: 1\n---\nreplicaCount: 1\nwhatever: [1]\n---\napiVersion: example.com/v1\nkind: Widget\nspec:\n  anything: goes\n---\napiVersion: v2\nkind: ConfigMap\n";
        assert_eq!(
            msgs(&validate(&s, t)),
            vec!["3:5-6 Incorrect type. Expected \"string\".", "13:0-10 \"ConfigMap\" isn't served as v2. Use apiVersion v1."]
        );
        let t = "apiVersion: v1\nkind: ConfigMap\ndata:\n  a: x\n  a: y\n";
        assert_eq!(msgs(&validate(&s, t)), vec!["4:2-3 Map keys must be unique."]);
    }

    #[test]
    fn tolerates_half_typed_and_odd_yaml() {
        let s = schema();
        // A half-typed key line doesn't break the rest of the document.
        let t = "apiVersion: apps/v1\nkind: Deployment\nspec:\n  repl\n  replicas: x\n  template:\n    spec:\n      containers:\n      - name: a\n        args: |\n          not: checked\n";
        let m = msgs(&validate(&s, t));
        assert!(m.contains(&"4:12-13 Incorrect type. Expected \"integer\".".to_string()), "{m:?}");
        assert!(!m.iter().any(|x| x.contains("not")), "{m:?}");
        for t in ["", "---", "- a\n- b", "a: [\n  1,\n  2]\n", "kind: x\n  : :\n- -"] {
            validate(&s, t);
            complete(&s, t, t.len(), true);
            hover(&s, t, t.len() / 2);
        }
    }

    #[test]
    fn scalar_types() {
        assert_eq!(scalar_type("80", false), Scalar::Int);
        assert_eq!(scalar_type("80", true), Scalar::Str);
        assert_eq!(scalar_type("1.5", false), Scalar::Float);
        assert_eq!(scalar_type("1Gi", false), Scalar::Str);
        assert_eq!(scalar_type("true", false), Scalar::Bool);
        assert_eq!(scalar_type("yes", false), Scalar::Str);
        assert_eq!(scalar_type("~", false), Scalar::Null);
        assert_eq!(scalar_type("1e3", false), Scalar::Float);
        assert_eq!(scalar_type("e", false), Scalar::Str);
    }

    #[test]
    fn real_openapi_shape() {
        // Only with RIGEL_OPENAPI_V2 naming a `kubectl get --raw /openapi/v2` dump.
        let Some(raw) = std::env::var_os("RIGEL_OPENAPI_V2").and_then(|p| std::fs::read(p).ok()) else { return };
        let s = Schema::from_openapi_v2(serde_json::from_slice(&raw).unwrap()).unwrap();
        let t = format!("{DEPLOY}        imagePullPolicy: Sometimes\n        foo: 1\n  selector:\n    matchLabels:\n      app: web\n");
        let m = msgs(&validate(&s, &t));
        assert_eq!(m.len(), 2, "{m:?}");
        let (t, o) = at(&format!("{DEPLOY}        imagePullPolicy: |\n"));
        assert_eq!(labels(&complete(&s, &t, o, false)), vec!["Always", "IfNotPresent", "Never"]);
    }
}
