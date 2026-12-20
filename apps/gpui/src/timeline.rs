//! The app's side of the change timeline. The recorder runs in the cluster
//! (apps/timeline, `rigel-timeline`); Rigel reads its index and entries through
//! the API server's service proxy, with the kubeconfig the rest of the app
//! uses, so who may read the timeline is plain RBAC (the reader role).
//!
//! Each cluster the UI asks about gets a poller thread that pulls new index
//! rows every few seconds and stops once nothing has asked for a while.
//! Entries (the objects behind a row) are fetched on demand and cached.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use rigel_timeline::api;
pub use rigel_timeline::record::{RECORDED, recorded};

use crate::timeline_store::{Entry, Row, parse_state_key, state_key};
use rigel_timeline::api::RowsReply;
use rigel_timeline::engine::Intent;

// ---------------------------------------------------------------- settings

/// This person's own settings: objects they've hidden, and where the recorder
/// lives in each cluster when it isn't the default namespace.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Objects whose changes aren't shown ("kind/ns/name").
    pub hidden: Vec<String>,
    /// context -> namespace of the recorder.
    pub namespaces: BTreeMap<String, String>,
}

const PREFS_FILE: &str = "gpui-timeline.json";

pub fn prefs() -> Prefs {
    shared().prefs.read().unwrap().clone()
}

pub fn set_prefs(p: Prefs) {
    crate::prefs::save_json(PREFS_FILE, &p);
    *shared().prefs.write().unwrap() = p;
    bump();
}

pub fn is_hidden(kind: &str, ns: &str, name: &str) -> bool {
    is_hidden_in(&shared().prefs.read().unwrap(), kind, ns, name)
}

pub fn is_hidden_in(p: &Prefs, kind: &str, ns: &str, name: &str) -> bool {
    rigel_timeline::record::is_bookkeeping(kind, name) || p.hidden.iter().any(|k| parse_state_key(k) == Some((kind, ns, name)))
}

/// Stop (or start again) showing an object's changes.
pub fn set_hidden(kind: &str, ns: &str, name: &str, hide: bool) {
    let mut p = prefs();
    let key = state_key(kind, ns, name);
    p.hidden.retain(|k| *k != key);
    if hide {
        p.hidden.push(key);
    }
    set_prefs(p);
}

/// The recorder's namespace in a cluster.
pub fn namespace(ctx: &str) -> String {
    prefs().namespaces.get(ctx).cloned().unwrap_or_else(|| api::DEFAULT_NAMESPACE.into())
}

pub fn set_namespace(ctx: &str, ns: &str) {
    let mut p = prefs();
    if ns == api::DEFAULT_NAMESPACE {
        p.namespaces.remove(ctx);
    } else {
        p.namespaces.insert(ctx.into(), ns.into());
    }
    set_prefs(p);
    // Look again in the new place.
    if let Some(i) = shared().indexes.read().unwrap().get(ctx) {
        *i.write().unwrap() = Index::default();
    }
    shared().pollers.lock().unwrap().remove(ctx);
}

// ---------------------------------------------------------------- the index

/// Where the recorder stands, as this person sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    /// Not asked yet.
    #[default]
    Checking,
    /// Nothing is installed in the recorder's namespace.
    NotInstalled,
    /// Installed, but the recorder isn't answering yet.
    Starting,
    /// Installed, and this person isn't bound to the reader role.
    NoAccess,
    Ready,
    /// The cluster or the recorder failed in some other way.
    Error(String),
}

/// What the UI reads: one cluster's index.
#[derive(Default)]
pub struct Index {
    pub rows: Vec<Row>,
    /// (kind, ns, name) -> positions in `rows`, oldest first.
    by_obj: HashMap<(String, String, String), Vec<usize>>,
    pub coverage: Vec<(i64, i64)>,
    pub status: Status,
    pub retention_days: u32,
    epoch: u64,
}

impl Index {
    pub fn push(&mut self, r: Row) {
        self.by_obj.entry((r.kind.clone(), r.ns.clone(), r.name.clone())).or_default().push(self.rows.len());
        self.rows.push(r);
    }

    pub fn of(&self, kind: &str, ns: &str, name: &str) -> Vec<&Row> {
        self.by_obj.get(&(kind.to_string(), ns.to_string(), name.to_string())).into_iter().flatten().map(|i| &self.rows[*i]).collect()
    }
}

struct Shared {
    prefs: RwLock<Prefs>,
    indexes: RwLock<HashMap<String, Arc<RwLock<Index>>>>,
    /// context -> when the UI last asked for it.
    pollers: Mutex<HashMap<String, Instant>>,
    entries: Mutex<HashMap<(String, String, u64), Entry>>,
    fetching: Mutex<HashSet<(String, String, u64)>>,
    generation: AtomicU64,
}

