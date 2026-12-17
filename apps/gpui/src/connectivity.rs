//! Connectivity: port of apps/web/src/panels/connectivity. Each flow traces
//! ingress hosts → ingress → service → the pods that answer it. Read-only.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use serde_json::Value;

use crate::{model::PodState, store::Store};

pub const KIND: &str = "flows";
pub const GROUPS: [&str; 3] = ["Broken for visitors", "Broken inside the cluster", "Working"];

#[derive(Clone, Debug, PartialEq)]
pub struct FlowPod {
    pub name: String,
    pub ready: bool,
    pub phase: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Flow {
    pub namespace: String,
    pub service: String,
    pub hosts: Vec<String>,
    pub ingresses: Vec<String>,
    pub service_type: String,
    pub service_exists: bool,
    pub ready: usize,
    pub pods: Vec<FlowPod>,
    pub external: bool,
    pub issues: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub host: String,
    pub path: String,
    pub service: String,
    pub port: String,
}

fn port_label(p: &Value) -> String {
    if let Some(n) = p["number"].as_i64() {
        n.to_string()
    } else {
        p["name"].as_str().unwrap_or_default().to_string()
    }
}

/// flattenRoutes: every (host, path) → service of an Ingress, plus its default backend.
pub fn routes(ing: &Value) -> Vec<Route> {
    let mut out = Vec::new();
    for rule in ing["spec"]["rules"].as_array().into_iter().flatten() {
        for p in rule["http"]["paths"].as_array().into_iter().flatten() {
            out.push(Route {
                host: rule["host"].as_str().unwrap_or("*").to_string(),
                path: p["path"].as_str().unwrap_or("/").to_string(),
                service: p["backend"]["service"]["name"].as_str().unwrap_or("—").to_string(),
                port: port_label(&p["backend"]["service"]["port"]),
            });
        }
    }
    let def = &ing["spec"]["defaultBackend"]["service"];
    if let Some(name) = def["name"].as_str() {
        out.push(Route { host: "*".into(), path: "/".into(), service: name.into(), port: port_label(&def["port"]) });
    }
    out
}

impl Flow {
    pub fn total(&self) -> usize {
        self.pods.len()
    }
    /// 0 broken for visitors, 1 broken inside, 2 working.
    pub fn group(&self) -> usize {
        match (self.issues.is_empty(), self.external) {
            (true, _) => 2,
            (false, true) => 0,
            (false, false) => 1,
        }
    }
    /// A host for public flows, the service name for internal ones.
    pub fn name(&self) -> String {
        match self.hosts.len() {
            0 if self.external => format!("{} (no host)", self.service),
            0 => self.service.clone(),
            1 => self.hosts[0].clone(),
            n => format!("{} +{}", self.hosts[0], n - 1),
        }
    }
    pub fn pods_text(&self) -> String {
        if !self.service_exists || self.pods.is_empty() {
            "No pods".into()
        } else {
            format!("{} of {} ready", self.ready, self.total())
        }
    }
}

/// computeFlows: one flow per Service, plus one per ingress route to a missing service.
pub fn compute(store: &Store) -> Vec<Flow> {
    let mut fronts: BTreeMap<(String, String), (Vec<String>, Vec<String>)> = BTreeMap::new();
    for ((ns, name), ing) in store.of("ingresses") {
        for r in routes(ing) {
            if r.service == "—" {
                continue;
            }
            let f = fronts.entry((ns.clone(), r.service.clone())).or_default();
            if r.host != "*" && !f.0.contains(&r.host) {
                f.0.push(r.host.clone());
            }
            if !f.1.contains(name) {
                f.1.push(name.clone());
            }
        }
    }
    for f in fronts.values_mut() {
        f.0.sort();
        f.1.sort();
    }
    // Pods by namespace, so matching is per namespace rather than over every pod.
    let mut by_ns: BTreeMap<&str, Vec<&crate::model::Pod>> = BTreeMap::new();
    for p in store.pods.values() {
        by_ns.entry(p.namespace.as_str()).or_default().push(p);
    }
    let mut flows = Vec::new();
    let services = store.of("services");
    for ((ns, name), svc) in services {
        let front = fronts.get(&(ns.clone(), name.clone()));
        let selector: Vec<(&String, &str)> = svc["spec"]["selector"].as_object().map(|m| m.iter().map(|(k, v)| (k, v.as_str().unwrap_or_default())).collect()).unwrap_or_default();
        let mut pods: Vec<FlowPod> = if selector.is_empty() {
            vec![]
        } else {
            by_ns
                .get(ns.as_str())
                .into_iter()
                .flatten()
                .filter(|p| selector.iter().all(|(k, v)| p.labels.iter().any(|(lk, lv)| lk == *k && lv == v)))
                .map(|p| FlowPod {
                    name: p.name.clone(),
                    ready: p.phase == PodState::Running && p.ready.1 > 0 && p.ready.0 == p.ready.1,
                    phase: format!("{:?}", p.phase),
                })
                .collect()
        };
        pods.sort_by(|a, b| a.name.cmp(&b.name));
        let ready = pods.iter().filter(|p| p.ready).count();
        let mut issues = Vec::new();
        if !selector.is_empty() {
            if pods.is_empty() {
                issues.push("Selector matches no pods".to_string());
            } else if ready == 0 {
                issues.push(format!("{} pod{}, 0 ready", pods.len(), if pods.len() == 1 { "" } else { "s" }));
            }
        }
        flows.push(Flow {
            namespace: ns.clone(),
            service: name.clone(),
            hosts: front.map(|f| f.0.clone()).unwrap_or_default(),
            ingresses: front.map(|f| f.1.clone()).unwrap_or_default(),
            service_type: svc["spec"]["type"].as_str().unwrap_or("ClusterIP").to_string(),
            service_exists: true,
            ready,
            pods,
            external: front.is_some_and(|f| !f.1.is_empty()),
            issues,
        });
    }
    for ((ns, name), (hosts, ings)) in fronts {
        if services.contains_key(&(ns.clone(), name.clone())) {
            continue;
        }
        flows.push(Flow {
            namespace: ns,
            service: name,
            hosts,
            ingresses: ings,
            service_type: "—".into(),
            service_exists: false,
            ready: 0,
            pods: vec![],
            external: true,
            issues: vec!["Ingress points to a service that doesn't exist".into()],
        });
    }
    flows
}

thread_local! {
    static CACHE: RefCell<Option<((String, u64), Rc<Vec<Flow>>)>> = const { RefCell::new(None) };
}

/// Flows for the store as it is now; recomputed only when the store changes.
pub fn flows(store: &Store) -> Rc<Vec<Flow>> {
    let key = (store.context.clone(), store.generation);
    CACHE.with(|c| {
        if let Some((k, f)) = c.borrow().as_ref() {
            if *k == key {
                return f.clone();
            }
        }
        let f = Rc::new(compute(store));
        *c.borrow_mut() = Some((key, f.clone()));
        f
    })
}

pub fn find(store: &Store, key: &(String, String)) -> Option<Flow> {
    flows(store).iter().find(|f| f.namespace == key.0 && f.service == key.1).cloned()
}

/// The service in the same namespace whose name is closest to a missing one.
pub fn closest_service<'a>(missing: &str, names: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut best = None;
    let mut best_len = 2;
    for n in names {
        let i = n.bytes().zip(missing.bytes()).take_while(|(a, b)| a == b).count();
        if i > best_len {
            best = Some(n.to_string());
            best_len = i;
        }
    }
    best
}

