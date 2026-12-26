//! kubectl's JSON as what the rules read (`extractAuditInputs.ts`,
//! `extractHaAuditInputs.ts`).

use std::collections::BTreeMap;

use serde_json::Value;

use super::ha::{Component, Input as HaInput, Node, Role};
use crate::rightsizing::container_values;

type Labels = BTreeMap<String, String>;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Container {
    pub name: String,
    pub image: String,
    pub has_liveness: bool,
    pub has_readiness: bool,
    pub has_cpu_request: bool,
    pub has_mem_request: bool,
    pub privileged: bool,
    /// None when the spec doesn't say.
    pub allow_privilege_escalation: Option<bool>,
    pub run_as_non_root: Option<bool>,
    pub run_as_user: Option<i64>,
    pub read_only_root: bool,
    pub added_capabilities: Vec<String>,
    pub host_ports: Vec<i64>,
    pub has_mem_limit: bool,
    /// Cores.
    pub cpu_limit: Option<f64>,
    /// Bytes.
    pub mem_limit: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Workload {
    pub kind: &'static str,
    pub name: String,
    pub namespace: String,
    /// Means nothing for a DaemonSet.
    pub replicas: i64,
    /// The pod template's, which PodDisruptionBudgets select on.
    pub labels: Labels,
    pub containers: Vec<Container>,
    pub has_anti_affinity: bool,
    pub has_host_path: bool,
    pub host_network: bool,
    pub host_pid: bool,
    pub host_ipc: bool,
    pub run_as_non_root: Option<bool>,
    pub run_as_user: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Pdb {
    pub namespace: String,
    /// matchLabels; empty selects every pod in the namespace.
    pub selector: Labels,
}

impl Pdb {
    pub fn selects(&self, namespace: &str, labels: &Labels) -> bool {
        self.namespace == namespace && self.selector.iter().all(|(k, v)| labels.get(k) == Some(v))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Hpa {
    pub namespace: String,
    pub target_kind: String,
    pub target_name: String,
    pub min_replicas: i64,
}

impl Hpa {
    pub fn targets(&self, w: &Workload) -> bool {
        self.namespace == w.namespace && self.target_kind == w.kind && self.target_name == w.name
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Input {
    pub workloads: Vec<Workload>,
    pub pdbs: Vec<Pdb>,
    pub hpas: Vec<Hpa>,
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn labels(v: &Value) -> Labels {
    v.as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()
}

fn namespace(o: &Value) -> String {
    o["metadata"]["namespace"].as_str().unwrap_or("default").to_string()
}

fn of_kind<'a>(items: &'a [Value], kind: &'a str) -> impl Iterator<Item = &'a Value> {
    items.iter().filter(move |o| o["kind"] == kind)
}

fn container(c: &Value) -> Container {
    let (sc, res, values) = (&c["securityContext"], &c["resources"], container_values(c));
    Container {
        name: text(&c["name"]),
        image: text(&c["image"]),
        has_liveness: !c["livenessProbe"].is_null(),
        has_readiness: !c["readinessProbe"].is_null(),
        has_cpu_request: !res["requests"]["cpu"].is_null(),
        has_mem_request: !res["requests"]["memory"].is_null(),
        privileged: sc["privileged"] == true,
        allow_privilege_escalation: sc["allowPrivilegeEscalation"].as_bool(),
        run_as_non_root: sc["runAsNonRoot"].as_bool(),
        run_as_user: sc["runAsUser"].as_i64(),
        read_only_root: sc["readOnlyRootFilesystem"] == true,
        added_capabilities: arr(&sc["capabilities"]["add"]).iter().map(text).collect(),
        host_ports: arr(&c["ports"]).iter().filter_map(|p| p["hostPort"].as_i64()).collect(),
        has_mem_limit: !res["limits"]["memory"].is_null(),
        cpu_limit: values.cpu_lim,
        mem_limit: values.mem_lim,
    }
}

fn workload(kind: &'static str, o: &Value) -> Workload {
    let template = &o["spec"]["template"];
    let spec = &template["spec"];
    Workload {
        kind,
        name: text(&o["metadata"]["name"]),
        namespace: namespace(o),
        replicas: o["spec"]["replicas"].as_i64().unwrap_or(1),
        labels: labels(&template["metadata"]["labels"]),
        containers: arr(&spec["containers"]).iter().map(container).collect(),
        has_anti_affinity: !spec["affinity"]["podAntiAffinity"].is_null(),
        has_host_path: arr(&spec["volumes"]).iter().any(|v| !v["hostPath"].is_null()),
        host_network: spec["hostNetwork"] == true,
        host_pid: spec["hostPID"] == true,
        host_ipc: spec["hostIPC"] == true,
        run_as_non_root: spec["securityContext"]["runAsNonRoot"].as_bool(),
        run_as_user: spec["securityContext"]["runAsUser"].as_i64(),
    }
}

fn pdbs(items: &[Value]) -> Vec<Pdb> {
    of_kind(items, "PodDisruptionBudget").map(|p| Pdb { namespace: namespace(p), selector: labels(&p["spec"]["selector"]["matchLabels"]) }).collect()
}

pub(super) fn workloads(items: &[Value]) -> Input {
    Input {
        workloads: ["Deployment", "StatefulSet", "DaemonSet"].into_iter().flat_map(|k| of_kind(items, k).map(move |o| workload(k, o))).collect(),
        pdbs: pdbs(items),
        hpas: of_kind(items, "HorizontalPodAutoscaler")
            .map(|h| Hpa {
                namespace: namespace(h),
                target_kind: text(&h["spec"]["scaleTargetRef"]["kind"]),
                target_name: text(&h["spec"]["scaleTargetRef"]["name"]),
                min_replicas: h["spec"]["minReplicas"].as_i64().unwrap_or(1),
            })
            .collect(),
    }
}

// ── cluster topology ────────────────────────────────────────────────────────

const CONTROL_PLANE_ROLES: [&str; 2] = ["node-role.kubernetes.io/control-plane", "node-role.kubernetes.io/master"];

/// Ingress controllers by their `app.kubernetes.io/name`. An allowlist, so an
/// app merely named "*ingress*" is never taken for the controller.
const INGRESS_APPS: [&str; 4] = ["ingress-nginx", "traefik", "haproxy-ingress", "kong"];

fn node(n: &Value) -> Node {
    let labels = labels(&n["metadata"]["labels"]);
    let tainted = arr(&n["spec"]["taints"])
        .iter()
        .any(|t| t["key"].as_str().is_some_and(|k| CONTROL_PLANE_ROLES.contains(&k)) && (t["effect"] == "NoSchedule" || t["effect"] == "NoExecute"));
    Node {
        name: text(&n["metadata"]["name"]),
        ready: arr(&n["status"]["conditions"]).iter().any(|c| c["type"] == "Ready" && c["status"] == "True"),
        control_plane: CONTROL_PLANE_ROLES.iter().any(|r| labels.contains_key(*r)),
        schedulable: n["spec"]["unschedulable"] != true && !tainted,
        zone: labels.get("topology.kubernetes.io/zone").filter(|z| !z.is_empty()).cloned(),
    }
}

fn role(d: &Value) -> Option<Role> {
    let is_dns = |v: &Value| v == "coredns" || v == "kube-dns";
    let (meta, labels) = (&d["metadata"], &d["metadata"]["labels"]);
    if meta["namespace"] == "kube-system" && (is_dns(&meta["name"]) || is_dns(&labels["k8s-app"])) {
        return Some(Role::Dns);
    }
    labels["app.kubernetes.io/name"].as_str().filter(|n| INGRESS_APPS.contains(n)).map(|_| Role::Ingress)
}

pub(super) fn ha(items: &[Value]) -> HaInput {
    let pdbs = pdbs(items);
    let component = |d: &Value| {
        let role = role(d)?;
        let (ns, template) = (namespace(d), &d["spec"]["template"]);
        let own = &template["metadata"]["labels"];
        let pod_labels = labels(if own.is_null() { &d["metadata"]["labels"] } else { own });
        Some(Component {
            role,
            name: text(&d["metadata"]["name"]),
            replicas: d["spec"]["replicas"].as_i64().unwrap_or(1),
            spread: !arr(&template["spec"]["topologySpreadConstraints"]).is_empty() || !template["spec"]["affinity"]["podAntiAffinity"].is_null(),
            has_pdb: pdbs.iter().any(|p| p.selects(&ns, &pod_labels)),
            namespace: ns,
        })
    };
    HaInput { nodes: of_kind(items, "Node").map(node).collect(), components: of_kind(items, "Deployment").filter_map(component).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(pairs: &[(&str, &str)]) -> Labels {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn maps_a_deployment() {
        let items = [json!({
            "kind": "Deployment",
            "metadata": {"name": "web", "namespace": "default"},
            "spec": {"replicas": 3, "template": {"metadata": {"labels": {"app": "web"}}, "spec": {
                "affinity": {"podAntiAffinity": {}},
                "volumes": [{"name": "data", "hostPath": {"path": "/data"}}],
                "containers": [{"name": "web", "image": "nginx:1.27.0", "livenessProbe": {}, "resources": {"requests": {"cpu": "100m"}}}],
            }}},
        })];
        let want = Workload {
            kind: "Deployment",
            name: "web".into(),
            namespace: "default".into(),
            replicas: 3,
            labels: map(&[("app", "web")]),
            has_anti_affinity: true,
            has_host_path: true,
            containers: vec![Container { name: "web".into(), image: "nginx:1.27.0".into(), has_liveness: true, has_cpu_request: true, ..Default::default() }],
            ..Default::default()
        };
        assert_eq!(workloads(&items).workloads, [want]);
    }

    #[test]
    fn fills_in_defaults_and_reads_pdbs_and_hpas() {
        let out = workloads(&[
            json!({"kind": "StatefulSet", "metadata": {"name": "db"}, "spec": {"template": {"spec": {"containers": []}}}}),
            json!({"kind": "PodDisruptionBudget", "metadata": {"namespace": "default"}, "spec": {"selector": {"matchLabels": {"app": "web"}}}}),
            json!({"kind": "HorizontalPodAutoscaler", "metadata": {"namespace": "default"}, "spec": {"scaleTargetRef": {"kind": "Deployment", "name": "web"}, "minReplicas": 2}}),
            json!({"kind": "Pod", "metadata": {"name": "ignored"}}),
        ]);
        assert_eq!(out.workloads, [Workload { kind: "StatefulSet", name: "db".into(), namespace: "default".into(), replicas: 1, ..Default::default() }]);
        assert_eq!(out.pdbs, [Pdb { namespace: "default".into(), selector: map(&[("app", "web")]) }]);
        assert_eq!(out.hpas, [Hpa { namespace: "default".into(), target_kind: "Deployment".into(), target_name: "web".into(), min_replicas: 2 }]);
    }

    fn pod_spec(spec: Value) -> Workload {
        workloads(&[json!({"kind": "Deployment", "metadata": {"name": "app", "namespace": "default"}, "spec": {"template": {"spec": spec}}})]).workloads.remove(0)
    }

    #[test]
    fn maps_security_fields() {
        let w = pod_spec(json!({
            "hostNetwork": true, "hostPID": true, "hostIPC": false,
            "securityContext": {"runAsNonRoot": true, "runAsUser": 1000},
            "containers": [{
                "name": "app",
                "securityContext": {
                    "privileged": true, "allowPrivilegeEscalation": true, "runAsNonRoot": false, "runAsUser": 0,
                    "readOnlyRootFilesystem": false, "capabilities": {"add": ["NET_ADMIN", "SYS_TIME"]},
                },
                "ports": [{"hostPort": 8080}, {"containerPort": 9090}],
            }],
        }));
        assert_eq!((w.host_network, w.host_pid, w.host_ipc, w.run_as_non_root, w.run_as_user), (true, true, false, Some(true), Some(1000)));
        let c = &w.containers[0];
        // A container's own `false` is kept, not read as unset.
        assert_eq!((c.privileged, c.allow_privilege_escalation, c.run_as_non_root, c.run_as_user, c.read_only_root), (true, Some(true), Some(false), Some(0), false));
        assert_eq!((c.added_capabilities.join(","), &c.host_ports[..]), ("NET_ADMIN,SYS_TIME".into(), &[8080][..]));
    }

    #[test]
    fn maps_limits() {
        let w = pod_spec(json!({"containers": [
            {"name": "api", "resources": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"cpu": "500m", "memory": "512Mi"}}},
            {"name": "sidecar", "resources": {"requests": {}}},
        ]}));
        let limits = |c: &Container| (c.has_mem_limit, c.cpu_limit, c.mem_limit);
        assert_eq!(limits(&w.containers[0]), (true, Some(0.5), Some(512.0 * 1024.0 * 1024.0)));
        assert_eq!(limits(&w.containers[1]), (false, None, None));
    }

    #[test]
    fn reads_nodes() {
        let node = |name: &str, labels: Value, spec: Value, ready: &str| json!({"kind": "Node", "metadata": {"name": name, "labels": labels}, "spec": spec, "status": {"conditions": [{"type": "Ready", "status": ready}]}});
        let got = ha(&[
            node(
                "cp",
                json!({"node-role.kubernetes.io/control-plane": "", "topology.kubernetes.io/zone": "onprem"}),
                json!({"taints": [{"key": "node-role.kubernetes.io/control-plane", "effect": "NoSchedule"}]}),
                "True",
            ),
            node("w", json!({}), json!({}), "False"),
            node("cordoned", json!({}), json!({"unschedulable": true}), "True"),
        ]);
        let want = |name: &str, ready, control_plane, schedulable, zone: Option<&str>| Node { name: name.into(), ready, control_plane, schedulable, zone: zone.map(String::from) };
        assert_eq!(got.nodes, [want("cp", true, true, false, Some("onprem")), want("w", false, false, true, None), want("cordoned", true, false, false, None)]);
    }

    #[test]
    fn finds_coredns_and_its_pdb() {
        let got = ha(&[
            json!({"kind": "Deployment", "metadata": {"name": "coredns", "namespace": "kube-system", "labels": {"k8s-app": "kube-dns"}}, "spec": {"replicas": 2, "template": {"metadata": {"labels": {"k8s-app": "kube-dns"}}, "spec": {}}}}),
            json!({"kind": "PodDisruptionBudget", "metadata": {"namespace": "kube-system"}, "spec": {"selector": {"matchLabels": {"k8s-app": "kube-dns"}}}}),
        ]);
        assert_eq!(got.components, [Component { role: Role::Dns, name: "coredns".into(), namespace: "kube-system".into(), replicas: 2, spread: false, has_pdb: true }]);
    }

    #[test]
    fn finds_ingress_by_its_app_label_only() {
        let got = ha(&[
            json!({"kind": "Deployment", "metadata": {"name": "ingress-nginx-controller", "namespace": "ingress-nginx", "labels": {"app.kubernetes.io/name": "ingress-nginx"}}, "spec": {"replicas": 3, "template": {"metadata": {"labels": {"app": "ingress"}}, "spec": {"topologySpreadConstraints": [{}]}}}}),
            json!({"kind": "Deployment", "metadata": {"name": "my-ingress-dashboard", "namespace": "default", "labels": {}}, "spec": {}}),
            json!({"kind": "Deployment", "metadata": {"name": "web", "namespace": "default"}, "spec": {}}),
        ]);
        assert_eq!(got.components, [Component { role: Role::Ingress, name: "ingress-nginx-controller".into(), namespace: "ingress-nginx".into(), replicas: 3, spread: true, has_pdb: false }]);
    }

    #[test]
    fn anti_affinity_counts_as_spread() {
        let got = ha(&[json!({"kind": "Deployment", "metadata": {"name": "coredns", "namespace": "kube-system"}, "spec": {"replicas": 2, "template": {"spec": {"affinity": {"podAntiAffinity": {}}}}}})]);
        assert!(got.components[0].spread);
    }
}
