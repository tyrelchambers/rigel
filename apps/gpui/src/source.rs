//! Where cluster data comes from. Every source pushes `Update`s into one channel
//! that the UI drains on the main thread, applying everything that arrived since
//! the last wake as one batch. Objects are parsed off the main thread.
//!
//! * Live mode talks to the API server directly with kube-rs, using your
//!   kubeconfig (exec auth plugins included). One watch per kind, started when a
//!   panel first needs it, instead of one `kubectl` process (~50 MB each) per kind.
//! * Demo mode fabricates a large, busy cluster so the renderer can be felt
//!   without one (thousands of pods, constant churn, a firehose log tail).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime};

use chrono::Utc;
use futures::channel::mpsc::UnboundedSender;
use futures::{AsyncBufReadExt, StreamExt, TryStreamExt};
use kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind, ListParams, LogParams};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::runtime::{WatchStreamExt, watcher};
use kube::{Client, Config};
use rand::Rng;
use serde_json::{Value, json};

use crate::kinds::{KindSpec, spec};
use crate::model::{Deployment, Event, Key, Node, Pod, key_of};

/// A kind's short name from `kinds::KINDS` ("pods", "ingresses", ...).
pub type Kind = &'static str;

pub enum Obj {
    Pod(Pod),
    Deployment(Deployment),
    Node(Node),
    Event(Event),
    /// Every other kind is kept as JSON; panels read the fields they show.
    Raw(Key, Value),
}

impl Obj {
    pub fn parse(kind: Kind, v: Value) -> Obj {
        match kind {
            "pods" => Obj::Pod(Pod::from_json(&v)),
            "deployments" => Obj::Deployment(Deployment::from_json(&v)),
            "nodes" => Obj::Node(Node::from_json(&v)),
            "events" => Obj::Event(Event::from_json(&v)),
            _ => Obj::Raw(key_of(&v), strip(v)),
        }
    }
}

/// Drop managedFields: large, and nothing shows them.
fn strip(mut v: Value) -> Value {
    if let Some(m) = v.get_mut("metadata").and_then(|m| m.as_object_mut()) {
        m.remove("managedFields");
    }
    v
}

pub enum Update {
    Snapshot(Kind, Vec<Obj>),
    Upsert(Kind, Obj),
    Delete(Kind, Key),
    /// (namespace, pod) -> (cpu millicores, memory MiB)
    Metrics(Vec<(Key, f32, f32)>),
    /// node -> (cpu millicores, memory MiB)
    NodeMetrics(Vec<(String, f32, f32)>),
    LogLines(u64, Vec<String>),
    Status(Kind, String),
    Context(String),
    /// The API server's gitVersion ("v1.31.4+k3s1").
    ServerVersion(String),
}

pub type Tx = UnboundedSender<Update>;

/// Watched from startup; everything else starts when a panel first needs it.
pub const CORE_KINDS: [Kind; 4] = ["pods", "deployments", "nodes", "events"];

#[derive(Clone)]
pub struct Source {
    pub demo: bool,
    pub demo_pods: usize,
    /// The context asked for at launch (`--context`, else the saved one).
    pub context: Option<String>,
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    tx: OnceLock<Tx>,
    /// The live connection, once its client is ready.
    conn: Mutex<Option<Conn>>,
    /// Every kind a panel has asked for; each connection watches them all.
    wanted: Mutex<HashSet<Kind>>,
    /// Bumped on every connect. Held while a connection sends, so nothing from
    /// an old context lands after the switch's `Update::Context`.
    epoch: Mutex<u64>,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// The context the live connection was opened for (None: in-cluster), so a
    /// reconnect after sleep goes back to the same cluster.
    context: Mutex<Option<String>>,
}

struct Conn {
    client: Client,
    epoch: u64,
    context: Arc<str>,
    /// Kinds this connection is watching.
    running: HashSet<Kind>,
}

/// One connection's way into the update channel. Its sends stop (and its
/// task ends) once the app has switched to another context.
#[derive(Clone)]
struct Feed {
    tx: Tx,
    epoch: u64,
    /// The context this connection watches, for the change recorder.
    context: Arc<str>,
    inner: Arc<Inner>,
}

impl Feed {
    fn send(&self, u: Update) -> bool {
        let e = self.inner.epoch.lock().unwrap();
        *e == self.epoch && self.tx.unbounded_send(u).is_ok()
    }
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("kube")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

impl Source {
    pub fn new(demo: bool, demo_pods: usize, context: Option<String>) -> Self {
        Source { demo, demo_pods, context, inner: Arc::default() }
    }

    pub fn start(&self, tx: Tx) {
        let _ = self.inner.tx.set(tx.clone());
        if self.demo {
            let n = self.demo_pods;
            let _ = tx.unbounded_send(Update::Context("demo".into()));
            let _ = tx.unbounded_send(Update::ServerVersion(demo::SERVER_VERSION.into()));
            thread::spawn(move || demo::run(n, tx));
            return;
        }
        self.connect(self.context.clone());
    }

