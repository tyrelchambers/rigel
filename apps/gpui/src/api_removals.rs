//! Kubernetes API versions that a release stops serving, and a scan for
//! objects that still use them. The table (assets/api-removals.json) is built
//! from the upstream deprecated API migration guide; everything here is pure.

use std::sync::OnceLock;

use serde::Deserialize;

const TABLE: &str = include_str!("../assets/api-removals.json");

/// A Kubernetes minor release, as (major, minor).
pub type Release = (u32, u32);

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Removal {
    pub group: String,
    pub version: String,
    pub kinds: Vec<String>,
    #[serde(deserialize_with = "release")]
    pub removed_in: Release,
    /// The apiVersion to move to; empty when there is none.
    pub replacement: String,
    #[serde(default)]
    pub replacement_since: String,
    /// Said instead of "move to <replacement>" when moving needs more than that.
    #[serde(default)]
    pub advice: Option<String>,
}

impl Removal {
    #[allow(dead_code)]
    pub fn api_version(&self) -> String {
        api_version(&self.group, &self.version)
    }
}

#[derive(Deserialize)]
struct Table {
    checked: String,
    removals: Vec<Removal>,
}

fn release<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Release, D::Error> {
    let s = String::deserialize(d)?;
    parse_release(&s).ok_or_else(|| serde::de::Error::custom(format!("bad release {s}")))
}

fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| serde_json::from_str(TABLE).expect("assets/api-removals.json"))
}

pub fn removals() -> &'static [Removal] {
    &table().removals
}

/// When the table was last checked against the upstream guide.
pub fn checked() -> &'static str {
    &table().checked
}

/// The newest release in the table that removes anything.
pub fn latest_removal() -> Release {
    removals().iter().map(|r| r.removed_in).max().unwrap_or((1, 0))
}

/// "1.32", "v1.32.4", "v1.31.2+k3s1", "1.30-eks" → (1, 32).
pub fn parse_release(s: &str) -> Option<Release> {
    let s = s.trim().trim_start_matches('v');
    let mut parts = s.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor_raw = parts.next()?;
    let digits: String = minor_raw.chars().take_while(char::is_ascii_digit).collect();
    let minor: u32 = digits.parse().ok()?;
    Some((major, minor))
}

pub fn label(r: Release) -> String {
    format!("{}.{}", r.0, r.1)
}

/// `minor` releases after `r`.
pub fn ahead(r: Release, minor: u32) -> Release {
    (r.0, r.1 + minor)
}

fn api_version(group: &str, version: &str) -> String {
    if group.is_empty() { version.to_string() } else { format!("{group}/{version}") }
}

/// The removal that applies to `api_version` + `kind`, if any.
pub fn lookup(api_version: &str, kind: &str) -> Option<&'static Removal> {
    let (group, version) = api_version.rsplit_once('/').unwrap_or(("", api_version));
    removals().iter().find(|r| r.group == group && r.version == version && r.kinds.iter().any(|k| k == kind))
}

/// Where an object's apiVersion was read.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    /// The current revision of a Helm release (namespace, release, revision).
    Helm { namespace: String, release: String, revision: i64 },
    /// The last-applied-configuration annotation of a live object.
    LastApplied { kind: String },
    /// A file in a linked Git repo (source name, path in the repo).
    Git { source: String, path: String },
    /// A catalog app's install manifest (app id); scanned by the test suite.
    #[allow(dead_code)]
    Catalog { app: String },
}

/// One object an origin declares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub origin: Origin,
    pub api_version: String,
    pub kind: String,
    pub name: String,
    pub namespace: String,
}

/// An object whose apiVersion is gone by `target`.
#[derive(Clone, Debug)]
pub struct Hit {
    pub found: Found,
    pub removal: &'static Removal,
}

/// Every object that uses an API version removed at or before `target`.
pub fn scan(found: &[Found], target: Release) -> Vec<Hit> {
    found
        .iter()
        .filter_map(|f| {
            let removal = lookup(&f.api_version, &f.kind)?;
            (removal.removed_in <= target).then(|| Hit { found: f.clone(), removal })
        })
        .collect()
}