fn shared() -> &'static Shared {
    static S: OnceLock<Shared> = OnceLock::new();
    S.get_or_init(|| Shared {
        prefs: RwLock::new(crate::prefs::load_json(PREFS_FILE).unwrap_or_default()),
        indexes: RwLock::new(HashMap::new()),
        pollers: Mutex::new(HashMap::new()),
        entries: Mutex::new(HashMap::new()),
        fetching: Mutex::new(HashSet::new()),
        generation: AtomicU64::new(0),
    })
}

fn bump() {
    shared().generation.fetch_add(1, Ordering::Relaxed);
}

/// Bumped whenever any index or cached entry changes.
pub fn generation() -> u64 {
    shared().generation.load(Ordering::Relaxed)
}

/// The demo cluster's made-up context name.
pub const DEMO: &str = "demo";

/// The index for a context, kept fresh in the background while it's asked for.
pub fn index(ctx: &str) -> Arc<RwLock<Index>> {
    let s = shared();
    let found = s.indexes.read().unwrap().get(ctx).cloned();
    let i = match found {
        Some(i) => i,
        None => s.indexes.write().unwrap().entry(ctx.to_string()).or_default().clone(),
    };
    if ctx == DEMO {
        let mut w = i.write().unwrap();
        if w.status == Status::Checking {
            *w = crate::timeline_demo::index();
        }
        return i.clone();
    }
    let start = {
        let mut p = s.pollers.lock().unwrap();
        let fresh = !p.contains_key(ctx);
        p.insert(ctx.to_string(), Instant::now());
        fresh
    };
    if start {
        let (ctx, slot) = (ctx.to_string(), i.clone());
        std::thread::Builder::new().name("timeline-poll".into()).spawn(move || poll(ctx, slot)).ok();
    }
    i
}

/// Look again now rather than at the next tick (after an install, a grant).
pub fn refresh(ctx: &str) {
    shared().pollers.lock().unwrap().remove(ctx);
    if let Some(i) = shared().indexes.read().unwrap().get(ctx) {
        i.write().unwrap().status = Status::Checking;
    }
    bump();
}

/// One object's history, newest first.
pub fn history(ctx: &str, kind: &str, ns: &str, name: &str) -> Vec<Row> {
    let i = index(ctx);
    let r = i.read().unwrap();
    let mut out: Vec<Row> = r.of(kind, ns, name).into_iter().cloned().collect();
    out.reverse();
    out
}

/// An entry with its objects, if it's been fetched; asks for it otherwise
/// (the generation moves when it arrives).
pub fn entry(ctx: &str, row: &Row) -> Option<Entry> {
    let key = (ctx.to_string(), row.day.clone(), row.offset);
    if let Some(e) = shared().entries.lock().unwrap().get(&key) {
        return Some(e.clone());
    }
    if ctx == DEMO {
        let e = crate::timeline_demo::entry(row)?;
        shared().entries.lock().unwrap().insert(key, e.clone());
        return Some(e);
    }
    if shared().fetching.lock().unwrap().insert(key.clone()) {
        let (ctx, day, offset) = key.clone();
        std::thread::Builder::new()
            .name("timeline-entry".into())
            .spawn(move || {
                let ns = namespace(&ctx);
                let path = api::proxy_path(&ns, &format!("{}?day={day}&offset={offset}", api::ENTRY));
                if let Ok(text) = block_on(get(&ctx, &path)) {
                    if let Ok(e) = serde_json::from_str::<Entry>(&text) {
                        shared().entries.lock().unwrap().insert((ctx.clone(), day.clone(), offset), e);
                        bump();
                    }
                }
                shared().fetching.lock().unwrap().remove(&(ctx, day, offset));
            })
            .ok();
    }
    None
}

/// Whether an entry is on its way.
pub fn fetching(ctx: &str, row: &Row) -> bool {
    shared().fetching.lock().unwrap().contains(&(ctx.to_string(), row.day.clone(), row.offset))
}

/// The version before `row` for the same object: the entry's own `prev`, or
/// the previous entry's object.
pub fn previous(ctx: &str, row: &Row) -> Option<Value> {
    let e = entry(ctx, row)?;
    if e.prev.is_some() {
        return e.prev;
    }
    let i = index(ctx);
    let earlier: Option<Row> = {
        let r = i.read().unwrap();
        r.of(&row.kind, &row.ns, &row.name).into_iter().filter(|x| x.has_obj && (x.t, &x.day, x.offset) < (row.t, &row.day, row.offset)).last().cloned()
    };
    entry(ctx, &earlier?)?.obj
}

