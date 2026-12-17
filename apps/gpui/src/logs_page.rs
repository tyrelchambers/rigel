//! The Logs page: pick a Deployment, StatefulSet, DaemonSet or Pod on the left,
//! and every matching pod's containers stream into one timestamp-sorted list on
//! the right. Mirrors apps/web/src/panels/logs (LogsPanel, logDisplay,
//! logTargets): follow/pause, filter with highlight (substring or regex),
//! errors-only, probe hiding, wrap, per-line level badges, pod isolation,
//! container / tail / since / previous options, copy, download and an
//! "Ask Claude about this line" handoff to the assistant.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt, AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, FollowMode, FontWeight, HighlightStyle,
    ListAlignment, ListState, MouseButton, MouseDownEvent, Pixels, Point, Rgba, SharedString, StyledText, Subscription,
    Transformation, UniformListScrollHandle, Window, anchored, deferred, div, list, percentage, px, rgb, rgba, uniform_list,
};
use regex::{Regex, RegexBuilder};

use crate::input::{InputEvent, TextInput};
use crate::model::{Pod, PodState};
use crate::source::{LOG_ERR, LogOpts, LogTail, Source, Tx, Update};
use crate::store::Store;
use crate::theme as t;
use crate::ui::{icon, mono, sans};

/// Max retained lines; the oldest drop past this (logDisplay MAX_LINES).
pub const MAX_LINES: usize = 5000;
const KINDS: [(&str, &str); 4] = [("deployments", "Deploy"), ("statefulsets", "STS"), ("daemonsets", "DS"), ("pods", "Pods")];
const POD_COLORS: [u32; 8] = [0x60a5fa, 0x34d399, 0xfb923c, 0xa855f7, 0xec4899, 0x22d3ee, 0xfacc15, 0x2dd4bf];
const TAILS: [i64; 3] = [200, 500, 1000];
const SINCES: [(&str, &str); 3] = [("", "All time"), ("5m", "5m"), ("1h", "1h")];

/// FNV-1a over the pod name, the same index the web app uses.
fn pod_color(name: &str) -> Rgba {
    let mut h: u32 = 0x811c9dc5;
    for b in name.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    rgb(POD_COLORS[(h % 8) as usize])
}

/// "big-o-6c9f-r929r" → "r929r" (shortPodId).
fn short_id(pod: &str) -> &str {
    pod.rsplit_once('-').map_or(pod, |(_, s)| s)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

/// detectLevel: a word-boundary, case-insensitive level token; error (incl.
/// fatal/panic) beats warn beats info beats debug.
fn detect_level(text: &str) -> Option<Level> {
    let (mut warn, mut info, mut debug) = (false, false, false);
    for w in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        let w = w.to_ascii_lowercase();
        match w.as_str() {
            "error" | "fatal" | "panic" => return Some(Level::Error),
            "warn" | "warning" => warn = true,
            "info" => info = true,
            "debug" => debug = true,
            _ => {}
        }
    }
    if warn {
        Some(Level::Warn)
    } else if info {
        Some(Level::Info)
    } else if debug {
        Some(Level::Debug)
    } else {
        None
    }
}

/// isErrorLine: drives errors-only and the error count (substring match).
fn is_error_line(text: &str) -> bool {
    let l = text.to_ascii_lowercase();
    l.contains("error") || l.contains("fatal") || l.contains("panic")
}

static PROBE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"kube-probe|(?:GET|HEAD)\s+/(?:healthz|health|readyz|ready|livez|live|ping)(?:\s|\?|"|$)"#).unwrap());

/// isProbeLine (packages/k8s): kubelet and health-check noise.
fn is_probe(text: &str) -> bool {
    PROBE_RE.is_match(text)
}

static ISO_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})$").unwrap());

/// parseLogLine: a leading RFC 3339 timestamp (kubectl `--timestamps`) is split off.
fn parse_line(raw: &str) -> (Option<DateTime<Utc>>, &str) {
    if let Some((first, rest)) = raw.split_once(' ') {
        if !first.is_empty() && ISO_RE.is_match(first) {
            if let Ok(ts) = DateTime::parse_from_rfc3339(first) {
                return (Some(ts.with_timezone(&Utc)), rest);
            }
        }
    }
    (None, raw)
}

/// "HH:MM:SS" or "HH:MM:SS.mmm" in local time; "" without a timestamp.
fn format_ts(ts: Option<DateTime<Utc>>, millis: bool) -> String {
    ts.map(|t| t.with_timezone(&Local).format(if millis { "%H:%M:%S%.3f" } else { "%H:%M:%S" }).to_string()).unwrap_or_default()
}

/// The compiled filter (buildLogQuery): substring or case-insensitive regex.
/// An invalid regex matches nothing and reports the error.
enum Query {
    All,
    Re(Regex),
    Invalid(String),
}

impl Query {
    fn build(q: &str, use_regex: bool) -> Query {
        if q.is_empty() {
            return Query::All;
        }
        let pat = if use_regex { q.to_string() } else { regex::escape(q) };
        match RegexBuilder::new(&pat).case_insensitive(true).build() {
            Ok(re) => Query::Re(re),
            Err(e) => Query::Invalid(e.to_string()),
        }
    }
    fn test(&self, text: &str) -> bool {
        match self {
            Query::All => true,
            Query::Re(re) => re.is_match(text),
            Query::Invalid(_) => false,
        }
    }
    fn ranges(&self, text: &str) -> Vec<std::ops::Range<usize>> {
        match self {
            Query::Re(re) => re.find_iter(text).filter(|m| !m.is_empty()).map(|m| m.range()).collect(),
            _ => Vec::new(),
        }
    }
    fn error(&self) -> Option<&str> {
        if let Query::Invalid(e) = self { Some(e) } else { None }
    }
}

/// Coarse run state of a source: the row's bar and pill colour.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Health {
    Running,
    Degraded,
    Stopped,
}

impl Health {
    fn color(self) -> Rgba {
        match self {
            Health::Running => t::ok(),
            Health::Degraded => t::warn(),
            Health::Stopped => t::border_strong(),
        }
    }
    fn label(self) -> &'static str {
        match self {
            Health::Running => "Running",
            Health::Degraded => "Degraded",
            Health::Stopped => "Stopped",
        }
    }
}

/// statusFor (logTargets): "ready/total" for workloads, the phase for pods.
fn workload_health(ready: i64, total: i64) -> Health {
    if total == 0 {
        Health::Stopped
    } else if ready >= total {
        Health::Running
    } else {
        Health::Degraded
    }
}

#[derive(Clone, PartialEq, Debug)]
struct Src {
    kind: usize,
    namespace: String,
    name: String,
    status: String,
    health: Health,
    /// matchLabels for workloads; empty for a pod (or a workload without any)
    selector: Vec<(String, String)>,
}

impl Src {
    fn same(&self, o: &Src) -> bool {
        self.kind == o.kind && self.namespace == o.namespace && self.name == o.name
    }
    fn matches(&self, p: &Pod) -> bool {
        if p.namespace != self.namespace {
            return false;
        }
        if self.kind == 3 {
            return p.name == self.name;
        }
        !self.selector.is_empty() && self.selector.iter().all(|(k, v)| p.labels.iter().any(|(pk, pv)| pk == k && pv == v))
    }
}