/// (apiVersion, kind, name, namespace) of every document in a multi-document
/// YAML stream. Only the top-level keys are read, line by line, so templated
/// or partly invalid files still give what they can.
pub fn manifest_objects(text: &str) -> Vec<(String, String, String, String)> {
    let mut out = Vec::new();
    let mut cur: [Option<String>; 4] = Default::default();
    let mut in_metadata = false;
    let flush = |cur: &mut [Option<String>; 4], out: &mut Vec<(String, String, String, String)>| {
        if let (Some(a), Some(k)) = (&cur[0], &cur[1]) {
            out.push((a.clone(), k.clone(), cur[2].clone().unwrap_or_default(), cur[3].clone().unwrap_or_default()));
        }
        *cur = Default::default();
    };
    for line in text.lines() {
        if line.starts_with("---") || line.trim_end() == "..." {
            flush(&mut cur, &mut out);
            in_metadata = false;
            continue;
        }
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        if indent == 0 {
            in_metadata = false;
            if let Some(v) = line.strip_prefix("apiVersion:") {
                cur[0] = Some(scalar(v));
            } else if let Some(v) = line.strip_prefix("kind:") {
                cur[1] = Some(scalar(v));
            } else if line.trim_end() == "metadata:" {
                in_metadata = true;
            }
        } else if in_metadata && indent == 2 {
            let t = line.trim_start();
            if let Some(v) = t.strip_prefix("name:") {
                cur[2].get_or_insert_with(|| scalar(v));
            } else if let Some(v) = t.strip_prefix("namespace:") {
                cur[3].get_or_insert_with(|| scalar(v));
            }
        }
    }
    flush(&mut cur, &mut out);
    out
}

fn scalar(v: &str) -> String {
    let v = v.trim();
    let v = match v.find(" #") {
        Some(i) => &v[..i],
        None => v,
    };
    v.trim().trim_matches('"').trim_matches('\'').to_string()
}

/// Objects declared by a manifest, tagged with where it came from.
pub fn from_manifest(origin: Origin, text: &str, default_namespace: &str) -> Vec<Found> {
    manifest_objects(text)
        .into_iter()
        .map(|(api_version, kind, name, ns)| Found {
            origin: origin.clone(),
            api_version,
            kind,
            name,
            namespace: if ns.is_empty() { default_namespace.to_string() } else { ns },
        })
        .collect()
}