    /// Point every watch at another kubeconfig context: the old connection's
    /// watches stop, the store starts over (`Update::Context`), and every kind
    /// a panel asked for is watched again under the new context.
    pub fn switch(&self, context: String) {
        if !self.demo {
            self.connect(Some(context));
        }
    }

    fn connect(&self, context: Option<String>) {
        let ctx = context.or_else(|| Kubeconfig::read().ok().and_then(|k| k.current_context));
        self.open(ctx, true);
    }

    /// Rebuild the live connection to the same context: a new client (fresh
    /// connection pool and auth) and every watch listed again. The store is kept;
    /// each kind's new snapshot replaces what it had. Used after the machine
    /// wakes from sleep, when the old connections are usually dead.
    fn reconnect(&self) {
        let ctx = self.inner.context.lock().unwrap().clone();
        log::info!("reconnecting to {}", ctx.as_deref().unwrap_or("in-cluster"));
        self.open(ctx, false);
    }

    /// Open a connection to `ctx`. `fresh` (a new context) clears the store.
    fn open(&self, ctx: Option<String>, fresh: bool) {
        let Some(tx) = self.inner.tx.get().cloned() else { return };
        *self.inner.context.lock().unwrap() = ctx.clone();
        let context: Arc<str> = ctx.clone().unwrap_or_else(|| "in-cluster".into()).into();
        let epoch = {
            let mut e = self.inner.epoch.lock().unwrap();
            *e += 1;
            if fresh {
                let _ = tx.unbounded_send(Update::Context(context.to_string()));
            }
            *e
        };
        *self.inner.conn.lock().unwrap() = None;
        for t in self.inner.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
        let feed = Feed { tx, epoch, context, inner: self.inner.clone() };
        let me = self.clone();
        self.spawn(async move {
            let opts = KubeConfigOptions { context: ctx, ..Default::default() };
            let config = match Config::from_kubeconfig(&opts).await {
                Ok(c) => Ok(c),
                Err(e) => Config::incluster().map_err(|_| e.to_string()),
            };
            let client = match config.and_then(|c| Client::try_from(c).map_err(|e| e.to_string())) {
                Ok(c) => c,
                Err(e) => {
                    for k in CORE_KINDS {
                        feed.send(Update::Status(k, format!("kubeconfig: {e}")));
                    }
                    return;
                }
            };
            {
                let mut slot = me.inner.conn.lock().unwrap();
                if *me.inner.epoch.lock().unwrap() != epoch {
                    return;
                }
                *slot = Some(Conn { client: client.clone(), epoch, context: feed.context.clone(), running: HashSet::new() });
            }
            let wanted: Vec<Kind> = me.inner.wanted.lock().unwrap().iter().copied().collect();
            for k in CORE_KINDS.into_iter().chain(wanted) {
                me.watch(k);
            }
            {
                let (client, feed) = (client.clone(), feed.clone());
                me.spawn(async move {
                    if let Ok(v) = client.apiserver_version().await {
                        feed.send(Update::ServerVersion(v.git_version));
                    }
                });
            }
            me.spawn(metrics_loop(client, feed));
            me.spawn(wake_watch(me.clone()));
        });
    }

    fn spawn(&self, task: impl std::future::Future<Output = ()> + Send + 'static) {
        let handle = runtime().spawn(task);
        let mut tasks = self.inner.tasks.lock().unwrap();
        tasks.retain(|t| !t.is_finished());
        tasks.push(handle);
    }

    fn client(&self) -> Option<Client> {
        self.inner.conn.lock().unwrap().as_ref().map(|c| c.client.clone())
    }

    /// Start watching a kind if nothing is watching it yet. Before the client is
    /// ready the request is remembered and started once it is.
    pub fn ensure(&self, kind: Kind) {
        if self.demo {
            return;
        }
        self.inner.wanted.lock().unwrap().insert(kind);
        self.watch(kind);
    }

    /// Watch `kind` on the live connection unless it already is.
    fn watch(&self, kind: Kind) {
        let Some(tx) = self.inner.tx.get().cloned() else { return };
        let (client, epoch, context) = {
            let mut slot = self.inner.conn.lock().unwrap();
            let Some(conn) = slot.as_mut() else { return };
            if !conn.running.insert(kind) {
                return;
            }
            (conn.client.clone(), conn.epoch, conn.context.clone())
        };
        if let Some(k) = spec(kind) {
            self.spawn(watch_kind(client, k, Feed { tx, epoch, context, inner: self.inner.clone() }));
        }
    }

