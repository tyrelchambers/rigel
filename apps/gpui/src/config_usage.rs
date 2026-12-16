//! Who reads each ConfigMap and Secret, and how the ConfigMaps, Secrets and
//! Ingresses pages classify their rows. Ports of configUsage.ts,
//! workloadClosure.referencedResources, configMapHealth.ts, secretHealth.ts
//! and ingressHealth.ts.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use chrono::{DateTime, Utc};
use gpui::Rgba;
use serde_json::Value;

use crate::config_logic::secret_cert;
use crate::model::{Key, Pod, PodState};
use crate::panels::{created, js};
use crate::source::Kind;
use crate::store::Store;
use crate::theme as t;
use crate::ui::ago_words;

// ── references ─────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    Env,
    Files,
    Pull,
    Tls,
}

impl Via {
    pub fn text(self) -> &'static str {
        match self {
            Via::Env => "as environment variables",
            Via::Files => "mounted as files",
            Via::Pull => "to pull images",
            Via::Tls => "as its TLS certificate",
        }
    }
}

/// A ConfigMap ("configmap"), Secret ("secret") or PVC ("pvc") a pod spec names.
#[derive(Clone, Debug, PartialEq)]
pub struct Ref {
    pub kind: &'static str,
    pub name: String,
    pub via: Vec<Via>,
    pub optional: bool,
}

impl Ref {
    /// The short form `Pod::refs` keeps: "cm/x", "secret/x", "pvc/x".
    pub fn tag(&self) -> String {
        let p = match self.kind {
            "configmap" => "cm",
            k => k,
        };
        format!("{p}/{}", self.name)
    }
}

/// The pod spec inside a workload (template, CronJob job template, or a Pod's own).
pub fn pod_spec<'a>(kind: &str, v: &'a Value) -> &'a Value {
    match kind {
        "pods" => &v["spec"],
        "cronjobs" => &v["spec"]["jobTemplate"]["spec"]["template"]["spec"],
        _ => &v["spec"]["template"]["spec"],
    }
}

/// Every ConfigMap, Secret and PVC a pod spec references, and how.
pub fn referenced(spec: &Value) -> Vec<Ref> {
    let mut out: Vec<Ref> = Vec::new();
    let mut add = |kind: &'static str, name: &Value, via: Via, optional: &Value| {
        let Some(name) = name.as_str().filter(|n| !n.is_empty()) else { return };
        let optional = optional.as_bool().unwrap_or(false);
        match out.iter_mut().find(|r| r.kind == kind && r.name == name) {
            Some(r) => {
                if !r.via.contains(&via) {
                    r.via.push(via);
                }
                r.optional &= optional;
            }
            None => out.push(Ref { kind, name: name.into(), via: vec![via], optional }),
        }
    };
    let containers = spec["containers"].as_array().into_iter().flatten().chain(spec["initContainers"].as_array().into_iter().flatten());
    for c in containers {
        for e in c["envFrom"].as_array().into_iter().flatten() {
            add("configmap", &e["configMapRef"]["name"], Via::Env, &e["configMapRef"]["optional"]);
            add("secret", &e["secretRef"]["name"], Via::Env, &e["secretRef"]["optional"]);
        }
        for e in c["env"].as_array().into_iter().flatten() {
            let vf = &e["valueFrom"];
            add("configmap", &vf["configMapKeyRef"]["name"], Via::Env, &vf["configMapKeyRef"]["optional"]);
            add("secret", &vf["secretKeyRef"]["name"], Via::Env, &vf["secretKeyRef"]["optional"]);
        }
    }
    for vol in spec["volumes"].as_array().into_iter().flatten() {
        add("configmap", &vol["configMap"]["name"], Via::Files, &vol["configMap"]["optional"]);
        add("secret", &vol["secret"]["secretName"], Via::Files, &vol["secret"]["optional"]);
        add("pvc", &vol["persistentVolumeClaim"]["claimName"], Via::Files, &Value::Null);
        for src in vol["projected"]["sources"].as_array().into_iter().flatten() {
            add("configmap", &src["configMap"]["name"], Via::Files, &src["configMap"]["optional"]);
            add("secret", &src["secret"]["name"], Via::Files, &src["secret"]["optional"]);
        }
    }
    for p in spec["imagePullSecrets"].as_array().into_iter().flatten() {
        add("secret", &p["name"], Via::Pull, &Value::Null);
    }
    out
}