// ---------------------------------------------------------------- talking to the recorder

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime").block_on(f)
}

async fn client(ctx: &str) -> Result<kube::Client, String> {
    let opts = kube::config::KubeConfigOptions { context: Some(ctx.to_string()), ..Default::default() };
    let config = kube::Config::from_kubeconfig(&opts).await.map_err(|e| e.to_string())?;
    kube::Client::try_from(config).map_err(|e| e.to_string())
}

/// A failed request: its HTTP status (0 when it never got one) and message.
#[derive(Debug)]
pub struct Failure {
    pub code: u16,
    pub message: String,
}

fn failure(e: kube::Error) -> Failure {
    match e {
        kube::Error::Api(s) => Failure { code: s.code, message: s.message.clone() },
        other => Failure { code: 0, message: other.to_string() },
    }
}

async fn request(ctx: &str, req: http::Request<Vec<u8>>) -> Result<String, Failure> {
    let c = client(ctx).await.map_err(|message| Failure { code: 0, message })?;
    c.request_text(req).await.map_err(failure)
}

async fn get(ctx: &str, path: &str) -> Result<String, Failure> {
    request(ctx, http::Request::get(path).body(Vec::new()).expect("request")).await
}

/// What a failed rows request says about the recorder.
fn status_of(f: &Failure) -> Status {
    match f.code {
        403 => Status::NoAccess,
        404 => Status::NotInstalled,
        502 | 503 => Status::Starting,
        _ => Status::Error(f.message.clone()),
    }
}

const POLL: Duration = Duration::from_secs(5);
/// A poller stops this long after the UI last asked for its cluster.
const IDLE: Duration = Duration::from_secs(120);

fn poll(ctx: String, slot: Arc<RwLock<Index>>) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(_) => return,
    };
    rt.block_on(async move {
        let Ok(c) = client(&ctx).await.map_err(|e| {
            slot.write().unwrap().status = Status::Error(e);
            bump();
        }) else {
            shared().pollers.lock().unwrap().remove(&ctx);
            return;
        };
        loop {
            let asked = shared().pollers.lock().unwrap().get(&ctx).copied();
            // Gone (refresh or a namespace change starts a new poller) or idle.
            match asked {
                Some(at) if at.elapsed() < IDLE => {}
                Some(_) => {
                    shared().pollers.lock().unwrap().remove(&ctx);
                    return;
                }
                None => return,
            }
            let (after, epoch) = {
                let r = slot.read().unwrap();
                (r.rows.len(), r.epoch)
            };
            let ns = namespace(&ctx);
            let path = api::proxy_path(&ns, &format!("{}?after={after}&epoch={epoch}", api::ROWS));
            let req = http::Request::get(path).body(Vec::new()).expect("request");
            let res = c.request_text(req).await.map_err(failure);
            let wait = {
                let mut w = slot.write().unwrap();
                let before = (w.rows.len(), w.status.clone(), w.coverage.clone());
                match res.and_then(|t| serde_json::from_str::<RowsReply>(&t).map_err(|e| Failure { code: 0, message: e.to_string() })) {
                    Ok(r) => {
                        if r.epoch != w.epoch || r.from == 0 {
                            let status = Status::Ready;
                            *w = Index { epoch: r.epoch, status, ..Index::default() };
                        }
                        for row in r.rows {
                            w.push(row);
                        }
                        w.coverage = r.coverage;
                        w.retention_days = r.retention_days;
                        w.status = Status::Ready;
                    }
                    Err(f) => {
                        w.status = status_of(&f);
                    }
                }
                if (w.rows.len(), w.status.clone(), w.coverage.clone()) != before {
                    bump();
                }
                if w.status == Status::Ready { POLL } else { POLL * 2 }
            };
            tokio::time::sleep(wait).await;
        }
    });
}

/// The user name of a kubeconfig context, to credit changes made through Rigel.
pub fn user_of(ctx: &str) -> Option<String> {
    let k = kube::config::Kubeconfig::read().ok()?;
    k.contexts.into_iter().find(|c| c.name == ctx)?.context?.user
}

