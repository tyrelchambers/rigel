//! What a resource is wired to, grouped by kind: a port of
//! apps/web/src/lib/relatedResources.ts (computeRelated, relatedKindsFor),
//! read from the watched objects. Drawers show it as "Related resources"
//! (ResourceSections.tsx RelatedSection) and use single groups (an
//! ingress's TLS secrets, a pod's node) for their own sections.

use serde_json::Value;

use crate::list_parity::selector_matches;
use crate::model::Key;
use crate::store::Store;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Ok,
    Warn,
    /// Referenced by name but absent from a loaded list.
    Missing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ref {
    /// Store kind (plural), e.g. "pods", "configmaps".
    pub kind: &'static str,
    pub name: String,
    /// Empty for cluster-scoped kinds.
    pub namespace: String,
    pub status: Status,
    /// Pods only: the node it runs on.
    pub node: Option<String>,
}

impl Ref {
    pub fn key(&self) -> Key {
        (self.namespace.clone(), self.name.clone())
    }
}

#[derive(Clone, Debug)]
pub struct Group {
    pub kind: &'static str,
    pub label: &'static str,
    pub singular: &'static str,
    pub items: Vec<Ref>,
}

fn meta(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "pods" => ("Pods", "Pod"),
        "services" => ("Services", "Service"),
        "configmaps" => ("ConfigMaps", "ConfigMap"),
        "secrets" => ("Secrets", "Secret"),
        "persistentvolumeclaims" => ("PVCs", "PVC"),
        "deployments" => ("Deployment", "Deployment"),
        "statefulsets" => ("StatefulSet", "StatefulSet"),
        "daemonsets" => ("DaemonSet", "DaemonSet"),
        "jobs" => ("Jobs", "Job"),
        "ingresses" => ("Ingresses", "Ingress"),
        "nodes" => ("Node", "Node"),
        _ => ("Other", "Other"),
    }
}

const WORKLOADS: [&str; 3] = ["deployments", "statefulsets", "daemonsets"];

/// The kinds a source kind's groups read (relatedKindsFor), to keep watched.
pub fn kinds_for(source_kind: &str) -> &'static [&'static str] {
    match source_kind {
        "deployments" | "statefulsets" | "daemonsets" => &["pods", "services", "ingresses", "configmaps", "secrets", "persistentvolumeclaims"],
        "pods" => &["deployments", "statefulsets", "daemonsets", "services", "configmaps", "secrets", "persistentvolumeclaims", "nodes"],
        "ingresses" => &["services", "pods", "secrets"],
        "services" => &["pods", "ingresses"],
        "jobs" => &["pods", "configmaps", "secrets", "persistentvolumeclaims"],
        "cronjobs" => &["jobs"],
        _ => &[],
    }
}

fn objects<'a>(store: &'a Store, kind: &str) -> Box<dyn Iterator<Item = &'a Value> + 'a> {
    match kind {
        "pods" => Box::new(store.pods.values().map(|p| &*p.raw)),
        "deployments" => Box::new(store.deployments.values().map(|d| &*d.raw)),
        "nodes" => Box::new(store.nodes.values().map(|n| &*n.raw)),
        k => Box::new(store.raw.get(k).into_iter().flat_map(|m| m.values())),
    }
}

fn get<'a>(store: &'a Store, kind: &str, key: &Key) -> Option<&'a Value> {
    match kind {
        "pods" => store.pods.get(key).map(|p| &*p.raw),
        "deployments" => store.deployments.get(key).map(|d| &*d.raw),
        "nodes" => store.nodes.get(key).map(|n| &*n.raw),
        k => store.raw.get(k)?.get(key),
    }
}

fn loaded(store: &Store, kind: &str) -> bool {
    store.status.get(kind).is_some_and(|s| s == "live")
}

fn s<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    path.iter().fold(v, |v, k| &v[*k]).as_str().unwrap_or("")
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn ns_of(v: &Value) -> &str {
    Some(s(v, &["metadata", "namespace"])).filter(|n| !n.is_empty()).unwrap_or("default")
}

fn same_ns(o: &Value, n: &str) -> bool {
    ns_of(o) == n
}

fn of_obj(kind: &'static str, o: &Value, status: Status) -> Ref {
    Ref { kind, name: s(o, &["metadata", "name"]).into(), namespace: s(o, &["metadata", "namespace"]).into(), status, node: None }
}

