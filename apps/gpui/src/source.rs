//! Where cluster data comes from. Both sources push `Update`s into one channel
//! that the UI drains on the main thread, batching everything that arrived
//! since the last frame.
//!
//! * `kubectl` mode mirrors `apps/server/src/watchManager.ts`: per kind, one
//!   LIST for an authoritative snapshot, then `--watch-only --output-watch-events`.
//! * `demo` mode fabricates a large, busy cluster so the renderer can be felt
//!   without one (thousands of pods, constant churn, a firehose log tail).

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use chrono::Utc;
use futures::channel::mpsc::UnboundedSender;
use rand::Rng;
use serde_json::{Value, json};

use crate::model::{Deployment, Event, Key, Node, Pod, key_of};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Pods,
    Deployments,
    Nodes,
    Events,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Pods, Kind::Deployments, Kind::Nodes, Kind::Events];
    fn resource(self) -> &'static str {
        match self {
            Kind::Pods => "pods",
            Kind::Deployments => "deployments",
            Kind::Nodes => "nodes",
            Kind::Events => "events",
        }
    }
}

pub enum Obj {
    Pod(Pod),
    Deployment(Deployment),
    Node(Node),
    Event(Event),
}

impl Obj {
    fn parse(kind: Kind, v: &Value) -> Obj {
        match kind {
            Kind::Pods => Obj::Pod(Pod::from_json(v)),
            Kind::Deployments => Obj::Deployment(Deployment::from_json(v)),
            Kind::Nodes => Obj::Node(Node::from_json(v)),
            Kind::Events => Obj::Event(Event::from_json(v)),
        }
    }
}

pub enum Update {
    Snapshot(Kind, Vec<Obj>),
    Upsert(Obj),
    Delete(Kind, Key),
    /// (namespace, pod) -> (cpu millicores, memory MiB)
    Metrics(Vec<(Key, f32, f32)>),
    LogLines(u64, Vec<String>),
    Status(Kind, String),
}

pub type Tx = UnboundedSender<Update>;

#[derive(Clone)]
pub struct Source {
    pub demo: bool,
    pub demo_pods: usize,
    pub context: Option<String>,
}

impl Source {
    pub fn describe(&self) -> String {
        if self.demo {
            format!("demo cluster · {} pods", self.demo_pods)
        } else {
            self.context
                .clone()
                .unwrap_or_else(|| current_context().unwrap_or_else(|| "kubectl".into()))
        }
    }

    pub fn start(&self, tx: Tx) {
        if self.demo {
            let n = self.demo_pods;
            thread::spawn(move || demo::run(n, tx));
            return;
        }
        for kind in Kind::ALL {
            let tx = tx.clone();
            let ctx = self.context.clone();
            thread::spawn(move || watch_loop(kind, ctx, tx));
        }
        let ctx = self.context.clone();
        thread::spawn(move || metrics_loop(ctx, tx));
    }

    /// Start tailing a pod's logs; returns a handle that stops the tail when dropped.
    pub fn tail_logs(&self, session: u64, pod: &Pod, tx: Tx) -> LogTail {
        let stop = Arc::new(AtomicBool::new(false));
        let child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        if self.demo {
            let stop2 = stop.clone();
            let name = pod.name.clone();
            thread::spawn(move || demo::logs(session, name, stop2, tx));
        } else {
            let mut cmd = kubectl(&self.context);
            cmd.args([
                "logs",
                "-f",
                "--tail=2000",
                "--all-containers",
                "--prefix",
                "-n",
                &pod.namespace,
                &pod.name,
            ]);
            let child2 = child.clone();
            let stop2 = stop.clone();
            thread::spawn(move || {
                let Ok(mut proc) = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() else {
                    let _ = tx.unbounded_send(Update::LogLines(
                        session,
                        vec!["failed to start kubectl logs".into()],
                    ));
                    return;
                };
                let out = proc.stdout.take().unwrap();
                *child2.lock().unwrap() = Some(proc);
                pump_lines(session, out, &stop2, &tx);
            });
        }
        LogTail { stop, child }
    }
}