struct Line {
    id: u64,
    pod: u16,
    container: u16,
    ts: Option<DateTime<Utc>>,
    level: Option<Level>,
    err: bool,
    probe: bool,
    text: SharedString,
}

/// Insert keeping the buffer sorted by timestamp (sortByTimestamp): stable, so
/// equal stamps keep arrival order; lines without one sort to the end.
fn insert_sorted(buf: &mut VecDeque<Line>, line: Line) {
    let key = |l: &Line| l.ts.map_or(i64::MAX, |t| t.timestamp_nanos_opt().unwrap_or(i64::MAX));
    let k = key(&line);
    if buf.back().is_none_or(|b| key(b) <= k) {
        buf.push_back(line);
    } else {
        let at = buf.partition_point(|l| key(l) <= k);
        buf.insert(at, line);
    }
    while buf.len() > MAX_LINES {
        buf.pop_front();
    }
}

/// The line plus up to 5 before and 5 after (lineContext).
fn context_range(len: usize, ix: usize) -> std::ops::Range<usize> {
    ix.saturating_sub(5)..(ix + 6).min(len)
}

/// How ListState must change to go from `old` ids to `new` ids: rows dropped
/// off the front, then one splice (start, old count, new count).
fn list_diff(old: &[u64], new: &[u64]) -> (usize, usize, usize, usize) {
    let drop = new.first().and_then(|f| old.iter().position(|x| x == f)).unwrap_or(0);
    let rest = &old[drop..];
    let common = rest.iter().zip(new).take_while(|(a, b)| a == b).count();
    (drop, common, rest.len() - common, new.len() - common)
}

pub type LogsEvent = crate::app::PageEvent;

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Container,
    Tail,
    Since,
    Line(u64),
}

pub struct LogsPage {
    source: Source,
    tx: Tx,
    kind: usize,
    search: Entity<TextInput>,
    filter: Entity<TextInput>,
    _subs: Vec<Subscription>,

    items: Vec<Src>,
    total: usize,
    loading: bool,
    items_key: Option<(u64, usize, String, Option<String>)>,
    sidebar_scroll: UniformListScrollHandle,

    selected: Option<Src>,
    pending: Option<Src>,
    /// A "View logs" request from elsewhere: (kind index, namespace, name).
    focus: Option<(usize, String, String)>,
    /// Name registries a line's `pod` / `container` index into.
    pods: Vec<String>,
    containers: Vec<String>,
    tails: HashMap<(u16, u16), LogTail>,
    sessions: HashMap<u64, (u16, u16)>,
    next_session: u64,

    lines: VecDeque<Line>,
    next_id: u64,
    /// Bumped whenever the buffer changes.
    buf_gen: u64,
    /// Pods / containers that have produced lines, in first-seen order.
    line_pods: Vec<u16>,
    line_containers: Vec<u16>,
    errors: usize,
    visible: Vec<u32>,
    visible_ids: Vec<u64>,
    visible_key: Option<(u64, String, bool, bool, bool, Option<u16>, Option<u16>)>,
    query: Query,
    list: ListState,

    use_regex: bool,
    errors_only: bool,
    hide_probes: bool,
    wrap: bool,
    paused: bool,
    previous: bool,
    tail: i64,
    since: &'static str,
    container: Option<u16>,
    isolated: Option<u16>,
    dropped: u64,
    error: Option<String>,
    expanded: HashSet<u64>,
    menu: Option<Menu>,
    menu_at: Point<Pixels>,
    /// Options changed: the app restarts the stream with its pods.
    reissue_pending: bool,
}

impl EventEmitter<LogsEvent> for LogsPage {}

