//! The recorder's state for one cluster: hand it every object of a recorded
//! kind (snapshots, applies, deletes) and every Warning event, and it keeps
//! what changed in its store (store.rs) with a one-line summary and who made
//! it. It also keeps the index of every stored entry in memory, which the
//! server hands out.
//!
//! Secrets never reach the disk: their values are replaced by hashes first, so
//! the timeline can say which keys changed, but a Secret can't be restored.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::record::{clean, field_manager, hash_of, is_bookkeeping, summarize};
use crate::store::{ClusterStore, Entry, Op, Row, parse_state_key, state_key};

/// How long after Rigel says it's about to change an object the change is
/// credited to it.
pub const INTENT_WINDOW_MS: i64 = 2 * 60 * 1000;

/// Rigel is about to change these objects: credit changes to them in the next
/// two minutes to it, and to the person running it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Intent {
    pub title: String,
    #[serde(default)]
    pub ns: Option<String>,
    pub names: Vec<String>,
    #[serde(default)]
    pub deletes: bool,
    /// Who is running Rigel, as their kubeconfig names them.
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub at: i64,
}

pub fn key_of(v: &Value) -> (String, String) {
    let s = |p: &str| v.pointer(p).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    (s("/metadata/namespace"), s("/metadata/name"))
}

pub struct Engine {
    store: ClusterStore,
    /// kind -> (ns, name) -> cleaned object, for kinds whose snapshot has arrived.
    seen: HashMap<String, HashMap<(String, String), Value>>,
    /// Hashes as saved at the last run, until each kind's first snapshot.
    saved: Option<BTreeMap<String, String>>,
    state_dirty: bool,
    warnings: HashSet<String>,
    intents: Vec<Intent>,
    /// The newest stored row with an object, per (kind, ns, name).
    last: HashMap<(String, String, String), Row>,
    /// Every stored row, oldest first.
    pub rows: Vec<Row>,
    /// Bumped when rows are removed (prune, clear), so readers start over.
    pub epoch: u64,
    pub coverage: Vec<(i64, i64)>,
}

impl Engine {
    pub fn new(dir: PathBuf, now: i64) -> Engine {
        let store = ClusterStore::new(dir);
        let saved = store.load_state();
        let coverage = store.beat(now);
        let rows = store.load_index();
        let mut e = Engine {
            store,
            seen: HashMap::new(),
            saved,
            state_dirty: false,
            warnings: HashSet::new(),
            intents: Vec::new(),
            last: HashMap::new(),
            rows: Vec::new(),
            epoch: now as u64,
            coverage,
        };
        for r in rows {
            e.index(r);
        }
        e
    }

    fn index(&mut self, r: Row) {
        if let Some(u) = &r.uid {
            self.warnings.insert(u.clone());
        }
        if r.has_obj {
            self.last.insert((r.kind.clone(), r.ns.clone(), r.name.clone()), r.clone());
        }
        self.rows.push(r);
    }

    pub fn read(&self, row: &Row) -> Option<Entry> {
        self.store.read(row)
    }

    /// Read the entry stored in `day` at `offset`.
    pub fn read_at(&self, day: &str, offset: u64) -> Option<Entry> {
        let row = self.rows.iter().find(|r| r.day == day && r.offset == offset)?;
        self.store.read(row)
    }

    /// Once a minute: extend the coverage and save the object hashes.
    pub fn beat(&mut self, now: i64) {
        self.coverage = self.store.beat(now);
        if self.state_dirty {
            self.state_dirty = false;
            let mut state = self.saved.clone().unwrap_or_default();
            for (kind, objs) in &self.seen {
                state.retain(|k, _| parse_state_key(k).is_some_and(|(kk, _, _)| kk != kind));
                for ((ns, name), v) in objs {
                    state.insert(state_key(kind, ns, name), hash_of(v));
                }
            }
            self.store.save_state(&state);
        }
    }

    /// Drop days older than `days`.
    pub fn prune(&mut self, days: u32, now: i64) {
        if self.store.prune(days, now) {
            let rows = self.store.load_index();
            self.rows.clear();
            self.last.clear();
            for r in rows {
                self.index(r);
            }
            self.coverage = self.store.coverage();
            self.epoch += 1;
        }
    }

    pub fn intent(&mut self, mut i: Intent, now: i64) {
        i.at = now;
        self.intents.retain(|p| now - p.at < INTENT_WINDOW_MS);
        self.intents.push(i);
    }

