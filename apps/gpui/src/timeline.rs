//! The change recorder. Watches hand every object of a recorded kind to one
//! background thread (`observe_*`); it cleans each object, drops updates that
//! only touched status, and appends what changed to the cluster's store
//! (timeline_store.rs) with a one-line summary and who made it. The UI reads
//! the in-memory index ([`history`], [`rows`]) and reads entries back on demand.
//!
//! Secrets never reach the disk: their values are replaced by hashes first, so
//! History can say which keys changed, but a Secret can't be restored.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::timeline_store::{ClusterStore, Entry, Op, Row, cluster_dir, parse_state_key, state_key};

/// Kinds whose spec changes are recorded. Pods, ReplicaSets and Endpoints are
/// left out: they churn, and their owners' changes and events tell their story.
pub const RECORDED: [&str; 12] = [
    "deployments",
    "statefulsets",
    "daemonsets",
    "cronjobs",
    "services",
    "ingresses",
    "configmaps",
    "secrets",
    "persistentvolumeclaims",
    "horizontalpodautoscalers",
    "namespaces",
    "nodes",
];

pub fn recorded(kind: &str) -> bool {
    RECORDED.contains(&kind)
}

/// How long after Rigel runs an action a change to its target is credited to it.
const RIGEL_WINDOW_MS: i64 = 2 * 60 * 1000;

// ---------------------------------------------------------------- settings

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub enabled: bool,
    pub retention_days: u32,
    /// Objects whose changes aren't recorded or shown ("kind/ns/name").
    pub hidden: Vec<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { enabled: true, retention_days: 7, hidden: Vec::new() }
    }
}

/// The in-cluster assistant's own bookkeeping (its state and backups
/// ConfigMaps): rewritten as it works, and not a change to the cluster.
const BOOKKEEPING: [&str; 2] = ["assistant-state", "assistant-backups"];

/// Whether an object's changes are left out: hidden by the user, or Rigel's
/// own bookkeeping.
pub fn is_hidden(kind: &str, ns: &str, name: &str) -> bool {
    is_hidden_in(&shared().prefs.read().unwrap(), kind, ns, name)
}

pub fn is_hidden_in(p: &Prefs, kind: &str, ns: &str, name: &str) -> bool {
    (kind == "configmaps" && BOOKKEEPING.contains(&name)) || p.hidden.iter().any(|k| parse_state_key(k) == Some((kind, ns, name)))
}

/// Stop (or start again) recording and showing an object's changes.
pub fn set_hidden(kind: &str, ns: &str, name: &str, hide: bool) {
    let mut p = prefs();
    let key = state_key(kind, ns, name);
    p.hidden.retain(|k| *k != key);
    if hide {
        p.hidden.push(key);
    }
    set_prefs(p);
}

const PREFS_FILE: &str = "gpui-timeline.json";
pub const RETENTION_CHOICES: [u32; 4] = [1, 7, 30, 90];

pub fn prefs() -> Prefs {
    shared().prefs.read().unwrap().clone()
}

pub fn set_prefs(p: Prefs) {
    crate::prefs::save_json(PREFS_FILE, &p);
    *shared().prefs.write().unwrap() = p;
    send(Msg::Prune);
}

// ---------------------------------------------------------------- cleaning

/// The object as it would be applied: `clean::clean` (status and server-set
/// fields gone, Secret values hashed, keys sorted), plus apiVersion and kind
/// filled in (list items come without them) and old-style leader-election
/// annotations dropped, since they're rewritten every few seconds.
pub fn clean(kind: &str, v: &Value) -> Value {
    let mut v = crate::clean::clean(kind, v);
    let Some(o) = v.as_object_mut() else { return v };
    if let Some(spec) = crate::kinds::spec(kind) {
        let api = if spec.group.is_empty() { spec.version.to_string() } else { format!("{}/{}", spec.group, spec.version) };
        o.insert("apiVersion".into(), Value::String(api));
        o.insert("kind".into(), Value::String(spec.kind.into()));
    }
    if let Some(m) = o.get_mut("metadata").and_then(|m| m.as_object_mut()) {
        m.remove("deletionTimestamp");
        m.remove("deletionGracePeriodSeconds");
        if let Some(a) = m.get_mut("annotations").and_then(|a| a.as_object_mut()) {
            a.remove("control-plane.alpha.kubernetes.io/leader");
            if a.is_empty() {
                m.remove("annotations");
            }
        }
    }
    crate::clean::sorted(&v)
}

