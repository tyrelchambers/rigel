//! adoptWorkload: export a live workload and what it uses into manifests a
//! repo can hold, so an app that exists only in the cluster can be redeployed
//! from Git. Ported from apps/server/src/adopt.ts, the closure rules of
//! packages/k8s/src/workloadClosure.ts and `cleanExportedManifest`.
//!
//! Relationships are followed, never guessed from names: the Services whose
//! selector matches the workload's pod labels, the Ingresses routing to those
//! Services, and the ConfigMaps, Secrets and PVCs the pod template reads.

use serde_json::Value;

use crate::list_parity::selector_matches;

/// A Secret is committed as its shape only, under a name `kubectl apply -R` skips.
const SECRET_EXAMPLE_SUFFIX: &str = ".yaml.example";
const SECRET_HEADER: &str = "# Exported from the live cluster by Rigel.\n# Values are redacted: fill them in before applying, and never commit real ones.\n\n";

/// `<kind>-<name>.yaml`, because a Deployment and its Service share a name.
pub fn file_name_for(kind: &str, name: &str) -> String {
    format!("{}-{name}.yaml", kind.to_lowercase())
}

/// Annotations the cluster wrote, or a sync writes again.
const DROPPED_ANNOTATIONS: &[&str] = &[
    "kubectl.kubernetes.io/last-applied-configuration",
    "kubectl.kubernetes.io/restartedAt",
    "deployment.kubernetes.io/revision",
    "rigel.dev/source-repo",
    "rigel.dev/source-path",
];
const DROPPED_PREFIXES: &[&str] = &["pv.kubernetes.io/", "volume.kubernetes.io/", "volume.beta.kubernetes.io/"];

fn drop_annotations(map_parent: &mut Value) {
    let Some(obj) = map_parent.as_object_mut() else { return };
    if let Some(ann) = obj.get_mut("annotations").and_then(Value::as_object_mut) {
        ann.retain(|k, _| !DROPPED_ANNOTATIONS.contains(&k.as_str()) && !DROPPED_PREFIXES.iter().any(|p| k.starts_with(p)));
        if ann.is_empty() {
            obj.remove("annotations");
        }
    }
}

/// `cleanExportedManifest`: strip what the API server owns and what pins the
/// object to this cluster; leave every legal field, namespace included.
pub fn clean_exported(v: &mut Value) {
    if let Some(o) = v.as_object_mut() {
        o.remove("status");
    }
    if let Some(m) = v.get_mut("metadata").and_then(Value::as_object_mut) {
        for k in ["uid", "resourceVersion", "creationTimestamp", "generation", "selfLink", "managedFields", "ownerReferences"] {
            m.remove(k);
        }
    }
    if let Some(m) = v.get_mut("metadata") {
        drop_annotations(m);
    }
    if let Some(m) = v.pointer_mut("/spec/template/metadata") {
        drop_annotations(m);
    }
    let kind = v["kind"].as_str().unwrap_or("").to_string();
    if let Some(spec) = v.get_mut("spec").and_then(Value::as_object_mut) {
        if kind == "Service" {
            for f in ["clusterIP", "clusterIPs", "ipFamilies", "ipFamilyPolicy", "internalTrafficPolicy", "healthCheckNodePort"] {
                spec.remove(f);
            }
        }
        if kind == "PersistentVolumeClaim" {
            spec.remove("volumeName");
        }
    }
}

/// The pod spec of a workload, a CronJob's job template, or a bare Pod.
fn pod_spec(obj: &Value) -> &Value {
    let t = &obj["spec"]["template"]["spec"];
    if t.is_object() {
        return t;
    }
    let j = &obj["spec"]["jobTemplate"]["spec"]["template"]["spec"];
    if j.is_object() {
        return j;
    }
    if obj["kind"] == "Pod" { &obj["spec"] } else { &Value::Null }
}

/// `referencedResources`: the ConfigMaps, Secrets and PVCs the pod template names.
pub fn referenced(obj: &Value) -> Vec<(&'static str, String)> {
    let (cms, secs, pvcs) = crate::related::pod_refs(pod_spec(obj));
    cms.into_iter().map(|n| ("configmap", n)).chain(secs.into_iter().map(|n| ("secret", n))).chain(pvcs.into_iter().map(|n| ("persistentvolumeclaim", n))).collect()
}

/// `routingFor`: Services selecting the workload's pod labels, and the Ingresses routing to them.
pub fn routing(obj: &Value, services: &[Value], ingresses: &[Value]) -> (Vec<String>, Vec<String>) {
    let labels = if obj["spec"]["selector"]["matchLabels"].is_object() { &obj["spec"]["selector"]["matchLabels"] } else { &obj["spec"]["template"]["metadata"]["labels"] };
    let svcs: Vec<String> = services
        .iter()
        .filter(|s| selector_matches(&s["spec"]["selector"], labels))
        .filter_map(|s| s["metadata"]["name"].as_str().filter(|n| !n.is_empty()).map(String::from))
        .collect();
    let ings = ingresses
        .iter()
        .filter(|i| svcs.iter().any(|s| crate::related::ingress_uses(i, s)))
        .filter_map(|i| i["metadata"]["name"].as_str().filter(|n| !n.is_empty()).map(String::from))
        .collect();
    (svcs, ings)
}

fn kubectl_json(context: &str, args: &[&str]) -> Option<Value> {
    let r = crate::repo_fix::kubectl(context, args);
    if !r.ok {
        return None;
    }
    serde_json::from_str(&r.output).ok()
}

