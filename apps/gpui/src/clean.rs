//! The object cleaner shared by Compare, the change timeline and upgrade
//! impact: an object reduced to what someone wrote, so two copies of it can be
//! diffed without noise. Server-set bookkeeping (status, managedFields,
//! resourceVersion, uid, generation, creationTimestamp and the last-applied
//! and revision annotations) is dropped, and Secret values become a short
//! SHA-256 so a diff shows which key changed without the value. Keys come
//! out sorted, as `kubectl get -o yaml` prints them, so copies read from
//! different places (the cluster, Git) line up.

use base64::Engine;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// metadata fields the API server sets.
const SERVER_METADATA: &[&str] = &["managedFields", "resourceVersion", "uid", "generation", "creationTimestamp", "selfLink"];

/// Annotations written by kubectl and the Deployment controller.
const SERVER_ANNOTATIONS: &[&str] = &["kubectl.kubernetes.io/last-applied-configuration", "deployment.kubernetes.io/revision"];

/// `v` without server-set fields, Secret values hashed, keys sorted. `kind`
/// is the store kind ("secrets") or the object's own kind ("Secret"); either
/// marks a Secret.
pub fn clean(kind: &str, v: &Value) -> Value {
    let mut v = sorted(v);
    let Some(obj) = v.as_object_mut() else { return v };
    obj.remove("status");
    if let Some(meta) = obj.get_mut("metadata").and_then(Value::as_object_mut) {
        for f in SERVER_METADATA {
            meta.remove(*f);
        }
        if let Some(ann) = meta.get_mut("annotations").and_then(Value::as_object_mut) {
            for a in SERVER_ANNOTATIONS {
                ann.remove(*a);
            }
        }
        if meta.get("annotations").and_then(Value::as_object).is_some_and(Map::is_empty) {
            meta.remove("annotations");
        }
    }
    if is_secret(kind, obj) {
        let b64 = base64::engine::general_purpose::STANDARD;
        if let Some(data) = obj.get_mut("data").and_then(Value::as_object_mut) {
            for val in data.values_mut() {
                let s = val.as_str().unwrap_or_default();
                // Hash the decoded bytes, so data and stringData agree.
                let bytes = b64.decode(s).unwrap_or_else(|_| s.as_bytes().to_vec());
                *val = Value::String(fingerprint(&bytes));
            }
        }
        if let Some(data) = obj.get_mut("stringData").and_then(Value::as_object_mut) {
            for val in data.values_mut() {
                *val = Value::String(fingerprint(val.as_str().unwrap_or_default().as_bytes()));
            }
        }
    }
    v
}

/// A copy with every object's keys in sorted order.
pub fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            Value::Object(keys.into_iter().map(|k| (k.clone(), sorted(&m[k]))).collect())
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

fn is_secret(kind: &str, obj: &Map<String, Value>) -> bool {
    matches!(kind, "secrets" | "secret" | "Secret") || obj.get("kind").and_then(Value::as_str) == Some("Secret")
}

/// A short, stable stand-in for a secret value: "sha256:1a2b3c4d".
pub fn fingerprint(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes).iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

/// Every document in a YAML stream as JSON (null documents skipped), for
/// manifests read from Git or a Helm release.
pub fn parse_yaml(text: &str) -> Result<Vec<Value>, String> {
    let docs = yaml_rust2::YamlLoader::load_from_str(text).map_err(|e| e.to_string())?;
    Ok(docs.iter().map(to_json).filter(|v| !v.is_null()).collect())
}

fn to_json(y: &yaml_rust2::Yaml) -> Value {
    use yaml_rust2::Yaml;
    match y {
        Yaml::Integer(i) => Value::from(*i),
        Yaml::Real(_) => y.as_f64().and_then(serde_json::Number::from_f64).map_or(Value::Null, Value::Number),
        Yaml::String(s) => Value::String(s.clone()),
        Yaml::Boolean(b) => Value::Bool(*b),
        Yaml::Array(a) => Value::Array(a.iter().map(to_json).collect()),
        Yaml::Hash(h) => Value::Object(
            h.iter()
                .map(|(k, v)| {
                    let key = match k {
                        Yaml::String(s) => s.clone(),
                        Yaml::Integer(i) => i.to_string(),
                        Yaml::Boolean(b) => b.to_string(),
                        Yaml::Real(r) => r.clone(),
                        _ => String::new(),
                    };
                    (key, to_json(v))
                })
                .collect(),
        ),
        Yaml::Alias(_) | Yaml::Null | Yaml::BadValue => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strips_server_fields() {
        let v = json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {
                "name": "web", "namespace": "prod", "uid": "u1", "resourceVersion": "9", "generation": 4,
                "creationTimestamp": "2026-01-01T00:00:00Z", "managedFields": [{}],
                "labels": {"app": "web"},
                "annotations": {"kubectl.kubernetes.io/last-applied-configuration": "{}", "deployment.kubernetes.io/revision": "3"}
            },
            "spec": {"replicas": 2},
            "status": {"readyReplicas": 2}
        });
        let c = clean("deployments", &v);
        assert_eq!(c, json!({"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": "web", "namespace": "prod", "labels": {"app": "web"}}, "spec": {"replicas": 2}}));
        // Annotations someone wrote stay.
        let v = json!({"metadata": {"annotations": {"team": "a", "deployment.kubernetes.io/revision": "3"}}});
        assert_eq!(clean("deployments", &v)["metadata"]["annotations"], json!({"team": "a"}));
    }

    #[test]
    fn masks_secret_values() {
        let v = json!({"metadata": {"name": "db"}, "data": {"password": "aHVudGVyMg=="}, "stringData": {"user": "admin"}});
        let c = clean("secrets", &v);
        let pw = c["data"]["password"].as_str().unwrap();
        assert!(pw.starts_with("sha256:") && pw.len() == 15, "{pw}");
        assert!(!c.to_string().contains("aHVudGVyMg") && !c.to_string().contains("admin"));
        // data is hashed decoded, so it matches the same value in stringData.
        assert_eq!(pw, fingerprint(b"hunter2"));
        // A different value gives a different fingerprint.
        let other = clean("Secret", &json!({"data": {"password": "b3RoZXI="}}));
        assert_ne!(other["data"]["password"], c["data"]["password"]);
        // The object's own kind is enough.
        let own = clean("raw", &json!({"kind": "Secret", "data": {"k": "dg=="}}));
        assert!(own["data"]["k"].as_str().unwrap().starts_with("sha256:"));
        // Keys come out sorted.
        let c = clean("configmaps", &json!({"data": {"b": "1", "a": "2"}, "apiVersion": "v1"}));
        assert_eq!(c.as_object().unwrap().keys().collect::<Vec<_>>(), ["apiVersion", "data"]);
        assert_eq!(c["data"].as_object().unwrap().keys().collect::<Vec<_>>(), ["a", "b"]);
        // ConfigMaps are left alone.
        assert_eq!(clean("configmaps", &json!({"data": {"k": "v"}}))["data"]["k"], "v");
    }

    #[test]
    fn parses_yaml_streams() {
        let docs = parse_yaml("---\napiVersion: v1\nkind: Service\nspec:\n  ports:\n  - port: 80\n    name: http\n---\n# empty\n---\nkind: ConfigMap\ndata:\n  ratio: 0.5\n  on: true\n").unwrap();
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[0]["spec"]["ports"][0]["port"], 80);
        assert_eq!(docs[1]["data"]["ratio"], 0.5);
        assert_eq!(docs[1]["data"]["on"], true);
        assert!(parse_yaml("a: [").is_err());
    }
}