fn short_hash(s: &[u8]) -> String {
    let h = Sha256::digest(s);
    h.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// A hash of the object that doesn't depend on key order (serde_json may keep
/// insertion order, and a list and a watch can order keys differently).
pub fn hash_of(v: &Value) -> String {
    fn canonical(v: &Value, out: &mut String) {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                out.push('{');
                for k in keys {
                    out.push_str(&Value::String(k.clone()).to_string());
                    out.push(':');
                    canonical(&m[k], out);
                    out.push(',');
                }
                out.push('}');
            }
            Value::Array(a) => {
                out.push('[');
                for x in a {
                    canonical(x, out);
                    out.push(',');
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut s = String::new();
    canonical(v, &mut s);
    short_hash(s.as_bytes())
}

/// Who last wrote the object, from managedFields: the newest non-status entry's
/// manager, shortened ("helm", "kubectl").
pub fn field_manager(v: &Value) -> Option<String> {
    let mf = v.pointer("/metadata/managedFields")?.as_array()?;
    let newest = mf
        .iter()
        .filter(|e| e.get("subresource").and_then(|s| s.as_str()).is_none_or(|s| s != "status"))
        .max_by_key(|e| e.get("time").and_then(|t| t.as_str()).unwrap_or("").to_string())?;
    let m = newest.get("manager")?.as_str()?;
    Some(short_manager(m).to_string())
}

fn short_manager(m: &str) -> &str {
    if m.starts_with("kubectl") {
        "kubectl"
    } else if m.starts_with("helm") {
        "helm"
    } else {
        m
    }
}

// ---------------------------------------------------------------- summaries

fn pod_spec(v: &Value) -> Option<&Value> {
    v.pointer("/spec/template/spec").or_else(|| v.pointer("/spec/jobTemplate/spec/template/spec"))
}

fn containers(v: &Value) -> Vec<(&str, &Value)> {
    let Some(ps) = pod_spec(v) else { return vec![] };
    ["initContainers", "containers"]
        .iter()
        .filter_map(|f| ps.get(*f)?.as_array())
        .flatten()
        .map(|c| (c.get("name").and_then(|n| n.as_str()).unwrap_or(""), c))
        .collect()
}

fn image_change(a: &str, b: &str) -> String {
    let split = |s: &str| -> (String, String) {
        let at = s.rfind(':').filter(|i| !s[*i..].contains('/'));
        match at {
            Some(i) => (s[..i].to_string(), s[i + 1..].to_string()),
            None => (s.to_string(), "latest".into()),
        }
    };
    let ((ra, ta), (rb, tb)) = (split(a), split(b));
    if ra == rb { format!("image {ta} to {tb}") } else { format!("image {a} to {b}") }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

fn keys_change(what: &str, a: Option<&Value>, b: Option<&Value>) -> Option<String> {
    let empty = Map::new();
    let a = a.and_then(|v| v.as_object()).unwrap_or(&empty);
    let b = b.and_then(|v| v.as_object()).unwrap_or(&empty);
    let added: Vec<&String> = b.keys().filter(|k| !a.contains_key(*k)).collect();
    let removed: Vec<&String> = a.keys().filter(|k| !b.contains_key(*k)).collect();
    let changed: Vec<&String> = b.keys().filter(|k| a.get(*k).is_some_and(|v| Some(v) != b.get(*k))).collect();
    let total = added.len() + removed.len() + changed.len();
    match total {
        0 => None,
        1 => {
            let (k, how): (&String, &str) = if let Some(k) = changed.first() {
                (k, "changed")
            } else if let Some(k) = added.first() {
                (k, "added")
            } else {
                (removed[0], "removed")
            };
            Some(format!("{what} {k} {how}"))
        }
        n => Some(format!("{} changed", plural(n, what))),
    }
}

/// One line saying what changed between two cleaned versions of an object:
/// "image 1.27 to 1.28", "replicas 2 to 3", "3 env vars changed",
/// "key config.yaml changed".
pub fn summarize(kind: &str, before: &Value, after: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    let num = |v: &Value, p: &str| v.pointer(p).and_then(|n| n.as_i64());
    let (rb, ra) = (num(before, "/spec/replicas"), num(after, "/spec/replicas"));
    if rb != ra {
        parts.push(format!("replicas {} to {}", rb.map_or("unset".into(), |n| n.to_string()), ra.map_or("unset".into(), |n| n.to_string())));
    }
    let (cb, ca) = (containers(before), containers(after));
    let mut env_changes = 0;
    let mut resources = false;
    for (name, c) in &ca {
        let Some((_, old)) = cb.iter().find(|(n, _)| n == name) else { continue };
        let img = |c: &Value| c.get("image").and_then(|i| i.as_str()).unwrap_or("").to_string();
        if img(old) != img(c) {
            let s = image_change(&img(old), &img(c));
            parts.push(if ca.len() > 1 { format!("{name} {s}") } else { s });
        }
        let env = |c: &Value| -> BTreeMap<String, Value> {
            c.get("env").and_then(|e| e.as_array()).into_iter().flatten().filter_map(|e| Some((e.get("name")?.as_str()?.to_string(), e.clone()))).collect()
        };
        let (eb, ea) = (env(old), env(c));
        env_changes += ea.iter().filter(|(k, v)| eb.get(*k) != Some(v)).count() + eb.keys().filter(|k| !ea.contains_key(*k)).count();
        resources |= old.get("resources") != c.get("resources");
    }
    let names = |cs: &[(&str, &Value)]| cs.iter().map(|(n, _)| n.to_string()).collect::<HashSet<_>>();
    if names(&cb) != names(&ca) {
        parts.push("containers changed".into());
    }
    if env_changes > 0 {
        parts.push(format!("{} changed", plural(env_changes, "env var")));
    }
    if resources {
        parts.push("resources changed".into());
    }
    if kind == "configmaps" || kind == "secrets" {
        let mut a = before.get("data").cloned().unwrap_or(Value::Null);
        let mut b = after.get("data").cloned().unwrap_or(Value::Null);
        if kind == "configmaps" {
            for (dst, src) in [(&mut a, before), (&mut b, after)] {
                if let Some(bin) = src.get("binaryData").and_then(|x| x.as_object()) {
                    if !dst.is_object() {
                        *dst = Value::Object(Map::new());
                    }
                    if let Some(d) = dst.as_object_mut() {
                        d.extend(bin.clone());
                    }
                }
            }
        }
        parts.extend(keys_change("key", Some(&a), Some(&b)));
    }
    if kind == "nodes" {
        let cordoned = |v: &Value| v.pointer("/spec/unschedulable").and_then(|u| u.as_bool()).unwrap_or(false);
        if cordoned(before) != cordoned(after) {
            parts.push(if cordoned(after) { "cordoned".into() } else { "uncordoned".into() });
        }
        if before.pointer("/spec/taints") != after.pointer("/spec/taints") {
            parts.push("taints changed".into());
        }
    }
    if parts.is_empty() {
        // Name the top-level fields that changed: "spec.ports changed".
        let mut fields: Vec<String> = Vec::new();
        for top in ["spec", "metadata", "data"] {
            let (a, b) = (before.get(top), after.get(top));
            if a == b {
                continue;
            }
            let empty = Map::new();
            let ao = a.and_then(|v| v.as_object()).unwrap_or(&empty);
            let bo = b.and_then(|v| v.as_object()).unwrap_or(&empty);
            let mut keys: Vec<&String> = ao.keys().chain(bo.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                if ao.get(k) != bo.get(k) {
                    fields.push(if top == "spec" && k == "template" { "pod template".into() } else { format!("{top}.{k}") });
                }
            }
        }
        match fields.len() {
            0 => parts.push("changed".into()),
            1..=2 => parts.push(format!("{} changed", fields.join(", "))),
            n => parts.push(format!("{}, {} and {} more changed", fields[0], fields[1], n - 2)),
        }
    }
    parts.truncate(3);
    parts.join(", ")
}

// ---------------------------------------------------------------- the recorder

enum Msg {
    Snapshot { ctx: String, kind: String, items: Vec<Value> },
    Apply { ctx: String, kind: String, obj: Value },
    Delete { ctx: String, kind: String, obj: Value },
    Event { ctx: String, obj: Value },
    RigelWrite { ctx: String, title: String, ns: Option<String>, names: Vec<String>, deletes: bool, at: i64 },
    Clear { ctx: String },
    Prune,
}

/// What the UI reads: each cluster's index, and a counter bumped on change.
#[derive(Default)]
pub struct Index {
    pub rows: Vec<Row>,
    /// (kind, ns, name) -> positions in `rows`, oldest first.
    by_obj: HashMap<(String, String, String), Vec<usize>>,
    pub coverage: Vec<(i64, i64)>,
    pub loaded: bool,
}

impl Index {
    fn push(&mut self, r: Row) {
        self.by_obj.entry((r.kind.clone(), r.ns.clone(), r.name.clone())).or_default().push(self.rows.len());
        self.rows.push(r);
    }

    fn from_rows(rows: Vec<Row>, coverage: Vec<(i64, i64)>) -> Index {
        let mut i = Index { coverage, loaded: true, ..Index::default() };
        for r in rows {
            i.push(r);
        }
        i
    }

    pub fn of(&self, kind: &str, ns: &str, name: &str) -> Vec<&Row> {
        self.by_obj.get(&(kind.to_string(), ns.to_string(), name.to_string())).into_iter().flatten().map(|i| &self.rows[*i]).collect()
    }
}

struct Shared {
    tx: Mutex<Option<Sender<Msg>>>,
    prefs: RwLock<Prefs>,
    indexes: RwLock<HashMap<String, Arc<RwLock<Index>>>>,
    generation: AtomicU64,
    root: Option<PathBuf>,
}

fn shared() -> &'static Shared {
    static S: OnceLock<Shared> = OnceLock::new();
    S.get_or_init(|| Shared {
        tx: Mutex::new(None),
        prefs: RwLock::new(crate::prefs::load_json(PREFS_FILE).unwrap_or_default()),
        indexes: RwLock::new(HashMap::new()),
        generation: AtomicU64::new(0),
        root: crate::timeline_store::default_root(),
    })
}

fn send(m: Msg) {
    let s = shared();
    let mut tx = s.tx.lock().unwrap();
    if tx.is_none() {
        let Some(root) = s.root.clone() else { return };
        let (t, rx) = channel();
        std::thread::Builder::new().name("timeline".into()).spawn(move || Recorder::new(root).run(rx)).ok();
        *tx = Some(t);
    }
    if let Some(t) = tx.as_ref() {
        let _ = t.send(m);
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn enabled() -> bool {
    shared().prefs.read().unwrap().enabled
}

// The watches call these, off the main thread, with the raw object
// (managedFields still on it).

pub fn observe_snapshot(ctx: &str, kind: &str, items: Vec<Value>) {
    if enabled() {
        send(Msg::Snapshot { ctx: ctx.into(), kind: kind.into(), items });
    }
}

pub fn observe_apply(ctx: &str, kind: &str, obj: Value) {
    if enabled() {
        send(Msg::Apply { ctx: ctx.into(), kind: kind.into(), obj });
    }
}

pub fn observe_delete(ctx: &str, kind: &str, obj: Value) {
    if enabled() {
        send(Msg::Delete { ctx: ctx.into(), kind: kind.into(), obj });
    }
}

/// An Event from the events watch; only Warnings are kept.
pub fn observe_event(ctx: &str, obj: &Value) {
    if enabled() && obj.get("type").and_then(|t| t.as_str()) == Some("Warning") {
        send(Msg::Event { ctx: ctx.into(), obj: obj.clone() });
    }
}

/// Rigel is about to change the named objects: credit changes to them in the
/// next two minutes to it.
/// `deletes`: the action removes objects, so it's credited with deletions
/// rather than changes.
pub fn note_rigel_write(ctx: &str, title: &str, ns: Option<&str>, names: Vec<String>, deletes: bool) {
    if enabled() && !names.is_empty() {
        send(Msg::RigelWrite { ctx: ctx.into(), title: title.into(), ns: ns.map(Into::into), names, deletes, at: now_ms() });
    }
}

/// The metadata.name of every document in a manifest.
pub fn manifest_names(manifest: &str) -> Vec<String> {
    yaml_rust2::YamlLoader::load_from_str(manifest)
        .unwrap_or_default()
        .iter()
        .filter_map(|d| d["metadata"]["name"].as_str().map(String::from))
        .collect()
}

pub fn clear(ctx: &str) {
    send(Msg::Clear { ctx: ctx.into() });
}

/// Bumped whenever any index changes.
pub fn generation() -> u64 {
    shared().generation.load(Ordering::Relaxed)
}

/// The index for a context, loading it in the background on first ask.
pub fn index(ctx: &str) -> Arc<RwLock<Index>> {
    let s = shared();
    if let Some(i) = s.indexes.read().unwrap().get(ctx) {
        return i.clone();
    }
    let i = s.indexes.write().unwrap().entry(ctx.to_string()).or_default().clone();
    if let Some(root) = s.root.clone() {
        let (ctx, slot) = (ctx.to_string(), i.clone());
        std::thread::Builder::new()
            .name("timeline-index".into())
            .spawn(move || {
                let store = ClusterStore::new(cluster_dir(&root, &ctx));
                let loaded = Index::from_rows(store.load_index(), store.coverage());
                let mut w = slot.write().unwrap();
                if !w.loaded {
                    // Rows the recorder appended while this loaded are in the files too.
                    *w = loaded;
                }
                shared().generation.fetch_add(1, Ordering::Relaxed);
            })
            .ok();
    }
    i
}

/// One object's history, newest first.
pub fn history(ctx: &str, kind: &str, ns: &str, name: &str) -> Vec<Row> {
    let i = index(ctx);
    let r = i.read().unwrap();
    let mut out: Vec<Row> = r.of(kind, ns, name).into_iter().cloned().collect();
    out.reverse();
    out
}

/// Read an entry back with its objects.
pub fn entry(ctx: &str, row: &Row) -> Option<Entry> {
    let root = shared().root.as_ref()?;
    ClusterStore::new(cluster_dir(root, ctx)).read(row)
}

/// The version before `row` for the same object: the entry's own `prev`, or
/// the previous entry's object.
pub fn previous(ctx: &str, row: &Row) -> Option<Value> {
    let e = entry(ctx, row)?;
    if e.prev.is_some() {
        return e.prev;
    }
    let i = index(ctx);
    let earlier: Option<Row> = {
        let r = i.read().unwrap();
        r.of(&row.kind, &row.ns, &row.name).into_iter().filter(|x| x.has_obj && (x.t, &x.day, x.offset) < (row.t, &row.day, row.offset)).last().cloned()
    };
    entry(ctx, &earlier?)?.obj
}

struct Pending {
    title: String,
    ns: Option<String>,
    names: Vec<String>,
    deletes: bool,
    at: i64,
}

#[derive(Default)]
struct Cluster {
    /// (kind, ns, name) -> cleaned object, for kinds whose snapshot has arrived.
    seen: HashMap<String, HashMap<(String, String), Value>>,
    /// Hashes as saved at the last run, until each kind's first snapshot.
    saved: Option<BTreeMap<String, String>>,
    state_dirty: bool,
    warnings: HashSet<String>,
    pending: Vec<Pending>,
    /// The newest stored row with an object, per (kind, ns, name).
    last: HashMap<(String, String, String), Row>,
}

struct Recorder {
    root: PathBuf,
    clusters: HashMap<String, Cluster>,
}

impl Recorder {
    fn new(root: PathBuf) -> Self {
        Recorder { root, clusters: HashMap::new() }
    }

    fn store(&self, ctx: &str) -> ClusterStore {
        ClusterStore::new(cluster_dir(&self.root, ctx))
    }

    fn run(mut self, rx: Receiver<Msg>) {
        let retention = prefs().retention_days;
        // Prune every cluster once at launch.
        if let Ok(dirs) = std::fs::read_dir(&self.root) {
            for d in dirs.flatten() {
                ClusterStore::new(d.path()).prune(retention, now_ms());
            }
        }
        let mut last_beat = 0i64;
        loop {
            match rx.recv_timeout(Duration::from_secs(60)) {
                Ok(m) => self.handle(m),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let now = now_ms();
            if now - last_beat >= 60_000 {
                last_beat = now;
                self.beat(now);
            }
        }
    }

    fn beat(&mut self, now: i64) {
        let ctxs: Vec<String> = self.clusters.keys().cloned().collect();
        for ctx in ctxs {
            if !enabled() {
                continue;
            }
            let store = self.store(&ctx);
            let spans = store.beat(now);
            let c = self.clusters.get_mut(&ctx).unwrap();
            if c.state_dirty {
                c.state_dirty = false;
                let mut state = c.saved.clone().unwrap_or_default();
                for (kind, objs) in &c.seen {
                    state.retain(|k, _| parse_state_key(k).is_some_and(|(kk, _, _)| kk != kind));
                    for ((ns, name), v) in objs {
                        state.insert(state_key(kind, ns, name), hash_of(v));
                    }
                }
                store.save_state(&state);
            }
            index(&ctx).write().unwrap().coverage = spans;
        }
    }

    fn cluster(&mut self, ctx: &str) -> &mut Cluster {
        if !self.clusters.contains_key(ctx) {
            let store = self.store(ctx);
            let saved = store.load_state();
            store.beat(now_ms());
            let mut c = Cluster { saved, ..Cluster::default() };
            for r in store.load_index() {
                if let Some(u) = &r.uid {
                    c.warnings.insert(u.clone());
                }
                if r.has_obj {
                    c.last.insert((r.kind.clone(), r.ns.clone(), r.name.clone()), r);
                }
            }
            self.clusters.insert(ctx.to_string(), c);
        }
        self.clusters.get_mut(ctx).unwrap()
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Snapshot { ctx, kind, items } => self.snapshot(&ctx, &kind, items),
            Msg::Apply { ctx, kind, obj } => self.apply(&ctx, &kind, obj),
            Msg::Delete { ctx, kind, obj } => self.delete(&ctx, &kind, obj),
            Msg::Event { ctx, obj } => self.event(&ctx, obj),
            Msg::RigelWrite { ctx, title, ns, names, deletes, at } => {
                let c = self.cluster(&ctx);
                c.pending.retain(|p| at - p.at < RIGEL_WINDOW_MS);
                c.pending.push(Pending { title, ns, names, deletes, at });
            }
            Msg::Clear { ctx } => {
                self.store(&ctx).clear();
                self.clusters.remove(&ctx);
                if let Some(i) = shared().indexes.read().unwrap().get(&ctx) {
                    *i.write().unwrap() = Index { loaded: true, ..Index::default() };
                }
                shared().generation.fetch_add(1, Ordering::Relaxed);
            }
            Msg::Prune => {
                let days = prefs().retention_days;
                let ctxs: Vec<String> = shared().indexes.read().unwrap().keys().cloned().collect();
                for ctx in ctxs {
                    let store = self.store(&ctx);
                    if store.prune(days, now_ms()) {
                        if let Some(i) = shared().indexes.read().unwrap().get(&ctx) {
                            *i.write().unwrap() = Index::from_rows(store.load_index(), store.coverage());
                        }
                        shared().generation.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }

    /// Who made a change seen now: Rigel, if it ran an action on this object
    /// in the last two minutes; else the field manager.
    fn attribute(&mut self, ctx: &str, ns: &str, name: &str, deleted: bool, raw: Option<&Value>) -> (Option<String>, Option<String>) {
        let now = now_ms();
        let c = self.cluster(ctx);
        c.pending.retain(|p| now - p.at < RIGEL_WINDOW_MS);
        let hit = c.pending.iter().rposition(|p| p.deletes == deleted && p.names.iter().any(|n| n == name) && p.ns.as_deref().is_none_or(|n| n.is_empty() || n == ns));
        if let Some(i) = hit {
            return (Some("Rigel".into()), Some(c.pending[i].title.clone()));
        }
        (raw.and_then(field_manager), None)
    }

    /// The newest stored version of an object.
    fn last_version(&mut self, ctx: &str, kind: &str, ns: &str, name: &str) -> Option<Value> {
        let row = self.cluster(ctx).last.get(&(kind.to_string(), ns.to_string(), name.to_string()))?.clone();
        self.store(ctx).read(&row)?.obj
    }

    fn write(&mut self, ctx: &str, e: Entry) {
        let store = self.store(ctx);
        let Ok(row) = store.append(&e) else { return };
        if row.has_obj {
            self.cluster(ctx).last.insert((row.kind.clone(), row.ns.clone(), row.name.clone()), row.clone());
        }
        let i = index(ctx);
        let mut w = i.write().unwrap();
        if w.loaded {
            w.push(row);
        }
        drop(w);
        shared().generation.fetch_add(1, Ordering::Relaxed);
    }

    #[allow(clippy::too_many_arguments)]
    fn record(&mut self, ctx: &str, kind: &str, op: Op, ns: &str, name: &str, before: Option<&Value>, after: Option<Value>, raw: Option<&Value>) {
        if is_hidden(kind, ns, name) {
            return;
        }
        let has_version = self.cluster(ctx).last.contains_key(&(kind.to_string(), ns.to_string(), name.to_string()));
        // Changed while closed: diff against the newest stored version when
        // there is one, and drop the row if nothing really changed.
        // A deletion while closed keeps the newest stored version, so it can be restored.
        let key = (kind.to_string(), ns.to_string(), name.to_string());
        let last_deleted = self.cluster(ctx).last.get(&key).is_some_and(|r| r.op.is_delete());
        // The saved hashes can lag the store by up to a minute (they're written
        // on the heartbeat), so a change recorded just before quitting would be
        // found again at launch: skip what the store already has.
        if op == Op::DeletedWhileClosed && last_deleted {
            return;
        }
        let stored = if op.while_closed() { self.last_version(ctx, kind, ns, name) } else { None };
        if matches!(op, Op::ChangedWhileClosed | Op::CreatedWhileClosed) && !last_deleted && stored.is_some() && stored == after {
            return;
        }
        let stored = stored.filter(|_| op != Op::CreatedWhileClosed);
        let before = before.or(stored.as_ref());
        let summary = match (op, before, after.as_ref()) {
            (Op::ChangedWhileClosed, Some(b), Some(a)) => format!("{} while Rigel was closed", summarize(kind, b, a)),
            (Op::Changed, Some(b), Some(a)) => summarize(kind, b, a),
            (Op::ChangedWhileClosed, _, _) => "changed while Rigel was closed".into(),
            (Op::Created, ..) => "created".into(),
            (Op::CreatedWhileClosed, ..) => "created while Rigel was closed".into(),
            (Op::Deleted, ..) => "deleted".into(),
            (Op::DeletedWhileClosed, ..) => "deleted while Rigel was closed".into(),
            _ => "changed".into(),
        };
        let (by, action) = if op.while_closed() { (raw.and_then(field_manager), None) } else { self.attribute(ctx, ns, name, op.is_delete(), raw) };
        let prev = match (op, before) {
            (Op::Changed, Some(b)) if !has_version => Some(b.clone()),
            _ => None,
        };
        let obj = if op.is_delete() { before.cloned() } else { after };
        let e = Entry { t: now_ms(), op, kind: kind.into(), ns: ns.into(), name: name.into(), summary, by, action, obj, prev, uid: None };
        self.write(ctx, e);
    }

    fn snapshot(&mut self, ctx: &str, kind: &str, items: Vec<Value>) {
        let fresh: HashMap<(String, String), (Value, Value)> = items
            .into_iter()
            .map(|raw| {
                let k = crate::model::key_of(&raw);
                (k, (clean(kind, &raw), raw))
            })
            .collect();
        let c = self.cluster(ctx);
        let old = c.seen.get(kind).cloned();
        let saved = c.saved.clone();
        let mut events: Vec<(Op, String, String, Option<Value>, Option<Value>, Option<Value>)> = Vec::new();
        match old {
            // A resync on a live connection: compare against what was seen.
            Some(old) => {
                for ((ns, name), (v, raw)) in &fresh {
                    match old.get(&(ns.clone(), name.clone())) {
                        None => events.push((Op::Created, ns.clone(), name.clone(), None, Some(v.clone()), Some(raw.clone()))),
                        Some(o) if o != v => events.push((Op::Changed, ns.clone(), name.clone(), Some(o.clone()), Some(v.clone()), Some(raw.clone()))),
                        _ => {}
                    }
                }
                for ((ns, name), o) in &old {
                    if !fresh.contains_key(&(ns.clone(), name.clone())) {
                        events.push((Op::Deleted, ns.clone(), name.clone(), Some(o.clone()), None, None));
                    }
                }
            }
            // The first snapshot this run: compare against the saved hashes.
            None => {
                let had_kind = saved.as_ref().is_some_and(|s| s.keys().any(|k| parse_state_key(k).is_some_and(|(kk, _, _)| kk == kind)));
                if let Some(saved) = saved.as_ref().filter(|_| had_kind) {
                    for ((ns, name), (v, raw)) in &fresh {
                        match saved.get(&state_key(kind, ns, name)) {
                            None => events.push((Op::CreatedWhileClosed, ns.clone(), name.clone(), None, Some(v.clone()), Some(raw.clone()))),
                            Some(h) if *h != hash_of(v) => events.push((Op::ChangedWhileClosed, ns.clone(), name.clone(), None, Some(v.clone()), Some(raw.clone()))),
                            _ => {}
                        }
                    }
                    for k in saved.keys() {
                        if let Some((kk, ns, name)) = parse_state_key(k) {
                            if kk == kind && !fresh.contains_key(&(ns.to_string(), name.to_string())) {
                                events.push((Op::DeletedWhileClosed, ns.to_string(), name.to_string(), None, None, None));
                            }
                        }
                    }
                }
            }
        }
        let c = self.cluster(ctx);
        c.seen.insert(kind.to_string(), fresh.into_iter().map(|(k, (v, _))| (k, v)).collect());
        c.state_dirty = true;
        for (op, ns, name, before, after, raw) in events {
            self.record(ctx, kind, op, &ns, &name, before.as_ref(), after, raw.as_ref());
        }
    }

    fn apply(&mut self, ctx: &str, kind: &str, raw: Value) {
        let (ns, name) = crate::model::key_of(&raw);
        let v = clean(kind, &raw);
        let c = self.cluster(ctx);
        // Before the kind's snapshot there's nothing to compare against.
        let Some(objs) = c.seen.get_mut(kind) else { return };
        let old = objs.insert((ns.clone(), name.clone()), v.clone());
        c.state_dirty = true;
        match old {
            None => self.record(ctx, kind, Op::Created, &ns, &name, None, Some(v), Some(&raw)),
            Some(o) if o != v => self.record(ctx, kind, Op::Changed, &ns, &name, Some(&o), Some(v), Some(&raw)),
            _ => {}
        }
    }

    fn delete(&mut self, ctx: &str, kind: &str, raw: Value) {
        let (ns, name) = crate::model::key_of(&raw);
        let c = self.cluster(ctx);
        let Some(objs) = c.seen.get_mut(kind) else { return };
        let old = objs.remove(&(ns.clone(), name.clone())).unwrap_or_else(|| clean(kind, &raw));
        c.state_dirty = true;
        self.record(ctx, kind, Op::Deleted, &ns, &name, Some(&old), None, None);
    }

    fn event(&mut self, ctx: &str, ev: Value) {
        let uid = ev.pointer("/metadata/uid").and_then(|u| u.as_str()).unwrap_or_default().to_string();
        if uid.is_empty() {
            return;
        }
        let c = self.cluster(ctx);
        if !c.warnings.insert(uid.clone()) {
            return;
        }
        let s = |p: &str| ev.pointer(p).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let obj_kind = s("/involvedObject/kind");
        let kind = crate::kinds::KINDS.iter().find(|k| k.kind == obj_kind).map(|k| k.name.to_string()).unwrap_or_else(|| obj_kind.to_lowercase());
        let when = ["/lastTimestamp", "/eventTime", "/metadata/creationTimestamp"]
            .iter()
            .find_map(|p| ev.pointer(p).and_then(|v| v.as_str()).and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()))
            .map(|t| t.timestamp_millis())
            .unwrap_or_else(now_ms);
        let e = Entry {
            t: when,
            op: Op::Warning,
            kind,
            ns: s("/involvedObject/namespace"),
            name: s("/involvedObject/name"),
            summary: format!("{}: {}", s("/reason"), s("/message").trim()),
            by: None,
            action: None,
            obj: None,
            prev: None,
            uid: Some(uid),
        };
        self.write(ctx, e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dep(image: &str, replicas: i64, env: Value) -> Value {
        json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": {"name": "web", "namespace": "shop", "resourceVersion": "5", "uid": "u1",
                "annotations": {"deployment.kubernetes.io/revision": "3"},
                "managedFields": [
                    {"manager": "kube-controller-manager", "operation": "Update", "subresource": "status", "time": "2026-12-18T10:00:00Z"},
                    {"manager": "kubectl-edit", "operation": "Update", "time": "2026-12-18T09:00:00Z"}
                ]},
            "spec": {"replicas": replicas, "template": {"spec": {"containers": [{"name": "web", "image": image, "env": env}]}}},
            "status": {"readyReplicas": 1}
        })
    }

    #[test]
    fn clean_drops_server_fields() {
        let c = clean("deployments", &dep("nginx:1.27", 2, json!([])));
        assert!(c.get("status").is_none());
        let m = &c["metadata"];
        assert!(m.get("resourceVersion").is_none() && m.get("uid").is_none() && m.get("managedFields").is_none());
        assert!(m.get("annotations").is_none());
        assert_eq!(c["kind"], "Deployment");
    }

    #[test]
    fn status_only_updates_are_equal_when_clean() {
        let a = dep("nginx:1.27", 2, json!([]));
        let mut b = a.clone();
        b["status"]["readyReplicas"] = json!(2);
        b["metadata"]["resourceVersion"] = json!("6");
        assert_eq!(clean("deployments", &a), clean("deployments", &b));
    }

    #[test]
    fn summaries() {
        let a = clean("deployments", &dep("nginx:1.27", 2, json!([])));
        let b = clean("deployments", &dep("nginx:1.28", 3, json!([{"name": "A", "value": "1"}])));
        assert_eq!(summarize("deployments", &a, &b), "replicas 2 to 3, image 1.27 to 1.28, 1 env var changed");
        let c1 = json!({"data": {"config.yaml": "a", "x": "1"}});
        let c2 = json!({"data": {"config.yaml": "b", "x": "1"}});
        assert_eq!(summarize("configmaps", &c1, &c2), "key config.yaml changed");
        let c3 = json!({"data": {"y": "1"}});
        assert_eq!(summarize("configmaps", &c1, &c3), "3 keys changed");
        let s1 = json!({"spec": {"ports": [{"port": 80}]}});
        let s2 = json!({"spec": {"ports": [{"port": 81}]}});
        assert_eq!(summarize("services", &s1, &s2), "spec.ports changed");
        let n1 = json!({"spec": {}});
        let n2 = json!({"spec": {"unschedulable": true}});
        assert_eq!(summarize("nodes", &n1, &n2), "cordoned");
    }

    #[test]
    fn image_registry_change_shows_whole_ref() {
        assert_eq!(image_change("a/web:1", "b/web:1"), "image a/web:1 to b/web:1");
        assert_eq!(image_change("localhost:5000/web", "localhost:5000/web:2"), "image latest to 2");
    }

    #[test]
    fn secrets_never_keep_values() {
        let s = json!({"metadata": {"name": "db"}, "data": {"colour": "Ymx1ZQ=="}, "stringData": {"mode": "fast"}});
        let c = clean("secrets", &s);
        let text = c.to_string();
        assert!(!text.contains("Ymx1ZQ==") && !text.contains("fast"));
        assert_ne!(c["data"]["colour"], s["data"]["colour"]);
        let mut s2 = s.clone();
        s2["data"]["colour"] = json!("cmVk");
        assert_eq!(summarize("secrets", &c, &clean("secrets", &s2)), "key colour changed");
    }

    #[test]
    fn hash_ignores_key_order() {
        let a: Value = serde_json::from_str(r#"{"a":1,"b":{"c":2,"d":3}}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"b":{"d":3,"c":2},"a":1}"#).unwrap();
        assert_eq!(hash_of(&a), hash_of(&b));
    }

    #[test]
    fn field_manager_skips_status_writers() {
        assert_eq!(field_manager(&dep("x", 1, json!([]))).as_deref(), Some("kubectl"));
    }

    fn recorder() -> (Recorder, String) {
        let root = std::env::temp_dir().join(format!("rigel-rec-{}", rand::random::<u64>()));
        (Recorder::new(root), format!("ctx-{}", rand::random::<u64>()))
    }

    fn rows(r: &Recorder, ctx: &str) -> Vec<Row> {
        r.store(ctx).load_index()
    }

    #[test]
    fn records_changes_creates_and_deletes() {
        let (mut r, ctx) = recorder();
        r.snapshot(&ctx, "deployments", vec![dep("nginx:1.27", 2, json!([]))]);
        // Status churn: nothing.
        let mut churn = dep("nginx:1.27", 2, json!([]));
        churn["status"]["readyReplicas"] = json!(2);
        r.apply(&ctx, "deployments", churn);
        assert!(rows(&r, &ctx).is_empty());
        r.apply(&ctx, "deployments", dep("nginx:1.28", 2, json!([])));
        let idx = rows(&r, &ctx);
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].summary, "image 1.27 to 1.28");
        assert_eq!(idx[0].by.as_deref(), Some("kubectl"));
        let e = r.store(&ctx).read(&idx[0]).unwrap();
        // The first change keeps the version before it.
        assert_eq!(e.prev.unwrap()["spec"]["template"]["spec"]["containers"][0]["image"], "nginx:1.27");
        r.delete(&ctx, "deployments", dep("nginx:1.28", 2, json!([])));
        let idx = rows(&r, &ctx);
        assert_eq!(idx[1].op, Op::Deleted);
        assert!(r.store(&ctx).read(&idx[1]).unwrap().obj.is_some());
    }

    #[test]
    fn rigel_writes_are_credited() {
        let (mut r, ctx) = recorder();
        r.snapshot(&ctx, "deployments", vec![dep("nginx:1.27", 2, json!([]))]);
        r.handle(Msg::RigelWrite { ctx: ctx.clone(), title: "Scale web to 3".into(), ns: Some("shop".into()), names: vec!["web".into()], deletes: false, at: now_ms() });
        r.apply(&ctx, "deployments", dep("nginx:1.27", 3, json!([])));
        let idx = rows(&r, &ctx);
        assert_eq!(idx[0].by.as_deref(), Some("Rigel"));
        assert_eq!(idx[0].action.as_deref(), Some("Scale web to 3"));
    }

    #[test]
    fn changes_while_closed_are_caught_at_launch() {
        let (mut r, ctx) = recorder();
        let cm = |name: &str, v: &str| json!({"metadata": {"name": name, "namespace": "a"}, "data": {"k": v}});
        r.snapshot(&ctx, "configmaps", vec![cm("one", "1"), cm("two", "1")]);
        r.beat(now_ms());
        // A new run: a fresh recorder over the same files.
        let mut r2 = Recorder::new(r.root.clone());
        r2.snapshot(&ctx, "configmaps", vec![cm("one", "2"), cm("three", "1")]);
        let idx = rows(&r2, &ctx);
        let ops: Vec<(Op, &str)> = idx.iter().map(|r| (r.op, r.name.as_str())).collect();
        assert!(ops.contains(&(Op::ChangedWhileClosed, "one")));
        assert!(ops.contains(&(Op::CreatedWhileClosed, "three")));
        assert!(ops.contains(&(Op::DeletedWhileClosed, "two")));
    }

    #[test]
    fn closed_changes_diff_against_the_stored_version() {
        let (mut r, ctx) = recorder();
        let cm = |v: &str| json!({"metadata": {"name": "one", "namespace": "a"}, "data": {"k": v}});
        r.snapshot(&ctx, "configmaps", vec![cm("1")]);
        r.apply(&ctx, "configmaps", cm("2"));
        r.beat(now_ms());
        let mut r2 = Recorder::new(r.root.clone());
        r2.snapshot(&ctx, "configmaps", vec![cm("3")]);
        let idx = rows(&r2, &ctx);
        assert_eq!(idx.last().unwrap().summary, "key k changed while Rigel was closed");
        // Same as stored: no row, whatever the saved hash said.
        r2.beat(now_ms());
        let mut st = r2.store(&ctx).load_state().unwrap();
        st.insert(state_key("configmaps", "a", "one"), "stale".into());
        r2.store(&ctx).save_state(&st);
        let mut r3 = Recorder::new(r.root.clone());
        r3.snapshot(&ctx, "configmaps", vec![cm("3")]);
        assert_eq!(rows(&r3, &ctx).len(), idx.len());
    }

    #[test]
    fn changes_just_before_quitting_arent_found_again() {
        let (mut r, ctx) = recorder();
        let cm = |name: &str| json!({"metadata": {"name": name, "namespace": "a"}, "data": {"k": "1"}});
        r.snapshot(&ctx, "configmaps", vec![cm("one")]);
        r.beat(now_ms());
        // Saved state still has "one" and lacks "two": both happened after the last beat.
        r.delete(&ctx, "configmaps", cm("one"));
        r.apply(&ctx, "configmaps", cm("two"));
        let before = rows(&r, &ctx).len();
        let mut r2 = Recorder::new(r.root.clone());
        r2.snapshot(&ctx, "configmaps", vec![cm("two")]);
        assert_eq!(rows(&r2, &ctx).len(), before);
    }

    #[test]
    fn bookkeeping_and_hidden_objects_arent_recorded() {
        let (mut r, ctx) = recorder();
        let cm = |name: &str, v: &str| json!({"metadata": {"name": name, "namespace": "a"}, "data": {"k": v}});
        r.snapshot(&ctx, "configmaps", vec![cm("assistant-state", "1"), cm("app", "1")]);
        r.apply(&ctx, "configmaps", cm("assistant-state", "2"));
        r.apply(&ctx, "configmaps", cm("app", "2"));
        let names: Vec<String> = rows(&r, &ctx).into_iter().map(|r| r.name).collect();
        assert_eq!(names, vec!["app"]);
        let p = Prefs { hidden: vec![state_key("configmaps", "a", "app")], ..Prefs::default() };
        assert!(is_hidden_in(&p, "configmaps", "a", "app"));
        assert!(!is_hidden_in(&p, "configmaps", "b", "app"));
        assert!(is_hidden_in(&Prefs::default(), "configmaps", "rigel", "assistant-backups"));
    }

    #[test]
    fn resync_catches_missed_deletes() {
        let (mut r, ctx) = recorder();
        let cm = |name: &str| json!({"metadata": {"name": name, "namespace": "a"}, "data": {}});
        r.snapshot(&ctx, "configmaps", vec![cm("one"), cm("two")]);
        r.snapshot(&ctx, "configmaps", vec![cm("one")]);
        let idx = rows(&r, &ctx);
        assert_eq!(idx.len(), 1);
        assert_eq!((idx[0].op, idx[0].name.as_str()), (Op::Deleted, "two"));
    }

    #[test]
    fn warnings_kept_once() {
        let (mut r, ctx) = recorder();
        let ev = json!({"type": "Warning", "reason": "BackOff", "message": "Back-off restarting",
            "metadata": {"uid": "e1", "name": "web.1", "namespace": "shop"},
            "involvedObject": {"kind": "Pod", "name": "web-abc", "namespace": "shop"},
            "lastTimestamp": "2026-12-18T10:00:00Z"});
        r.event(&ctx, ev.clone());
        r.event(&ctx, ev);
        let idx = rows(&r, &ctx);
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].kind, "pods");
        assert_eq!(idx[0].summary, "BackOff: Back-off restarting");
    }
}