    /// Who made a change seen now: the person running Rigel, if Rigel said it
    /// was about to change this object; else the field manager.
    fn attribute(&mut self, ns: &str, name: &str, deleted: bool, raw: Option<&Value>, now: i64) -> (Option<String>, Option<String>) {
        self.intents.retain(|p| now - p.at < INTENT_WINDOW_MS);
        let hit = self.intents.iter().rposition(|p| p.deletes == deleted && p.names.iter().any(|n| n == name) && p.ns.as_deref().is_none_or(|n| n.is_empty() || n == ns));
        if let Some(i) = hit {
            let p = &self.intents[i];
            let by = match &p.user {
                Some(u) if !u.is_empty() => format!("{u} via Rigel"),
                _ => "Rigel".into(),
            };
            return (Some(by), Some(p.title.clone()));
        }
        (raw.and_then(field_manager), None)
    }

    fn last_version(&self, kind: &str, ns: &str, name: &str) -> Option<Value> {
        let row = self.last.get(&(kind.to_string(), ns.to_string(), name.to_string()))?;
        self.store.read(row)?.obj
    }

    fn write(&mut self, e: Entry) {
        if let Ok(row) = self.store.append(&e) {
            self.index(row);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record(&mut self, kind: &str, op: Op, ns: &str, name: &str, before: Option<&Value>, after: Option<Value>, raw: Option<&Value>, now: i64) {
        if is_bookkeeping(kind, name) {
            return;
        }
        let key = (kind.to_string(), ns.to_string(), name.to_string());
        let has_version = self.last.contains_key(&key);
        let last_deleted = self.last.get(&key).is_some_and(|r| r.op.is_delete());
        // Changed while the recorder was down: diff against the newest stored
        // version, and drop the row if nothing really changed. The saved hashes
        // can lag the store by a minute, so skip what the store already has.
        if op == Op::DeletedWhileClosed && last_deleted {
            return;
        }
        let stored = if op.while_closed() { self.last_version(kind, ns, name) } else { None };
        if matches!(op, Op::ChangedWhileClosed | Op::CreatedWhileClosed) && !last_deleted && stored.is_some() && stored == after {
            return;
        }
        let stored = stored.filter(|_| op != Op::CreatedWhileClosed);
        let before = before.or(stored.as_ref());
        const OFF: &str = "while the recorder was offline";
        let summary = match (op, before, after.as_ref()) {
            (Op::ChangedWhileClosed, Some(b), Some(a)) => format!("{} {OFF}", summarize(kind, b, a)),
            (Op::Changed, Some(b), Some(a)) => summarize(kind, b, a),
            (Op::ChangedWhileClosed, _, _) => format!("changed {OFF}"),
            (Op::Created, ..) => "created".into(),
            (Op::CreatedWhileClosed, ..) => format!("created {OFF}"),
            (Op::Deleted, ..) => "deleted".into(),
            (Op::DeletedWhileClosed, ..) => format!("deleted {OFF}"),
            _ => "changed".into(),
        };
        let (by, action) = if op.while_closed() { (raw.and_then(field_manager), None) } else { self.attribute(ns, name, op.is_delete(), raw, now) };
        let prev = match (op, before) {
            (Op::Changed, Some(b)) if !has_version => Some(b.clone()),
            _ => None,
        };
        let obj = if op.is_delete() { before.cloned() } else { after };
        let e = Entry { t: now, op, kind: kind.into(), ns: ns.into(), name: name.into(), summary, by, action, obj, prev, uid: None, owner: None, via: None };
        self.write(e);
    }

    /// Every object of a kind, from a (re)list.
    pub fn snapshot(&mut self, kind: &str, items: Vec<Value>, now: i64) {
        let fresh: HashMap<(String, String), (Value, Value)> = items.into_iter().map(|raw| (key_of(&raw), (clean(kind, &raw), raw))).collect();
        let old = self.seen.get(kind).cloned();
        type Ev = (Op, String, String, Option<Value>, Option<Value>, Option<Value>);
        let mut events: Vec<Ev> = Vec::new();
        match old {
            // A relist on a live connection: compare against what was seen.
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
            // The first snapshot since start: compare against the saved hashes.
            None => {
                let saved = self.saved.as_ref();
                let had_kind = saved.is_some_and(|s| s.keys().any(|k| parse_state_key(k).is_some_and(|(kk, _, _)| kk == kind)));
                if let Some(saved) = saved.filter(|_| had_kind) {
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
        self.seen.insert(kind.to_string(), fresh.into_iter().map(|(k, (v, _))| (k, v)).collect());
        self.state_dirty = true;
        for (op, ns, name, before, after, raw) in events {
            self.record(kind, op, &ns, &name, before.as_ref(), after, raw.as_ref(), now);
        }
    }

    pub fn apply(&mut self, kind: &str, raw: Value, now: i64) {
        let (ns, name) = key_of(&raw);
        let v = clean(kind, &raw);
        // Before the kind's snapshot there's nothing to compare against.
        let Some(objs) = self.seen.get_mut(kind) else { return };
        let old = objs.insert((ns.clone(), name.clone()), v.clone());
        self.state_dirty = true;
        match old {
            None => self.record(kind, Op::Created, &ns, &name, None, Some(v), Some(&raw), now),
            Some(o) if o != v => self.record(kind, Op::Changed, &ns, &name, Some(&o), Some(v), Some(&raw), now),
            _ => {}
        }
    }

    pub fn delete(&mut self, kind: &str, raw: Value, now: i64) {
        let (ns, name) = key_of(&raw);
        let Some(objs) = self.seen.get_mut(kind) else { return };
        let old = objs.remove(&(ns.clone(), name.clone())).unwrap_or_else(|| clean(kind, &raw));
        self.state_dirty = true;
        self.record(kind, Op::Deleted, &ns, &name, Some(&old), None, None, now);
    }

    /// Whether a Warning event is already stored.
    pub fn has_warning(&self, uid: &str) -> bool {
        self.warnings.contains(uid)
    }

    /// A Warning event. `owner` and `via`: for a Pod, the workload that owns
    /// it and the ReplicaSet in between.
    pub fn event(&mut self, ev: &Value, owner: Option<String>, via: Option<String>, now: i64) {
        let s = |p: &str| ev.pointer(p).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let uid = s("/metadata/uid");
        if uid.is_empty() || s("/type") != "Warning" || !self.warnings.insert(uid.clone()) {
            return;
        }
        let obj_kind = s("/involvedObject/kind");
        let kind = event_kind(&obj_kind);
        let when = ["/lastTimestamp", "/eventTime", "/metadata/creationTimestamp"]
            .iter()
            .find_map(|p| ev.pointer(p).and_then(|v| v.as_str()).and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()))
            .map(|t| t.timestamp_millis())
            .unwrap_or(now);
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
            owner,
            via,
        };
        if let Ok(row) = self.store.append(&e) {
            self.rows.push(row);
        }
    }
}

/// The plural store name for an event's involvedObject.kind ("Pod" -> "pods").
pub fn event_kind(kind: &str) -> String {
    if let Some(k) = crate::record::KINDS.iter().find(|k| k.kind == kind) {
        return k.name.to_string();
    }
    let l = kind.to_lowercase();
    match l.as_str() {
        "" => String::new(),
        s if s.ends_with('s') => format!("{s}es"),
        s if s.ends_with('y') => format!("{}ies", &s[..s.len() - 1]),
        s => format!("{s}s"),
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

    fn now_ms() -> i64 {
        chrono::Utc::now().timestamp_millis()
    }

    fn tmp() -> PathBuf {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!("rigel-rec-{}-{n}", std::process::id()))
    }

    fn recorder() -> (Engine, PathBuf) {
        let root = tmp();
        (Engine::new(root.clone(), now_ms()), root)
    }

    fn rows(r: &Engine) -> Vec<Row> {
        r.rows.clone()
    }

    #[test]
    fn records_changes_creates_and_deletes() {
        let (mut r, root) = recorder();
        let _ = &root;
        r.snapshot("deployments", vec![dep("nginx:1.27", 2, json!([]))], now_ms());
        // Status churn: nothing.
        let mut churn = dep("nginx:1.27", 2, json!([]));
        churn["status"]["readyReplicas"] = json!(2);
        r.apply("deployments", churn, now_ms());
        assert!(rows(&r).is_empty());
        r.apply("deployments", dep("nginx:1.28", 2, json!([])), now_ms());
        let idx = rows(&r);
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].summary, "image 1.27 to 1.28");
        assert_eq!(idx[0].by.as_deref(), Some("kubectl"));
        let e = r.read(&idx[0]).unwrap();
        // The first change keeps the version before it.
        assert_eq!(e.prev.unwrap()["spec"]["template"]["spec"]["containers"][0]["image"], "nginx:1.27");
        r.delete("deployments", dep("nginx:1.28", 2, json!([])), now_ms());
        let idx = rows(&r);
        assert_eq!(idx[1].op, Op::Deleted);
        assert!(r.read(&idx[1]).unwrap().obj.is_some());
    }

    #[test]
    fn rigel_writes_are_credited() {
        let (mut r, root) = recorder();
        let _ = &root;
        r.snapshot("deployments", vec![dep("nginx:1.27", 2, json!([]))], now_ms());
        r.intent(Intent { title: "Scale web to 3".into(), ns: Some("shop".into()), names: vec!["web".into()], deletes: false, user: Some("sam".into()), at: 0 }, now_ms());
        r.apply("deployments", dep("nginx:1.27", 3, json!([])), now_ms());
        let idx = rows(&r);
        assert_eq!(idx[0].by.as_deref(), Some("sam via Rigel"));
        assert_eq!(idx[0].action.as_deref(), Some("Scale web to 3"));
    }

    #[test]
    fn changes_while_closed_are_caught_at_launch() {
        let (mut r, root) = recorder();
        let _ = &root;
        let cm = |name: &str, v: &str| json!({"metadata": {"name": name, "namespace": "a"}, "data": {"k": v}});
        r.snapshot("configmaps", vec![cm("one", "1"), cm("two", "1")], now_ms());
        r.beat(now_ms());
        // A new run: a fresh recorder over the same files.
        let mut r2 = Engine::new(root.clone(), now_ms());
        r2.snapshot("configmaps", vec![cm("one", "2"), cm("three", "1")], now_ms());
        let idx = rows(&r2);
        let ops: Vec<(Op, &str)> = idx.iter().map(|r| (r.op, r.name.as_str())).collect();
        assert!(ops.contains(&(Op::ChangedWhileClosed, "one")));
        assert!(ops.contains(&(Op::CreatedWhileClosed, "three")));
        assert!(ops.contains(&(Op::DeletedWhileClosed, "two")));
    }

    #[test]
    fn closed_changes_diff_against_the_stored_version() {
        let (mut r, root) = recorder();
        let _ = &root;
        let cm = |v: &str| json!({"metadata": {"name": "one", "namespace": "a"}, "data": {"k": v}});
        r.snapshot("configmaps", vec![cm("1")], now_ms());
        r.apply("configmaps", cm("2"), now_ms());
        r.beat(now_ms());
        let mut r2 = Engine::new(root.clone(), now_ms());
        r2.snapshot("configmaps", vec![cm("3")], now_ms());
        let idx = rows(&r2);
        assert_eq!(idx.last().unwrap().summary, "key k changed while the recorder was offline");
        // Same as stored: no row, whatever the saved hash said.
        r2.beat(now_ms());
        let store = ClusterStore::new(root.clone());
        let mut st = store.load_state().unwrap();
        st.insert(state_key("configmaps", "a", "one"), "stale".into());
        store.save_state(&st);
        let mut r3 = Engine::new(root.clone(), now_ms());
        r3.snapshot("configmaps", vec![cm("3")], now_ms());
        assert_eq!(rows(&r3).len(), idx.len());
    }

    #[test]
    fn changes_just_before_quitting_arent_found_again() {
        let (mut r, root) = recorder();
        let _ = &root;
        let cm = |name: &str| json!({"metadata": {"name": name, "namespace": "a"}, "data": {"k": "1"}});
        r.snapshot("configmaps", vec![cm("one")], now_ms());
        r.beat(now_ms());
        // Saved state still has "one" and lacks "two": both happened after the last beat.
        r.delete("configmaps", cm("one"), now_ms());
        r.apply("configmaps", cm("two"), now_ms());
        let before = rows(&r).len();
        let mut r2 = Engine::new(root.clone(), now_ms());
        r2.snapshot("configmaps", vec![cm("two")], now_ms());
        assert_eq!(rows(&r2).len(), before);
    }

    #[test]
    fn bookkeeping_isnt_recorded() {
        let (mut r, root) = recorder();
        let _ = &root;
        let cm = |name: &str, v: &str| json!({"metadata": {"name": name, "namespace": "a"}, "data": {"k": v}});
        r.snapshot("configmaps", vec![cm("assistant-state", "1"), cm("app", "1")], now_ms());
        r.apply("configmaps", cm("assistant-state", "2"), now_ms());
        r.apply("configmaps", cm("app", "2"), now_ms());
        let names: Vec<String> = rows(&r).into_iter().map(|r| r.name).collect();
        assert_eq!(names, vec!["app"]);
    }

    #[test]
    fn resync_catches_missed_deletes() {
        let (mut r, root) = recorder();
        let _ = &root;
        let cm = |name: &str| json!({"metadata": {"name": name, "namespace": "a"}, "data": {}});
        r.snapshot("configmaps", vec![cm("one"), cm("two")], now_ms());
        r.snapshot("configmaps", vec![cm("one")], now_ms());
        let idx = rows(&r);
        assert_eq!(idx.len(), 1);
        assert_eq!((idx[0].op, idx[0].name.as_str()), (Op::Deleted, "two"));
    }

    #[test]
    fn warnings_kept_once() {
        let (mut r, root) = recorder();
        let _ = &root;
        let ev = json!({"type": "Warning", "reason": "BackOff", "message": "Back-off restarting",
            "metadata": {"uid": "e1", "name": "web.1", "namespace": "shop"},
            "involvedObject": {"kind": "Pod", "name": "web-abc", "namespace": "shop"},
            "lastTimestamp": "2026-12-18T10:00:00Z"});
        r.event(&ev, None, None, now_ms());
        r.event(&ev, None, None, now_ms());
        let idx = rows(&r);
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].kind, "pods");
        assert_eq!(idx[0].summary, "BackOff: Back-off restarting");
    }
}