impl LogsPage {
    pub fn new(source: Source, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = unbounded::<Update>();
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(Some(u)) = rx.try_recv().map(Some) {
                    batch.push(u);
                }
                if this
                    .update(cx, |p, cx| {
                        for u in batch {
                            if let Update::LogLines(s, lines) = u {
                                p.push(s, lines);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let search = cx.new(|cx| TextInput::new("Search sources…", cx));
        let filter = cx.new(|cx| TextInput::new("Filter logs…", cx));
        let subs = vec![
            cx.subscribe_in(&search, window, |_, input, ev: &InputEvent, _, cx| {
                if let InputEvent::Cancel = ev {
                    input.update(cx, |i, cx| i.set_text("", cx));
                }
                cx.notify();
            }),
            cx.subscribe_in(&filter, window, |_, input, ev: &InputEvent, _, cx| {
                if let InputEvent::Cancel = ev {
                    input.update(cx, |i, cx| i.set_text("", cx));
                }
                cx.notify();
            }),
        ];
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        LogsPage {
            source,
            tx,
            kind: 0,
            search,
            filter,
            _subs: subs,
            items: Vec::new(),
            total: 0,
            loading: false,
            items_key: None,
            sidebar_scroll: UniformListScrollHandle::new(),
            selected: None,
            pending: None,
            focus: None,
            pods: Vec::new(),
            containers: Vec::new(),
            tails: HashMap::new(),
            sessions: HashMap::new(),
            next_session: 1,
            lines: VecDeque::new(),
            next_id: 1,
            buf_gen: 0,
            line_pods: Vec::new(),
            line_containers: Vec::new(),
            errors: 0,
            visible: Vec::new(),
            visible_ids: Vec::new(),
            visible_key: None,
            query: Query::All,
            list,
            use_regex: false,
            errors_only: false,
            hide_probes: false,
            wrap: false,
            paused: false,
            previous: false,
            tail: 200,
            since: "",
            container: None,
            isolated: None,
            dropped: 0,
            error: None,
            expanded: HashSet::new(),
            menu: None,
            menu_at: Point::default(),
            reissue_pending: false,
        }
    }

    /// Watches the page needs. Pods and deployments are always on.
    pub const KINDS: &'static [&'static str] = &["statefulsets", "daemonsets"];

    /// Leaving the page closes the stream, like the panel unmounting.
    pub fn stop(&mut self) {
        if self.selected.is_some() || !self.tails.is_empty() {
            self.close_stream();
        }
        self.pending = None;
        self.menu = None;
    }

    /// Open a workload's or pod's logs (goToLogs): kind is "pod", "deployment",
    /// "statefulset" or "daemonset". Selected once the source list has it.
    #[allow(dead_code)] // for "View logs" entry points elsewhere (goToLogs)
    pub fn focus(&mut self, kind: &str, namespace: &str, name: &str, cx: &mut Context<Self>) {
        let k = match kind {
            "deployment" => 0,
            "statefulset" => 1,
            "daemonset" => 2,
            "pod" => 3,
            _ => return,
        };
        if self.kind != k {
            self.change_kind(k);
        }
        self.search.update(cx, |i, cx| i.set_text("", cx));
        self.items_key = None;
        self.focus = Some((k, namespace.to_string(), name.to_string()));
        cx.notify();
    }

    pub fn toggle_wrap(&mut self, cx: &mut Context<Self>) {
        self.wrap = !self.wrap;
        self.list.remeasure();
        cx.notify();
    }

    fn push(&mut self, session: u64, raw: Vec<String>) {
        if session & LOG_ERR != 0 {
            if self.sessions.contains_key(&(session & !LOG_ERR)) {
                if let Some(m) = raw.into_iter().last() {
                    self.error = Some(m);
                }
            }
            return;
        }
        let Some(&(pod, container)) = self.sessions.get(&session) else { return };
        if self.paused && !self.previous {
            // The stream keeps running; paused lines are dropped, not queued.
            // (A previous-instance dump is one-shot and can't be paused.)
            self.dropped += raw.len() as u64;
            return;
        }
        for r in raw {
            let (ts, text) = parse_line(&r);
            let line = Line {
                id: self.next_id,
                pod,
                container,
                ts,
                level: detect_level(text),
                err: is_error_line(text),
                probe: is_probe(text),
                text: text.to_string().into(),
            };
            self.next_id += 1;
            insert_sorted(&mut self.lines, line);
        }
        self.buffer_changed();
    }

    fn buffer_changed(&mut self) {
        self.buf_gen += 1;
        self.line_pods.clear();
        self.line_containers.clear();
        self.errors = 0;
        for l in &self.lines {
            if !self.line_pods.contains(&l.pod) {
                self.line_pods.push(l.pod);
            }
            if !self.line_containers.contains(&l.container) {
                self.line_containers.push(l.container);
            }
            self.errors += l.err as usize;
        }
    }

    /// Called by the app on render: rebuild the sidebar when the cluster
    /// changed, and start tails for pods that joined the selected workload.
    pub fn sync(&mut self, store: &Store, ns: &Option<String>, cx: &mut Context<Self>) {
        let q = self.search.read(cx).text().trim().to_lowercase();
        let key = (store.generation, self.kind, q.clone(), ns.clone());
        if self.items_key.as_ref() == Some(&key) {
            return;
        }
        self.items_key = Some(key);
        let in_ns = |n: &str| ns.as_ref().is_none_or(|x| x == n);
        let mut all = Vec::new();
        match self.kind {
            0 => {
                for d in store.deployments.values().filter(|d| in_ns(&d.namespace)) {
                    let selector = d.selector.split(',').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
                    all.push(Src {
                        kind: 0,
                        namespace: d.namespace.clone(),
                        name: d.name.clone(),
                        status: format!("{}/{}", d.ready, d.desired),
                        health: workload_health(d.ready, d.desired),
                        selector,
                    });
                }
            }
            1 | 2 => {
                let kind = KINDS[self.kind].0;
                for ((n, name), v) in store.of(kind).iter().filter(|((n, _), _)| in_ns(n)) {
                    let st = &v["status"];
                    let (ready, total) = if self.kind == 2 {
                        (st["numberReady"].as_i64().unwrap_or(0), st["desiredNumberScheduled"].as_i64().unwrap_or(0))
                    } else {
                        (st["readyReplicas"].as_i64().unwrap_or(0), st["replicas"].as_i64().unwrap_or(0))
                    };
                    let mut selector: Vec<(String, String)> = v["spec"]["selector"]["matchLabels"]
                        .as_object()
                        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
                        .unwrap_or_default();
                    selector.sort();
                    all.push(Src {
                        kind: self.kind,
                        namespace: n.clone(),
                        name: name.clone(),
                        status: format!("{ready}/{total}"),
                        health: workload_health(ready, total),
                        selector,
                    });
                }
            }
            _ => {
                for p in store.pods.values().filter(|p| in_ns(&p.namespace)) {
                    let phase = match p.phase {
                        PodState::Running => "Running",
                        PodState::Succeeded => "Succeeded",
                        PodState::Failed => "Failed",
                        PodState::Pending => "Pending",
                    };
                    let ok = matches!(p.phase, PodState::Running | PodState::Succeeded);
                    all.push(Src {
                        kind: 3,
                        namespace: p.namespace.clone(),
                        name: p.name.clone(),
                        status: phase.to_string(),
                        health: if ok { Health::Running } else { Health::Degraded },
                        selector: Vec::new(),
                    });
                }
            }
        }
        self.total = all.len();
        let kind_name = if self.kind == 3 { "pods" } else { KINDS[self.kind].0 };
        self.loading = !self.source.demo && all.is_empty() && store.status.get(kind_name).is_none_or(|s| s != "live");
        let mut items: Vec<Src> =
            all.into_iter().filter(|s| q.is_empty() || s.name.to_lowercase().contains(&q) || s.namespace.to_lowercase().contains(&q)).collect();
        items.sort_by(|a, b| a.namespace.cmp(&b.namespace).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.name.cmp(&b.name)));
        self.items = items;

        // A pending "View logs" request: select its row once it shows up.
        if let Some((k, n, name)) = self.focus.clone() {
            if k == self.kind {
                if let Some(it) = self.items.iter().find(|i| i.namespace == n && i.name == name).cloned() {
                    self.focus = None;
                    self.pending = Some(it);
                }
            }
        }

        // New pods for the selected source (a rollout, a scale-up): tail them too.
        if let Some(sel) = self.selected.clone() {
            if !self.previous {
                let pods: Vec<Pod> = store.pods.values().filter(|p| sel.matches(p)).cloned().collect();
                for p in pods {
                    if !self.pods.contains(&p.name) && !p.containers.is_empty() {
                        self.start_pod(&p);
                    }
                }
            }
        }
    }

    fn reg(v: &mut Vec<String>, name: &str) -> u16 {
        (match v.iter().position(|n| n == name) {
            Some(i) => i,
            None => {
                v.push(name.to_string());
                v.len() - 1
            }
        }) as u16
    }

    fn opts(&self) -> LogOpts {
        let since_secs = match self.since {
            "5m" => Some(300),
            "1h" => Some(3600),
            _ => None,
        };
        LogOpts { tail: self.tail, since_secs, previous: self.previous }
    }

    /// One stream per container (`--all-containers`), or only the picked one
    /// for a previous-instance dump (`-c`).
    fn start_pod(&mut self, p: &Pod) {
        let pod = Self::reg(&mut self.pods, &p.name);
        let only = if self.previous { self.container.and_then(|c| self.containers.get(c as usize).cloned()) } else { None };
        let opts = self.opts();
        for c in &p.containers {
            if only.as_ref().is_some_and(|o| *o != c.name) {
                continue;
            }
            let container = Self::reg(&mut self.containers, &c.name);
            let s = self.next_session;
            self.next_session += 1;
            self.sessions.insert(s, (pod, container));
            let tail = self.source.stream_logs(s, &p.namespace, &p.name, &c.name, &opts, self.tx.clone());
            self.tails.insert((pod, container), tail);
        }
    }

    /// (Re)start the stream for `src` with the current options (startStream).
    fn start_stream(&mut self, src: Src, store_pods: Vec<Pod>) {
        self.tails.clear();
        self.sessions.clear();
        self.pods.clear();
        self.lines.clear();
        self.buffer_changed();
        self.dropped = 0;
        self.expanded.clear();
        self.error = None;
        self.menu = None;
        self.list.set_follow_mode(FollowMode::Tail);
        if src.kind != 3 && src.selector.is_empty() {
            self.error = Some("no label selector or pod to tail".into());
        }
        for p in &store_pods {
            self.start_pod(p);
        }
        self.selected = Some(src);
    }

    fn close_stream(&mut self) {
        self.tails.clear();
        self.sessions.clear();
        self.pods.clear();
        self.lines.clear();
        self.buffer_changed();
        self.expanded.clear();
        self.error = None;
        self.selected = None;
        self.dropped = 0;
    }

    fn change_kind(&mut self, k: usize) {
        self.close_stream();
        self.kind = k;
        self.items_key = None;
    }

    /// Re-issue the stream after a tail / since / previous / container change.
    fn reissue(&mut self, store_pods: Option<Vec<Pod>>) {
        if let (Some(src), Some(pods)) = (self.selected.clone(), store_pods) {
            self.start_stream(src, pods);
        }
    }

    fn refresh_visible(&mut self, cx: &mut Context<Self>) {
        let f = self.filter.read(cx).text().to_string();
        let key = (self.buf_gen, f.clone(), self.use_regex, self.errors_only, self.hide_probes, self.container, self.isolated);
        if self.visible_key.as_ref() == Some(&key) {
            return;
        }
        if self.visible_key.as_ref().is_none_or(|k| k.1 != f || k.2 != self.use_regex) {
            self.query = Query::build(&f, self.use_regex);
        }
        self.visible_key = Some(key);
        let q = &self.query;
        let (eo, hp, ct, iso) = (self.errors_only, self.hide_probes, self.container, self.isolated);
        // A container pick filters live; in previous mode it was fetched with -c.
        let ct = if self.previous { None } else { ct };
        self.visible = self
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| {
                !(hp && l.probe) && !(eo && !l.err) && q.test(&l.text) && ct.is_none_or(|c| l.container == c) && iso.is_none_or(|p| l.pod == p)
            })
            .map(|(i, _)| i as u32)
            .collect();
        let ids: Vec<u64> = self.visible.iter().map(|&i| self.lines[i as usize].id).collect();
        let (drop, common, old_n, new_n) = list_diff(&self.visible_ids, &ids);
        if drop > 0 {
            self.list.splice(0..drop, 0);
        }
        if old_n > 0 || new_n > 0 {
            self.list.splice(common..common + old_n, new_n);
        }
        self.visible_ids = ids;
    }

    fn visible_lines(&self) -> impl Iterator<Item = &Line> {
        self.visible.iter().filter_map(|&i| self.lines.get(i as usize))
    }

    fn pod_name(&self, ix: u16) -> &str {
        self.pods.get(ix as usize).map(String::as_str).unwrap_or("")
    }

    /// buildLogText: "pod HH:MM:SS text" per visible line.
    fn log_text(&self) -> String {
        self.visible_lines()
            .map(|l| [self.pod_name(l.pod).to_string(), format_ts(l.ts, false), l.text.to_string()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn ask_prompt(&self, id: u64) -> Option<String> {
        let ix = self.lines.iter().position(|l| l.id == id)?;
        let line = &self.lines[ix];
        let (ns, name) = self.selected.as_ref().map_or(("default", "source"), |s| (s.namespace.as_str(), s.name.as_str()));
        let block = context_range(self.lines.len(), ix)
            .map(|i| {
                let l = &self.lines[i];
                format!("{} {} {}", self.pod_name(l.pod), format_ts(l.ts, false), l.text).trim().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n");
        Some(format!("Investigate this log line from {name} in namespace {ns}:\n\n{}\n\nSurrounding context:\n{block}", line.text))
    }

    fn ask(&mut self, id: u64, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(p) = self.ask_prompt(id) {
            cx.emit(LogsEvent::AskRigel(p));
        }
        cx.notify();
    }

    fn download(&mut self, cx: &mut Context<Self>) {
        let name = self.selected.as_ref().map_or("logs".to_string(), |s| format!("{}-{}", s.namespace, s.name));
        let text = self.log_text();
        let dir = crate::platform::downloads_dir();
        let rx = cx.prompt_for_new_path(&dir, Some(&format!("{name}.log")));
        cx.spawn(async move |_, _| {
            if let Ok(Ok(Some(path))) = rx.await {
                if let Err(e) = std::fs::write(&path, text) {
                    log::warn!("saving logs to {}: {e}", path.display());
                }
            }
        })
        .detach();
    }

    // ── rendering ──────────────────────────────────────────────────────────

    fn kind_icon(&self) -> &'static str {
        if self.kind == 3 { "box" } else { "boxes" }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let header = div()
            .flex()
            .items_center()
            .gap(px(9.))
            .child(sans(18.).line_height(px(20.)).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child("Sources"))
            .child(
                mono(12.)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t::fg2())
                    .px(px(9.))
                    .py(px(2.))
                    .rounded(px(4.8))
                    .bg(t::white_a(0x0d))
                    .border_1()
                    .border_color(t::border())
                    .child(self.total.to_string()),
            )
            .child(div().flex_1())
            .child(icon_btn("logs-refresh", "refresh-cw", Btn::Ghost).on_click(cx.listener(|this, _, _, cx| {
                this.items_key = None;
                cx.notify();
            })));
        let mut tabs = div().flex().w_full().gap(px(2.)).p(px(3.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for (i, (_, label)) in KINDS.iter().enumerate() {
            let on = i == self.kind;
            tabs = tabs.child(
                div()
                    .id(("log-kind", i))
                    .flex_1()
                    .flex()
                    .justify_center()
                    .items_center()
                    .py(px(7.))
                    .rounded(px(4.8))
                    .cursor_pointer()
                    .when(on, |d| d.bg(t::white_a(0x14)))
                    .child(
                        sans(12.)
                            .line_height(px(16.))
                            .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .text_color(if on { t::fg() } else { t::fg2() })
                            .child(*label),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.kind != i {
                            this.change_kind(i);
                        }
                        cx.notify();
                    })),
            );
        }
        let search = div()
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(13.))
            .py(px(9.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(icon("search", 15., t::fg3()))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_size(px(12.)).line_height(px(16.)).child(self.search.clone()));

        let selected = self.selected.clone();
        let kind_icon = self.kind_icon();
        let body: AnyElement = if self.loading && self.items.is_empty() {
            loading_state("logs-src-spin", "Loading…")
        } else if self.items.is_empty() {
            sans(12.).px(px(20.)).py(px(16.)).text_color(t::fg2()).child("No sources").into_any_element()
        } else {
            uniform_list(
                "log-sources",
                self.items.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _w, cx| {
                    range
                        .filter_map(|ix| {
                            let it = this.items.get(ix)?.clone();
                            let on = selected.as_ref().is_some_and(|s| s.same(&it));
                            let (pill_bg, pill_fg) = match it.health {
                                Health::Running => (crate::theme::ok_a(0x24), t::ok()),
                                Health::Degraded => (crate::theme::warn_a(0x29), t::warn()),
                                Health::Stopped => (t::white_a(0x0d), t::fg3()),
                            };
                            let it2 = it.clone();
                            Some(
                                div().w_full().h(px(50.)).pb(px(2.)).child(
                                    div()
                                        .id(("src", ix))
                                        .size_full()
                                        .flex()
                                        .items_center()
                                        .overflow_hidden()
                                        .rounded(px(4.8))
                                        .border_1()
                                        .cursor_pointer()
                                        .when(on, |d| d.border_color(t::accent_line()).bg(t::accent_dim()))
                                        .when(!on, |d| d.border_color(t::transparent()).hover(|s| s.bg(t::white_a(0x0a))))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .items_center()
                                                .gap(px(11.))
                                                .px(px(12.))
                                                .child(icon(kind_icon, 15., t::fg3()))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .flex_1()
                                                        .min_w(px(0.))
                                                        .gap(px(2.))
                                                        .child(sans(13.).line_height(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).truncate().child(it.name.clone()))
                                                        .child(mono(11.).line_height(px(14.)).text_color(t::fg3()).truncate().child(it.namespace.clone())),
                                                )
                                                .child(
                                                    mono(12.)
                                                        .flex_none()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .px(px(8.))
                                                        .py(px(2.))
                                                        .rounded(px(4.8))
                                                        .bg(pill_bg)
                                                        .text_color(pill_fg)
                                                        .child(it.status.clone()),
                                                ),
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.pending = Some(it2.clone());
                                            cx.notify();
                                        })),
                                )
                                .into_any_element(),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.sidebar_scroll)
            .size_full()
            .into_any_element()
        };
        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .px(px(14.))
            .py(px(10.))
            .border_t_1()
            .border_color(t::border())
            .child(mono(11.).text_color(t::fg3()).child(format!("Showing {} of {}", self.items.len(), self.total)))
            .child(div().flex().items_center().gap(px(6.)).child(div().size(px(6.)).rounded_full().bg(t::ok())).child(sans(11.).text_color(t::fg3()).child("Live")));
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(320.))
            .h_full()
            .bg(t::elevated())
            .border_r_1()
            .border_color(t::border())
            .child(div().flex().flex_col().flex_none().gap(px(12.)).px(px(16.)).pt(px(16.)).pb(px(12.)).border_b_1().border_color(t::border()).child(header).child(tabs).child(search))
            .child(div().flex_1().min_h(px(0.)).px(px(8.)).py(px(6.)).child(body))
            .child(footer)
            .into_any_element()
    }

    fn render_empty(&self) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .items_center()
            .justify_center()
            .gap(px(8.))
            .bg(t::sunken())
            .child(div().p(px(12.)).mb(px(4.)).rounded_full().border_1().border_color(t::border()).bg(t::white_a(0x08)).child(icon("scroll", 24., t::fg3())))
            .child(sans(14.).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child("Pick a source to tail its logs"))
            .child(sans(12.).text_color(t::fg3()).child("Choose any workload or pod on the left to open a live log stream."))
            .into_any_element()
    }

    fn render_toolbar(&self, sel: &Src, following: bool, cx: &mut Context<Self>) -> AnyElement {
        let live = self.items.iter().find(|i| i.same(sel)).unwrap_or(sel);
        let h = live.health;
        let n = self.line_pods.len();
        let meta = [(sel.kind != 3).then(|| live.status.clone()), (n > 0).then(|| format!("{n} {}", if n == 1 { "pod" } else { "pods" }))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        let hc = h.color();
        let identity = div()
            .flex()
            .min_w(px(0.))
            .items_center()
            .gap(px(11.))
            .child(icon(self.kind_icon(), 18., t::accent()))
            .child(sans(16.).font_weight(FontWeight::BOLD).text_color(t::fg()).truncate().child(sel.name.clone()))
            .child(
                mono(12.)
                    .flex_none()
                    .text_color(t::fg3())
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(4.8))
                    .border_1()
                    .border_color(t::border())
                    .bg(t::white_a(0x0a))
                    .child(sel.namespace.clone()),
            )
            .child(
                sans(12.)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(3.))
                    .rounded_full()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(Rgba { a: 0.12, ..hc })
                    .text_color(hc)
                    .child(div().size(px(6.)).rounded_full().bg(hc))
                    .child(h.label()),
            )
            .when(!meta.is_empty(), |d| d.child(mono(12.).flex_none().whitespace_nowrap().text_color(t::fg3()).child(meta)));

        let follow = div()
            .id("logs-follow")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.))
            .px(px(12.))
            .py(px(7.))
            .rounded(px(6.))
            .border_1()
            .when(following, |d| d.border_color(crate::theme::ok_a(0x66)).bg(crate::theme::ok_a(0x1f)))
            .when(!following, |d| d.border_color(t::border_strong()).hover(|s| s.bg(t::white_a(0x0a))))
            .when(self.previous, |d| d.opacity(0.45))
            .when(!self.previous, |d| d.cursor_pointer())
            .child(if following { div().size(px(6.)).rounded_full().bg(t::ok()).into_any_element() } else { icon("pause", 14., t::fg2()).into_any_element() })
            .child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(if following { t::ok() } else { t::fg2() }).child(if following { "Following" } else { "Paused" }))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.previous {
                    return;
                }
                if this.paused {
                    this.dropped = 0;
                }
                this.paused = !this.paused;
                cx.notify();
            }));

        let has_filter = !self.filter.read(cx).text().is_empty();
        let invalid = self.query.error().is_some();
        let filter = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .w(px(220.))
            .h(px(32.))
            .px(px(10.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(if invalid { t::bad() } else { t::border() })
            .child(icon("search", 14., t::fg3()))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().font_family(t::MONO).text_size(px(12.)).line_height(px(16.)).child(self.filter.clone()))
            .when(has_filter, |d| {
                d.child(div().id("logs-filter-clear").cursor_pointer().child(icon("x", 14., t::fg3())).on_click(cx.listener(|this, _, _, cx| {
                    this.filter.update(cx, |i, cx| i.set_text("", cx));
                    cx.notify();
                })))
            });

        let sep = || div().mx(px(4.)).h(px(20.)).w(px(1.)).bg(t::border());
        let toggle = |id: &'static str, ic: &'static str, on: bool| icon_btn(id, ic, if on { Btn::Subtle } else { Btn::Outline });
        let buttons = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .child(toggle("logs-regex", "asterisk", self.use_regex).on_click(cx.listener(|this, _, _, cx| {
                this.use_regex = !this.use_regex;
                cx.notify();
            })))
            .child(toggle("logs-errors", "circle-alert", self.errors_only).on_click(cx.listener(|this, _, _, cx| {
                this.errors_only = !this.errors_only;
                cx.notify();
            })))
            .child(toggle("logs-wrap", "text-align-start", self.wrap).on_click(cx.listener(|this, _, _, cx| this.toggle_wrap(cx))))
            .child(toggle("logs-probes", "heart-crack", self.hide_probes).on_click(cx.listener(|this, _, _, cx| {
                this.hide_probes = !this.hide_probes;
                cx.notify();
            })))
            .child(sep())
            .child(icon_btn("logs-copy", "copy", Btn::Outline).on_click(cx.listener(|this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(this.log_text()));
            })))
            .child(icon_btn("logs-download", "download", Btn::Outline).on_click(cx.listener(|this, _, _, cx| this.download(cx))))
            .child(icon_btn("logs-clear", "trash-2", Btn::Outline).on_click(cx.listener(|this, _, _, cx| {
                this.lines.clear();
                this.buffer_changed();
                this.expanded.clear();
                this.dropped = 0;
                cx.notify();
            })))
            .child(sep())
            .child(icon_btn("logs-close", "x", Btn::Ghost).on_click(cx.listener(|this, _, _, cx| {
                this.close_stream();
                cx.notify();
            })));

        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_x(px(12.))
            .gap_y(px(8.))
            .px(px(20.))
            .py(px(12.))
            .bg(t::elevated())
            .border_b_1()
            .border_color(t::border())
            .child(identity)
            .child(div().ml_auto().flex().items_center().gap(px(8.)).child(follow).child(filter).child(buttons))
            .into_any_element()
    }

    fn select_box(&self, id: &'static str, label: String, menu: Menu, cx: &mut Context<Self>) -> AnyElement {
        let open = self.menu == Some(menu);
        let mut wrap = div().relative().flex_none().child(
            sans(12.)
                .id(id)
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(28.))
                .px(px(8.))
                .rounded(px(6.))
                .bg(t::sunken())
                .border_1()
                .border_color(if open { t::accent_line() } else { t::border() })
                .text_color(t::fg())
                .cursor_pointer()
                .hover(|s| s.border_color(t::border_strong()))
                .child(label)
                .child(icon("chevron-down", 12., t::fg2()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = if this.menu == Some(menu) { None } else { Some(menu) };
                    cx.notify();
                })),
        );
        if open {
            let opts: Vec<(String, bool)> = match menu {
                Menu::Container => std::iter::once(("All".to_string(), self.container.is_none()))
                    .chain(self.line_containers.iter().map(|&c| (self.containers[c as usize].clone(), self.container == Some(c))))
                    .collect(),
                Menu::Tail => TAILS.iter().map(|n| (n.to_string(), *n == self.tail)).collect(),
                Menu::Since => SINCES.iter().map(|(v, l)| (l.to_string(), *v == self.since)).collect(),
                Menu::Line(_) => Vec::new(),
            };
            let mut m = menu_frame("logs-select-menu", cx).min_w(px(120.));
            for (i, (label, on)) in opts.into_iter().enumerate() {
                m = m.child(
                    menu_item(("logs-opt", i), label, on).on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        this.pick(menu, i, cx);
                    })),
                );
            }
            wrap = wrap.child(div().absolute().left_0().top(px(30.)).child(deferred(anchored().child(m)).with_priority(1)));
        }
        wrap.into_any_element()
    }

    /// Apply option `i` of a select menu. Tail / since / previous-mode container
    /// changes re-issue the stream, which the app does with its pods.
    fn pick(&mut self, menu: Menu, i: usize, cx: &mut Context<Self>) {
        match menu {
            Menu::Container => {
                let c = if i == 0 { None } else { self.line_containers.get(i - 1).copied() };
                self.container = c;
                if self.previous {
                    self.reissue_pending = true;
                }
            }
            Menu::Tail => {
                self.tail = TAILS[i];
                self.reissue_pending = true;
            }
            Menu::Since => {
                self.since = SINCES[i].0;
                self.reissue_pending = true;
            }
            Menu::Line(_) => {}
        }
        cx.notify();
    }

    fn render_scope(&self, cx: &mut Context<Self>) -> AnyElement {
        let caps = |s: &'static str| sans(11.).text_color(t::fg3()).child(s.to_uppercase());
        let mut row = div().flex().flex_none().flex_wrap().items_center().gap(px(12.)).px(px(20.)).py(px(8.)).bg(t::elevated()).border_b_1().border_color(t::border());
        if self.line_containers.len() > 1 {
            let label = self.container.and_then(|c| self.containers.get(c as usize).cloned()).unwrap_or_else(|| "All".into());
            row = row.child(div().flex().items_center().gap(px(6.)).child(caps("Container")).child(self.select_box("logs-container", label, Menu::Container, cx)));
        }
        if self.line_pods.len() > 1 {
            let mut chips = div().id("logs-pod-chips").flex().items_center().gap(px(4.)).overflow_x_scroll();
            for &p in &self.line_pods {
                let name = self.pod_name(p).to_string();
                let on = self.isolated == Some(p);
                chips = chips.child(
                    div()
                        .id(("logs-pod", p as usize))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .flex_none()
                        .max_w(px(150.))
                        .overflow_hidden()
                        .rounded_full()
                        .border_1()
                        .pl(px(8.))
                        .pr(px(8.))
                        .py(px(1.))
                        .cursor_pointer()
                        .when(on, |d| d.border_color(crate::theme::accent_a(0x66)).bg(t::accent_dim()))
                        .when(!on, |d| d.border_color(t::border()))
                        .child(div().size(px(6.)).flex_none().rounded_full().bg(pod_color(&name)))
                        .child(mono(11.).truncate().text_color(if on { t::fg() } else { t::fg3() }).child(short_id(&name).to_string()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.isolated = if this.isolated == Some(p) { None } else { Some(p) };
                            cx.notify();
                        })),
                );
            }
            row = row.child(div().flex().min_w(px(0.)).items_center().gap(px(6.)).child(caps("Pods")).child(chips));
        }
        let total = self.lines.len();
        let stats: AnyElement = if self.query.error().is_some() {
            mono(11.).text_color(t::bad()).child("invalid pattern").into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .whitespace_nowrap()
                .child(mono(11.).text_color(t::fg3()).child(format!("{} / {} lines", thousands(self.visible.len()), thousands(total))))
                .when(self.errors > 0, |d| d.child(mono(11.).text_color(crate::theme::bad_soft()).child(format!("{} err", thousands(self.errors)))))
                .when(total >= MAX_LINES, |d| d.child(mono(11.).px(px(4.)).rounded(px(4.8)).bg(crate::theme::warn_a(0x29)).text_color(t::warn()).child("buffer full")))
                .when(self.dropped > 0, |d| d.child(mono(11.).text_color(t::warn()).child(format!("paused · {} dropped", thousands(self.dropped as usize)))))
                .into_any_element()
        };
        let since_label = SINCES.iter().find(|(v, _)| *v == self.since).map_or("All time", |(_, l)| l).to_string();
        let right = div()
            .ml_auto()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(stats)
            .child(div().h(px(16.)).w(px(1.)).bg(t::border()))
            .child(div().flex().items_center().gap(px(6.)).child(caps("Tail")).child(self.select_box("logs-tail", self.tail.to_string(), Menu::Tail, cx)))
            .child(div().flex().items_center().gap(px(6.)).child(caps("Since")).child(self.select_box("logs-since", since_label, Menu::Since, cx)))
            .child(icon_btn("logs-previous", "history", if self.previous { Btn::Subtle } else { Btn::Outline }).on_click(cx.listener(|this, _, _, cx| {
                this.previous = !this.previous;
                this.reissue_pending = true;
                cx.notify();
            })));
        row.child(right).into_any_element()
    }

    fn render_line(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(l) = self.visible.get(ix).and_then(|&i| self.lines.get(i as usize)) else {
            return div().into_any_element();
        };
        let id = l.id;
        let expanded = self.expanded.contains(&id);
        let (label, badge_bg, badge_fg, text_fg) = match l.level {
            Some(Level::Error) => ("ERROR", crate::theme::bad_a(0x29), crate::theme::bad_soft(), crate::theme::bad_soft()),
            Some(Level::Warn) => ("WARN", crate::theme::warn_a(0x29), crate::theme::warn_soft(), crate::theme::warn_soft()),
            Some(Level::Info) => ("INFO", t::accent_dim(), rgb(0x7dd3fc), t::fg2()),
            Some(Level::Debug) => ("DEBUG", t::white_a(0x0d), t::fg3(), t::fg2()),
            None => ("LOG", t::white_a(0x0d), t::fg3(), t::fg2()),
        };
        let pod = self.pod_name(l.pod).to_string();
        let ranges = self.query.ranges(&l.text);
        let mark = HighlightStyle { color: Some(rgb(0x000000).into()), background_color: Some(rgba(0xfacc15cc).into()), ..Default::default() };
        let text = StyledText::new(l.text.clone()).with_highlights(ranges.into_iter().map(|r| (r, mark)));
        let multi = self.line_pods.len() > 1;
        let ts = format_ts(l.ts, true);
        div()
            .id(("log-line", id as usize))
            .group("log-row")
            .w_full()
            .flex()
            .items_start()
            .gap(px(12.))
            .px(px(20.))
            .py(px(3.))
            .min_h(px(22.))
            .font_family(t::MONO)
            .text_size(px(12.))
            .line_height(px(18.))
            .cursor_pointer()
            .when(ix % 2 == 1, |d| d.bg(t::white_a(0x05)))
            .hover(|s| s.bg(t::white_a(if ix % 2 == 1 { 0x0a } else { 0x08 })))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.expanded.remove(&id) {
                    this.expanded.insert(id);
                }
                if let Some(ix) = this.visible_ids.iter().position(|x| *x == id) {
                    this.list.remeasure_items(ix..ix + 1);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.menu = Some(Menu::Line(id));
                    this.menu_at = ev.position;
                    cx.notify();
                }),
            )
            .child(div().w(px(92.)).flex_none().text_color(t::fg3()).child(ts))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .mt(px(1.5))
                    .w(px(52.))
                    .h(px(15.))
                    .rounded(px(4.8))
                    .bg(badge_bg)
                    .child(div().text_size(px(10.5)).line_height(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(badge_fg).child(label)),
            )
            .when(multi, |d| d.child(div().w(px(64.)).flex_none().truncate().text_color(pod_color(&pod)).child(short_id(&pod).to_string())))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(12.5))
                    .text_color(text_fg)
                    .when(!(self.wrap || expanded), |d| d.truncate())
                    .child(text),
            )
            .child(
                div()
                    .id(("log-ask", id as usize))
                    .flex_none()
                    .mt(px(2.))
                    .opacity(0.)
                    .group_hover("log-row", |s| s.opacity(1.))
                    .cursor_pointer()
                    .child(icon("rigel", 14., t::fg3()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.ask(id, cx);
                    })),
            )
            .into_any_element()
    }

    fn render_line_menu(&self, id: u64, cx: &mut Context<Self>) -> AnyElement {
        let m = menu_frame("logs-line-menu", cx)
            .min_w(px(200.))
            .child(menu_item("logs-ask-line", "Ask Claude about this line".into(), false).on_click(cx.listener(move |this, _, _, cx| this.ask(id, cx))))
            .child(menu_item("logs-copy-line", "Copy line".into(), false).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(l) = this.lines.iter().find(|l| l.id == id) {
                    cx.write_to_clipboard(ClipboardItem::new_string(l.text.to_string()));
                }
                this.menu = None;
                cx.notify();
            })));
        deferred(anchored().position(self.menu_at).snap_to_window().child(m)).with_priority(2).into_any_element()
    }

    fn render_stream(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(sel) = self.selected.clone() else {
            return self.render_empty();
        };
        let following = !self.paused && !self.previous;
        let toolbar = self.render_toolbar(&sel, following, cx);
        let scope = self.render_scope(cx);
        let stick = self.list.is_following_tail() || self.visible.is_empty();

        let weak = cx.entity().downgrade();
        let lines = list(self.list.clone(), move |ix, _w, cx: &mut App| weak.update(cx, |p, cx| p.render_line(ix, cx)).unwrap_or_else(|_| div().into_any_element()))
            .py(px(8.))
            .size_full();
        let waiting = self.lines.is_empty() && self.error.is_none();
        let body = div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .child(lines)
            .when(waiting, |d| d.child(div().absolute().top_0().left_0().right_0().child(loading_state("logs-wait-spin", "Waiting for log output…"))));

        let n = self.line_pods.len();
        let status = format!(
            "{} · {} lines{}",
            if following {
                "Streaming live"
            } else if self.previous {
                "Previous instance"
            } else {
                "Paused"
            },
            thousands(self.lines.len()),
            if n > 0 { format!(" · {n} {}", if n == 1 { "pod" } else { "pods" }) } else { String::new() }
        );
        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(48.))
            .px(px(20.))
            .bg(t::elevated())
            .border_t_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().size(px(7.)).rounded_full().bg(if following { t::ok() } else { t::fg3() }))
                    .child(mono(12.).text_color(t::fg3()).child(status)),
            )
            .when(!stick, |d| {
                d.child(
                    sans(12.8)
                        .id("logs-jump")
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .h(px(28.))
                        .px(px(10.))
                        .rounded(px(4.8))
                        .border_1()
                        .border_color(t::border_strong())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t::fg2())
                        .cursor_pointer()
                        .hover(|s| s.bg(t::white_a(0x0a)).text_color(t::fg()))
                        .child(icon("arrow-down", 14., t::fg2()))
                        .child("Jump to latest")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.list.set_follow_mode(FollowMode::Tail);
                            cx.notify();
                        })),
                )
            });

        div()
            .id("log-stream")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .bg(t::sunken())
            .child(toolbar)
            .child(scope)
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    mono(12.)
                        .flex_none()
                        .px(px(20.))
                        .py(px(8.))
                        .bg(crate::theme::bad_a(0x1a))
                        .border_b_1()
                        .border_color(t::border())
                        .text_color(t::bad())
                        .child(e),
                )
            })
            .when(self.previous, |d| {
                d.child(
                    mono(11.)
                        .flex_none()
                        .px(px(20.))
                        .py(px(6.))
                        .bg(crate::theme::warn_a(0x1a))
                        .border_b_1()
                        .border_color(t::border())
                        .text_color(t::warn())
                        .child("previous instance · not live — showing the crashed container's last logs"),
                )
            })
            .child(body)
            .child(footer)
            .when_some(match self.menu {
                Some(Menu::Line(id)) => Some(id),
                _ => None,
            }, |d, id| d.child(self.render_line_menu(id, cx)))
            .into_any_element()
    }
}