/// Blocking: `planAdoption`, the (repo path, content) of each file. Refuses protected namespaces and Helm releases
/// (rendered manifests drift from the chart); one unreadable resource is
/// skipped rather than sinking the export.
pub fn plan(context: &str, kind: &str, name: &str, ns: &str, manifest_dir: &str) -> Result<Vec<(String, String)>, String> {
    let found = crate::purge::discover(context, ns, name)?;
    if let Some(b) = found.blocked {
        return Err(b);
    }
    if let Some(rel) = found.helm_release {
        return Err(format!(
            "{name} is a Helm release ({rel}). Its manifests are rendered from the chart, so exporting them would commit a copy that drifts from it. Adopt the chart's values instead."
        ));
    }
    let obj = kubectl_json(context, &["get", kind, name, "-n", ns, "-o", "json"]).ok_or_else(|| format!("Could not read {kind} {name} in {ns}."))?;
    let items = |k: &str| kubectl_json(context, &["get", k, "-n", ns, "-o", "json"]).and_then(|v| v["items"].as_array().cloned()).unwrap_or_default();
    let (svcs, ings) = routing(&obj, &items("service"), &items("ingress"));
    let mut resources: Vec<(String, String)> = vec![(kind.to_string(), name.to_string())];
    resources.extend(svcs.into_iter().map(|n| ("service".to_string(), n)));
    resources.extend(ings.into_iter().map(|n| ("ingress".to_string(), n)));
    resources.extend(referenced(&obj).into_iter().map(|(k, n)| (k.to_string(), n)));

    let dir = if manifest_dir == "." || manifest_dir.is_empty() { String::new() } else { format!("{}/", manifest_dir.trim_end_matches('/')) };
    let (mut files, mut unreadable) = (Vec::new(), Vec::new());
    for (k, n) in resources {
        let Some(mut v) = (if k == kind && n == name { Some(obj.clone()) } else { kubectl_json(context, &["get", &k, &n, "-n", ns, "-o", "json"]) }) else {
            unreadable.push(format!("{k}/{n}"));
            continue;
        };
        clean_exported(&mut v);
        let secret = k.eq_ignore_ascii_case("secret");
        if secret {
            crate::config_logic::redact_value(&mut v);
        }
        let file = file_name_for(&k, &n);
        let path = if secret { format!("{dir}{}", file.replace(".yaml", SECRET_EXAMPLE_SUFFIX)) } else { format!("{dir}{file}") };
        let yaml = crate::ui::to_yaml(&v);
        files.push((path, if secret { format!("{SECRET_HEADER}{yaml}") } else { yaml }));
    }
    if files.is_empty() {
        return Err(format!("Nothing could be read for {name} in {ns}{}.", if unreadable.is_empty() { String::new() } else { format!(" ({} failed)", unreadable.join(", ")) }));
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cleans_cluster_owned_fields() {
        let mut v = json!({
            "kind": "Service",
            "metadata": {"name": "api", "namespace": "web", "uid": "x", "resourceVersion": "9", "annotations": {"kubectl.kubernetes.io/last-applied-configuration": "{}", "keep": "1"}},
            "spec": {"clusterIP": "10.0.0.1", "ports": [{"port": 80}], "selector": {"app": "api"}},
            "status": {"loadBalancer": {}}
        });
        clean_exported(&mut v);
        assert!(v.get("status").is_none());
        assert!(v["metadata"].get("uid").is_none() && v["metadata"]["namespace"] == "web");
        assert_eq!(v["metadata"]["annotations"], json!({"keep": "1"}));
        assert!(v["spec"].get("clusterIP").is_none() && v["spec"]["ports"].is_array());
        let mut d = json!({"kind": "Deployment", "metadata": {"annotations": {"deployment.kubernetes.io/revision": "3"}}, "spec": {"template": {"metadata": {"annotations": {"kubectl.kubernetes.io/restartedAt": "t"}}}}});
        clean_exported(&mut d);
        assert!(d["metadata"].get("annotations").is_none() && d["spec"]["template"]["metadata"].get("annotations").is_none());
    }

    #[test]
    fn follows_selectors_not_names() {
        let dep = json!({"kind": "Deployment", "spec": {"selector": {"matchLabels": {"app": "reddex"}}, "template": {"spec": {
            "containers": [{"envFrom": [{"secretRef": {"name": "reddex-env"}}]}],
            "volumes": [{"persistentVolumeClaim": {"claimName": "data"}}]
        }}}});
        let svcs = vec![
            json!({"metadata": {"name": "reddex"}, "spec": {"selector": {"app": "reddex"}}}),
            json!({"metadata": {"name": "reddex-custom"}, "spec": {"selector": {"app": "reddex-custom"}}}),
        ];
        let ings = vec![
            json!({"metadata": {"name": "web"}, "spec": {"rules": [{"http": {"paths": [{"backend": {"service": {"name": "reddex"}}}]}}]}}),
            json!({"metadata": {"name": "other"}, "spec": {"defaultBackend": {"service": {"name": "reddex-custom"}}}}),
        ];
        assert_eq!(routing(&dep, &svcs, &ings), (vec!["reddex".to_string()], vec!["web".to_string()]));
        assert_eq!(referenced(&dep), vec![("secret", "reddex-env".to_string()), ("persistentvolumeclaim", "data".to_string())]);
        assert_eq!(file_name_for("Service", "api"), "service-api.yaml");
    }
}