/// The object a live object's last-applied-configuration annotation records,
/// when it names a different apiVersion than the live one.
pub fn from_last_applied(live: &serde_json::Value) -> Option<Found> {
    let raw = live["metadata"]["annotations"]["kubectl.kubernetes.io/last-applied-configuration"].as_str()?;
    let applied: serde_json::Value = serde_json::from_str(raw).ok()?;
    let api_version = applied["apiVersion"].as_str()?.to_string();
    let kind = applied["kind"].as_str().or(live["kind"].as_str())?.to_string();
    if live["apiVersion"].as_str() == Some(api_version.as_str()) {
        return None;
    }
    Some(Found {
        origin: Origin::LastApplied { kind: kind.clone() },
        api_version,
        kind,
        name: live["metadata"]["name"].as_str().unwrap_or_default().to_string(),
        namespace: live["metadata"]["namespace"].as_str().unwrap_or_default().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_loads_and_is_sorted_sensibly() {
        assert!(!removals().is_empty());
        assert!(latest_removal() >= (1, 32));
        assert!(!checked().is_empty());
        for r in removals() {
            assert!(r.replacement.is_empty() || r.replacement.contains('/'), "{}", r.api_version());
            assert!(r.advice.is_some() || !r.replacement.is_empty());
        }
    }

    #[test]
    fn parses_releases() {
        assert_eq!(parse_release("v1.32.4"), Some((1, 32)));
        assert_eq!(parse_release("1.30"), Some((1, 30)));
        assert_eq!(parse_release("v1.31.2+k3s1"), Some((1, 31)));
        assert_eq!(parse_release("1.29-eks-abc"), Some((1, 29)));
        assert_eq!(parse_release("1.28+"), Some((1, 28)));
        assert_eq!(parse_release("x"), None);
    }

    fn found(api: &str, kind: &str) -> Found {
        Found { origin: Origin::LastApplied { kind: kind.into() }, api_version: api.into(), kind: kind.into(), name: "a".into(), namespace: "n".into() }
    }

    #[test]
    fn flagged_at_matching_target_not_earlier() {
        let f = vec![found("autoscaling/v2beta2", "HorizontalPodAutoscaler"), found("apps/v1", "Deployment")];
        assert!(scan(&f, (1, 25)).is_empty());
        let hits = scan(&f, (1, 26));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].removal.replacement, "autoscaling/v2");
        assert_eq!(scan(&f, (1, 30)).len(), 1);
    }

    #[test]
    fn same_version_different_kind_is_not_flagged() {
        // storage.k8s.io/v1beta1 CSIStorageCapacity goes in 1.27, StorageClass in 1.22.
        let f = vec![found("storage.k8s.io/v1beta1", "CSIStorageCapacity")];
        assert!(scan(&f, (1, 26)).is_empty());
        assert_eq!(scan(&f, (1, 27)).len(), 1);
        assert!(lookup("policy/v1", "PodDisruptionBudget").is_none());
    }

    #[test]
    fn reads_multi_document_helm_manifests() {
        let m = "---\n# Source: x/templates/pdb.yaml\napiVersion: policy/v1beta1\nkind: PodDisruptionBudget\nmetadata:\n  name: web\n  labels:\n    name: not-this\nspec:\n  minAvailable: 1\n---\n# Source: x/templates/dep.yaml\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: \"web\" # the app\n  namespace: other\n---\n";
        let objs = manifest_objects(m);
        assert_eq!(objs.len(), 2);
        assert_eq!(objs[0], ("policy/v1beta1".into(), "PodDisruptionBudget".into(), "web".into(), String::new()));
        assert_eq!(objs[1].2, "web");
        assert_eq!(objs[1].3, "other");
        let found = from_manifest(Origin::Helm { namespace: "apps".into(), release: "x".into(), revision: 3 }, m, "apps");
        assert_eq!(found[0].namespace, "apps");
        let hits = scan(&found, (1, 25));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].found.kind, "PodDisruptionBudget");
    }

    #[test]
    fn last_applied_only_when_it_differs() {
        let live = serde_json::json!({
            "apiVersion": "networking.k8s.io/v1", "kind": "Ingress",
            "metadata": {"name": "web", "namespace": "prod", "annotations": {
                "kubectl.kubernetes.io/last-applied-configuration": "{\"apiVersion\":\"extensions/v1beta1\",\"kind\":\"Ingress\"}"}}
        });
        let f = from_last_applied(&live).unwrap();
        assert_eq!(f.api_version, "extensions/v1beta1");
        assert_eq!(scan(&[f], (1, 22)).len(), 1);
        let same = serde_json::json!({"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"annotations": {
            "kubectl.kubernetes.io/last-applied-configuration": "{\"apiVersion\":\"apps/v1\",\"kind\":\"Deployment\"}"}}});
        assert!(from_last_applied(&same).is_none());
    }

    /// A catalog entry that installs a removed API would fail on install, so
    /// the catalog is scanned against the newest release the table knows.
    #[test]
    fn catalog_uses_no_removed_apis() {
        let raw = include_str!("../../../packages/catalog/catalog.json");
        let catalog: serde_json::Value = serde_json::from_str(raw).unwrap();
        let mut found = Vec::new();
        fn walk(v: &serde_json::Value, app: &str, out: &mut Vec<Found>) {
            match v {
                serde_json::Value::String(s) if s.contains("apiVersion:") && s.contains("kind:") => {
                    out.extend(from_manifest(Origin::Catalog { app: app.into() }, s, ""));
                }
                serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, app, out)),
                serde_json::Value::Object(o) => o.values().for_each(|x| walk(x, app, out)),
                _ => {}
            }
        }
        let apps = catalog["apps"].as_array().or(catalog.as_array()).expect("catalog apps");
        for app in apps {
            let id = app["id"].as_str().unwrap_or("?");
            walk(app, id, &mut found);
        }
        assert!(found.len() > 20, "expected catalog manifests, found {}", found.len());
        let hits = scan(&found, latest_removal());
        let named: Vec<String> = hits.iter().map(|h| format!("{:?} {} {}", h.found.origin, h.found.api_version, h.found.kind)).collect();
        assert!(named.is_empty(), "catalog uses removed APIs: {named:?}");
    }
}
