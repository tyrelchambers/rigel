//! The in-cluster recorder: watches every recorded kind and Warning events with
//! its own service account, keeps what changed on its volume, and serves the
//! index and entries on one port (see api.rs).
//!
//! `rigel-timeline --data /data --port 8080`. Retention comes from
//! RETENTION_DAYS (default 7). Run it outside a cluster with a kubeconfig to
//! try it locally.

use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{StreamExt, TryStreamExt};
use kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind};
use kube::runtime::watcher::{self, Event};
use kube::Client;
use rigel_timeline::api::{self, RowsReply};
use rigel_timeline::engine::{Engine, Intent};
use rigel_timeline::record::{KINDS, RecordedKind};
use serde_json::Value;

type Shared = Arc<Mutex<Engine>>;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn resource(k: &RecordedKind) -> ApiResource {
    ApiResource::from_gvk_with_plural(&GroupVersionKind::gvk(k.group, k.version, k.kind), k.name)
}

#[tokio::main]
async fn main() -> anyhow_lite::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let data = arg("--data").unwrap_or_else(|| "/data".into());
    let port: u16 = arg("--port").and_then(|p| p.parse().ok()).unwrap_or(api::PORT);
    let retention: u32 = std::env::var("RETENTION_DAYS").ok().and_then(|d| d.parse().ok()).unwrap_or(7);
    let started = now_ms();
    let mut engine = Engine::new(data.into(), started);
    engine.prune(retention, started);
    let engine: Shared = Arc::new(Mutex::new(engine));

    serve(engine.clone(), port, retention, started);

    let client = Client::try_default().await.map_err(|e| format!("no cluster: {e}"))?;
    for k in KINDS.iter() {
        tokio::spawn(watch_kind(client.clone(), k, engine.clone()));
    }
    tokio::spawn(watch_warnings(client.clone(), engine.clone()));

    let mut tick = tokio::time::interval(Duration::from_secs(60));
    let mut last_prune = started;
    loop {
        tick.tick().await;
        let now = now_ms();
        let mut e = engine.lock().unwrap();
        e.beat(now);
        if now - last_prune > 3_600_000 {
            last_prune = now;
            e.prune(retention, now);
        }
    }
}