/// Rigel is about to change the named objects: tell the recorder, so the
/// change is credited to this person through Rigel.
pub fn note_rigel_write(ctx: &str, title: &str, ns: Option<&str>, names: Vec<String>, deletes: bool) {
    if names.is_empty() || ctx == DEMO {
        return;
    }
    let intent = Intent { title: title.into(), ns: ns.map(Into::into), names, deletes, user: user_of(ctx), at: 0 };
    let ctx = ctx.to_string();
    std::thread::Builder::new()
        .name("timeline-intent".into())
        .spawn(move || {
            let path = api::proxy_path(&namespace(&ctx), api::INTENT);
            let body = serde_json::to_vec(&intent).unwrap_or_default();
            let req = http::Request::post(path).header("Content-Type", "application/json").body(body).expect("request");
            let _ = block_on(request(&ctx, req));
        })
        .ok();
}

/// The metadata.name of every document in a manifest.
pub fn manifest_names(manifest: &str) -> Vec<String> {
    yaml_rust2::YamlLoader::load_from_str(manifest)
        .unwrap_or_default()
        .iter()
        .filter_map(|d| d["metadata"]["name"].as_str().map(String::from))
        .collect()
}

/// Every entry of a cluster's timeline matching nothing in particular, for
/// `rigel changes`: the rows and a way to read entries, fetched now.
pub fn fetch_all(ctx: &str) -> Result<(RowsReply, String), String> {
    let ns = namespace(ctx);
    let text = block_on(get(ctx, &api::proxy_path(&ns, &format!("{}?after=0", api::ROWS)))).map_err(|f| match status_of(&f) {
        Status::NotInstalled => "the change timeline isn't set up in this cluster. Set it up on Rigel's Timeline page.".to_string(),
        Status::NoAccess => "you don't have access to this cluster's change timeline (the rigel-timeline-reader role).".to_string(),
        Status::Starting => "the change recorder is starting; try again in a minute.".to_string(),
        _ => f.message,
    })?;
    let reply: RowsReply = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok((reply, ns))
}

/// Read one entry now (blocking), for `rigel changes --diff`.
pub fn fetch_entry(ctx: &str, ns: &str, row: &Row) -> Option<Entry> {
    let path = api::proxy_path(ns, &format!("{}?day={}&offset={}", api::ENTRY, row.day, row.offset));
    serde_json::from_str(&block_on(get(ctx, &path)).ok()?).ok()
}

// ---------------------------------------------------------------- access

/// One person, group or service account that may read the timeline.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Subject {
    /// "User", "Group" or "ServiceAccount".
    pub kind: String,
    /// For a service account, "namespace/name".
    pub name: String,
}

/// Who holds the reader role in the recorder's namespace, with the
/// RoleBinding that grants it.
pub async fn readers(ctx: &str, ns: &str) -> Result<Vec<(Subject, String)>, String> {
    let c = client(ctx).await?;
    let api: kube::Api<k8s_openapi::api::rbac::v1::RoleBinding> = kube::Api::namespaced(c, ns);
    let list = api.list(&Default::default()).await.map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for rb in list.items {
        if rb.role_ref.name != api::READER_ROLE {
            continue;
        }
        let binding = rb.metadata.name.clone().unwrap_or_default();
        for s in rb.subjects.unwrap_or_default() {
            let name = if s.kind == "ServiceAccount" { format!("{}/{}", s.namespace.clone().unwrap_or_else(|| ns.into()), s.name) } else { s.name };
            out.push((Subject { kind: s.kind, name }, binding.clone()));
        }
    }
    out.sort();
    Ok(out)
}

