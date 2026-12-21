//! "Key settings" for the Helm install form: the handful of chart values most
//! people change (replicas, exposure, storage, passwords, resources), found in
//! the chart's own default values, each with a plain-words explanation.
//! Changes land in a small overrides file
//! (`-f`), so everything left alone keeps the chart's default.

use yaml_rust2::{Yaml, YamlEmitter, YamlLoader, yaml::Hash};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Text,
    Number,
    Secret,
    Bool,
    Choice(&'static [&'static str]),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    pub path: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    /// The chart's default, as text ("" when empty).
    pub default: String,
    pub help: String,
    /// The section it shows under.
    pub group: &'static str,
    /// A switch this setting only matters with (e.g. hostname needs ingress on).
    pub requires: Option<&'static str>,
}

const SERVICE_TYPES: &[&str] = &["ClusterIP", "NodePort", "LoadBalancer"];

/// (path, label, kind, help). First match per label wins, so the
/// alternatives for one idea sit together.
const CANDIDATES: &[(&str, &str, Kind, &str)] = &[
    ("replicaCount", "Replicas", Kind::Number, "How many copies of the app run."),
    ("image.tag", "Image tag", Kind::Text, "Container image version. Blank uses the version the chart was built for."),
    ("service.type", "Service type", Kind::Choice(SERVICE_TYPES), "ClusterIP is reachable inside the cluster only. LoadBalancer asks your provider for an external address."),
    ("ingress.enabled", "Ingress", Kind::Bool, "Serve it on a hostname through your ingress controller."),
    ("ingress.hostname", "Hostname", Kind::Text, "The hostname the ingress answers on."),
    ("ingress.ingressClassName", "Ingress class", Kind::Text, "Which ingress controller handles it. Blank uses the cluster's default class."),
    ("ingress.className", "Ingress class", Kind::Text, "Which ingress controller handles it. Blank uses the cluster's default class."),
    ("persistence.enabled", "Persistent storage", Kind::Bool, "Keep data on a volume so it survives restarts. Off means data is lost when a pod is replaced."),
    ("persistence.size", "Storage size", Kind::Text, "Size of the volume, e.g. 8Gi."),
    ("primary.persistence.size", "Storage size", Kind::Text, "Size of the volume, e.g. 8Gi."),
    ("master.persistence.size", "Storage size", Kind::Text, "Size of the volume, e.g. 8Gi."),
    ("persistence.storageClass", "Storage class", Kind::Text, "Blank uses the cluster's default StorageClass."),
    ("global.storageClass", "Storage class", Kind::Text, "Blank uses the cluster's default StorageClass."),
    ("auth.enabled", "Require a password", Kind::Bool, "Clients must log in to connect."),
    ("auth.username", "Username", Kind::Text, "An extra user to create."),
    ("auth.database", "Database", Kind::Text, "A database to create on first start."),
    ("auth.rootPassword", "Root password", Kind::Secret, "Blank lets the chart generate one and keep it in a Secret."),
    ("auth.postgresPassword", "Admin password", Kind::Secret, "Blank lets the chart generate one and keep it in a Secret."),
    ("auth.password", "Password", Kind::Secret, "Blank lets the chart generate one and keep it in a Secret."),
    ("adminPassword", "Admin password", Kind::Secret, "Blank lets the chart generate one and keep it in a Secret."),
    ("resources.requests.cpu", "CPU request", Kind::Text, "CPU reserved for each pod, e.g. 100m."),
    ("resources.requests.memory", "Memory request", Kind::Text, "Memory reserved for each pod, e.g. 128Mi."),
    ("resources.limits.memory", "Memory limit", Kind::Text, "Most memory a pod may use before it is restarted."),
    ("crds.enabled", "Install CRDs", Kind::Bool, "Install the chart's custom resource definitions. Needed on first install."),
    ("installCRDs", "Install CRDs", Kind::Bool, "Install the chart's custom resource definitions. Needed on first install."),
];

fn group_of(path: &str) -> &'static str {
    match path.split('.').next().unwrap_or_default() {
        "replicaCount" | "image" => "Basics",
        "service" | "ingress" => "Access",
        "persistence" | "primary" | "master" | "global" => "Storage",
        "auth" | "adminPassword" => "Login",
        "resources" => "Resources",
        _ => "Other",
    }
}