/// Button looks from components/ui/button (size icon-sm).
#[derive(Clone, Copy)]
enum Btn {
    Outline,
    Subtle,
    Ghost,
}

fn icon_btn(id: &'static str, ic: &'static str, kind: Btn) -> gpui::Stateful<gpui::Div> {
    let (border, bg, fg) = match kind {
        Btn::Outline => (t::border_strong(), t::transparent(), t::fg2()),
        Btn::Subtle => (crate::theme::accent_a(0x4d), t::accent_dim(), t::accent()),
        Btn::Ghost => (t::transparent(), t::transparent(), t::fg2()),
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(px(4.8))
        .border_1()
        .border_color(border)
        .bg(bg)
        .cursor_pointer()
        .hover(move |s| match kind {
            Btn::Subtle => s.bg(crate::theme::accent_a(0x3d)),
            _ => s.bg(t::white_a(0x0d)),
        })
        .child(icon(ic, 15., fg))
}

fn menu_frame(id: &'static str, cx: &mut Context<LogsPage>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .occlude()
        .p(px(4.))
        .rounded(px(6.))
        .border_1()
        .border_color(t::border_strong())
        .bg(t::elevated())
        .shadow(crate::theme::popover_shadow())
        .flex()
        .flex_col()
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            this.menu = None;
            cx.notify();
        }))
}