/// Users, groups and service accounts named in the cluster's bindings, with
/// how many bindings name each: who to suggest when granting access.
pub async fn known_subjects(ctx: &str) -> Vec<(Subject, usize)> {
    let Ok(c) = client(ctx).await else { return vec![] };
    let mut count: HashMap<Subject, usize> = HashMap::new();
    let mut add = |subjects: Option<Vec<k8s_openapi::api::rbac::v1::Subject>>| {
        for s in subjects.unwrap_or_default() {
            if s.name.starts_with("system:") {
                continue;
            }
            let name = if s.kind == "ServiceAccount" { format!("{}/{}", s.namespace.clone().unwrap_or_default(), s.name) } else { s.name };
            *count.entry(Subject { kind: s.kind, name }).or_default() += 1;
        }
    };
    let crbs: kube::Api<k8s_openapi::api::rbac::v1::ClusterRoleBinding> = kube::Api::all(c.clone());
    if let Ok(l) = crbs.list(&Default::default()).await {
        for b in l.items {
            add(b.subjects);
        }
    }
    let rbs: kube::Api<k8s_openapi::api::rbac::v1::RoleBinding> = kube::Api::all(c);
    if let Ok(l) = rbs.list(&Default::default()).await {
        for b in l.items {
            add(b.subjects);
        }
    }
    let mut out: Vec<(Subject, usize)> = count.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// Whether this person may create RoleBindings in the recorder's namespace,
/// so the page offers to grant access.
pub async fn can_grant(ctx: &str, ns: &str) -> bool {
    use k8s_openapi::api::authorization::v1::{ResourceAttributes, SelfSubjectAccessReview, SelfSubjectAccessReviewSpec};
    let Ok(c) = client(ctx).await else { return false };
    let review = SelfSubjectAccessReview {
        spec: SelfSubjectAccessReviewSpec {
            resource_attributes: Some(ResourceAttributes {
                group: Some("rbac.authorization.k8s.io".into()),
                resource: Some("rolebindings".into()),
                verb: Some("create".into()),
                namespace: Some(ns.into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    let api: kube::Api<SelfSubjectAccessReview> = kube::Api::all(c);
    api.create(&Default::default(), &review).await.ok().and_then(|r| r.status).is_some_and(|s| s.allowed)
}

/// How far an install has got, step by step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    /// The namespace, service account and roles exist.
    pub access: bool,
    pub volume_bound: bool,
    /// The recorder's pod is running and ready.
    pub running: bool,
    /// Why the pod isn't running yet ("pulling image", "ImagePullBackOff").
    pub waiting: Option<String>,
    /// The kubelet's message with it, when there is one.
    pub detail: Option<String>,
}

impl Progress {
    /// The pod is stuck rather than on its way (a bad image, a crash).
    pub fn stuck(&self) -> bool {
        matches!(self.waiting.as_deref(), Some("ImagePullBackOff" | "ErrImagePull" | "CrashLoopBackOff" | "CreateContainerConfigError" | "InvalidImageName"))
    }
}

pub async fn install_progress(ctx: &str, ns: &str) -> Progress {
    use k8s_openapi::api::core::v1::{Namespace, PersistentVolumeClaim, Pod, ServiceAccount};
    let Ok(c) = client(ctx).await else { return Progress::default() };
    let mut p = Progress::default();
    let nss: kube::Api<Namespace> = kube::Api::all(c.clone());
    let sas: kube::Api<ServiceAccount> = kube::Api::namespaced(c.clone(), ns);
    p.access = matches!(nss.get_opt(ns).await, Ok(Some(_))) && matches!(sas.get_opt(api::NAME).await, Ok(Some(_)));
    let pvcs: kube::Api<PersistentVolumeClaim> = kube::Api::namespaced(c.clone(), ns);
    p.volume_bound = pvcs.get_opt(api::NAME).await.ok().flatten().and_then(|v| v.status?.phase).as_deref() == Some("Bound");
    let pods: kube::Api<Pod> = kube::Api::namespaced(c, ns);
    let lp = kube::api::ListParams::default().labels(&format!("app.kubernetes.io/name={}", api::NAME));
    if let Ok(list) = pods.list(&lp).await {
        for pod in list.items {
            let st = pod.status.unwrap_or_default();
            let ready = st.conditions.unwrap_or_default().iter().any(|c| c.type_ == "Ready" && c.status == "True");
            if ready {
                p.running = true;
                p.waiting = None;
                break;
            }
            let waiting = st.container_statuses.unwrap_or_default().iter().find_map(|c| c.state.as_ref()?.waiting.clone());
            let why = waiting.as_ref().and_then(|w| w.reason.clone());
            p.detail = waiting.and_then(|w| w.message);
            p.waiting = Some(match why.as_deref() {
                Some("ContainerCreating") | None => "pulling image".to_string(),
                Some(r) => r.to_string(),
            });
        }
    }
    p
}

/// Run a future on a short-lived runtime on its own thread, and hand the
/// result to `done` there.
pub fn spawn<F, T>(f: F, done: impl FnOnce(T) + Send + 'static)
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    std::thread::Builder::new()
        .name("timeline-task".into())
        .spawn(move || {
            done(block_on(f));
            bump();
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_map_to_states() {
        let f = |code: u16| status_of(&Failure { code, message: "x".into() });
        assert_eq!(f(403), Status::NoAccess);
        assert_eq!(f(404), Status::NotInstalled);
        assert_eq!(f(503), Status::Starting);
        assert_eq!(f(0), Status::Error("x".into()));
    }

    #[test]
    fn hidden_objects() {
        let p = Prefs { hidden: vec![state_key("configmaps", "a", "app")], ..Prefs::default() };
        assert!(is_hidden_in(&p, "configmaps", "a", "app"));
        assert!(!is_hidden_in(&p, "configmaps", "b", "app"));
    }
}