fn requires_of(path: &str) -> Option<&'static str> {
    if path.starts_with("ingress.") && path != "ingress.enabled" {
        Some("ingress.enabled")
    } else if path.starts_with("persistence.") && path != "persistence.enabled" {
        Some("persistence.enabled")
    } else if path.starts_with("auth.") && path != "auth.enabled" {
        Some("auth.enabled")
    } else {
        None
    }
}

fn lookup<'a>(doc: &'a Yaml, path: &str) -> Option<&'a Yaml> {
    let mut cur = doc;
    for k in path.split('.') {
        cur = cur.as_hash()?.get(&Yaml::String(k.into()))?;
    }
    Some(cur)
}

fn scalar_text(y: &Yaml) -> Option<String> {
    match y {
        Yaml::String(s) | Yaml::Real(s) => Some(s.clone()),
        Yaml::Integer(i) => Some(i.to_string()),
        Yaml::Boolean(b) => Some(b.to_string()),
        Yaml::Null => Some(String::new()),
        _ => None,
    }
}

/// The key settings this chart has, in a fixed, sensible order.
pub fn detect(defaults: &str) -> Vec<Setting> {
    let Ok(docs) = YamlLoader::load_from_str(defaults) else { return Vec::new() };
    let Some(doc) = docs.first() else { return Vec::new() };
    let mut out: Vec<Setting> = Vec::new();
    for (path, label, kind, help) in CANDIDATES {
        if out.iter().any(|s| s.label == *label) {
            continue;
        }
        let Some(v) = lookup(doc, path) else { continue };
        let Some(default) = scalar_text(v) else { continue };
        let kind = match (kind, v) {
            (Kind::Bool, Yaml::Boolean(_)) => Kind::Bool,
            (Kind::Bool, _) => continue,
            (k, _) => *k,
        };
        let requires = requires_of(path).filter(|r| lookup(doc, r).is_some_and(|v| matches!(v, Yaml::Boolean(_))));
        out.push(Setting { path, label, kind, default, help: help.to_string(), group: group_of(path), requires });
    }
    out
}

/// Whether `s` matters with the switches as they stand (`value` gives a path's effective value).
pub fn active(s: &Setting, value: impl Fn(&str) -> Option<String>) -> bool {
    s.requires.is_none_or(|r| value(r).as_deref() == Some("true"))
}

fn parse_map(text: &str) -> Yaml {
    YamlLoader::load_from_str(text)
        .ok()
        .and_then(|d| d.into_iter().next())
        .filter(|d| d.as_hash().is_some())
        .unwrap_or(Yaml::Hash(Hash::new()))
}

/// The override at `path`, as text, if the overrides set one.
pub fn get(overrides: &str, path: &str) -> Option<String> {
    lookup(&parse_map(overrides), path).and_then(scalar_text)
}

fn set_in(map: &mut Hash, keys: &[&str], value: Option<Yaml>) {
    let k = Yaml::String(keys[0].into());
    if keys.len() == 1 {
        match value {
            Some(v) => {
                map.insert(k, v);
            }
            None => {
                map.remove(&k);
            }
        }
        return;
    }
    if value.is_none() && !map.contains_key(&k) {
        return;
    }
    let child = map.entry(k.clone()).or_insert_with(|| Yaml::Hash(Hash::new()));
    if child.as_hash().is_none() {
        *child = Yaml::Hash(Hash::new());
    }
    if let Yaml::Hash(h) = child {
        set_in(h, &keys[1..], value);
        if h.is_empty() {
            map.remove(&k);
        }
    }
}

/// The overrides with `s` set to `value`. A value equal to the chart's
/// default (or blank, for text) is dropped, so the file holds only changes.
pub fn apply(overrides: &str, s: &Setting, value: &str) -> String {
    let mut doc = parse_map(overrides);
    let v = value.trim();
    let new = if v == s.default || (v.is_empty() && s.kind != Kind::Bool) {
        None
    } else {
        Some(match s.kind {
            Kind::Bool => Yaml::Boolean(v == "true"),
            Kind::Number => v.parse::<i64>().map(Yaml::Integer).unwrap_or_else(|_| Yaml::String(v.into())),
            _ => Yaml::String(v.into()),
        })
    };
    let keys: Vec<&str> = s.path.split('.').collect();
    if let Yaml::Hash(h) = &mut doc {
        set_in(h, &keys, new);
    }
    emit(&doc)
}