fn menu_item(id: impl Into<gpui::ElementId>, label: String, on: bool) -> gpui::Stateful<gpui::Div> {
    sans(12.)
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(8.))
        .py(px(6.))
        .rounded(px(4.8))
        .text_color(t::fg())
        .cursor_pointer()
        .hover(|s| s.bg(t::hover()))
        .child(div().flex_1().child(label))
        .when(on, |d| d.child(icon("check", 12., t::accent())))
}

/// LoadingState: an accent spinner over a message.
fn loading_state(id: &'static str, msg: &'static str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.))
        .py(px(64.))
        .child(icon("loader-circle", 26., t::accent()).with_animation(id, Animation::new(Duration::from_secs(1)).repeat(), |s, d| {
            s.with_transformation(Transformation::rotate(percentage(d)))
        }))
        .child(sans(14.).text_color(t::fg2()).child(msg))
        .into_any_element()
}

/// 12345 → "12,345" (toLocaleString).
fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The app owns the store, so a click only records the pick; the app resolves
/// it against the pods it has and calls back.
impl LogsPage {
    /// Open on one workload's pods (goToLogs from another page's drawer).
    pub fn open(&mut self, kind: &str, namespace: &str, name: &str, selector: Vec<(String, String)>) {
        let k = KINDS.iter().position(|(n, _)| *n == kind).unwrap_or(3);
        self.kind = k;
        self.items_key = None;
        self.pending = Some(Src { kind: k, namespace: namespace.into(), name: name.into(), status: String::new(), health: Health::Running, selector });
    }