    /// Stream one container's log, like `kubectl logs --timestamps -c <c> <pod>`
    /// with the Logs page's tail / since / previous options. Lines arrive raw
    /// ("<RFC3339> <text>") on `session`; failures arrive on `session | LOG_ERR`.
    pub fn stream_logs(&self, session: u64, namespace: &str, pod: &str, container: &str, opts: &LogOpts, tx: Tx) -> LogTail {
        let stop = Arc::new(AtomicBool::new(false));
        if self.demo {
            let (stop2, pod, container, opts) = (stop.clone(), pod.to_string(), container.to_string(), opts.clone());
            thread::spawn(move || demo::container_logs(session, pod, container, opts, stop2, tx));
            return LogTail { stop, task: None };
        }
        let Some(client) = self.client() else {
            let _ = tx.unbounded_send(Update::LogLines(session | LOG_ERR, vec!["not connected to a cluster yet".into()]));
            return LogTail { stop, task: None };
        };
        let api: Api<k8s_openapi::api::core::v1::Pod> = Api::namespaced(client, namespace);
        let lp = LogParams {
            container: Some(container.to_string()),
            follow: !opts.previous,
            previous: opts.previous,
            since_seconds: opts.since_secs,
            tail_lines: Some(opts.tail),
            timestamps: true,
            ..Default::default()
        };
        let name = pod.to_string();
        let task = runtime().spawn(async move {
            match api.log_stream(&name, &lp).await {
                Ok(stream) => {
                    let mut lines = stream.lines().ready_chunks(512);
                    while let Some(chunk) = lines.next().await {
                        let batch: Vec<String> = chunk.into_iter().filter_map(Result::ok).collect();
                        if tx.unbounded_send(Update::LogLines(session, batch)).is_err() {
                            return;
                        }
                    }
                }
                Err(e) => {
                    let msg = match &e {
                        kube::Error::Api(s) => format!("Error from server ({}): {}", s.reason, s.message),
                        e => e.to_string(),
                    };
                    let _ = tx.unbounded_send(Update::LogLines(session | LOG_ERR, vec![msg]));
                }
            }
        });
        LogTail { stop, task: Some(task) }
    }
}

/// Error messages for a `stream_logs` session arrive on `session | LOG_ERR`.
pub const LOG_ERR: u64 = 1 << 63;

/// The `kubectl logs` options the Logs page exposes.
#[derive(Clone, Debug, PartialEq)]
pub struct LogOpts {
    /// `--tail`
    pub tail: i64,
    /// `--since`, in seconds
    pub since_secs: Option<i64>,
    /// `--previous` (a one-shot dump of the crashed instance; no follow)
    pub previous: bool,
}

pub struct LogTail {
    stop: Arc<AtomicBool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for LogTail {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}

fn api_resource(k: &KindSpec) -> ApiResource {
    ApiResource::from_gvk_with_plural(&GroupVersionKind::gvk(k.group, k.version, k.kind), k.plural())
}

/// Retry delays for a watch that failed: doubling from the first to the cap.
const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// A kind the cluster doesn't serve (or won't let us read) is checked again this often.
const RETRY_MISSING: Duration = Duration::from_secs(60);

/// Watch one kind for as long as its connection lasts. When the watch fails
/// (a dropped connection, a laptop lid closed), it waits and starts over with
/// a full list, so the kind gets a fresh snapshot and goes back to "live"
/// rather than staying on the error.
async fn watch_kind(client: Client, k: &'static KindSpec, feed: Feed) {
    let api: Api<DynamicObject> = Api::all_with(client, &api_resource(k));
    let cfg = watcher::Config::default().page_size(500);
    let to_value = |o: DynamicObject| serde_json::to_value(o).unwrap_or(Value::Null);
    let mut live = false;
    let mut delay = RETRY_MIN;
    loop {
        let mut stream = watcher(api.clone(), cfg.clone()).boxed();
        let mut buf: Vec<Obj> = Vec::new();
        let wait = loop {
            let msg = match stream.try_next().await {
                Ok(Some(watcher::Event::Init)) => {
                    buf.clear();
                    continue;
                }
                Ok(Some(watcher::Event::InitApply(o))) => {
                    buf.push(Obj::parse(k.name, to_value(o)));
                    continue;
                }
                Ok(Some(watcher::Event::InitDone)) => {
                    delay = RETRY_MIN;
                    if !live {
                        live = true;
                        if !feed.send(Update::Status(k.name, "live".into())) {
                            return;
                        }
                    }
                    Update::Snapshot(k.name, std::mem::take(&mut buf))
                }
                Ok(Some(watcher::Event::Apply(o))) => Update::Upsert(k.name, Obj::parse(k.name, to_value(o))),
                Ok(Some(watcher::Event::Delete(o))) => Update::Delete(k.name, key_of(&to_value(o))),
                Ok(None) => return,
                Err(e) => {
                    live = false;
                    let (status, wait) = watch_failure(&e.to_string(), delay);
                    if !feed.send(Update::Status(k.name, status)) {
                        return;
                    }
                    break wait;
                }
            };
            if !feed.send(msg) {
                return;
            }
        };
        tokio::time::sleep(wait).await;
        delay = (delay * 2).min(RETRY_MAX);
    }
}

/// What a failed watch shows as its status, and how long to wait before trying again.
fn watch_failure(msg: &str, delay: Duration) -> (String, Duration) {
    if msg.contains("404") || msg.contains("NotFound") || msg.contains("not found") {
        ("not installed".into(), RETRY_MISSING)
    } else if msg.contains("403") || msg.contains("orbidden") {
        ("forbidden".into(), RETRY_MISSING)
    } else {
        (format!("reconnecting: {msg}"), delay)
    }
}

/// How often the sleep detector looks at the wall clock.
const WAKE_TICK: Duration = Duration::from_secs(5);
/// A wall-clock jump past this between two ticks means the machine slept.
const WAKE_GAP: Duration = Duration::from_secs(60);

/// Reconnect when the machine wakes from sleep. The app's timers stop while the
/// machine sleeps but the wall clock keeps going, so a tick that finds the wall
/// clock far ahead means it slept. Its connections are usually dead by then (a
/// half-open socket can hang a watch for minutes), so start new ones right away.
async fn wake_watch(source: Source) {
    let mut tick = tokio::time::interval(WAKE_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last = SystemTime::now();
    loop {
        tick.tick().await;
        let now = SystemTime::now();
        let slept = slept(last, now);
        last = now;
        if slept {
            source.reconnect();
            return;
        }
    }
}

/// Whether the wall clock moved from `last` to `now` by far more than one tick.
fn slept(last: SystemTime, now: SystemTime) -> bool {
    now.duration_since(last).is_ok_and(|gap| gap > WAKE_TICK + WAKE_GAP)
}

/// A Kubernetes CPU quantity in millicores.
pub fn cpu_milli(q: &str) -> f32 {
    if let Some(n) = q.strip_suffix('n') {
        n.parse::<f32>().unwrap_or(0.0) / 1_000_000.0
    } else if let Some(u) = q.strip_suffix('u') {
        u.parse::<f32>().unwrap_or(0.0) / 1_000.0
    } else if let Some(m) = q.strip_suffix('m') {
        m.parse().unwrap_or(0.0)
    } else {
        q.parse::<f32>().unwrap_or(0.0) * 1000.0
    }
}

/// A Kubernetes memory quantity in MiB.
pub fn mem_mi(q: &str) -> f32 {
    const UNITS: [(&str, f64); 10] = [
        ("Ki", 1024.0),
        ("Mi", 1048576.0),
        ("Gi", 1073741824.0),
        ("Ti", 1099511627776.0),
        ("k", 1e3),
        ("K", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("T", 1e12),
        ("", 1.0),
    ];
    for (suffix, mult) in UNITS {
        if let Some(n) = q.strip_suffix(suffix) {
            if let Ok(v) = n.parse::<f64>() {
                return (v * mult / 1048576.0) as f32;
            }
        }
    }
    0.0
}

/// metrics.k8s.io every 10s. Keeps retrying when metrics-server is missing or
/// still warming up, so CPU shows up as soon as it's available.
async fn metrics_loop(client: Client, feed: Feed) {
    let gvk = |kind| GroupVersionKind::gvk("metrics.k8s.io", "v1beta1", kind);
    let pod_api: Api<DynamicObject> =
        Api::all_with(client.clone(), &ApiResource::from_gvk_with_plural(&gvk("PodMetrics"), "pods"));
    let node_api: Api<DynamicObject> =
        Api::all_with(client, &ApiResource::from_gvk_with_plural(&gvk("NodeMetrics"), "nodes"));
    loop {
        match pod_api.list(&ListParams::default()).await {
            Ok(list) => {
                let rows = list
                    .items
                    .into_iter()
                    .map(|m| {
                        let v = serde_json::to_value(m).unwrap_or(Value::Null);
                        let (mut cpu, mut mem) = (0.0, 0.0);
                        for c in v["containers"].as_array().into_iter().flatten() {
                            cpu += cpu_milli(c["usage"]["cpu"].as_str().unwrap_or("0"));
                            mem += mem_mi(c["usage"]["memory"].as_str().unwrap_or("0"));
                        }
                        (key_of(&v), cpu, mem)
                    })
                    .collect();
                if !feed.send(Update::Metrics(rows)) {
                    return;
                }
            }
            Err(e) => log::info!("pod metrics: {e}"),
        }
        if let Ok(list) = node_api.list(&ListParams::default()).await {
            let rows = list
                .items
                .into_iter()
                .map(|m| {
                    let v = serde_json::to_value(m).unwrap_or(Value::Null);
                    (
                        v["metadata"]["name"].as_str().unwrap_or_default().to_string(),
                        cpu_milli(v["usage"]["cpu"].as_str().unwrap_or("0")),
                        mem_mi(v["usage"]["memory"].as_str().unwrap_or("0")),
                    )
                })
                .collect();
            if !feed.send(Update::NodeMetrics(rows)) {
                return;
            }
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

mod demo {
    use super::*;

    /// The demo cluster's API server. One minor before the last release that
    /// removed APIs, so the Checks tab has an upgrade to show.
    pub const SERVER_VERSION: &str = "v1.31.6";

    /// Two Helm releases whose stored manifests use removed APIs: one gone
    /// at the next minor, one already gone.
    fn helm_fixtures() -> Vec<Obj> {
        use base64::Engine;
        use std::io::Write;
        let b64 = base64::engine::general_purpose::STANDARD;
        let release = |ns: &str, name: &str, rev: i64, chart: &str, version: &str, manifest: &str| {
            let payload = json!({
                "name": name, "namespace": ns, "version": rev,
                "info": {"status": "deployed", "last_deployed": ts(86400 * 200), "description": "Upgrade complete"},
                "chart": {"metadata": {"name": chart, "version": version, "appVersion": version}},
                "manifest": manifest, "config": {}
            });
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            gz.write_all(payload.to_string().as_bytes()).unwrap();
            let inner = b64.encode(gz.finish().unwrap());
            Obj::parse("secrets", json!({
                "apiVersion": "v1", "kind": "Secret", "type": "helm.sh/release.v1",
                "metadata": {"name": format!("sh.helm.release.v1.{name}.v{rev}"), "namespace": ns, "resourceVersion": "1",
                             "creationTimestamp": ts(86400 * 200), "labels": {"owner": "helm", "name": name, "status": "deployed"}},
                "data": {"release": b64.encode(inner)}
            }))
        };
        vec![
            release("platform", "api-priority", 3, "api-priority", "0.4.1",
                "---\n# Source: api-priority/templates/flowschema.yaml\napiVersion: flowcontrol.apiserver.k8s.io/v1beta3\nkind: FlowSchema\nmetadata:\n  name: batch-jobs\nspec:\n  priorityLevelConfiguration:\n    name: workload-low\n---\n# Source: api-priority/templates/plc.yaml\napiVersion: flowcontrol.apiserver.k8s.io/v1beta3\nkind: PriorityLevelConfiguration\nmetadata:\n  name: workload-low\n"),
            release("monitoring", "legacy-exporter", 7, "legacy-exporter", "1.2.0",
                "---\n# Source: legacy-exporter/templates/pdb.yaml\napiVersion: policy/v1beta1\nkind: PodDisruptionBudget\nmetadata:\n  name: legacy-exporter\nspec:\n  minAvailable: 1\n---\n# Source: legacy-exporter/templates/deployment.yaml\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: legacy-exporter\n"),
            // A catalog app's chart, so the Checks tab offers Update.
            release("tools", "harbor", 4, "harbor", "1.10.0",
                "---\n# Source: harbor/templates/core/core-pdb.yaml\napiVersion: policy/v1beta1\nkind: PodDisruptionBudget\nmetadata:\n  name: harbor-core\nspec:\n  minAvailable: 1\n"),
        ]
    }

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
        /// Bare template (no probes, limits or securityContext), so the
        /// best-practice checks have something to show; the rest are hardened.
        lax: bool,
        env: Value,
    }

    fn template(d: &Dep) -> Value {
        let env = &d.env;
        if d.lax {
            return json!({"containers": [{"name": d.name, "image": d.image, "env": env, "ports": [{"containerPort": 8080, "name": "http"}]}]});
        }
        // Requests differ from app to app, so nodes have something to rank.
        let (cpu, mem) = [("20m", "64Mi"), ("50m", "128Mi"), ("80m", "256Mi")][d.name.len() % 3];
        json!({
            "automountServiceAccountToken": false,
            "securityContext": {"runAsNonRoot": true, "runAsUser": 10001},
            "containers": [{"name": d.name, "image": d.image, "env": env,
                            "ports": [{"containerPort": 8080, "name": "http"}],
                            "securityContext": {"allowPrivilegeEscalation": false},
                            "readinessProbe": {"httpGet": {"path": "/healthz", "port": "http"}},
                            "livenessProbe": {"httpGet": {"path": "/healthz", "port": "http"}},
                            "resources": {"requests": {"cpu": cpu, "memory": mem}, "limits": {"memory": "256Mi"}}}]
        })
    }

    fn dep_json(d: &Dep) -> Value {
        json!({
            "metadata": {"namespace": d.ns, "name": d.name, "creationTimestamp": ts(d.age), "generation": 3,
                         "uid": format!("uid-{}-{}", d.ns, d.name), "annotations": {"deployment.kubernetes.io/revision": "3"}},
            "spec": {"replicas": d.replicas, "paused": d.paused,
                     "selector": {"matchLabels": {"app": d.name}},
                     "template": {"metadata": {"labels": {"app": d.name}}, "spec": template(d)}},
            "status": {"readyReplicas": d.ready, "updatedReplicas": d.updated, "availableReplicas": d.ready,
                       "observedGeneration": 3,
                       "conditions": [{"type": "Progressing", "status": "True", "reason": "NewReplicaSetAvailable",
                                       "lastUpdateTime": ts(d.age), "lastTransitionTime": ts(d.age)}]}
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
        let resources = &template(d)["containers"][0]["resources"];
        json!({
            "metadata": {"namespace": d.ns, "name": format!("{}-{}-{:05x}", d.name, d.hash, i * 7919 % 0xfffff),
                         "creationTimestamp": ts(age), "labels": {"app": d.name},
                         "ownerReferences": [{"kind": "ReplicaSet", "name": format!("{}-{}", d.name, d.hash)}]},
            "spec": {"nodeName": node, "containers": [{"name": d.name, "image": d.image, "env": d.env, "resources": resources}]},
            "status": {"phase": if broken.is_some() {"Pending"} else {"Running"}, "podIP": format!("10.42.{}.{}", i / 250 % 250, i % 250),
                       "containerStatuses": [{"name": d.name, "ready": broken.is_none(), "restartCount": restarts,
                                              "state": state,
                                              "lastState": if broken == Some("CrashLoopBackOff") {json!({"terminated": {"reason": "OOMKilled"}})} else {json!({})}}]}
        })
    }

    /// Revisions 2 and 3 of prod/web-frontend, so Compare's "Previous
    /// revision" has something to show: revision 2 ran the previous image
    /// with debug logging.
    fn replica_sets(deps: &[Dep]) -> Vec<Obj> {
        let Some(d) = deps.iter().rev().find(|d| d.ns == "prod" && d.name == "web-frontend") else { return Vec::new() };
        let rs = |rev: &str, hash: &str, container: Value| {
            let name = format!("{}-{hash}", d.name);
            Obj::Raw(
                (d.ns.to_string(), name.clone()),
                json!({
                    "metadata": {"namespace": d.ns, "name": name, "creationTimestamp": ts(d.age),
                                 "annotations": {"deployment.kubernetes.io/revision": rev},
                                 "ownerReferences": [{"kind": "Deployment", "name": d.name, "uid": format!("uid-{}-{}", d.ns, d.name)}]},
                    "spec": {"replicas": if rev == "3" { d.replicas } else { 0 },
                             "template": {"metadata": {"labels": {"pod-template-hash": hash}}, "spec": {"containers": [container]}}}
                }),
            )
        };
        vec![
            rs("3", &d.hash, json!({"name": d.name, "image": d.image})),
            rs("2", "5f7d8c9b4", json!({"name": d.name, "image": "acme/web:v4.1.9", "env": [{"name": "LOG_LEVEL", "value": "debug"}]})),
        ]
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
                labels.insert("topology.kubernetes.io/zone".into(), json!(["zone-a", "zone-b", "zone-c"][i % 3]));
                let (cpu, mem, alloc_cpu, alloc_mem) = if i < 3 { ("4", "16Gi", "3800m", "14Gi") } else { ("16", "64Gi", "15500m", "60Gi") };
                let taints = if i == 17 { json!([{"key": "node.kubernetes.io/unschedulable", "effect": "NoSchedule", "timeAdded": ts(3 * 86400)}]) }
                    else if i < 3 { json!([{"key": "node-role.kubernetes.io/control-plane", "effect": "NoSchedule"}]) } else { json!([]) };
                Obj::Node(Node::from_json(&json!({
                    "metadata": {"name": n, "creationTimestamp": ts(86400 * (40 - i as i64 % 30)), "labels": labels},
                    "spec": {"unschedulable": i == 17, "podCIDR": format!("10.244.{i}.0/24"), "taints": taints},
                    "status": {"allocatable": {"cpu": alloc_cpu, "memory": alloc_mem},
                               "capacity": {"cpu": cpu, "memory": mem, "pods": if i < 3 { "110" } else { "250" }, "ephemeral-storage": "100Gi"},
                               "nodeInfo": {"kubeletVersion": if i >= 22 { "v1.27.12" } else { SERVER_VERSION }, "osImage": "Talos (v1.11.0)", "kernelVersion": "6.12.45-talos",
                                            "containerRuntimeVersion": "containerd://2.1.4", "architecture": "amd64"},
                               "addresses": [{"type": "InternalIP", "address": format!("10.0.0.{}", 10 + i)}],
                               "conditions": [{"type": "Ready", "status": if i == 21 {"False"} else {"True"}},
                                              {"type": "MemoryPressure", "status": if i == 9 {"True"} else {"False"}}]}
                })))
            })
            .collect();
        let _ = tx.unbounded_send(Update::Snapshot("nodes", node_objs));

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
            lax: false,
            env: json!([]),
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
        d.lax = true;
        deps.push(d);
        // Best-practice checks: a literal API key in env and a moving tag.
        let mut d = mk("payments", "payments-api".into(), "acme/payments:latest", 2, 9 * 86400);
        d.lax = true;
        d.env = json!([{"name": "PAYMENTS_API_KEY", "value": "pk_demo_4f9a2c"}, {"name": "LOG_LEVEL", "value": "info"}]);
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
        d.lax = true;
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
        // Points at a Service that doesn't exist (the env-var hostname check).
        let mut d = mk("payments", "orders-api".into(), "acme/orders:v1.4.0", 2, 3 * 86400);
        d.env = json!([{"name": "DATABASE_URL", "value": "postgres://orders@orders-db:5432/orders"}]);
        deps.push(d);
        // Catalog apps for the Apps page: two it detects, and one split over
        // mirrored images that has to be linked.
        for (ns, name, image, days) in [
            ("tools", "vaultwarden", "vaultwarden/server:1.36.0", 40),
            ("tools", "jellyfin", "jellyfin/jellyfin:10.11.11", 60),
            ("data", "tables-backend", "registry.example.com/baserow-backend:2.2.2", 90),
            ("data", "tables-web", "registry.example.com/baserow-web-frontend:2.2.2", 90),
        ] {
            deps.push(mk(ns, name.into(), image, 1, days * 86400));
        }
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
        // Compare: web-frontend in staging runs a release candidate ahead of prod.
        if let Some(p) = deps.iter().rev().find(|d| d.ns == "prod" && d.name == "web-frontend") {
            let staging = mk("staging", p.name.clone(), "acme/web:v4.3.0-rc.1", 2, 5 * 3600);
            deps.push(staging);
        }
        let _ = tx.unbounded_send(Update::Snapshot(
            "deployments",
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
        let _ = tx.unbounded_send(Update::Snapshot("pods", pods));
        let _ = tx.unbounded_send(Update::Snapshot("replicasets", replica_sets(&deps)));
        let services = deps
            .iter()
            .map(|d| {
                Obj::parse(
                    "services",
                    json!({"metadata": {"namespace": d.ns, "name": d.name, "creationTimestamp": ts(d.age)},
                           "spec": {"type": "ClusterIP", "selector": {"app": d.name}, "ports": [{"name": "http", "port": 80, "targetPort": 8080}]}}),
                )
            })
            .collect();
        let _ = tx.unbounded_send(Update::Snapshot("services", services));
        let _ = tx.unbounded_send(Update::Status("services", "live".into()));
        let _ = tx.unbounded_send(Update::Snapshot("replicasets", replica_sets(&deps)));
        let mut events: Vec<Obj> = Vec::new();
        for k in 0..400 {
            events.push(Obj::Event(fake_event(&deps, k, rng.random_range(5..7200))));
        }
        let _ = tx.unbounded_send(Update::Snapshot("events", events));
        let _ = tx.unbounded_send(Update::Snapshot("secrets", helm_fixtures()));
        let _ = tx.unbounded_send(Update::Status("secrets", "live".into()));
        for k in CORE_KINDS {
            let _ = tx.unbounded_send(Update::Status(k, "live".into()));
        }
        // Kinds the best-practice checks read: an Ingress without TLS, no PDBs.
        let ingress = json!({"metadata": {"namespace": "prod", "name": "web-frontend", "creationTimestamp": ts(30 * 86400)},
                             "spec": {"rules": [{"host": "shop.example.com", "http": {"paths": [{"path": "/", "pathType": "Prefix",
                                      "backend": {"service": {"name": "web-frontend", "port": {"number": 80}}}}]}}]}});
        for (kind, objs) in [("ingresses", vec![ingress]), ("poddisruptionbudgets", vec![]), ("serviceaccounts", vec![]), ("cronjobs", vec![]), ("statefulsets", vec![]), ("daemonsets", vec![])] {
            let objs = objs.into_iter().map(|v| Obj::Raw(key_of(&v), v)).collect();
            let _ = tx.unbounded_send(Update::Snapshot(kind, objs));
            let _ = tx.unbounded_send(Update::Status(kind, "live".into()));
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
            if tick % 4 == 1 {
                let rows = nodes
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        let (cores, mem_gi) = if i < 3 { (4.0, 16.0) } else { (16.0, 64.0) };
                        let cpu = 0.15 + (i * 37 % 60) as f32 / 100. + (t * 0.3 + i as f32).sin() * 0.03;
                        let mem = if i == 9 { 0.96 } else { 0.25 + (i * 53 % 55) as f32 / 100. };
                        (n.clone(), cores * 1000. * cpu, mem_gi * 1024. * mem)
                    })
                    .collect();
                let _ = tx.unbounded_send(Update::NodeMetrics(rows));
            }
            if tick % 3 == 0 {
                ev_id += 1;
                let _ = tx.unbounded_send(Update::Upsert("events", Obj::Event(fake_event(&deps, ev_id, 0))));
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
                let _ = tx.unbounded_send(Update::Upsert("pods", Obj::Pod(Pod::from_json(&crash))));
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
                let _ = tx.unbounded_send(Update::Upsert("deployments", Obj::Deployment(Deployment::from_json(
                    &dep_json(d),
                ))));
            }
        }
    }

    fn fake_event(deps: &[Dep], k: usize, secs_ago: i64) -> Event {
        let p = k * 13 % deps.len();
        let d = &deps[p];
        // The first pod of this deployment, so the event's object exists.
        let first: i64 = deps[..p].iter().map(|d| d.replicas).sum();
        let pod = format!("{}-{}-{:05x}", d.name, d.hash, first as usize * 7919 % 0xfffff);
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
            "involvedObject": {"kind": "Pod", "name": pod, "namespace": d.ns},
            "source": {"component": "kubelet"},
            "firstTimestamp": ts(secs_ago + 60 * (k % 5) as i64),
            "lastTimestamp": ts(secs_ago)
        }))
    }

    /// One container's log for the Logs page, kubectl `--timestamps` style:
    /// a backlog of `opts.tail` lines, then a live trickle (none for `previous`).
    pub fn container_logs(session: u64, pod: String, container: String, opts: LogOpts, stop: Arc<AtomicBool>, tx: Tx) {
        let mut rng = rand::rng();
        let paths = ["/api/v1/orders", "/api/v1/cart", "/healthz", "/api/v1/users/me", "/metrics", "/api/v1/search?q=k8s"];
        let mut n: u64 = 0;
        let now = Utc::now();
        let span = opts.since_secs.unwrap_or(1800).min(1800) as f64;
        let count = opts.tail.max(0) as usize;
        let stamp = |t: chrono::DateTime<Utc>| t.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let mut backlog: Vec<String> = (0..count)
            .map(|i| {
                let ago = span * (1.0 - i as f64 / count.max(1) as f64) * 1000.0;
                let t = now - chrono::Duration::milliseconds(ago as i64 + rng.random_range(0..400));
                format!("{} {}", stamp(t), entry(&mut rng, &container, &paths, &mut n))
            })
            .collect();
        if opts.previous {
            backlog.push(format!("{} panic: runtime error: invalid memory address or nil pointer dereference", stamp(now)));
            backlog.push(format!("{} [signal SIGSEGV: segmentation violation code=0x1 addr=0x0 pc=0x4a1f2c]", stamp(now)));
        }
        let _ = tx.unbounded_send(Update::LogLines(session, backlog));
        if opts.previous {
            return;
        }
        let _ = pod;
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(rng.random_range(250..900)));
            let batch: Vec<String> = (0..rng.random_range(1..4)).map(|_| format!("{} {}", stamp(Utc::now()), entry(&mut rng, &container, &paths, &mut n))).collect();
            if tx.unbounded_send(Update::LogLines(session, batch)).is_err() {
                return;
            }
        }
    }