// ── consumers ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Consumer {
    /// Store kind of the consumer, so a row can link to it.
    pub kind: Kind,
    pub name: String,
    pub via: Vec<Via>,
    pub optional: bool,
}

/// "Deployment, as environment variables and mounted as files"
pub fn consumer_how(c: &Consumer) -> String {
    let label = crate::kinds::spec(c.kind).map_or(c.kind, |s| s.kind);
    format!("{label}, {}", c.via.iter().map(|v| v.text()).collect::<Vec<_>>().join(" and "))
}

/// "Used by api" / "Used by 3 apps" / "Not used"
pub fn used_by_text(consumers: &[Consumer], verb: &str) -> String {
    match consumers {
        [] => "Not used".into(),
        [one] => format!("{verb} by {}", one.name),
        many => format!("{verb} by {} apps", many.len()),
    }
}

#[derive(Default)]
pub struct Usage {
    pub configmaps: HashMap<Key, Vec<Consumer>>,
    pub secrets: HashMap<Key, Vec<Consumer>>,
    /// Pull Secrets a registry refused on a pod's last pull.
    pub rejected: HashSet<Key>,
}

impl Usage {
    pub fn of(&self, kind: &str, key: &Key) -> &[Consumer] {
        let m = if kind.starts_with("configmaps") { &self.configmaps } else { &self.secrets };
        m.get(key).map_or(&[], |v| v.as_slice())
    }
    /// What pods ask for that doesn't exist (ignoring optional references).
    pub fn missing<'a>(&'a self, kind: &str, store: &'a Store) -> impl Iterator<Item = &'a Key> {
        let (m, have) = if kind.starts_with("configmaps") { (&self.configmaps, store.of("configmaps")) } else { (&self.secrets, store.of("secrets")) };
        m.iter().filter(move |(k, list)| !have.contains_key(*k) && !list.iter().all(|c| c.optional)).map(|(k, _)| k)
    }
}

const PULL_WAITING: [&str; 2] = ["ErrImagePull", "ImagePullBackOff"];
const AUTH_FAILURE: [&str; 8] = ["unauthorized", "unauthorised", "authentication required", "access denied", "denied", "forbidden", "401", "403"];

fn compute(store: &Store) -> Usage {
    let mut u = Usage::default();
    let push = |u: &mut Usage, ns: &str, r: &Ref, kind: Kind, name: &str| {
        let m = match r.kind {
            "configmap" => &mut u.configmaps,
            "secret" => &mut u.secrets,
            _ => return,
        };
        m.entry((ns.to_string(), r.name.clone())).or_default().push(Consumer { kind, name: name.into(), via: r.via.clone(), optional: r.optional });
    };
    for d in store.deployments.values() {
        for r in &d.uses {
            push(&mut u, &d.namespace, r, "deployments", &d.name);
        }
    }
    for kind in ["statefulsets", "daemonsets", "cronjobs", "jobs"] {
        for ((ns, name), v) in store.of(kind) {
            if kind == "jobs" && v["metadata"]["ownerReferences"].as_array().is_some_and(|a| !a.is_empty()) {
                continue;
            }
            for r in referenced(pod_spec(kind, v)) {
                push(&mut u, ns, &r, kind, name);
            }
        }
    }
    for p in store.pods.values() {
        let rejected = p.containers.iter().any(|c| {
            let m = c.message.to_lowercase();
            PULL_WAITING.contains(&c.state.as_str()) && AUTH_FAILURE.iter().any(|a| m.contains(a))
        });
        if rejected {
            for r in p.uses.iter().filter(|r| r.via.contains(&Via::Pull)) {
                u.rejected.insert((p.namespace.clone(), r.name.clone()));
            }
        }
        if !p.owner.is_empty() {
            continue; // counted through its controller
        }
        for r in &p.uses {
            push(&mut u, &p.namespace, r, "pods", &p.name);
        }
    }
    for ((ns, name), v) in store.of("ingresses") {
        let mut seen = HashSet::new();
        for tls in v["spec"]["tls"].as_array().into_iter().flatten() {
            if let Some(s) = tls["secretName"].as_str().filter(|s| !s.is_empty() && seen.insert(s.to_string())) {
                u.secrets.entry((ns.clone(), s.into())).or_default().push(Consumer { kind: "ingresses", name: name.clone(), via: vec![Via::Tls], optional: false });
            }
        }
    }
    u
}