/// summarizeFlow: (row reason, problem headline, problem detail).
pub fn summary(f: &Flow, store: &Store) -> Option<(String, String, String)> {
    if f.issues.is_empty() {
        return None;
    }
    if !f.service_exists {
        let near = closest_service(&f.service, store.of("services").keys().filter(|k| k.0 == f.namespace).map(|k| k.1.as_str()));
        return Some((
            format!("Points to service {}, which doesn't exist", f.service),
            "Visitors can't reach anything".into(),
            format!(
                "The ingress sends traffic to service {}, which doesn't exist in {}.{}",
                f.service,
                f.namespace,
                near.map(|n| format!(" The closest match is {n}.")).unwrap_or_default()
            ),
        ));
    }
    if f.pods.is_empty() {
        return Some((
            "No pods match the service".into(),
            if f.external { "Visitors reach the service, but nothing answers" } else { "Nothing answers this service" }.into(),
            format!(
                "Service {} selects pods by label, and no pod in {} has those labels. A renamed label or a deleted workload usually causes this.",
                f.service, f.namespace
            ),
        ));
    }
    let n = f.total();
    let pods = if n == 1 { "pod" } else { "pods" };
    Some((
        format!("0 of {n} {pods} ready"),
        if f.external { "Visitors get errors" } else { "Requests from other apps fail" }.into(),
        format!("Service {} has {n} {pods} behind it, but none is ready to take traffic. Open a pod to see why it isn't ready.", f.service),
    ))
}