fn pod_status(p: &Value) -> Status {
    let cs = arr(&p["status"]["containerStatuses"]);
    let ready = !cs.is_empty() && cs.iter().all(|c| c["ready"] == true);
    if s(p, &["status", "phase"]) == "Running" && ready { Status::Ok } else { Status::Warn }
}

fn pod_ref(p: &Value) -> Ref {
    let node = Some(s(p, &["spec", "nodeName"])).filter(|n| !n.is_empty()).map(str::to_string);
    Ref { node, ..of_obj("pods", p, pod_status(p)) }
}

/// ConfigMaps, Secrets and PVCs a pod spec names (podRefs).
pub fn pod_refs(spec: &Value) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (mut cms, mut secs, mut pvcs): (Vec<String>, Vec<String>, Vec<String>) = Default::default();
    let add = |list: &mut Vec<String>, v: &Value| {
        if let Some(n) = v.as_str().filter(|n| !n.is_empty()) {
            if !list.iter().any(|x| x == n) {
                list.push(n.to_string());
            }
        }
    };
    for c in arr(&spec["containers"]).iter().chain(arr(&spec["initContainers"])) {
        for ef in arr(&c["envFrom"]) {
            add(&mut cms, &ef["configMapRef"]["name"]);
            add(&mut secs, &ef["secretRef"]["name"]);
        }
        for e in arr(&c["env"]) {
            add(&mut cms, &e["valueFrom"]["configMapKeyRef"]["name"]);
            add(&mut secs, &e["valueFrom"]["secretKeyRef"]["name"]);
        }
    }
    for v in arr(&spec["volumes"]) {
        add(&mut cms, &v["configMap"]["name"]);
        add(&mut secs, &v["secret"]["secretName"]);
        add(&mut pvcs, &v["persistentVolumeClaim"]["claimName"]);
        for src in arr(&v["projected"]["sources"]) {
            add(&mut cms, &src["configMap"]["name"]);
            add(&mut secs, &src["secret"]["name"]);
        }
    }
    for ips in arr(&spec["imagePullSecrets"]) {
        add(&mut secs, &ips["name"]);
    }
    (cms, secs, pvcs)
}

/// Referenced names resolved against a list; a name is missing only once that list has loaded.
fn by_name(store: &Store, kind: &'static str, names: &[String], n: &str) -> Vec<Ref> {
    names
        .iter()
        .map(|name| match get(store, kind, &(n.to_string(), name.clone())) {
            Some(o) => of_obj(kind, o, Status::Ok),
            None => Ref {
                kind,
                name: name.clone(),
                namespace: n.to_string(),
                status: if loaded(store, kind) { Status::Missing } else { Status::Ok },
                node: None,
            },
        })
        .collect()
}

fn pods_for(store: &Store, selector: &Value, n: &str) -> Vec<Ref> {
    objects(store, "pods").filter(|p| same_ns(p, n) && selector_matches(selector, &p["metadata"]["labels"])).map(pod_ref).collect()
}

fn owned_by(child: &Value, uid: &Value) -> bool {
    uid.as_str().is_some_and(|u| !u.is_empty()) && arr(&child["metadata"]["ownerReferences"]).iter().any(|r| r["uid"] == *uid)
}

/// Whether an Ingress routes to `svc` (`backendServices`, both API shapes).
pub(crate) fn ingress_uses(ing: &Value, svc: &str) -> bool {
    arr(&ing["spec"]["rules"]).iter().flat_map(|r| arr(&r["http"]["paths"])).any(|p| s(p, &["backend", "service", "name"]) == svc || s(p, &["backend", "serviceName"]) == svc)
        || s(ing, &["spec", "defaultBackend", "service", "name"]) == svc
}

fn group(out: &mut Vec<Group>, kind: &'static str, items: Vec<Ref>) {
    if !items.is_empty() {
        let (label, singular) = meta(kind);
        out.push(Group { kind, label, singular, items });
    }
}

fn config_groups(out: &mut Vec<Group>, store: &Store, spec: &Value, n: &str) {
    let (cms, secs, pvcs) = pod_refs(spec);
    group(out, "configmaps", by_name(store, "configmaps", &cms, n));
    group(out, "secrets", by_name(store, "secrets", &secs, n));
    group(out, "persistentvolumeclaims", by_name(store, "persistentvolumeclaims", &pvcs, n));
}

