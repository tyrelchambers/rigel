//! Typed views of the Kubernetes objects the prototype renders, parsed from the
//! same `kubectl get -o json` output the Electron app's server consumes.

use chrono::{DateTime, Utc};
use std::sync::Arc;

use serde_json::Value;

pub type Key = (String, String); // (namespace, name); namespace is "" for cluster-scoped

fn s(v: &Value, path: &[&str]) -> String {
    let mut cur = v;
    for p in path {
        cur = &cur[*p];
    }
    cur.as_str().unwrap_or_default().to_string()
}

fn i(v: &Value, path: &[&str]) -> i64 {
    let mut cur = v;
    for p in path {
        cur = &cur[*p];
    }
    cur.as_i64().unwrap_or(0)
}

fn ts(v: &Value, path: &[&str]) -> Option<DateTime<Utc>> {
    let raw = s(v, path);
    DateTime::parse_from_rfc3339(&raw)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// The watched object without its managedFields (large, and nothing reads them).
fn raw_of(v: &Value) -> Arc<Value> {
    let mut v = v.clone();
    if let Some(m) = v.get_mut("metadata").and_then(|m| m.as_object_mut()) {
        m.remove("managedFields");
    }
    Arc::new(v)
}

pub fn key_of(v: &Value) -> Key {
    (
        s(v, &["metadata", "namespace"]),
        s(v, &["metadata", "name"]),
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PodState {
    Running,
    Pending,
    Succeeded,
    Failed,
}

#[derive(Clone, Debug)]
pub struct Container {
    pub name: String,
    pub image: String,
    pub ready: bool,
    pub restarts: i64,
    /// "running", or the waiting/terminated reason (CrashLoopBackOff, OOMKilled…)
    pub state: String,
    pub last_exit: Option<String>,
    /// The waiting state's message (why an image pull failed, say).
    pub message: String,
    /// containerStatuses[].imageID (the digest the node pulled).
    pub image_id: String,
}

#[derive(Clone, Debug)]
pub struct Pod {
    pub namespace: String,
    pub name: String,
    pub node: String,
    pub phase: PodState,
    /// Human status: Running, CrashLoopBackOff, ImagePullBackOff, Completed…
    pub status: String,
    pub ready: (usize, usize),
    pub restarts: i64,
    pub created: Option<DateTime<Utc>>,
    pub owner: String,
    pub ip: String,
    pub containers: Vec<Container>,
    /// Last ~32 CPU samples in millicores (from `kubectl top` or the demo).
    pub cpu: Vec<f32>,
    pub mem_mi: f32,
    /// Last ~32 memory samples in MiB, for the Pods page's sparkline.
    pub mem: Vec<f32>,
    /// ConfigMaps, Secrets and PVCs the pod mounts or reads, as "cm/x", "secret/x", "pvc/x".
    pub refs: Vec<String>,
    /// The same references with how they're used.
    pub uses: Vec<crate::config_usage::Ref>,
    pub labels: Vec<(String, String)>,
    pub owner_kind: String,
    /// spec.serviceAccountName (empty means "default").
    pub service_account: String,
    /// Summed container requests: (millicores, MiB). Used by the catalog's node fit.
    pub requests: (f32, f32),
    /// The object as watched (managedFields dropped), for rules that read
    /// fields the typed view doesn't keep (issues, workload and storage health).
    pub raw: Arc<Value>,
}

impl Pod {
    pub fn from_json(v: &Value) -> Self {
        let phase = match s(v, &["status", "phase"]).as_str() {
            "Running" => PodState::Running,
            "Succeeded" => PodState::Succeeded,
            "Failed" => PodState::Failed,
            _ => PodState::Pending,
        };
        let images: Vec<(String, String)> = v["spec"]["containers"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| (s(c, &["name"]), s(c, &["image"])))
                    .collect()
            })
            .unwrap_or_default();
        let statuses = v["status"]["containerStatuses"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut containers = Vec::new();
        for (name, image) in &images {
            let st = statuses.iter().find(|c| c["name"].as_str() == Some(name));
            let message = st.and_then(|c| c["state"]["waiting"]["message"].as_str()).unwrap_or_default().to_string();
            let image_id = st.and_then(|c| c["imageID"].as_str()).unwrap_or_default().to_string();
            let (ready, restarts, state, last_exit) = match st {
                Some(c) => {
                    let state = if c["state"]["running"].is_object() {
                        "running".to_string()
                    } else if let Some(r) = c["state"]["waiting"]["reason"].as_str() {
                        r.to_string()
                    } else if let Some(r) = c["state"]["terminated"]["reason"].as_str() {
                        r.to_string()
                    } else {
                        "waiting".to_string()
                    };
                    let last = c["lastState"]["terminated"]["reason"]
                        .as_str()
                        .map(str::to_string);
                    (
                        c["ready"].as_bool().unwrap_or(false),
                        i(c, &["restartCount"]),
                        state,
                        last,
                    )
                }
                None => (false, 0, "waiting".to_string(), None),
            };
            containers.push(Container {
                name: name.clone(),
                image: image.clone(),
                ready,
                restarts,
                state,
                last_exit,
                message,
                image_id,
            });
        }
        let ready = (
            containers.iter().filter(|c| c.ready).count(),
            containers.len(),
        );
        let restarts = containers.iter().map(|c| c.restarts).sum();
        let bad = containers
            .iter()
            .find(|c| c.state != "running" && c.state != "waiting" && c.state != "Completed");
        let status = if s(v, &["metadata", "deletionTimestamp"]) != "" {
            "Terminating".to_string()
        } else if let Some(c) = bad {
            c.state.clone()
        } else {
            match phase {
                PodState::Succeeded => "Completed".into(),
                _ => s(v, &["status", "phase"]),
            }
        };
        let owner = v["metadata"]["ownerReferences"][0]["name"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let uses = crate::config_usage::referenced(&v["spec"]);
        let mut refs: Vec<String> = uses.iter().map(|r| r.tag()).collect();
        refs.sort();
        refs.dedup();
        let labels = v["metadata"]["labels"]
            .as_object()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect())
            .unwrap_or_default();
        let requests = (pod_request(v, "cpu"), pod_request(v, "memory"));
        Pod {
            requests,
            refs,
            uses,
            labels,
            owner_kind: v["metadata"]["ownerReferences"][0]["kind"].as_str().unwrap_or_default().to_string(),
            service_account: s(v, &["spec", "serviceAccountName"]),
            namespace: s(v, &["metadata", "namespace"]),
            name: s(v, &["metadata", "name"]),
            node: s(v, &["spec", "nodeName"]),
            phase,
            status,
            ready,
            restarts,
            created: ts(v, &["metadata", "creationTimestamp"]),
            owner,
            ip: s(v, &["status", "podIP"]),
            containers,
            cpu: Vec::new(),
            mem_mi: 0.0,
            mem: Vec::new(),
            raw: raw_of(v),
        }
    }

    pub fn is_broken(&self) -> bool {
        matches!(
            self.status.as_str(),
            "CrashLoopBackOff"
                | "ImagePullBackOff"
                | "ErrImagePull"
                | "CreateContainerConfigError"
                | "OOMKilled"
                | "Error"
                | "Failed"
                | "InvalidImageName"
        ) || self.phase == PodState::Failed
    }

    /// Best-effort deployment name: ReplicaSet owners are `<deploy>-<hash>`.
    pub fn deployment_name(&self) -> Option<&str> {
        self.owner.rsplit_once('-').map(|(d, _)| d)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord, Hash)]
pub enum Health {
    Attention,
    Rolling,
    Held,
    Healthy,
}

impl Health {
    pub const ALL: [Health; 4] = [
        Health::Attention,
        Health::Rolling,
        Health::Held,
        Health::Healthy,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Health::Attention => "Needs attention",
            Health::Rolling => "Rolling out",
            Health::Held => "Paused or scaled to 0",
            Health::Healthy => "Healthy",
        }
    }
    pub fn chip(self) -> &'static str {
        match self {
            Health::Held => "Paused or at 0",
            h => h.label(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Deployment {
    pub namespace: String,
    pub name: String,
    pub desired: i64,
    pub ready: i64,
    pub updated: i64,

    pub paused: bool,
    pub images: Vec<String>,
    pub created: Option<DateTime<Utc>>,
    pub generation: i64,
    pub observed_generation: i64,
    pub progress_failed: Option<String>,
    pub selector: String,
    /// The `rigel.dev/catalog-app` binding annotation, if any.
    pub catalog_app: String,
    /// Pod template containers as JSON (right-sizing reads their resources).
    pub containers: Value,
    pub annotations: Value,
    pub labels: Value,
    /// ConfigMaps, Secrets and PVCs its pod template references.
    pub uses: Vec<crate::config_usage::Ref>,
    /// The object as watched (managedFields dropped).
    pub raw: Arc<Value>,
}

impl Deployment {
    pub fn from_json(v: &Value) -> Self {
        let conds = v["status"]["conditions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let progress_failed = conds.iter().find_map(|c| {
            (c["type"] == "Progressing" && c["status"] == "False").then(|| {
                c["message"]
                    .as_str()
                    .unwrap_or("Progress deadline exceeded")
                    .to_string()
            })
        });
        let selector = v["spec"]["selector"]["matchLabels"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or_default()))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        Deployment {
            namespace: s(v, &["metadata", "namespace"]),
            name: s(v, &["metadata", "name"]),
            desired: v["spec"]["replicas"].as_i64().unwrap_or(1),
            ready: i(v, &["status", "readyReplicas"]),
            updated: i(v, &["status", "updatedReplicas"]),

            paused: v["spec"]["paused"].as_bool().unwrap_or(false),
            images: v["spec"]["template"]["spec"]["containers"]
                .as_array()
                .map(|a| a.iter().map(|c| s(c, &["image"])).collect())
                .unwrap_or_default(),
            created: ts(v, &["metadata", "creationTimestamp"]),
            generation: i(v, &["metadata", "generation"]),
            observed_generation: i(v, &["status", "observedGeneration"]),
            progress_failed,
            selector,
            catalog_app: s(v, &["metadata", "annotations", "rigel.dev/catalog-app"]),
            containers: v["spec"]["template"]["spec"]["containers"].clone(),
            labels: v["metadata"]["labels"].clone(),
            annotations: v["metadata"]["annotations"].clone(),
            uses: crate::config_usage::referenced(&v["spec"]["template"]["spec"]),
            raw: raw_of(v),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub ready: bool,
    pub roles: Vec<String>,
    pub version: String,
    pub cpu: String,
    pub memory: String,
    pub ip: String,

    pub created: Option<DateTime<Utc>>,
    pub pressure: Vec<String>,
    pub unschedulable: bool,
    /// A NoSchedule or NoExecute taint is present.
    pub tainted: bool,
    /// Allocatable ephemeral storage.
    pub disk: String,
    /// The object as watched (managedFields dropped).
    pub raw: Arc<Value>,
}

impl Node {
    pub fn from_json(v: &Value) -> Self {
        let conds = v["status"]["conditions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let ready = conds
            .iter()
            .any(|c| c["type"] == "Ready" && c["status"] == "True");
        let pressure = conds
            .iter()
            .filter(|c| c["type"] != "Ready" && c["status"] == "True")
            .map(|c| c["type"].as_str().unwrap_or_default().to_string())
            .collect();
        let roles = v["metadata"]["labels"]
            .as_object()
            .map(|m| {
                m.keys()
                    .filter_map(|k| {
                        k.strip_prefix("node-role.kubernetes.io/")
                            .map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let ip = v["status"]["addresses"]
            .as_array()
            .and_then(|a| a.iter().find(|x| x["type"] == "InternalIP"))
            .map(|x| s(x, &["address"]))
            .unwrap_or_default();
        Node {
            name: s(v, &["metadata", "name"]),
            ready,
            roles,
            version: s(v, &["status", "nodeInfo", "kubeletVersion"]),
            cpu: s(v, &["status", "allocatable", "cpu"]),
            memory: s(v, &["status", "allocatable", "memory"]),
            ip,

            created: ts(v, &["metadata", "creationTimestamp"]),
            pressure,
            unschedulable: v["spec"]["unschedulable"].as_bool().unwrap_or(false),
            tainted: v["spec"]["taints"].as_array().into_iter().flatten().any(|t| t["effect"] == "NoSchedule" || t["effect"] == "NoExecute"),
            disk: s(v, &["status", "allocatable", "ephemeral-storage"]),
            raw: raw_of(v),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Event {
    pub namespace: String,
    pub name: String,
    pub warning: bool,
    pub reason: String,
    pub message: String,
    /// "pod/web-1": the involved object, for the overview's warning list.
    pub object: String,
    pub count: i64,
    /// When it last happened (Electron's `when`): lastTimestamp, then
    /// firstTimestamp, then creationTimestamp.
    pub last: Option<DateTime<Utc>>,
    /// firstTimestamp, else creationTimestamp ("First seen").
    pub first: Option<DateTime<Utc>>,
    /// The involved object: kind ("Pod"), name, namespace and uid.
    pub obj_kind: String,
    pub obj_name: String,
    pub obj_namespace: String,
    pub obj_uid: String,
    /// Who reported it: "kubelet on node-a".
    pub reporter: Option<String>,
    pub raw: Arc<Value>,
}

impl Event {
    pub fn from_json(v: &Value) -> Self {
        let first = ts(v, &["firstTimestamp"]).or_else(|| ts(v, &["metadata", "creationTimestamp"]));
        let last = ts(v, &["lastTimestamp"]).or(first);
        let nonempty = |p: &[&str]| Some(s(v, p)).filter(|x| !x.is_empty());
        let who = nonempty(&["source", "component"]).or_else(|| nonempty(&["reportingComponent"]));
        let at = nonempty(&["source", "host"]).or_else(|| nonempty(&["reportingInstance"]));
        let reporter = who.map(|who| match at {
            Some(at) if at != who => format!("{who} on {at}"),
            _ => who,
        });
        Event {
            namespace: s(v, &["metadata", "namespace"]),
            name: s(v, &["metadata", "name"]),
            warning: v["type"] == "Warning",
            reason: s(v, &["reason"]),
            message: s(v, &["message"]).trim().to_string(),
            object: format!(
                "{}/{}",
                s(v, &["involvedObject", "kind"]).to_lowercase(),
                s(v, &["involvedObject", "name"])
            ),
            count: v["count"].as_i64().unwrap_or(1),
            last,
            first,
            obj_kind: s(v, &["involvedObject", "kind"]),
            obj_name: s(v, &["involvedObject", "name"]),
            obj_namespace: s(v, &["involvedObject", "namespace"]),
            obj_uid: s(v, &["involvedObject", "uid"]),
            reporter,
            raw: raw_of(v),
        }
    }
}

/// Whether a time counted in seconds was drawn since the app's clock last asked.
static SHOWS_SECONDS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Call when drawing a time that is `secs` from now: while it is counted in
/// seconds, the app redraws every second to keep it right. Nothing else does,
/// short of the mouse moving.
pub fn counts_seconds(secs: i64) {
    if secs < 60 {
        SHOWS_SECONDS.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Whether the screen needs a redraw for a time in seconds; asking resets it.
pub fn take_counts_seconds() -> bool {
    SHOWS_SECONDS.swap(false, std::sync::atomic::Ordering::Relaxed)
}

pub fn age(t: Option<DateTime<Utc>>) -> String {
    let Some(t) = t else { return "—".into() };
    let secs = (Utc::now() - t).num_seconds().max(0);
    counts_seconds(secs);
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

/// Split `registry/repo:tag` into (`registry/repo`, `tag`).
pub fn split_image(image: &str) -> (&str, &str) {
    match image.rsplit_once(':') {
        Some((repo, tag)) if !tag.contains('/') => (repo, tag),
        _ => (image, "latest"),
    }
}

/// What the scheduler counts for one resource (kubectl describe node): a
/// missing request defaults to the limit; native sidecars (init containers
/// with restartPolicy Always) run alongside the app containers, so they add to
/// the sum and to every regular init container that starts after them; then
/// the larger of the two, plus pod overhead.
pub fn pod_request(v: &Value, k: &str) -> f32 {
    let qty = |q: &str| if k == "cpu" { crate::source::cpu_milli(q) } else { crate::source::mem_mi(q) };
    let req = |x: &Value| -> f32 {
        let q = x["resources"]["requests"][k].as_str().or_else(|| x["resources"]["limits"][k].as_str());
        q.map(qty).unwrap_or(0.0)
    };
    let mut sidecars = 0.0f32;
    let mut init_max = 0.0f32;
    for x in v["spec"]["initContainers"].as_array().into_iter().flatten() {
        if x["restartPolicy"].as_str() == Some("Always") {
            sidecars += req(x);
            init_max = init_max.max(sidecars);
        } else {
            init_max = init_max.max(sidecars + req(x));
        }
    }
    let app: f32 = v["spec"]["containers"].as_array().into_iter().flatten().map(req).sum();
    let overhead = v["spec"]["overhead"][k].as_str().map(qty).unwrap_or(0.0);
    (app + sidecars).max(init_max) + overhead
}

#[cfg(test)]
mod request_tests {
    #[test]
    fn counts_native_sidecars() {
        let v = serde_json::json!({"spec": {
            "initContainers": [
                {"name": "bootstrap", "resources": {"requests": {"cpu": "100m"}}},
                {"name": "barman", "restartPolicy": "Always", "resources": {"requests": {"cpu": "500m", "memory": "64Mi"}}},
                {"name": "late", "resources": {"requests": {"cpu": "2"}}}
            ],
            "containers": [{"name": "pg", "resources": {"requests": {"cpu": "1", "memory": "1Gi"}}}],
            "overhead": {"cpu": "50m"}
        }});
        assert_eq!(super::pod_request(&v, "cpu"), 2550.0);
        assert_eq!(super::pod_request(&v, "memory"), 1088.0);
    }
}