/// The Ask Rigel prompt (buildHandoffPrompt with "Errors" or "Explain").
pub fn ask_prompt(f: &Flow) -> String {
    let (kind, name) = if f.external && !f.hosts.is_empty() { ("ingress host", f.hosts[0].as_str()) } else { (if f.external { "ingress host" } else { "service" }, f.service.as_str()) };
    if f.issues.is_empty() {
        format!("Explain what {kind} {name} in namespace {} does and its current state.", f.namespace)
    } else {
        format!("Investigate errors on {kind} {name} in namespace {} — check pod statuses, recent events, and crash/restart reasons.", f.namespace)
    }
}

/// Every route on the flow's hosts in its namespace, split into its own and the others.
pub fn host_routes(store: &Store, f: &Flow) -> (Vec<(Route, Flow)>, Vec<(Route, Flow)>) {
    let (mut mine, mut others) = (Vec::new(), Vec::new());
    if f.hosts.is_empty() {
        return (mine, others);
    }
    let all = flows(store);
    for ((ns, _), ing) in store.of("ingresses") {
        if *ns != f.namespace {
            continue;
        }
        for r in routes(ing) {
            if !f.hosts.contains(&r.host) {
                continue;
            }
            let Some(target) = all.iter().find(|o| o.namespace == *ns && o.service == r.service) else { continue };
            if target.service == f.service {
                mine.push((r, target.clone()));
            } else {
                others.push((r, target.clone()));
            }
        }
    }
    (mine, others)
}

/// The TLS secret serving `host`, from the flow's ingresses.
pub fn tls_for(store: &Store, f: &Flow, host: &str) -> Option<String> {
    for ((ns, name), ing) in store.of("ingresses") {
        if *ns != f.namespace || !f.ingresses.contains(name) {
            continue;
        }
        for t in ing["spec"]["tls"].as_array().into_iter().flatten() {
            if t["hosts"].as_array().is_some_and(|h| h.iter().any(|x| x.as_str() == Some(host))) {
                return t["secretName"].as_str().map(str::to_string);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_and_names() {
        let ing = serde_json::json!({"spec": {"rules": [{"host": "a.com", "http": {"paths": [{"path": "/api", "backend": {"service": {"name": "api", "port": {"number": 80}}}}]}}], "defaultBackend": {"service": {"name": "web", "port": {"name": "http"}}}}});
        let r = routes(&ing);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0], Route { host: "a.com".into(), path: "/api".into(), service: "api".into(), port: "80".into() });
        assert_eq!(r[1].port, "http");
        assert_eq!(closest_service("web-frontnd", ["web-frontend", "api"].into_iter()), Some("web-frontend".into()));
        assert_eq!(closest_service("zz", ["web"].into_iter()), None);
        let f = Flow { namespace: "n".into(), service: "s".into(), hosts: vec!["a".into(), "b".into()], ingresses: vec!["i".into()], service_type: "ClusterIP".into(), service_exists: true, ready: 0, pods: vec![], external: true, issues: vec!["x".into()] };
        assert_eq!(f.name(), "a +1");
        assert_eq!(f.group(), 0);
    }
}