thread_local! {
    static CACHE: RefCell<Option<((String, u64), Rc<Usage>)>> = const { RefCell::new(None) };
}

/// Consumers for the store as it is now; recomputed only when it changes.
pub fn usage(store: &Store) -> Rc<Usage> {
    let key = (store.context.clone(), store.generation);
    CACHE.with(|c| {
        if let Some((k, u)) = c.borrow().as_ref() {
            if *k == key {
                return u.clone();
            }
        }
        let u = Rc::new(compute(store));
        *c.borrow_mut() = Some((key, u.clone()));
        u
    })
}

/// The consumers a row shows: every one for an existing object, the
/// required ones for a missing stand-in.
pub fn consumers_for(store: &Store, kind: &str, key: &Key) -> Vec<Consumer> {
    let u = usage(store);
    let list = u.of(kind, key);
    if kind.ends_with("-missing") { list.iter().filter(|c| !c.optional).cloned().collect() } else { list.to_vec() }
}

// ── health ─────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Failing,
    Progressing,
    Ok,
    Inactive,
}

impl Tone {
    pub fn color(self) -> Rgba {
        match self {
            Tone::Failing => t::bad(),
            Tone::Progressing => t::accent(),
            Tone::Ok => t::ok(),
            Tone::Inactive => t::fg3(),
        }
    }
    /// Text colour: inactive reads as secondary text.
    pub fn text(self) -> Rgba {
        if self == Tone::Inactive { t::fg2() } else { self.color() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub group: usize,
    pub tone: Tone,
    pub status: Option<String>,
    pub reason: Option<String>,
    pub problem: Option<(String, String)>,
}

impl Summary {
    fn quiet(group: usize, tone: Tone) -> Self {
        Summary { group, tone, status: None, reason: None, problem: None }
    }
}

/// kube-system, kube-public, kube-node-lease (namespaceHealth.ts).
pub fn system_namespace(ns: &str) -> bool {
    matches!(ns, "kube-system" | "kube-public" | "kube-node-lease")
}

/// A ConfigMap or Secret pods need that doesn't exist.
pub fn missing_summary(name: &str, namespace: &str, consumers: &[Consumer], group: usize) -> Summary {
    let names: Vec<&str> = consumers.iter().map(|c| c.name.as_str()).collect();
    let one = names.len() == 1;
    Summary {
        group,
        tone: Tone::Failing,
        status: Some("Missing".into()),
        reason: Some(format!(
            "{} {} it, but it doesn't exist",
            if one { names[0].to_string() } else { format!("{} apps", names.len()) },
            if one { "expects" } else { "expect" }
        )),
        problem: Some((
            format!("{name} doesn't exist"),
            format!(
                "{} {} it and won't start until it's created in {namespace}, or until {} spec stops asking for it.",
                names.join(", "),
                if one { "reads" } else { "read" },
                if one { "its" } else { "their" }
            ),
        )),
    }
}

/// Groups: 0 missing but needed, 1 in use, 2 not used, 3 system.
pub fn configmap_summary(store: &Store, kind: &str, key: &Key) -> Summary {
    let consumers = consumers_for(store, kind, key);
    if kind == "configmaps-missing" || !store.of("configmaps").contains_key(key) {
        return missing_summary(&key.1, &key.0, &consumers, 0);
    }
    if system_namespace(&key.0) || key.1 == "kube-root-ca.crt" {
        return Summary::quiet(3, Tone::Inactive);
    }
    if consumers.is_empty() { Summary::quiet(2, Tone::Inactive) } else { Summary::quiet(1, Tone::Ok) }
}

/// A certificate this close to expiring should already have been renewed.
pub const CERT_WARNING_DAYS: i64 = 14;

const SYSTEM_SECRET_TYPES: [&str; 3] = ["kubernetes.io/service-account-token", "bootstrap.kubernetes.io/token", "helm.sh/release.v1"];

fn calendar_days(a: DateTime<Utc>, b: DateTime<Utc>) -> i64 {
    (a.with_timezone(&chrono::Local).date_naive() - b.with_timezone(&chrono::Local).date_naive()).num_days()
}

/// Groups: 0 needs attention, 1 in use, 2 not used, 3 system.
pub fn secret_summary(store: &Store, kind: &str, key: &Key, now: DateTime<Utc>) -> Summary {
    let consumers = consumers_for(store, kind, key);
    let Some(secret) = store.of("secrets").get(key).filter(|_| kind == "secrets") else {
        return missing_summary(&key.1, &key.0, &consumers, 0);
    };
    if SYSTEM_SECRET_TYPES.contains(&js(secret, &["type"])) || system_namespace(&key.0) {
        return Summary::quiet(3, Tone::Inactive);
    }
    if let Some(cert) = secret_cert(secret) {
        let days = calendar_days(cert.not_after, now);
        if days <= CERT_WARNING_DAYS {
            let expired = days < 0;
            let when = ago_words(cert.not_after, now);
            let head = if expired { format!("Certificate expired {when}") } else { format!("Certificate expires {when}") };
            let who = if !cert.dns_names.is_empty() { cert.dns_names.join(", ") } else { cert.common_name.clone().unwrap_or_else(|| "This certificate".into()) };
            return Summary {
                group: 0,
                tone: Tone::Failing,
                status: Some(if expired { "Expired" } else { "Expiring" }.into()),
                reason: Some(head.clone()),
                problem: Some((
                    head,
                    format!(
                        "{who} {} served with a certificate browsers reject. If cert-manager issues it, renewal should have happened by now; check the Certificate and its issuer.",
                        if expired { "is" } else { "will be" }
                    ),
                )),
            };
        }
    }
    if usage(store).rejected.contains(key) {
        return Summary {
            group: 0,
            tone: Tone::Failing,
            status: Some("Rejected".into()),
            reason: Some("Registry rejected it on the last pull".into()),
            problem: Some((
                "Registry rejected this login".into(),
                "Pods using it can't pull their images. The token may have expired or lost access to the repository; update the credentials and the pods will retry on their own.".into(),
            )),
        };
    }
    if consumers.is_empty() { Summary::quiet(2, Tone::Inactive) } else { Summary::quiet(1, Tone::Ok) }
}

/// The one detail that tells Secrets of the same type apart.
pub fn secret_detail(secret: &Value, now: DateTime<Utc>) -> (String, bool) {
    if let Some(c) = secret_cert(secret) {
        let host = c.dns_names.first().cloned().or(c.common_name.clone()).unwrap_or_else(|| "certificate".into());
        let more = if c.dns_names.len() > 1 { format!(" +{}", c.dns_names.len() - 1) } else { String::new() };
        let left = ago_words(c.not_after, now);
        let left = left.strip_prefix("in ").unwrap_or(&left).trim_end_matches(" ago");
        return (format!("{host}{more}, expires in {left}"), false);
    }
    let hosts = crate::config_logic::registry_hosts(secret);
    if !hosts.is_empty() {
        return (hosts.join(", "), true);
    }
    let keys: Vec<String> = secret["data"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
    if js(secret, &["type"]) == "kubernetes.io/basic-auth" {
        return (keys.join(", "), false);
    }
    (format!("{} key{}", keys.len(), if keys.len() == 1 { "" } else { "s" }), false)
}

// ── ingresses ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct RouteHealth {
    pub host: String,
    pub path: String,
    pub service: String,
    pub port: String,
    pub tone: Tone,
    pub state: Option<String>,
    /// "missing", "port" or "pods".
    pub fault: Option<&'static str>,
    pub service_exists: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CertHealth {
    pub secret: Option<String>,
    pub hosts: Vec<String>,
    /// The cert-manager Certificate that fills the secret, by name.
    pub certificate: Option<String>,
    pub not_after: Option<DateTime<Utc>>,
    pub issuer: Option<String>,
    pub tone: Tone,
    pub label: String,
    pub headline: Option<String>,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IngressSummary {
    pub base: Summary,
    pub routes: Vec<RouteHealth>,
    pub certificates: Vec<CertHealth>,
}

const ISSUING_GRACE_MINUTES: i64 = 30;

fn sentence(s: &str) -> String {
    if s.ends_with(['.', '!', '?']) { s.to_string() } else { format!("{s}.") }
}

fn pod_ready(p: &Pod) -> bool {
    p.phase == PodState::Running && p.ready.1 > 0 && p.ready.0 == p.ready.1
}

/// The pods a Service selects (None when it has no selector).
pub fn service_pods<'a>(store: &'a Store, ns: &str, svc: &Value) -> Option<Vec<&'a Pod>> {
    let sel = svc["spec"]["selector"].as_object().filter(|m| !m.is_empty())?;
    Some(
        store
            .pods
            .values()
            .filter(|p| p.namespace == ns && p.status != "Terminating" && p.phase != PodState::Succeeded)
            .filter(|p| sel.iter().all(|(k, v)| p.labels.iter().any(|(lk, lv)| lk == k && Some(lv.as_str()) == v.as_str())))
            .collect(),
    )
}

fn route_health(store: &Store, ns: &str, r: crate::connectivity::Route) -> RouteHealth {
    let mut h = RouteHealth { host: r.host, path: r.path, service: r.service, port: r.port, tone: Tone::Ok, state: None, fault: None, service_exists: false };
    if h.service == "—" || store.status.get("services").is_none_or(|s| s != "live") {
        return h;
    }
    let Some(svc) = store.of("services").get(&(ns.to_string(), h.service.clone())) else {
        h.tone = Tone::Failing;
        h.state = Some("Doesn't exist".into());
        h.fault = Some("missing");
        return h;
    };
    h.service_exists = true;
    let ports = svc["spec"]["ports"].as_array().cloned().unwrap_or_default();
    let exposes = h.port.is_empty()
        || ports.is_empty()
        || ports.iter().any(|p| p["port"].as_i64().map(|n| n.to_string()) == Some(h.port.clone()) || p["name"].as_str() == Some(h.port.as_str()));
    if !exposes {
        h.tone = Tone::Failing;
        h.state = Some(format!("No port {}", h.port));
        h.fault = Some("port");
        return h;
    }
    let Some(backing) = service_pods(store, ns, svc) else { return h };
    if backing.is_empty() {
        h.tone = Tone::Failing;
        h.state = Some("No pods".into());
        h.fault = Some("pods");
        return h;
    }
    let ready = backing.iter().filter(|p| pod_ready(p)).count();
    h.state = Some(format!("{ready} of {} ready", backing.len()));
    if ready == 0 {
        h.tone = Tone::Failing;
        h.fault = Some("pods");
    }
    h
}

fn cond<'a>(v: &'a Value, kind: &str) -> Option<&'a Value> {
    v["status"]["conditions"].as_array()?.iter().find(|c| c["type"] == kind)
}