/// computeRelated: the groups for an object of `source_kind` (a store kind).
pub fn groups(store: &Store, source_kind: &str, source: &Value) -> Vec<Group> {
    let n = ns_of(source);
    let mut out = Vec::new();
    match source_kind {
        "deployments" | "statefulsets" | "daemonsets" => {
            let tmpl = &source["spec"]["template"];
            group(&mut out, "pods", pods_for(store, &source["spec"]["selector"]["matchLabels"], n));
            let services: Vec<&Value> =
                objects(store, "services").filter(|svc| same_ns(svc, n) && selector_matches(&svc["spec"]["selector"], &tmpl["metadata"]["labels"])).collect();
            group(&mut out, "services", services.iter().map(|svc| of_obj("services", svc, Status::Ok)).collect());
            let ings = objects(store, "ingresses")
                .filter(|ing| same_ns(ing, n) && services.iter().any(|svc| ingress_uses(ing, s(svc, &["metadata", "name"]))))
                .map(|ing| of_obj("ingresses", ing, Status::Ok))
                .collect();
            group(&mut out, "ingresses", ings);
            config_groups(&mut out, store, &tmpl["spec"], n);
        }
        "pods" => {
            let labels = &source["metadata"]["labels"];
            for wk in WORKLOADS {
                let items = objects(store, wk).filter(|w| same_ns(w, n) && selector_matches(&w["spec"]["selector"]["matchLabels"], labels)).map(|w| of_obj(wk, w, Status::Ok)).collect();
                group(&mut out, wk, items);
            }
            let svcs = objects(store, "services").filter(|svc| same_ns(svc, n) && selector_matches(&svc["spec"]["selector"], labels)).map(|svc| of_obj("services", svc, Status::Ok)).collect();
            group(&mut out, "services", svcs);
            config_groups(&mut out, store, &source["spec"], n);
            let node = s(source, &["spec", "nodeName"]);
            if !node.is_empty() {
                let r = match get(store, "nodes", &(String::new(), node.to_string())) {
                    Some(o) => of_obj("nodes", o, Status::Ok),
                    None => Ref { kind: "nodes", name: node.into(), namespace: String::new(), status: Status::Ok, node: None },
                };
                group(&mut out, "nodes", vec![r]);
            }
        }
        "ingresses" => {
            let mut names: Vec<&str> = arr(&source["spec"]["rules"]).iter().flat_map(|r| arr(&r["http"]["paths"])).map(|p| s(p, &["backend", "service", "name"])).collect();
            names.push(s(source, &["spec", "defaultBackend", "service", "name"]));
            names.retain(|x| !x.is_empty());
            let svcs: Vec<&Value> = objects(store, "services").filter(|svc| same_ns(svc, n) && names.contains(&s(svc, &["metadata", "name"]))).collect();
            group(&mut out, "services", svcs.iter().map(|svc| of_obj("services", svc, Status::Ok)).collect());
            let mut pods: Vec<Ref> = Vec::new();
            for svc in &svcs {
                for p in pods_for(store, &svc["spec"]["selector"], n) {
                    if !pods.iter().any(|x| x.key() == p.key()) {
                        pods.push(p);
                    }
                }
            }
            group(&mut out, "pods", pods);
            let tls: Vec<String> = arr(&source["spec"]["tls"]).iter().map(|t| s(t, &["secretName"]).to_string()).filter(|x| !x.is_empty()).collect();
            group(&mut out, "secrets", by_name(store, "secrets", &tls, n));
        }
        "services" => {
            group(&mut out, "pods", pods_for(store, &source["spec"]["selector"], n));
            let name = s(source, &["metadata", "name"]);
            let ings = objects(store, "ingresses").filter(|ing| same_ns(ing, n) && ingress_uses(ing, name)).map(|ing| of_obj("ingresses", ing, Status::Ok)).collect();
            group(&mut out, "ingresses", ings);
        }
        "jobs" => {
            let uid = &source["metadata"]["uid"];
            group(&mut out, "pods", objects(store, "pods").filter(|p| same_ns(p, n) && owned_by(p, uid)).map(pod_ref).collect());
            config_groups(&mut out, store, &source["spec"]["template"]["spec"], n);
        }
        "cronjobs" => {
            let uid = &source["metadata"]["uid"];
            group(&mut out, "jobs", objects(store, "jobs").filter(|j| same_ns(j, n) && owned_by(j, uid)).map(|j| of_obj("jobs", j, Status::Ok)).collect());
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn store(kinds: &[(&'static str, Vec<Value>)]) -> Store {
        let mut st = Store::default();
        for (k, objs) in kinds {
            let mut m = BTreeMap::new();
            for o in objs {
                m.insert((s(o, &["metadata", "namespace"]).to_string(), s(o, &["metadata", "name"]).to_string()), o.clone());
            }
            st.raw.insert(k, m);
            st.status.insert(k, "live".into());
        }
        st
    }

    fn names(g: &[Group], kind: &str) -> Vec<(String, Status)> {
        g.iter().find(|g| g.kind == kind).map(|g| g.items.iter().map(|r| (r.name.clone(), r.status)).collect()).unwrap_or_default()
    }

    #[test]
    fn ingress_to_services_and_secrets() {
        let svc = json!({"metadata": {"name": "web", "namespace": "a"}, "spec": {"selector": {"app": "web"}}});
        let other = json!({"metadata": {"name": "web", "namespace": "b"}, "spec": {}});
        let st = store(&[("services", vec![svc, other]), ("secrets", vec![])]);
        let ing = json!({"metadata": {"name": "i", "namespace": "a"}, "spec": {
            "rules": [{"http": {"paths": [{"backend": {"service": {"name": "web"}}}]}}],
            "tls": [{"secretName": "web-tls"}]}});
        let g = groups(&st, "ingresses", &ing);
        assert_eq!(names(&g, "services"), vec![("web".to_string(), Status::Ok)]);
        assert_eq!(names(&g, "secrets"), vec![("web-tls".to_string(), Status::Missing)]);
        assert!(names(&g, "pods").is_empty());
    }

    #[test]
    fn workload_to_services_ingresses_and_config() {
        let svc = json!({"metadata": {"name": "web", "namespace": "a"}, "spec": {"selector": {"app": "web"}}});
        let ing = json!({"metadata": {"name": "i", "namespace": "a"}, "spec": {"defaultBackend": {"service": {"name": "web"}}}});
        let cm = json!({"metadata": {"name": "cfg", "namespace": "a"}});
        let st = store(&[("services", vec![svc]), ("ingresses", vec![ing]), ("configmaps", vec![cm])]);
        let sts = json!({"metadata": {"name": "db", "namespace": "a"}, "spec": {
            "selector": {"matchLabels": {"app": "web"}},
            "template": {"metadata": {"labels": {"app": "web", "tier": "x"}}, "spec": {
                "containers": [{"envFrom": [{"configMapRef": {"name": "cfg"}}], "env": [{"valueFrom": {"secretKeyRef": {"name": "pw"}}}]}],
                "volumes": [{"persistentVolumeClaim": {"claimName": "data"}}]}}}});
        let g = groups(&st, "statefulsets", &sts);
        assert_eq!(names(&g, "services"), vec![("web".to_string(), Status::Ok)]);
        assert_eq!(names(&g, "ingresses"), vec![("i".to_string(), Status::Ok)]);
        assert_eq!(names(&g, "configmaps"), vec![("cfg".to_string(), Status::Ok)]);
        // Secrets and PVCs aren't loaded, so they aren't flagged missing.
        assert_eq!(names(&g, "secrets"), vec![("pw".to_string(), Status::Ok)]);
        assert_eq!(names(&g, "persistentvolumeclaims"), vec![("data".to_string(), Status::Ok)]);
    }

    #[test]
    fn service_to_ingresses() {
        let ing = json!({"metadata": {"name": "i", "namespace": "default"}, "spec": {"rules": [{"http": {"paths": [{"backend": {"service": {"name": "api"}}}]}}]}});
        let st = store(&[("ingresses", vec![ing])]);
        let g = groups(&st, "services", &json!({"metadata": {"name": "api"}, "spec": {}}));
        assert_eq!(names(&g, "ingresses"), vec![("i".to_string(), Status::Ok)]);
        assert!(names(&g, "pods").is_empty());
    }
}
