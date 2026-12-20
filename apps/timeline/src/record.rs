//! What the recorder keeps of an object and how it describes a change: the
//! recorded kinds, cleaning, hashing, attribution and one-line summaries.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// A recorded kind: its plural name (as Rigel's stores call it), API group,
/// version and Kind.
#[derive(Clone, Copy, Debug)]
pub struct RecordedKind {
    pub name: &'static str,
    pub group: &'static str,
    pub version: &'static str,
    pub kind: &'static str,
    pub namespaced: bool,
}

impl RecordedKind {
    pub fn api_version(&self) -> String {
        if self.group.is_empty() { self.version.to_string() } else { format!("{}/{}", self.group, self.version) }
    }
}

const fn k(name: &'static str, group: &'static str, version: &'static str, kind: &'static str, namespaced: bool) -> RecordedKind {
    RecordedKind { name, group, version, kind, namespaced }
}

/// Kinds whose spec changes are recorded. Pods, ReplicaSets and Endpoints are
/// left out: they churn, and their owners' changes and events tell their story.
pub const KINDS: [RecordedKind; 12] = [
    k("deployments", "apps", "v1", "Deployment", true),
    k("statefulsets", "apps", "v1", "StatefulSet", true),
    k("daemonsets", "apps", "v1", "DaemonSet", true),
    k("cronjobs", "batch", "v1", "CronJob", true),
    k("services", "", "v1", "Service", true),
    k("ingresses", "networking.k8s.io", "v1", "Ingress", true),
    k("configmaps", "", "v1", "ConfigMap", true),
    k("secrets", "", "v1", "Secret", true),
    k("persistentvolumeclaims", "", "v1", "PersistentVolumeClaim", true),
    k("horizontalpodautoscalers", "autoscaling", "v2", "HorizontalPodAutoscaler", true),
    k("namespaces", "", "v1", "Namespace", false),
    k("nodes", "", "v1", "Node", false),
];

pub const RECORDED: [&str; 12] = {
    let mut out = [""; 12];
    let mut i = 0;
    while i < 12 {
        out[i] = KINDS[i].name;
        i += 1;
    }
    out
};

pub fn recorded(kind: &str) -> bool {
    RECORDED.contains(&kind)
}

pub fn kind_of(name: &str) -> Option<&'static RecordedKind> {
    KINDS.iter().find(|k| k.name == name)
}

/// The in-cluster assistant's own bookkeeping (its state and backups
/// ConfigMaps): rewritten as it works, and not a change to the cluster.
const BOOKKEEPING: [&str; 2] = ["assistant-state", "assistant-backups"];

pub fn is_bookkeeping(kind: &str, name: &str) -> bool {
    kind == "configmaps" && BOOKKEEPING.contains(&name)
}

// ---------------------------------------------------------------- cleaning

/// The object as it would be applied: `clean::clean` (status and server-set
/// fields gone, Secret values hashed, keys sorted), plus apiVersion and kind
/// filled in (list items come without them) and old-style leader-election
/// annotations dropped, since they're rewritten every few seconds.
pub fn clean(kind: &str, v: &Value) -> Value {
    let mut v = crate::clean::clean(kind, v);
    let Some(o) = v.as_object_mut() else { return v };
    if let Some(k) = kind_of(kind) {
        o.insert("apiVersion".into(), Value::String(k.api_version()));
        o.insert("kind".into(), Value::String(k.kind.into()));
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

}