pub struct LogTail {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Drop for LogTail {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Read lines and forward them in small batches (one channel message per ~16ms
/// worth of output rather than per line).
fn pump_lines(session: u64, out: impl Read, stop: &AtomicBool, tx: &Tx) {
    let mut reader = BufReader::new(out);
    let mut batch = Vec::new();
    let mut last = std::time::Instant::now();
    let mut line = String::new();
    while !stop.load(Ordering::Relaxed) {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => batch.push(line.trim_end().to_string()),
        }
        if last.elapsed() > Duration::from_millis(16) || batch.len() > 500 {
            if tx
                .unbounded_send(Update::LogLines(session, std::mem::take(&mut batch)))
                .is_err()
            {
                return;
            }
            last = std::time::Instant::now();
        }
    }
    if !batch.is_empty() {
        let _ = tx.unbounded_send(Update::LogLines(session, batch));
    }
}

fn kubectl(context: &Option<String>) -> Command {
    let mut cmd = Command::new("kubectl");
    // Apps launched outside a shell on macOS don't get Homebrew on PATH.
    let path = std::env::var("PATH").unwrap_or_default();
    cmd.env("PATH", format!("{path}:/opt/homebrew/bin:/usr/local/bin"));
    if let Some(c) = context {
        cmd.args(["--context", c]);
    }
    cmd
}

fn current_context() -> Option<String> {
    let out = kubectl(&None)
        .args(["config", "current-context"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn watch_loop(kind: Kind, context: Option<String>, tx: Tx) {
    let mut backoff = 1;
    loop {
        // Phase 1: LIST
        let out = kubectl(&context)
            .args(["get", kind.resource(), "--all-namespaces", "-o", "json"])
            .stdin(Stdio::null())
            .output();
        let ok = match out {
            Ok(o) if o.status.success() => {
                let v: Value = serde_json::from_slice(&o.stdout).unwrap_or(Value::Null);
                let items = v["items"]
                    .as_array()
                    .map(|a| a.iter().map(|x| Obj::parse(kind, x)).collect())
                    .unwrap_or_default();
                if tx.unbounded_send(Update::Snapshot(kind, items)).is_err() {
                    return;
                }
                let _ = tx.unbounded_send(Update::Status(kind, "live".into()));
                true
            }
            Ok(o) => {
                let msg = String::from_utf8_lossy(&o.stderr)
                    .lines()
                    .next()
                    .unwrap_or("kubectl failed")
                    .to_string();
                let _ = tx.unbounded_send(Update::Status(kind, msg));
                false
            }
            Err(e) => {
                let _ = tx.unbounded_send(Update::Status(kind, format!("kubectl not found: {e}")));
                false
            }
        };
        if ok {
            backoff = 1;
            // Phase 2: delta stream (a concatenated stream of JSON documents).
            let child = kubectl(&context)
                .args([
                    "get",
                    kind.resource(),
                    "--all-namespaces",
                    "--watch-only",
                    "--output-watch-events",
                    "-o",
                    "json",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            if let Ok(mut child) = child {
                let stdout = child.stdout.take().unwrap();
                let alive = parse_watch_stream(kind, BufReader::new(stdout), |msg| {
                    tx.unbounded_send(msg).is_ok()
                });
                if !alive {
                    let _ = child.kill();
                    return;
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        thread::sleep(Duration::from_secs(backoff));
        backoff = (backoff * 2).min(30);
    }
}

/// Parse `kubectl get --watch-only --output-watch-events -o json`: a stream of
/// pretty-printed `{"type": ..., "object": ...}` documents back to back.
/// Returns false if `emit` asked to stop.
fn parse_watch_stream(kind: Kind, reader: impl Read, mut emit: impl FnMut(Update) -> bool) -> bool {
    for ev in serde_json::Deserializer::from_reader(reader).into_iter::<Value>() {
        let Ok(ev) = ev else { break };
        let obj = &ev["object"];
        let msg = match ev["type"].as_str() {
            Some("DELETED") => Update::Delete(kind, key_of(obj)),
            Some("ADDED") | Some("MODIFIED") => Update::Upsert(Obj::parse(kind, obj)),
            _ => continue,
        };
        if !emit(msg) {
            return false;
        }
    }
    true
}

/// `kubectl top pods` every 10s, if metrics-server is installed.
fn metrics_loop(context: Option<String>, tx: Tx) {
    loop {
        if let Ok(o) = kubectl(&context)
            .args(["top", "pods", "--all-namespaces", "--no-headers"])
            .output()
        {
            if o.status.success() {
                let text = String::from_utf8_lossy(&o.stdout);
                let rows = text
                    .lines()
                    .filter_map(|l| {
                        let f: Vec<&str> = l.split_whitespace().collect();
                        if f.len() < 4 {
                            return None;
                        }
                        let cpu = f[2].trim_end_matches('m').parse::<f32>().ok()?;
                        let mem = f[3].trim_end_matches("Mi").parse::<f32>().unwrap_or(0.0);
                        Some(((f[0].to_string(), f[1].to_string()), cpu, mem))
                    })
                    .collect();
                if tx.unbounded_send(Update::Metrics(rows)).is_err() {
                    return;
                }
            } else {
                return; // no metrics-server: leave CPU columns empty
            }
        }
        thread::sleep(Duration::from_secs(10));
    }
}

mod demo {
    use super::*;

    const NAMESPACES: [&str; 10] = [
        "prod",
        "staging",
        "data",
        "monitoring",
        "ingress",
        "cert-manager",
        "analytics",
        "tools",
        "payments",
        "search",
    ];
    const APPS: [&str; 24] = [
        "api-gateway",
        "web-frontend",
        "worker-billing",
        "search-indexer",
        "legacy-cron",
        "grafana",
        "prometheus",
        "ingress-nginx-controller",
        "cert-manager",
        "plausible",
        "redis",
        "postgres-exporter",
        "checkout",
        "cart",
        "inventory",
        "notifications",
        "auth",
        "users",
        "ledger",
        "recommendations",
        "image-resizer",
        "mailer",
        "scheduler",
        "feature-flags",
    ];

    fn ts(secs_ago: i64) -> String {
        (Utc::now() - chrono::Duration::seconds(secs_ago)).to_rfc3339()
    }

    struct Dep {
        ns: &'static str,
        name: String,
        image: String,
        replicas: i64,
        ready: i64,
        updated: i64,
        paused: bool,
        broken: Option<&'static str>,
        hash: String,
        age: i64,
    }

    fn dep_json(d: &Dep) -> Value {
        json!({
            "metadata": {"namespace": d.ns, "name": d.name, "creationTimestamp": ts(d.age), "generation": 3},
            "spec": {"replicas": d.replicas, "paused": d.paused,
                     "selector": {"matchLabels": {"app": d.name}},
                     "template": {"spec": {"containers": [{"name": d.name, "image": d.image}]}}},
            "status": {"readyReplicas": d.ready, "updatedReplicas": d.updated, "availableReplicas": d.ready,
                       "observedGeneration": 3}
        })
    }

    fn pod_json(
        d: &Dep,
        i: usize,
        node: &str,
        restarts: i64,
        broken: Option<&str>,
        age: i64,
    ) -> Value {
        let state = match broken {
            Some(r) => json!({"waiting": {"reason": r}}),
            None => json!({"running": {"startedAt": ts(age)}}),
        };
        json!({
            "metadata": {"namespace": d.ns, "name": format!("{}-{}-{:05x}", d.name, d.hash, i * 7919 % 0xfffff),
                         "creationTimestamp": ts(age),
                         "ownerReferences": [{"kind": "ReplicaSet", "name": format!("{}-{}", d.name, d.hash)}]},
            "spec": {"nodeName": node, "containers": [{"name": d.name, "image": d.image}]},
            "status": {"phase": if broken.is_some() {"Pending"} else {"Running"}, "podIP": format!("10.42.{}.{}", i / 250 % 250, i % 250),
                       "containerStatuses": [{"name": d.name, "ready": broken.is_none(), "restartCount": restarts,
                                              "state": state,
                                              "lastState": if broken == Some("CrashLoopBackOff") {json!({"terminated": {"reason": "OOMKilled"}})} else {json!({})}}]}
        })
    }

    pub fn run(total_pods: usize, tx: Tx) {
        let mut rng = rand::rng();
        let nodes: Vec<String> = (0..24).map(|i| format!("node-{:02}", i + 1)).collect();
        let node_objs = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let mut labels = serde_json::Map::new();
                labels.insert(
                    if i < 3 { "node-role.kubernetes.io/control-plane" } else { "node-role.kubernetes.io/worker" }.into(),
                    json!(""),
                );
                Obj::Node(Node::from_json(&json!({
                    "metadata": {"name": n, "creationTimestamp": ts(86400 * (40 - i as i64 % 30)), "labels": labels},
                    "spec": {"unschedulable": i == 17},
                    "status": {"allocatable": {"cpu": if i < 3 {"4"} else {"16"}, "memory": if i < 3 {"16Gi"} else {"64Gi"}},
                               "nodeInfo": {"kubeletVersion": "v1.34.2", "osImage": "Talos (v1.11.0)"},
                               "addresses": [{"type": "InternalIP", "address": format!("10.0.0.{}", 10 + i)}],
                               "conditions": [{"type": "Ready", "status": if i == 21 {"False"} else {"True"}},
                                              {"type": "MemoryPressure", "status": if i == 9 {"True"} else {"False"}}]}
                })))
            })
            .collect();
        let _ = tx.unbounded_send(Update::Snapshot(Kind::Nodes, node_objs));

        // Deployments: special cases first, then filler sized to hit total_pods.
        let mut deps: Vec<Dep> = Vec::new();
        let mk = |ns: &'static str, name: String, image: &str, replicas: i64, age: i64| Dep {
            ns,
            name,
            image: image.into(),
            replicas,
            ready: replicas,
            updated: replicas,
            paused: false,
            broken: None,
            hash: format!(
                "{:x}",
                rand::rng().random_range(0x6b8c9d000u64..0x6f8c9dfffu64)
            ),
            age,
        };
        let mut d = mk(
            "prod",
            "api-gateway".into(),
            "acme/api-gateway:v2.14.0",
            3,
            720,
        );
        d.ready = 1;
        d.broken = Some("CrashLoopBackOff");
        deps.push(d);
        let mut d = mk(
            "prod",
            "worker-billing".into(),
            "acme/billing:v0.9.3",
            2,
            180,
        );
        d.ready = 0;
        d.broken = Some("ImagePullBackOff");
        deps.push(d);
        let mut d = mk("prod", "web-frontend".into(), "acme/web:v4.2.1", 4, 40);
        d.ready = 2;
        d.updated = 2;
        deps.push(d);
        let mut d = mk(
            "data",
            "search-indexer".into(),
            "getmeili/meilisearch:v1.11",
            1,
            6 * 86400,
        );
        d.paused = true;
        deps.push(d);
        let mut d = mk(
            "tools",
            "legacy-cron".into(),
            "acme/cron:2024.3",
            0,
            41 * 86400,
        );
        d.ready = 0;
        d.updated = 0;
        deps.push(d);
        let mut placed: i64 = deps.iter().map(|d| d.replicas).sum();
        let mut n = 0;
        while (placed as usize) < total_pods {
            let app = APPS[n % APPS.len()];
            let ns = NAMESPACES[(n * 7 + 3) % NAMESPACES.len()];
            let name = if n < APPS.len() {
                app.to_string()
            } else {
                format!("{app}-{}", n / APPS.len())
            };
            let replicas = (rng.random_range(1..=60) as i64).min(total_pods as i64 - placed);
            let tag = format!(
                "v{}.{}.{}",
                rng.random_range(0..5),
                rng.random_range(0..20),
                rng.random_range(0..10)
            );
            deps.push(mk(
                ns,
                name,
                &format!("acme/{app}:{tag}"),
                replicas,
                rng.random_range(3600..40 * 86400),
            ));
            placed += replicas;
            n += 1;
        }
        let _ = tx.unbounded_send(Update::Snapshot(
            Kind::Deployments,
            deps.iter()
                .map(|d| Obj::Deployment(Deployment::from_json(&dep_json(d))))
                .collect(),
        ));

        let mut pods = Vec::new();
        let mut i = 0;
        for d in &deps {
            for r in 0..d.replicas as usize {
                let broken = (r as i64 >= d.ready && d.updated == d.replicas)
                    .then_some(d.broken)
                    .flatten();
                let restarts = if broken == Some("CrashLoopBackOff") {
                    14
                } else if rng.random_bool(0.03) {
                    rng.random_range(1..4)
                } else {
                    0
                };
                let node = &nodes[3 + i % (nodes.len() - 3)];
                pods.push(Obj::Pod(Pod::from_json(&pod_json(
                    d,
                    i,
                    node,
                    restarts,
                    broken,
                    d.age.min(rng.random_range(60..10 * 86400)),
                ))));
                i += 1;
            }
        }
        let _ = tx.unbounded_send(Update::Snapshot(Kind::Pods, pods));
        let mut events: Vec<Obj> = Vec::new();
        for k in 0..400 {
            events.push(Obj::Event(fake_event(&deps, k, rng.random_range(5..7200))));
        }
        let _ = tx.unbounded_send(Update::Snapshot(Kind::Events, events));
        for k in Kind::ALL {
            let _ = tx.unbounded_send(Update::Status(k, "live".into()));
        }

        // Churn: metrics for every pod ~4x/sec, events, restarts, a rolling deploy.
        let mut tick: u64 = 0;
        let mut ev_id = 400;
        let keys: Vec<(Key, f32)> = deps
            .iter()
            .flat_map(|d| {
                let base = rng.random_range(5.0..60.0);
                (0..d.replicas as usize).map(move |r| {
                    (
                        (d.ns.to_string(), d.name.clone()),
                        base + (r % 7) as f32 * 3.0,
                    )
                })
            })
            .collect();
        let pod_keys: Vec<Key> = {
            let mut v = Vec::new();
            let mut i = 0;
            for d in &deps {
                for _ in 0..d.replicas {
                    v.push((
                        d.ns.to_string(),
                        format!("{}-{}-{:05x}", d.name, d.hash, i * 7919 % 0xfffff),
                    ));
                    i += 1;
                }
            }
            v
        };
        loop {
            thread::sleep(Duration::from_millis(250));
            tick += 1;
            let t = tick as f32 / 4.0;
            let metrics = pod_keys
                .iter()
                .zip(&keys)
                .enumerate()
                .map(|(i, (k, (_, base)))| {
                    let wobble =
                        (t * 0.9 + i as f32 * 0.37).sin() * 0.35 + rng.random_range(-0.15..0.15);
                    (
                        k.clone(),
                        (base * (1.0 + wobble)).max(1.0),
                        64.0 + base * 4.0,
                    )
                })
                .collect();
            if tx.unbounded_send(Update::Metrics(metrics)).is_err() {
                return;
            }
            if tick % 3 == 0 {
                ev_id += 1;
                let _ = tx.unbounded_send(Update::Upsert(Obj::Event(fake_event(&deps, ev_id, 0))));
            }
            // Crashlooping pods restart every ~5s.
            if tick % 20 == 0 {
                let d = &deps[0];
                let crash = pod_json(
                    d,
                    0,
                    &nodes[3],
                    14 + (tick / 20) as i64,
                    Some("CrashLoopBackOff"),
                    d.age,
                );
                let _ = tx.unbounded_send(Update::Upsert(Obj::Pod(Pod::from_json(&crash))));
            }
            // web-frontend keeps rolling 2/4 -> 4/4 -> back to 2/4.
            if tick % 24 == 0 {
                let d = &mut deps[2];
                d.ready = if d.ready >= d.replicas {
                    2
                } else {
                    d.ready + 1
                };
                d.updated = d.ready;
                let _ = tx.unbounded_send(Update::Upsert(Obj::Deployment(Deployment::from_json(
                    &dep_json(d),
                ))));
            }
        }
    }

    fn fake_event(deps: &[Dep], k: usize, secs_ago: i64) -> Event {
        let d = &deps[k * 13 % deps.len()];
        let (warning, reason, message) = match k % 9 {
            0 => (
                true,
                "BackOff",
                "Back-off restarting failed container".to_string(),
            ),
            1 => (
                true,
                "Unhealthy",
                "Readiness probe failed: HTTP probe failed with statuscode: 503".to_string(),
            ),
            2 => (
                false,
                "Pulled",
                format!("Container image \"{}\" already present on machine", d.image),
            ),
            3 => (
                false,
                "Scheduled",
                format!(
                    "Successfully assigned {}/{} to node-{:02}",
                    d.ns,
                    d.name,
                    k % 21 + 4
                ),
            ),
            4 => (
                false,
                "ScalingReplicaSet",
                format!(
                    "Scaled up replica set {}-{} to {}",
                    d.name, d.hash, d.replicas
                ),
            ),
            5 => (
                true,
                "FailedScheduling",
                "0/24 nodes are available: 1 node(s) were unschedulable, 23 Insufficient cpu."
                    .to_string(),
            ),
            6 => (false, "Created", format!("Created container {}", d.name)),
            7 => (false, "Started", format!("Started container {}", d.name)),
            _ => (true, "Failed", "Error: ErrImagePull".to_string()),
        };
        Event::from_json(&json!({
            "metadata": {"namespace": d.ns, "name": format!("{}.{:x}", d.name, k), "creationTimestamp": ts(secs_ago)},
            "type": if warning {"Warning"} else {"Normal"},
            "reason": reason, "message": message, "count": 1 + k % 5,
            "involvedObject": {"kind": "Pod", "name": format!("{}-{}", d.name, d.hash)},
            "lastTimestamp": ts(secs_ago)
        }))
    }

    /// ~600 lines/sec of plausible structured logs.
    pub fn logs(session: u64, pod: String, stop: Arc<AtomicBool>, tx: Tx) {
        let mut rng = rand::rng();
        let paths = [
            "/api/v1/orders",
            "/api/v1/cart",
            "/healthz",
            "/api/v1/users/me",
            "/metrics",
            "/api/v1/search?q=k8s",
        ];
        let mut n: u64 = 0;
        let backlog: Vec<String> = (0..2000)
            .map(|_| line(&mut rng, &pod, &paths, &mut n))
            .collect();
        let _ = tx.unbounded_send(Update::LogLines(session, backlog));
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(16));
            let batch: Vec<String> = (0..rng.random_range(4..16))
                .map(|_| line(&mut rng, &pod, &paths, &mut n))
                .collect();
            if tx.unbounded_send(Update::LogLines(session, batch)).is_err() {
                return;
            }
        }
    }

    fn line(rng: &mut impl Rng, pod: &str, paths: &[&str], n: &mut u64) -> String {
        *n += 1;
        let now = Utc::now().format("%H:%M:%S%.3f");
        match rng.random_range(0..40) {
            0 => format!(
                "{now} ERROR [{pod}] upstream timed out after 3000ms req_id={:08x}",
                rng.random::<u32>()
            ),
            1..=3 => format!(
                "{now} WARN  [{pod}] slow query took {}ms table=orders",
                rng.random_range(200..1500)
            ),
            _ => format!(
                "{now} INFO  [{pod}] {} {} {} {}ms bytes={} seq={}",
                ["GET", "GET", "POST", "PUT"][rng.random_range(0..4)],
                paths[rng.random_range(0..paths.len())],
                [200, 200, 200, 201, 204, 304, 404][rng.random_range(0..7)],
                rng.random_range(1..90),
                rng.random_range(80..40_000),
                n
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Health;
    use crate::store::Store;

    const POD: &str = r#"{
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": "api-gateway-7d9f8b6c5-x2k4p", "namespace": "prod",
                     "creationTimestamp": "2026-12-15T10:00:00Z",
                     "ownerReferences": [{"kind": "ReplicaSet", "name": "api-gateway-7d9f8b6c5"}]},
        "spec": {"nodeName": "node-1", "containers": [{"name": "app", "image": "acme/api:v2"}]},
        "status": {"phase": "Running", "podIP": "10.0.0.5",
                   "containerStatuses": [{"name": "app", "ready": false, "restartCount": 14,
                       "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                       "lastState": {"terminated": {"reason": "OOMKilled"}}}]}
    }"#;

    const DEPLOY: &str = r#"{
        "metadata": {"name": "api-gateway", "namespace": "prod", "generation": 4, "creationTimestamp": "2026-12-01T00:00:00Z"},
        "spec": {"replicas": 3, "selector": {"matchLabels": {"app": "api"}},
                 "template": {"spec": {"containers": [{"name": "app", "image": "acme/api:v2"}]}}},
        "status": {"observedGeneration": 4, "replicas": 3, "readyReplicas": 2, "updatedReplicas": 3, "availableReplicas": 2}
    }"#;

    #[test]
    fn watch_stream_of_pretty_documents() {
        let stream = format!(
            "{{\n  \"type\": \"ADDED\",\n  \"object\": {POD}\n}}\n{{\"type\": \"DELETED\", \"object\": {POD}}}\n{{\"type\": \"BOOKMARK\", \"object\": {{}}}}"
        );
        let mut got = Vec::new();
        assert!(parse_watch_stream(Kind::Pods, stream.as_bytes(), |u| {
            got.push(u);
            true
        }));
        assert_eq!(got.len(), 2);
        match &got[0] {
            Update::Upsert(Obj::Pod(p)) => {
                assert_eq!(p.status, "CrashLoopBackOff");
                assert_eq!(p.restarts, 14);
                assert_eq!(p.deployment_name(), Some("api-gateway"));
            }
            _ => panic!("expected pod upsert"),
        }
        assert!(
            matches!(&got[1], Update::Delete(Kind::Pods, (ns, n)) if ns == "prod" && n == "api-gateway-7d9f8b6c5-x2k4p")
        );
    }

    #[test]
    fn crashing_pod_puts_deployment_in_needs_attention() {
        let mut store = Store::default();
        let pod: Value = serde_json::from_str(POD).unwrap();
        let dep: Value = serde_json::from_str(DEPLOY).unwrap();
        store.apply(Update::Snapshot(
            Kind::Pods,
            vec![Obj::parse(Kind::Pods, &pod)],
        ));
        store.apply(Update::Snapshot(
            Kind::Deployments,
            vec![Obj::parse(Kind::Deployments, &dep)],
        ));
        let d = store.deployments.values().next().unwrap();
        let (h, why) = store.health(d);
        assert_eq!(h, Health::Attention);
        assert!(
            why.contains("CrashLoopBackOff") && why.contains("OOMKilled"),
            "{why}"
        );
    }
}