fn time(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.as_str()?).ok().map(|d| d.with_timezone(&Utc))
}

fn cert_health(store: &Store, ns: &str, tls: &Value, now: DateTime<Utc>) -> CertHealth {
    let secret = tls["secretName"].as_str().map(str::to_string);
    let hosts: Vec<String> = tls["hosts"].as_array().into_iter().flatten().filter_map(|h| h.as_str().map(str::to_string)).collect();
    let cert = store.of("certificates").iter().find(|((cns, _), c)| cns == ns && secret.as_deref().is_some_and(|s| js(c, &["spec", "secretName"]) == s));
    let mut h = CertHealth {
        secret: secret.clone(),
        hosts,
        certificate: cert.map(|((_, n), _)| n.clone()),
        not_after: None,
        issuer: None,
        tone: Tone::Ok,
        label: "HTTPS".into(),
        headline: None,
        detail: None,
    };
    if let Some(((_, cname), c)) = cert {
        h.issuer = c["spec"]["issuerRef"]["name"].as_str().map(str::to_string);
        h.not_after = time(&c["status"]["notAfter"]);
        let ready = cond(c, "Ready");
        if ready.is_none_or(|r| r["status"] != "True") {
            let waiting = created(c).map_or(0, |t| (now - t).num_minutes());
            if waiting < ISSUING_GRACE_MINUTES {
                h.tone = Tone::Progressing;
                h.label = "Pending".into();
                return h;
            }
            let next = if ready.is_some() {
                Some("Follow the certificate's request, order and challenge chain to the step that is not completing.")
            } else {
                h.not_after.filter(|n| (*n - now).num_days() <= CERT_WARNING_DAYS).map(|_| "Check the issuer and the certificate's order chain so cert-manager can renew it.")
            };
            h.tone = Tone::Failing;
            h.label = "Not ready".into();
            h.headline = Some(format!("Certificate {cname} isn't ready"));
            h.detail = Some([ready.and_then(|r| r["message"].as_str()).filter(|m| !m.is_empty()), next].into_iter().flatten().map(sentence).collect::<Vec<_>>().join(" "));
            return h;
        }
        let Some(not_after) = h.not_after else { return h };
        let expired = not_after < now;
        let days = (not_after - now).num_days();
        h.label = if expired { "Expired".into() } else { format!("{days}d left") };
        if days <= CERT_WARNING_DAYS {
            let when = ago_words(not_after, now);
            h.tone = Tone::Failing;
            h.headline = Some(if expired { format!("Certificate expired {when}") } else { format!("Certificate expires {when}") });
            h.detail = Some(sentence("Check the issuer and the certificate's order chain so cert-manager can renew it."));
        }
        return h;
    }
    let secrets_known = store.status.get("secrets").is_some_and(|s| s == "live");
    if let Some(s) = &secret {
        if secrets_known && !store.of("secrets").contains_key(&(ns.to_string(), s.clone())) {
            h.tone = Tone::Failing;
            h.label = "Missing".into();
            h.headline = Some(format!("TLS secret {s} doesn't exist"));
            h.detail = Some("HTTPS won't work until you create the secret or issue a certificate that fills it.".into());
        }
    }
    h
}