    fn entry(rng: &mut impl Rng, container: &str, paths: &[&str], n: &mut u64) -> String {
        *n += 1;
        match rng.random_range(0..60) {
            0 | 1 => format!("level=error msg=\"upstream timed out after 3000ms\" component={container} req_id={:08x}", rng.random::<u32>()),
            2..=4 => format!("level=warn msg=\"slow query\" took={}ms table=orders", rng.random_range(200..1500)),
            5 => format!("level=debug msg=\"cache refresh\" keys={}", rng.random_range(10..400)),
            6..=9 => format!("10.244.0.1 - - \"GET /healthz HTTP/1.1\" 200 2 \"-\" \"kube-probe/1.34\""),
            _ => format!(
                "level=info method={} path={} status={} dur={}ms seq={}",
                ["GET", "GET", "POST", "PUT"][rng.random_range(0..4)],
                paths[rng.random_range(0..paths.len())],
                [200, 200, 200, 201, 204, 304, 404][rng.random_range(0..7)],
                rng.random_range(1..90),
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

    #[test]
    fn a_dropped_watch_retries_with_backoff_and_missing_kinds_wait_longer() {
        let d = Duration::from_secs(4);
        let (s, w) = watch_failure("watch stream failed: Error reading events stream: ServiceError: error reading a body from connection", d);
        assert!(s.starts_with("reconnecting: watch stream failed"));
        assert_eq!(w, d);
        assert_eq!(watch_failure("ApiError: the server could not find the requested resource: NotFound (404)", d), ("not installed".into(), RETRY_MISSING));
        assert_eq!(watch_failure("ApiError: pods is forbidden (403)", d), ("forbidden".into(), RETRY_MISSING));
    }

    #[test]
    fn only_a_big_wall_clock_jump_counts_as_sleep() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert!(!slept(t, t + WAKE_TICK));
        assert!(!slept(t, t + Duration::from_secs(30)));
        assert!(slept(t, t + Duration::from_secs(600)));
        // A clock set back is not sleep.
        assert!(!slept(t, t - Duration::from_secs(600)));
    }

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
    fn quantities() {
        assert_eq!(cpu_milli("250m"), 250.0);
        assert_eq!(cpu_milli("2"), 2000.0);
        assert!((cpu_milli("123456789n") - 123.456_79).abs() < 0.01);
        assert_eq!(mem_mi("128Mi"), 128.0);
        assert_eq!(mem_mi("1Gi"), 1024.0);
        assert!((mem_mi("65536Ki") - 64.0).abs() < 0.01);
    }

    #[test]
    fn pod_parse() {
        let v: Value = serde_json::from_str(POD).unwrap();
        match Obj::parse("pods", v) {
            Obj::Pod(p) => {
                assert_eq!(p.status, "CrashLoopBackOff");
                assert_eq!(p.restarts, 14);
                assert_eq!(p.deployment_name(), Some("api-gateway"));
            }
            _ => panic!("expected pod"),
        }
    }

    #[test]
    fn crashing_pod_puts_deployment_in_needs_attention() {
        let mut store = Store::default();
        let pod: Value = serde_json::from_str(POD).unwrap();
        let dep: Value = serde_json::from_str(DEPLOY).unwrap();
        store.apply(Update::Snapshot(
            "pods",
            vec![Obj::parse("pods", pod)],
        ));
        store.apply(Update::Snapshot(
            "deployments",
            vec![Obj::parse("deployments", dep)],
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