fn emit(doc: &Yaml) -> String {
    if doc.as_hash().is_some_and(|h| h.is_empty()) {
        return String::new();
    }
    let mut out = String::new();
    let _ = YamlEmitter::new(&mut out).dump(doc);
    let body = out.strip_prefix("---\n").or_else(|| out.strip_prefix("---")).unwrap_or(&out).to_string();
    format!("{}\n", body.trim_end())
}

/// How many values the overrides set (leaves), for the summary.
pub fn count(overrides: &str) -> usize {
    crate::helm::leaf_count(&yaml_to_json(&parse_map(overrides)))
}

fn yaml_to_json(y: &Yaml) -> serde_json::Value {
    use serde_json::Value as J;
    match y {
        Yaml::Hash(h) => J::Object(h.iter().map(|(k, v)| (scalar_text(k).unwrap_or_default(), yaml_to_json(v))).collect()),
        Yaml::Array(a) => J::Array(a.iter().map(yaml_to_json).collect()),
        Yaml::Null | Yaml::BadValue => J::Null,
        other => J::String(scalar_text(other).unwrap_or_default()),
    }
}

/// Chart defaults for `--demo`, shaped like a typical Bitnami chart.
pub const DEMO_DEFAULTS: &str = r#"## @param replicaCount Number of replicas to deploy
replicaCount: 1
image:
  registry: docker.io
  repository: bitnami/app
  ## @param image.tag Image tag (immutable tags are recommended)
  tag: ""
auth:
  ## @param auth.enabled Enable password authentication
  enabled: true
  ## @param auth.password Password for the default user. Ignored if existingSecret is set
  password: ""
service:
  ## @param service.type Kubernetes Service type
  type: ClusterIP
  ports:
    http: 80
ingress:
  ## @param ingress.enabled Enable ingress record generation
  enabled: false
  ## @param ingress.hostname Default host for the ingress record
  hostname: app.local
  ## @param ingress.ingressClassName IngressClass that will be used to implement the Ingress
  ingressClassName: ""
persistence:
  ## @param persistence.enabled Enable persistence using Persistent Volume Claims
  enabled: true
  ## @param persistence.storageClass Persistent Volume storage class
  storageClass: ""
  ## @param persistence.size Persistent Volume size
  size: 8Gi
resources:
  requests:
    cpu: 100m
    memory: 128Mi
  limits:
    memory: 256Mi
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_settings_in_defaults() {
        let s = detect(DEMO_DEFAULTS);
        let labels: Vec<&str> = s.iter().map(|s| s.label).collect();
        assert_eq!(
            labels,
            [
                "Replicas",
                "Image tag",
                "Service type",
                "Ingress",
                "Hostname",
                "Ingress class",
                "Persistent storage",
                "Storage size",
                "Storage class",
                "Require a password",
                "Password",
                "CPU request",
                "Memory request",
                "Memory limit"
            ]
        );
        let rep = &s[0];
        assert_eq!((rep.default.as_str(), rep.group), ("1", "Basics"));
        let host = s.iter().find(|x| x.label == "Hostname").unwrap();
        assert_eq!(host.requires, Some("ingress.enabled"));
        assert!(!active(host, |_| Some("false".into())));
        assert!(active(host, |_| Some("true".into())));
        assert!(detect("not: [valid").is_empty());
    }

    #[test]
    fn overrides_hold_only_changes() {
        let s = detect(DEMO_DEFAULTS);
        let by = |l: &str| s.iter().find(|x| x.label == l).unwrap().clone();
        let o = apply("", &by("Replicas"), "3");
        assert_eq!(o, "replicaCount: 3\n");
        let o = apply(&o, &by("Storage size"), "20Gi");
        assert_eq!(get(&o, "persistence.size").as_deref(), Some("20Gi"));
        let o = apply(&o, &by("Ingress"), "true");
        assert_eq!(get(&o, "ingress.enabled").as_deref(), Some("true"));
        assert_eq!(count(&o), 3);
        // Back to the default: removed, and empty parents go with it.
        let o = apply(&o, &by("Storage size"), "8Gi");
        let o = apply(&o, &by("Ingress"), "false");
        assert_eq!(o, "replicaCount: 3\n");
        assert_eq!(apply(&o, &by("Replicas"), ""), "");
        // A comment-only file is an empty overrides file.
        assert_eq!(apply("# nothing yet\n", &by("Replicas"), "2"), "replicaCount: 2\n");
    }
}