    pub fn take_pending(&mut self, store: &Store) {
        let pods_for = |src: &Src| store.pods.values().filter(|p| src.matches(p) && !p.containers.is_empty()).cloned().collect::<Vec<Pod>>();
        if let Some(src) = self.pending.take() {
            // A fresh pick resets the per-stream scope (selectItem).
            self.container = None;
            self.previous = false;
            self.isolated = None;
            self.reissue_pending = false;
            let pods = pods_for(&src);
            self.start_stream(src, pods);
        } else if std::mem::take(&mut self.reissue_pending) {
            let pods = self.selected.as_ref().map(pods_for);
            self.reissue(pods);
        }
    }

    pub fn render_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.refresh_visible(cx);
        div()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .child(self.render_sidebar(cx))
            .child(self.render_stream(cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(detect_level("2024 ERROR boom"), Some(Level::Error));
        assert_eq!(detect_level("level=warn panic: x"), Some(Level::Error));
        assert_eq!(detect_level("Warning: low disk"), Some(Level::Warn));
        assert_eq!(detect_level("level=info ok"), Some(Level::Info));
        assert_eq!(detect_level("[debug] tick"), Some(Level::Debug));
        assert_eq!(detect_level("errors=0 information"), None);
        assert!(is_error_line("errors=0"));
        assert!(!is_error_line("all good"));
    }

    #[test]
    fn probes() {
        assert!(is_probe("10.0.0.1 \"GET /healthz HTTP/1.1\" 200"));
        assert!(is_probe("GET  /ready?x=1"));
        assert!(is_probe("ua=kube-probe/1.34"));
        assert!(is_probe("HEAD /ping"));
        assert!(!is_probe("GET /healthzz"));
        assert!(!is_probe("GET /api/v1/orders"));
    }

    #[test]
    fn parses_timestamps() {
        let (ts, text) = parse_line("2025-06-09T17:15:42.123456789Z hello world");
        assert_eq!(text, "hello world");
        assert_eq!(ts.unwrap().timestamp_subsec_millis(), 123);
        let (ts, text) = parse_line("no stamp here");
        assert!(ts.is_none());
        assert_eq!(text, "no stamp here");
        assert!(parse_line("2025-06-09 x").0.is_none());
    }

    #[test]
    fn query_substring_and_regex() {
        let q = Query::build("TIMED", false);
        assert!(q.test("upstream timed out"));
        assert_eq!(q.ranges("timed TIMED"), vec![0..5, 6..11]);
        let q = Query::build("a.c", false);
        assert!(!q.test("abc"));
        assert!(q.test("xa.cx"));
        let q = Query::build("a.c", true);
        assert!(q.test("ABC"));
        let q = Query::build("(", true);
        assert!(q.error().is_some());
        assert!(!q.test("("));
        assert!(Query::build("", true).test("anything"));
    }

    fn line(id: u64, secs: Option<i64>) -> Line {
        Line {
            id,
            pod: 0,
            container: 0,
            ts: secs.map(|s| DateTime::from_timestamp(s, 0).unwrap()),
            level: None,
            err: false,
            probe: false,
            text: "".into(),
        }
    }

    #[test]
    fn sorted_insert_is_stable_and_capped() {
        let mut b = VecDeque::new();
        insert_sorted(&mut b, line(1, Some(10)));
        insert_sorted(&mut b, line(2, None));
        insert_sorted(&mut b, line(3, Some(5)));
        insert_sorted(&mut b, line(4, Some(10)));
        insert_sorted(&mut b, line(5, Some(20)));
        assert_eq!(b.iter().map(|l| l.id).collect::<Vec<_>>(), vec![3, 1, 4, 5, 2]);
        for i in 0..MAX_LINES as u64 {
            insert_sorted(&mut b, line(100 + i, Some(30)));
        }
        assert_eq!(b.len(), MAX_LINES);
    }

    #[test]
    fn list_diffs() {
        assert_eq!(list_diff(&[1, 2, 3], &[1, 2, 3, 4, 5]), (0, 3, 0, 2));
        assert_eq!(list_diff(&[1, 2, 3], &[2, 3, 4]), (1, 2, 0, 1));
        assert_eq!(list_diff(&[1, 2, 3], &[1, 9, 2, 3]), (0, 1, 2, 3));
        assert_eq!(list_diff(&[1, 2, 3], &[]), (0, 0, 3, 0));
        assert_eq!(list_diff(&[], &[7]), (0, 0, 0, 1));
    }

    #[test]
    fn helpers() {
        assert_eq!(short_id("big-o-6c9f-r929r"), "r929r");
        assert_eq!(short_id("solo"), "solo");
        assert_eq!(context_range(100, 50), 45..56);
        assert_eq!(context_range(3, 0), 0..3);
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(thousands(999), "999");
        assert_eq!(workload_health(0, 0), Health::Stopped);
        assert_eq!(workload_health(1, 2), Health::Degraded);
        assert_eq!(workload_health(2, 2), Health::Running);
    }
}