fn unique(v: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for x in v {
        if !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

/// Groups: 0 needs attention, 1 getting a certificate, 2 working.
pub fn ingress_summary(store: &Store, key: &Key, ing: &Value, now: DateTime<Utc>) -> IngressSummary {
    let ns = key.0.as_str();
    let routes: Vec<RouteHealth> = crate::connectivity::routes(ing).into_iter().map(|r| route_health(store, ns, r)).collect();
    let certificates: Vec<CertHealth> = ing["spec"]["tls"].as_array().into_iter().flatten().map(|t| cert_health(store, ns, t, now)).collect();

    let mut findings: Vec<(String, String, String)> = Vec::new();
    let faulty = |f: &'static str| routes.iter().filter(move |r| r.fault == Some(f));
    let missing = unique(faulty("missing").map(|r| r.service.clone()));
    if !missing.is_empty() {
        let hosts: Vec<String> = unique(faulty("missing").map(|r| r.host.clone())).into_iter().filter(|h| h != "*").collect();
        let one = missing.len() == 1;
        findings.push((
            "Broken route".into(),
            if one { format!("Service {} doesn't exist", missing[0]) } else { format!("Services {} don't exist", missing.join(", ")) },
            format!(
                "Some requests{} can't reach anything. Create the {}, or point the {}.",
                if hosts.is_empty() { String::new() } else { format!(" to {}", hosts.join(", ")) },
                if one { "service" } else { "services" },
                if one { "route at one that exists" } else { "routes at ones that exist" }
            ),
        ));
    }
    let ports = unique(faulty("port").map(|r| format!("{} doesn't have port {}", r.service, r.port)));
    if !ports.is_empty() {
        findings.push(("Broken route".into(), format!("Service {}", ports.join(", ")), "Add the port to the service, or change the route to a port it has.".into()));
    }
    let idle = unique(faulty("pods").map(|r| r.service.clone()));
    if !idle.is_empty() {
        findings.push(("No ready pods".into(), format!("No ready pods behind {}", idle.join(", ")), "Requests fail until at least one pod is ready.".into()));
    }
    for c in &certificates {
        if let Some(h) = &c.headline {
            findings.push(("Certificate problem".into(), h.clone(), c.detail.clone().unwrap_or_default()));
        }
    }
    let base = if let Some((status, head, detail)) = findings.first() {
        let others: Vec<String> = findings[1..].iter().map(|f| sentence(&f.1)).collect();
        let mut d = vec![detail.clone()];
        if !others.is_empty() {
            d.push(format!("Also: {}", others.join(" ")));
        }
        Summary {
            group: 0,
            tone: Tone::Failing,
            status: Some(status.clone()),
            reason: Some(if findings.len() > 1 { format!("{head}, and {} more", findings.len() - 1) } else { head.clone() }),
            problem: Some((head.clone(), d.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" "))),
        }
    } else if certificates.iter().any(|c| c.tone == Tone::Progressing) {
        Summary {
            group: 1,
            tone: Tone::Progressing,
            status: Some("Getting a certificate".into()),
            reason: Some("Waiting for a certificate".into()),
            problem: None,
        }
    } else {
        Summary::quiet(2, Tone::Ok)
    };
    IngressSummary { base, routes, certificates }
}

/// The certificate to show on the row: failing first, then soonest to expire.
pub fn most_urgent(certs: &[CertHealth]) -> Option<&CertHealth> {
    let rank = |t: Tone| match t {
        Tone::Failing => 0,
        Tone::Progressing => 1,
        _ => 2,
    };
    certs.iter().min_by(|a, b| rank(a.tone).cmp(&rank(b.tone)).then(a.not_after.unwrap_or(DateTime::<Utc>::MAX_UTC).cmp(&b.not_after.unwrap_or(DateTime::<Utc>::MAX_UTC))))
}

/// Unique hosts of an Ingress's rules, sorted.
pub fn ingress_hosts(ing: &Value) -> Vec<String> {
    let mut h: Vec<String> = ing["spec"]["rules"].as_array().into_iter().flatten().filter_map(|r| r["host"].as_str().filter(|s| !s.is_empty()).map(str::to_string)).collect();
    h.sort();
    h.dedup();
    h
}

/// Whether a TLS host (possibly `*.x`) covers `host`.
pub fn tls_covers(tls_host: &str, host: &str) -> bool {
    if tls_host == host {
        return true;
    }
    let Some(suffix) = tls_host.strip_prefix('*') else { return false };
    host.ends_with(suffix) && !host[..host.len() - suffix.len()].contains('.')
}

/// The URL to open for a host (https when a TLS block covers it).
pub fn host_url(ing: &Value, host: &str) -> Option<String> {
    if host.starts_with('*') {
        return None;
    }
    let secure = ing["spec"]["tls"].as_array().into_iter().flatten().any(|t| t["hosts"].as_array().into_iter().flatten().any(|h| h.as_str().is_some_and(|h| tls_covers(h, host))));
    Some(format!("{}://{host}/", if secure { "https" } else { "http" }))
}

/// The first route host that can be opened.
pub fn site_url(ing: &Value) -> Option<String> {
    crate::connectivity::routes(ing).iter().find_map(|r| host_url(ing, &r.host))
}

/// Load balancer address(es): IP over hostname, comma separated.
pub fn external_address(ing: &Value) -> Option<String> {
    let parts: Vec<&str> = ing["status"]["loadBalancer"]["ingress"].as_array().into_iter().flatten().filter_map(|e| e["ip"].as_str().or(e["hostname"].as_str())).collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// `buildHandoffPrompt` with "Errors" or "Explain".
pub fn ask_prompt(kind: &str, name: &str, ns: &str, errors: bool) -> String {
    if errors {
        format!("Investigate errors on {kind} {name} in namespace {ns} — check pod statuses, recent events, and crash/restart reasons.")
    } else {
        format!("Explain what {kind} {name} in namespace {ns} does and its current state.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{Obj, Update};
    use serde_json::json;

    fn store_with(items: Vec<(Kind, Value)>) -> Store {
        let mut s = Store::default();
        for (k, v) in items {
            s.apply(Update::Upsert(k, Obj::parse(k, v)));
        }
        for k in ["services", "secrets", "configmaps"] {
            s.apply(Update::Status(k, "live".into()));
        }
        s
    }

    #[test]
    fn references_and_via() {
        let spec = json!({
            "containers": [{"envFrom": [{"configMapRef": {"name": "app"}}], "env": [{"valueFrom": {"secretKeyRef": {"name": "db", "optional": true}}}]}],
            "initContainers": [{"env": [{"valueFrom": {"configMapKeyRef": {"name": "app"}}}]}],
            "volumes": [{"configMap": {"name": "app"}}, {"secret": {"secretName": "tls"}}, {"persistentVolumeClaim": {"claimName": "data"}},
                {"projected": {"sources": [{"secret": {"name": "db"}}]}}],
            "imagePullSecrets": [{"name": "reg"}]
        });
        let r = referenced(&spec);
        let app = r.iter().find(|r| r.name == "app").unwrap();
        assert_eq!(app.via, [Via::Env, Via::Files]);
        let db = r.iter().find(|r| r.name == "db").unwrap();
        assert!(!db.optional, "a required projection makes it required");
        assert_eq!(r.iter().map(Ref::tag).collect::<Vec<_>>(), ["cm/app", "secret/db", "secret/tls", "pvc/data", "secret/reg"]);
    }

    #[test]
    fn consumers_and_missing() {
        let dep = json!({"metadata": {"name": "api", "namespace": "a"}, "spec": {"template": {"spec": {"containers": [{"envFrom": [{"configMapRef": {"name": "cfg"}}, {"secretRef": {"name": "gone"}}]}]}}}});
        let opt = json!({"metadata": {"name": "w", "namespace": "a"}, "spec": {"template": {"spec": {"containers": [{"envFrom": [{"configMapRef": {"name": "maybe", "optional": true}}]}]}}}});
        let ing = json!({"metadata": {"name": "web", "namespace": "a"}, "spec": {"tls": [{"secretName": "web-tls"}, {"secretName": "web-tls"}]}});
        let cm = json!({"metadata": {"name": "cfg", "namespace": "a"}, "data": {"k": "v"}});
        let s = store_with(vec![("deployments", dep), ("statefulsets", opt), ("ingresses", ing), ("configmaps", cm)]);
        let u = usage(&s);
        assert_eq!(used_by_text(u.of("configmaps", &("a".into(), "cfg".into())), "Used"), "Used by api");
        assert_eq!(consumer_how(&u.of("configmaps", &("a".into(), "cfg".into()))[0]), "Deployment, as environment variables");
        assert_eq!(u.of("secrets", &("a".into(), "web-tls".into())).len(), 1);
        let missing: Vec<&Key> = u.missing("secrets", &s).collect();
        assert_eq!(missing.len(), 2);
        assert_eq!(u.missing("configmaps", &s).count(), 0, "optional references don't count");
        let sm = configmap_summary(&s, "configmaps", &("a".into(), "cfg".into()));
        assert_eq!((sm.group, sm.tone), (1, Tone::Ok));
        let gone = secret_summary(&s, "secrets-missing", &("a".into(), "gone".into()), Utc::now());
        assert_eq!(gone.reason.as_deref(), Some("api expects it, but it doesn't exist"));
        assert_eq!(gone.problem.unwrap().1, "api reads it and won't start until it's created in a, or until its spec stops asking for it.");
    }

    #[test]
    fn ingress_health() {
        let ing = json!({"metadata": {"name": "web", "namespace": "a"}, "spec": {
            "rules": [{"host": "x.com", "http": {"paths": [{"path": "/", "backend": {"service": {"name": "nope", "port": {"number": 80}}}},
                {"path": "/api", "backend": {"service": {"name": "api", "port": {"number": 9}}}}]}}],
            "tls": [{"hosts": ["x.com"], "secretName": "x-tls"}]}});
        let svc = json!({"metadata": {"name": "api", "namespace": "a"}, "spec": {"ports": [{"port": 80}], "selector": {"app": "api"}}});
        let s = store_with(vec![("services", svc), ("ingresses", ing.clone())]);
        let sm = ingress_summary(&s, &("a".into(), "web".into()), &ing, Utc::now());
        assert_eq!(sm.base.group, 0);
        assert_eq!(sm.base.status.as_deref(), Some("Broken route"));
        assert_eq!(sm.base.reason.as_deref(), Some("Service nope doesn't exist, and 2 more"));
        assert_eq!(sm.routes[1].state.as_deref(), Some("No port 9"));
        assert_eq!(sm.certificates[0].label, "Missing");
        assert_eq!(host_url(&ing, "x.com").as_deref(), Some("https://x.com/"));
        assert!(tls_covers("*.x.com", "a.x.com") && !tls_covers("*.x.com", "a.b.x.com"));
        assert_eq!(most_urgent(&sm.certificates).unwrap().label, "Missing");
    }
}