/// Watch one kind for good: a list (snapshot), then changes, relisting after
/// errors with the watcher's own backoff.
async fn watch_kind(client: Client, k: &'static RecordedKind, engine: Shared) {
    let ar = resource(k);
    let api: Api<DynamicObject> = Api::all_with(client, &ar);
    let mut buf: Vec<Value> = Vec::new();
    loop {
        let mut s = watcher::watcher(api.clone(), watcher::Config::default()).boxed();
        loop {
            match s.try_next().await {
                Ok(Some(ev)) => match ev {
                    Event::Init => buf.clear(),
                    Event::InitApply(o) => buf.extend(to_value(o, k)),
                    Event::InitDone => engine.lock().unwrap().snapshot(k.name, std::mem::take(&mut buf), now_ms()),
                    Event::Apply(o) => {
                        if let Some(v) = to_value(o, k) {
                            engine.lock().unwrap().apply(k.name, v, now_ms());
                        }
                    }
                    Event::Delete(o) => {
                        if let Some(v) = to_value(o, k) {
                            engine.lock().unwrap().delete(k.name, v, now_ms());
                        }
                    }
                },
                Ok(None) => break,
                Err(e) => {
                    log::warn!("{}: {e}", k.name);
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// A watched object as JSON, with apiVersion and kind filled in.
fn to_value(o: DynamicObject, k: &RecordedKind) -> Option<Value> {
    let mut v = serde_json::to_value(o).ok()?;
    if let Some(m) = v.as_object_mut() {
        m.insert("apiVersion".into(), Value::String(k.api_version()));
        m.insert("kind".into(), Value::String(k.kind.into()));
    }
    Some(v)
}

async fn watch_warnings(client: Client, engine: Shared) {
    let ar = ApiResource::from_gvk_with_plural(&GroupVersionKind::gvk("", "v1", "Event"), "events");
    let api: Api<DynamicObject> = Api::all_with(client.clone(), &ar);
    let rss = ApiResource::from_gvk_with_plural(&GroupVersionKind::gvk("apps", "v1", "ReplicaSet"), "replicasets");
    loop {
        let cfg = watcher::Config::default().fields("type=Warning");
        let mut s = watcher::watcher(api.clone(), cfg).boxed();
        loop {
            match s.try_next().await {
                Ok(Some(Event::Apply(o) | Event::InitApply(o))) => {
                    let Ok(v) = serde_json::to_value(o) else { continue };
                    let uid = v.pointer("/metadata/uid").and_then(|u| u.as_str()).unwrap_or_default().to_string();
                    if uid.is_empty() || engine.lock().unwrap().has_warning(&uid) {
                        continue;
                    }
                    let (owner, via) = pod_owner(&client, &rss, &v).await;
                    engine.lock().unwrap().event(&v, owner, via, now_ms());
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(e) => {
                    log::warn!("events: {e}");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

fn controller(v: &Value) -> Option<(String, String)> {
    let refs = v.pointer("/metadata/ownerReferences")?.as_array()?;
    let r = refs.iter().find(|r| r.get("controller").and_then(|c| c.as_bool()) == Some(true)).or(refs.first())?;
    Some((r.get("kind")?.as_str()?.to_string(), r.get("name")?.as_str()?.to_string()))
}

/// For a Pod's warning: the workload that owns the Pod ("deployments/web") and
/// the ReplicaSet in between. Pods that are gone already have neither.
async fn pod_owner(client: &Client, rss: &ApiResource, ev: &Value) -> (Option<String>, Option<String>) {
    let s = |p: &str| ev.pointer(p).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    if s("/involvedObject/kind") != "Pod" {
        return (None, None);
    }
    let (ns, name) = (s("/involvedObject/namespace"), s("/involvedObject/name"));
    let pods: Api<DynamicObject> = Api::namespaced_with(client.clone(), &ns, &ApiResource::from_gvk_with_plural(&GroupVersionKind::gvk("", "v1", "Pod"), "pods"));
    let Ok(pod) = pods.get(&name).await else { return (None, None) };
    let Some((kind, owner)) = serde_json::to_value(pod).ok().as_ref().and_then(controller) else { return (None, None) };
    if kind == "ReplicaSet" {
        let api: Api<DynamicObject> = Api::namespaced_with(client.clone(), &ns, rss);
        if let Ok(rs) = api.get(&owner).await {
            if let Some((k2, dep)) = serde_json::to_value(rs).ok().as_ref().and_then(controller) {
                if k2 == "Deployment" {
                    return (Some(format!("deployments/{dep}")), Some(owner));
                }
            }
        }
        return (Some(format!("replicasets/{owner}")), None);
    }
    (Some(format!("{}/{owner}", rigel_timeline::engine::event_kind(&kind))), None)
}

fn serve(engine: Shared, port: u16, retention: u32, started: i64) {
    let server = match tiny_http::Server::http(("0.0.0.0", port)) {
        Ok(s) => s,
        Err(e) => {
            log::error!("can't listen on {port}: {e}");
            std::process::exit(1);
        }
    };
    log::info!("listening on {port}");
    std::thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let url = req.url().to_string();
            let (path, query) = url.split_once('?').unwrap_or((&url, ""));
            let q = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(&format!("{k}="))).map(|v| v.to_string());
            let json = |body: String| tiny_http::Response::from_string(body).with_header("Content-Type: application/json".parse::<tiny_http::Header>().unwrap());
            let reply = match (req.method(), path) {
                (tiny_http::Method::Get, api::HEALTH) => tiny_http::Response::from_string("ok"),
                (tiny_http::Method::Get, api::ROWS) => {
                    let e = engine.lock().unwrap();
                    let after: usize = q("after").and_then(|a| a.parse().ok()).unwrap_or(0);
                    let same_epoch = q("epoch").and_then(|x| x.parse::<u64>().ok()) == Some(e.epoch);
                    let from = if same_epoch { after.min(e.rows.len()) } else { 0 };
                    let r = RowsReply {
                        epoch: e.epoch,
                        from,
                        rows: e.rows[from..].to_vec(),
                        coverage: e.coverage.clone(),
                        retention_days: retention,
                        started,
                        version: env!("CARGO_PKG_VERSION").into(),
                    };
                    json(serde_json::to_string(&r).unwrap_or_default())
                }
                (tiny_http::Method::Get, api::ENTRY) => {
                    let e = engine.lock().unwrap();
                    let found = q("day").zip(q("offset").and_then(|o| o.parse().ok())).and_then(|(d, o)| e.read_at(&d, o));
                    match found {
                        Some(entry) => json(serde_json::to_string(&entry).unwrap_or_default()),
                        None => tiny_http::Response::from_string("not found").with_status_code(404),
                    }
                }
                (tiny_http::Method::Post, api::INTENT) => {
                    let mut body = String::new();
                    let _ = req.as_reader().take(64 * 1024).read_to_string(&mut body);
                    match serde_json::from_str::<Intent>(&body) {
                        Ok(i) => {
                            engine.lock().unwrap().intent(i, now_ms());
                            tiny_http::Response::from_string("").with_status_code(204)
                        }
                        Err(e) => tiny_http::Response::from_string(e.to_string()).with_status_code(400),
                    }
                }
                _ => tiny_http::Response::from_string("not found").with_status_code(404),
            };
            let _ = req.respond(reply);
        }
    });
}

/// `main`'s error: a message, printed once.
mod anyhow_lite {
    pub type Result = std::result::Result<(), Error>;
    pub struct Error(String);
    impl std::fmt::Debug for Error {
        fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }
    impl From<String> for Error {
        fn from(s: String) -> Self {
            Error(s)
        }
    }
}
