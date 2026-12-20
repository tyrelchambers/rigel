//! The Timeline page: what the cluster's change recorder kept, as a
//! waterfall. Each top-level object is a card with its ReplicaSets, Pods and
//! config nested under it, one lane each on a shared time axis. The Activity
//! chart above shows the whole range, and its brush picks the window the
//! waterfall shows. A mark opens its diff with Roll back, Compare with
//! current and Restore. Setting up the recorder lives in timeline_setup.rs.
//! Also home to the diff and button logic the drawer's History section shares.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Local, Utc};
use gpui::{AnyElement, Context, Entity, EventEmitter, FontWeight, ScrollHandle, SharedString, Subscription, div, prelude::*, px, relative};
use serde_json::Value;

use crate::actions::Action;
use crate::diff::{self, Context as DiffContext};
use crate::input::{InputEvent, TextInput};
use crate::store::Store;
use crate::theme as t;
use crate::timeline;
use crate::timeline_store::{Op, Row};
use crate::ui::{self, icon, mono, sans};

pub type TimelineEvent = crate::app::PageEvent;

/// An expanded row's diff and what it can do.
pub struct HistoryDiff {
    /// Unified diff text for `ui::diff_view`.
    pub text: String,
    /// The recorded object, for Compare with current.
    pub obj: Option<Value>,
    /// The recorded object as a manifest to restore (None for Secrets).
    pub restore: Option<String>,
    /// The version before the change, to roll it back (not for Secrets).
    pub rollback: Option<String>,
    /// Why there's no diff.
    pub note: Option<&'static str>,
}

/// Read an entry and the version before it, and diff them.
pub fn work_out(ctx: &str, row: &Row) -> HistoryDiff {
    let obj = timeline::entry(ctx, row).and_then(|e| e.obj);
    let restore = obj.as_ref().filter(|_| row.kind != "secrets").map(|v| ui::to_yaml(&restorable(&row.kind, v, row.op.is_delete())));
    let after = if row.op.is_delete() { None } else { obj.as_ref().map(ui::to_yaml) };
    let before = timeline::previous(ctx, row).map(|v| ui::to_yaml(&v));
    let rollback = before.clone().filter(|_| row.kind != "secrets" && !row.op.is_delete());
    let (text, note) = match (before, after) {
        (Some(b), Some(a)) => (diff::diff(&b, &a, DiffContext::Lines(3)).text, None),
        (None, Some(a)) => (
            diff::diff("", &a, DiffContext::Full).text,
            Some(if row.op == Op::ChangedWhileClosed { "Changed while the recorder was offline, and no earlier version was recorded. This is the version it found when it came back." } else { "No earlier version was recorded. This is the version after the change." }),
        ),
        _ if obj.is_some() => (
            diff::diff(&ui::to_yaml(obj.as_ref().unwrap()), "", DiffContext::Full).text,
            Some("Deleted. This is the last version the recorder saw, and Restore puts it back."),
        ),
        _ => (String::new(), Some("Deleted while the recorder was offline, and no version of it was recorded.")),
    };
    HistoryDiff { text, obj, restore, rollback, note }
}

/// A recorded object made fit to create again: a deleted Service gets a new
/// cluster IP rather than asking for one that may be taken.
pub fn restorable(kind: &str, v: &Value, deleted: bool) -> Value {
    let mut v = v.clone();
    if deleted && kind == "services" {
        if let Some(spec) = v.get_mut("spec").and_then(|s| s.as_object_mut()) {
            spec.remove("clusterIP");
            spec.remove("clusterIPs");
        }
    }
    v
}

pub fn apply_action(label: String, yaml: String) -> Action {
    Action { kind: "applyManifest".into(), label: Some(label), manifest: Some(yaml), apply_source: Some("timeline-restore".into()), ..Default::default() }
}

/// "by helm", or "Scale web to 3, from Rigel".
pub fn who(row: &Row) -> Option<String> {
    match (&row.by, &row.action) {
        (Some(_), Some(a)) => Some(format!("{a}, from Rigel")),
        (Some(b), None) => Some(format!("by {b}")),
        _ => None,
    }
}

pub fn stamp(t_ms: i64) -> String {
    DateTime::from_timestamp_millis(t_ms).unwrap_or_default().with_timezone(&Local).format("%b %-d, %H:%M").to_string()
}

pub fn op_look(op: Op) -> (&'static str, gpui::Rgba) {
    match op {
        Op::Warning => ("triangle-alert", t::warn()),
        Op::Deleted | Op::DeletedWhileClosed => ("trash-2", t::bad()),
        Op::Created | Op::CreatedWhileClosed => ("plus", t::ok()),
        _ => ("history", t::accent()),
    }
}

/// The `'static` name of a recorded kind (or "pods", for warnings).
pub fn static_kind(kind: &str) -> Option<&'static str> {
    crate::kinds::KINDS.iter().map(|k| k.name).find(|k| *k == kind)
}

/// Whether the object is in the store now.
pub fn exists(store: &Store, kind: &str, ns: &str, name: &str) -> bool {
    let k = (ns.to_string(), name.to_string());
    match kind {
        "deployments" => store.deployments.contains_key(&k),
        "pods" => store.pods.contains_key(&k),
        "nodes" => store.nodes.contains_key(&(String::new(), name.to_string())),
        other => static_kind(other).is_some_and(|sk| store.of(sk).contains_key(&k)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Changes,
    Warnings,
    Deleted,
}

pub const RANGES: [(&str, i64); 4] = [("1h", 1), ("6h", 6), ("24h", 24), ("7d", 24 * 7)];

/// A pod's Deployment, or the object itself.
fn owner_of(store: &Store, kind: &str, ns: &str, name: &str) -> ObjKey {
    if kind == "pods" {
        let dep = store.pods.get(&(ns.to_string(), name.to_string())).and_then(|p| p.deployment_name().map(str::to_string)).or_else(|| pod_owner_guess(name));
        if let Some(d) = dep {
            return ("deployments".into(), ns.to_string(), d);
        }
    }
    (kind.to_string(), ns.to_string(), name.to_string())
}

// ---------------------------------------------------------------- issues

/// (store kind, namespace, name)
pub type ObjKey = (String, String, String);

/// How long before an issue started a change still counts as a suspect.
pub const SUSPECT_WINDOW_MS: i64 = 30 * 60 * 1000;

/// The objects whose changes could explain an issue: its subjects, a pod's
/// Deployment, and the ConfigMaps and Secrets those workloads use. Subjects
/// are (store kind, namespace, name).
pub fn suspect_objects(store: &Store, subjects: &[ObjKey]) -> Vec<ObjKey> {
    let mut out: Vec<ObjKey> = Vec::new();
    let mut add = |o: ObjKey, out: &mut Vec<ObjKey>| {
        if !out.contains(&o) {
            out.push(o);
        }
    };
    for (kind, ns, name) in subjects {
        let key = (ns.clone(), name.clone());
        add((kind.clone(), ns.clone(), name.clone()), &mut out);
        let owner = owner_of(store, kind, ns, name);
        add(owner.clone(), &mut out);
        let mut specs: Vec<(&str, std::sync::Arc<Value>)> = Vec::new();
        if kind == "pods" {
            if let Some(p) = store.pods.get(&key) {
                specs.push(("pods", p.raw.clone()));
            }
        }
        let okey = (owner.1.clone(), owner.2.clone());
        match owner.0.as_str() {
            "deployments" => specs.extend(store.deployments.get(&okey).map(|d| ("deployments", d.raw.clone()))),
            k @ ("statefulsets" | "daemonsets" | "cronjobs") => specs.extend(static_kind(k).and_then(|sk| store.of(sk).get(&okey)).map(|v| (k, std::sync::Arc::new(v.clone())))),
            _ => {}
        }
        for (k, raw) in specs {
            for r in crate::config_usage::referenced(crate::config_usage::pod_spec(k, &raw)) {
                let rk = match r.kind {
                    "configmap" => "configmaps",
                    "secret" => "secrets",
                    "pvc" => "persistentvolumeclaims",
                    _ => continue,
                };
                add((rk.into(), ns.clone(), r.name), &mut out);
            }
        }
    }
    out
}

/// Changes to `objs` in the half hour before `onset_ms` (and the minute
/// after, for clock skew), newest first. Changes found at launch are left
/// out: when they happened isn't known.
pub fn suspects(rows: &[Row], objs: &[ObjKey], onset_ms: i64) -> Vec<Row> {
    let mut out: Vec<Row> = rows
        .iter()
        .filter(|r| r.op.is_change() && !r.op.while_closed() && r.t >= onset_ms - SUSPECT_WINDOW_MS && r.t <= onset_ms + 60_000 && !timeline::is_hidden(&r.kind, &r.ns, &r.name))
        .filter(|r| objs.iter().any(|(k, n, m)| *k == r.kind && *n == r.ns && *m == r.name))
        .cloned()
        .collect();
    out.sort_by(|a, b| b.t.cmp(&a.t));
    out
}

/// "ConfigMap app-config changed 4 min before this started".
pub fn suspect_line(row: &Row, onset_ms: i64) -> String {
    let kind = crate::kinds::KINDS.iter().find(|k| k.name == row.kind).map(|k| k.kind).unwrap_or(row.kind.as_str());
    let verb = match row.op {
        Op::Created => "was created",
        Op::Deleted => "was deleted",
        _ => "changed",
    };
    let mins = (onset_ms - row.t) / 60_000;
    let when = match mins {
        m if m < 0 => "just after this started".to_string(),
        0 => "right before this started".to_string(),
        1 => "1 min before this started".to_string(),
        m => format!("{m} min before this started"),
    };
    format!("{kind} {} {verb} {when}", row.name)
}

/// "web-6774d4bdfd-jdwk8" → "web": a Deployment's pod name is
/// <deployment>-<pod-template-hash>-<5 chars>.
fn pod_owner_guess(name: &str) -> Option<String> {
    let (rest, tail) = name.rsplit_once('-')?;
    let (dep, hash) = rest.rsplit_once('-')?;
    let ok = tail.len() == 5 && (6..=10).contains(&hash.len()) && hash.chars().all(|c| c.is_ascii_alphanumeric()) && !dep.is_empty();
    ok.then(|| dep.to_string())
}

pub fn matches(row: &Row, f: Filter, store: &Store) -> bool {
    match f {
        Filter::All => true,
        Filter::Changes => row.op.is_change(),
        Filter::Warnings => row.op == Op::Warning,
        Filter::Deleted => row.op.is_delete() && !exists(store, &row.kind, &row.ns, &row.name),
    }
}

/// Every word must match one of the row's fields; a word starting with `-`
/// must match none ("-assistant" hides the assistant's changes).
pub fn search_ok(row: &Row, q: &str) -> bool {
    let fields = [row.name.as_str(), row.ns.as_str(), row.kind.as_str(), row.summary.as_str(), row.by.as_deref().unwrap_or(""), row.action.as_deref().unwrap_or("")];
    let hit = |w: &str| fields.iter().any(|f| f.to_lowercase().contains(w));
    q.split_whitespace().all(|w| match w.strip_prefix('-') {
        Some("") => true,
        Some(not) => !hit(not),
        None => hit(w),
    })
}

/// The parts of [start, end] that no coverage span covers.
pub fn gaps(spans: &[(i64, i64)], start: i64, end: i64) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    let mut at = start;
    let mut sorted: Vec<(i64, i64)> = spans.to_vec();
    sorted.sort();
    for (s, e) in sorted {
        // A heartbeat runs once a minute: a span covers up to a minute past its end.
        let e = e + 60_000;
        if e < at {
            continue;
        }
        if s > at {
            out.push((at, s.min(end)));
        }
        at = at.max(e);
        if at >= end {
            break;
        }
    }
    if at < end {
        out.push((at, end));
    }
    out.retain(|(a, b)| b > a);
    out
}

const MAX_GROUPS: usize = 200;

// ---------------------------------------------------------------- the waterfall

/// One object's lane in a group, and how deep it sits under the group's top.
pub struct Lane {
    pub depth: usize,
    pub key: ObjKey,
    pub rows: Vec<Row>,
}

/// A top-level object (usually a workload) with what nests under it: its
/// ReplicaSets, their Pods, and the ConfigMaps and Secrets it uses.
pub struct Group {
    pub top: ObjKey,
    pub lanes: Vec<Lane>,
    pub newest: i64,
}

fn split_ref(r: &str) -> Option<(String, String)> {
    r.split_once('/').map(|(k, n)| (k.to_string(), n.to_string()))
}

/// Where a row sits: its group's top object, and the lane's place under it
/// (class, parent, depth). Classes order lanes: the top, ReplicaSets with
/// their Pods, loose Pods, then config.
fn place(store: &Store, r: &Row) -> (ObjKey, (u8, String, usize)) {
    let me = (r.kind.clone(), r.ns.clone(), r.name.clone());
    if let Some((ok, on)) = r.owner.as_deref().and_then(split_ref) {
        let top = (ok, r.ns.clone(), on);
        return match r.via.as_deref().and_then(split_ref) {
            Some((_, rs)) => (top, (1, rs, 2)),
            None => (top, (2, String::new(), 1)),
        };
    }
    if r.kind == "pods" {
        let top = owner_of(store, &r.kind, &r.ns, &r.name);
        if top != me {
            let rs = r.name.rsplit_once('-').map(|(a, _)| a.to_string()).unwrap_or_default();
            return (top, (1, rs, 2));
        }
    }
    (me, (0, String::new(), 0))
}

/// Rows grouped into a waterfall, groups newest first.
pub fn waterfall(store: &Store, rows: &[Row]) -> Vec<Group> {
    type Slot = ((u8, String, usize, String), Lane);
    let mut groups: BTreeMap<ObjKey, Vec<Slot>> = BTreeMap::new();
    for r in rows {
        let (top, (class, parent, depth)) = place(store, r);
        let lanes = groups.entry(top.clone()).or_default();
        if !lanes.iter().any(|(_, l)| l.depth == 0) {
            lanes.push(((0, String::new(), 0, String::new()), Lane { depth: 0, key: top.clone(), rows: vec![] }));
        }
        // A pod under a ReplicaSet gets the ReplicaSet's lane above it.
        if class == 1 && !lanes.iter().any(|(k, _)| k.0 == 1 && k.1 == parent && k.2 == 1) {
            let key = ("replicasets".to_string(), r.ns.clone(), parent.clone());
            lanes.push(((1, parent.clone(), 1, String::new()), Lane { depth: 1, key, rows: vec![] }));
        }
        let key = (r.kind.clone(), r.ns.clone(), r.name.clone());
        let sort = (class, parent, depth, if depth == 0 { String::new() } else { r.name.clone() });
        match lanes.iter_mut().find(|(_, l)| l.key == key) {
            Some((_, l)) => l.rows.push(r.clone()),
            None => lanes.push((sort, Lane { depth, key, rows: vec![r.clone()] })),
        }
    }
    // Config a workload uses nests under it.
    let workloads: Vec<ObjKey> = groups.keys().filter(|(k, _, _)| matches!(k.as_str(), "deployments" | "statefulsets" | "daemonsets" | "cronjobs")).cloned().collect();
    for w in workloads {
        for used in suspect_objects(store, std::slice::from_ref(&w)) {
            if used == w || !matches!(used.0.as_str(), "configmaps" | "secrets" | "persistentvolumeclaims") {
                continue;
            }
            let Some(lanes) = groups.remove(&used) else { continue };
            let target = groups.get_mut(&w).expect("workload group");
            for (_, l) in lanes.into_iter().filter(|(_, l)| !l.rows.is_empty()) {
                target.push(((3, String::new(), 1, l.key.2.clone()), Lane { depth: 1, ..l }));
            }
        }
    }
    let mut out: Vec<Group> = groups
        .into_iter()
        .map(|(top, mut lanes)| {
            lanes.sort_by(|a, b| a.0.cmp(&b.0));
            let mut lanes: Vec<Lane> = lanes.into_iter().map(|(_, l)| l).collect();
            for l in &mut lanes {
                l.rows.sort_by(|a, b| a.t.cmp(&b.t).then(a.offset.cmp(&b.offset)));
            }
            let newest = lanes.iter().flat_map(|l| l.rows.iter().map(|r| r.t)).max().unwrap_or(0);
            Group { top, lanes, newest }
        })
        .collect();
    out.sort_by(|a, b| b.newest.cmp(&a.newest));
    out
}

/// Tick marks for a window: (time, label), at a round step giving at most
/// `max` ticks.
pub fn ticks(v0: i64, v1: i64, max: usize) -> Vec<(i64, String)> {
    const M: i64 = 60_000;
    let steps = [M, 5 * M, 15 * M, 30 * M, 60 * M, 2 * 60 * M, 3 * 60 * M, 6 * 60 * M, 12 * 60 * M, 24 * 60 * M, 2 * 24 * 60 * M];
    let span = (v1 - v0).max(1);
    let step = steps.iter().copied().find(|s| span / s <= max as i64).unwrap_or(steps[steps.len() - 1]);
    // Round in local time, so ticks land on the hour where the user is.
    let offset = Local::now().offset().local_minus_utc() as i64 * 1000;
    let mut t = ((v0 + offset) / step + 1) * step - offset;
    let mut out = Vec::new();
    while t < v1 {
        let local = DateTime::from_timestamp_millis(t).unwrap_or_default().with_timezone(&Local);
        let label = if step >= 24 * 60 * M { local.format("%b %-d").to_string() } else { local.format("%H:%M").to_string() };
        out.push((t, label));
        t += step;
    }
    out
}

/// "6h 15m", "45m", "2d 3h".
pub fn span_label(ms: i64) -> String {
    let m = (ms / 60_000).max(1);
    let (d, h, m) = (m / 1440, m % 1440 / 60, m % 60);
    match (d, h, m) {
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

/// A brush after zooming in (factor < 1) or out (> 1) around its middle.
pub fn zoom(b: (f32, f32), factor: f32) -> Option<(f32, f32)> {
    let w = ((b.1 - b.0) * factor).clamp(0.01, 1.);
    if w >= 0.999 {
        return None;
    }
    let mid = (b.0 + b.1) / 2.;
    let a = (mid - w / 2.).clamp(0., 1. - w);
    Some((a, a + w))
}

#[derive(Clone, Copy)]
enum Drag {
    Left,
    Right,
    Move { anchor: f32, from: (f32, f32) },
    New { anchor: f32 },
}

/// Bars in the Activity chart.
const BINS: usize = 72;
const LABEL_W: f32 = 340.;
const CHART_H: f32 = 72.;

pub struct TimelinePage {
    filter: Filter,
    range: usize,
    search: Entity<TextInput>,
    /// The selected mark, by (day, offset), and its diff.
    open: Option<(String, u64)>,
    diff: Option<((String, u64), HistoryDiff)>,
    /// Groups shown with their nested lanes.
    expanded: std::collections::HashSet<ObjKey>,
    /// The chart's selection as fractions of the range; None is all of it.
    brush: Option<(f32, f32)>,
    drag: Option<Drag>,
    /// The chart's left edge and width in window pixels, from its last paint.
    chart_box: Rc<Cell<(f32, f32)>>,
    /// The "7 days" popover.
    retention_open: bool,
    pub(crate) sheet: Option<crate::timeline_setup::Sheet>,
    pub(crate) install: Option<crate::timeline_setup::Install>,
    pub(crate) access: Arc<Mutex<crate::timeline_setup::Access>>,
    pub(crate) grant_search: Entity<TextInput>,
    pub(crate) ns_input: Entity<TextInput>,
    pub(crate) context: String,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<TimelineEvent> for TimelinePage {}

impl TimelinePage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Filter, or -word to hide", cx));
        let grant_search = cx.new(|cx| TextInput::new("Find a user, group or service account", cx));
        let ns_input = cx.new(|cx| TextInput::new(timeline::api::DEFAULT_NAMESPACE, cx));
        let notify = |_: &mut Self, _, ev: &InputEvent, cx: &mut Context<Self>| {
            if matches!(ev, InputEvent::Changed) {
                cx.notify();
            }
        };
        let subs = vec![cx.subscribe(&search, notify), cx.subscribe(&grant_search, notify), cx.subscribe(&ns_input, notify)];
        // Repaint when the index or an entry arrives.
        cx.spawn(async move |this, cx| {
            let mut seen = timeline::generation();
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
                let now = timeline::generation();
                let tick = this.update(cx, |page, cx| {
                    if now != seen || page.install.is_some() || page.sheet.as_ref().is_some_and(|s| s.polls()) {
                        cx.notify();
                    }
                });
                if tick.is_err() {
                    break;
                }
                seen = now;
            }
        })
        .detach();
        TimelinePage {
            filter: Filter::All,
            range: 2,
            search,
            open: None,
            diff: None,
            expanded: Default::default(),
            brush: None,
            drag: None,
            chart_box: Rc::new(Cell::new((0., 1.))),
            retention_open: false,
            sheet: None,
            install: None,
            access: Default::default(),
            grant_search,
            ns_input,
            context: String::new(),
            scroll: ScrollHandle::new(),
            _subs: subs,
        }
    }

    pub fn has_overlay(&self) -> bool {
        self.sheet.is_some() || self.retention_open
    }

    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.retention_open {
            self.retention_open = false;
        } else {
            self.sheet = None;
        }
        cx.notify();
    }

    pub fn render_page(&mut self, store: &Store, ns: Option<String>, context: String, demo: bool, header: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        let ctx = if demo { timeline::DEMO.to_string() } else { context };
        if ctx != self.context {
            self.context = ctx.clone();
            self.sheet = None;
            self.install = None;
            self.brush = None;
            self.open = None;
            *self.access.lock().unwrap() = Default::default();
        }
        let now = Utc::now().timestamp_millis();
        let start = now - RANGES[self.range].1 * 3_600_000;
        let q = self.search.read(cx).text().trim().to_lowercase();
        let idx = timeline::index(&ctx);
        let (status, retention, oldest) = {
            let r = idx.read().unwrap();
            (r.status.clone(), r.retention_days, r.rows.first().map(|r| r.t).or_else(|| r.coverage.first().map(|c| c.0)))
        };
        self.tick_install(&ctx, &status);
        let ready = status == timeline::Status::Ready;
        let (in_range, coverage): (Vec<Row>, Vec<(i64, i64)>) = {
            let r = idx.read().unwrap();
            let p = timeline::prefs();
            let rows = r
                .rows
                .iter()
                .filter(|row| row.t >= start && ns.as_ref().is_none_or(|n| &row.ns == n) && !timeline::is_hidden_in(&p, &row.kind, &row.ns, &row.name) && search_ok(row, &q))
                .cloned()
                .collect();
            (rows, r.coverage.clone())
        };
        let count = |f: Filter| in_range.iter().filter(|r| matches(r, f, store)).count();
        let counts = [count(Filter::All), count(Filter::Changes), count(Filter::Warnings), count(Filter::Deleted)];
        let header = self.render_header(header, &status, retention, oldest, ready.then_some(counts), cx);
        let body: AnyElement = match &status {
            timeline::Status::Checking => empty("Loading the timeline…"),
            timeline::Status::NotInstalled | timeline::Status::Starting if self.install.is_some() => self.render_install_inline(cx),
            timeline::Status::NotInstalled => self.render_first_run(&ctx, cx),
            timeline::Status::NoAccess => self.render_no_access(&ctx, cx),
            timeline::Status::Starting => empty("The recorder is starting. Changes show up here once it's running."),
            timeline::Status::Error(e) => self.render_error(&ctx, e, cx),
            timeline::Status::Ready => {
                let rows: Vec<Row> = in_range.into_iter().filter(|r| matches(r, self.filter, store)).collect();
                self.render_main(store, &ctx, &idx, rows, &coverage, start, now, cx)
            }
        };
        let sheet = self.render_sheet(&ctx, store, cx);
        div().relative().flex().flex_col().size_full().child(header).child(body).children(sheet).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_main(&mut self, store: &Store, ctx: &str, idx: &Arc<std::sync::RwLock<timeline::Index>>, rows: Vec<Row>, coverage: &[(i64, i64)], start: i64, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let span = (now - start) as f32;
        let (b0, b1) = self.brush.unwrap_or((0., 1.));
        let (v0, v1) = (start + (b0 * span) as i64, start + (b1 * span) as i64);
        let chart = self.render_chart(&rows, coverage, start, now, cx);
        let visible: Vec<Row> = rows.iter().filter(|r| r.t >= v0 && r.t <= v1).cloned().collect();
        let mut groups = waterfall(store, &visible);
        groups.truncate(MAX_GROUPS);
        if groups.is_empty() {
            let text = match self.filter {
                Filter::Deleted => "Nothing was deleted in this window.",
                Filter::Warnings => "No warnings in this window.",
                _ if !rows.is_empty() => "No changes in the selected window. Widen it on the chart above.",
                _ => "No changes recorded in this time range.",
            };
            return div().flex().flex_col().flex_1().min_h(px(0.)).child(chart).child(empty(text)).into_any_element();
        }
        // Newest recorded row per object, so the newest version doesn't offer to restore itself.
        let mut newest: HashMap<ObjKey, (i64, u64)> = HashMap::new();
        for r in idx.read().unwrap().rows.iter().filter(|r| r.has_obj) {
            let e = newest.entry((r.kind.clone(), r.ns.clone(), r.name.clone())).or_insert((r.t, r.offset));
            if (r.t, r.offset) >= *e {
                *e = (r.t, r.offset);
            }
        }
        let ticks = ticks(v0, v1, 7);
        let holes = gaps(coverage, v0, v1);
        let frac = move |t: i64| ((t - v0) as f32 / (v1 - v0).max(1) as f32).clamp(0., 1.);
        let mut axis = div().relative().flex_1().h(px(28.));
        for (t, label) in ticks.iter().filter(|(t, _)| frac(*t) > 0.03 && frac(*t) < 0.95) {
            axis = axis.child(mono(10.).absolute().top(px(8.)).left(relative(frac(*t))).ml(px(-20.)).w(px(40.)).flex().justify_center().text_color(t::fg2()).child(label.clone()));
        }
        if self.brush.is_none_or(|b| b.1 >= 0.999) {
            axis = axis.child(mono(10.).absolute().top(px(8.)).right(px(6.)).text_color(t::fg2()).child("now"));
        }
        let axis_row = div()
            .flex()
            .flex_none()
            .mx(px(20.))
            .mb(px(8.))
            .rounded(px(8.))
            .bg(t::surface())
            .border_1()
            .border_color(t::border())
            .child(div().w(px(LABEL_W)).flex_none().flex().items_center().px(px(14.)).border_r_1().border_color(t::border()).child(sans(11.).text_color(t::fg2()).child("Resource")))
            .child(axis);
        let mut list = div().id("timeline-list").flex_1().min_h(px(0.)).overflow_y_scroll().track_scroll(&self.scroll).flex().flex_col().px(px(20.)).pb(px(20.)).gap(px(8.));
        for (gi, g) in groups.iter().enumerate() {
            list = list.child(self.render_group(store, ctx, idx, gi, g, &ticks, &holes, v0, v1, &newest, cx));
        }
        div().flex().flex_col().flex_1().min_h(px(0.)).child(chart).child(axis_row).child(list).into_any_element()
    }

    fn render_header(&self, header: gpui::Div, status: &timeline::Status, retention: u32, oldest: Option<i64>, counts: Option<[usize; 4]>, cx: &mut Context<Self>) -> gpui::Div {
        use timeline::Status;
        let (dot, label, sub): (gpui::Rgba, &str, Option<&str>) = match status {
            Status::Ready => (t::ok(), "Live", Some("in cluster")),
            _ if self.install.is_some() => (t::warn(), "Installing", None),
            Status::NotInstalled => (t::faint(), "Not set up", None),
            Status::NoAccess => (t::warn(), "Shared", Some("no access")),
            Status::Starting => (t::warn(), "Starting", None),
            Status::Error(_) => (t::bad(), "Offline", None),
            Status::Checking => (t::faint(), "Checking", None),
        };
        let chip = |id: &'static str| div().id(id).flex().flex_none().items_center().gap(px(6.)).h(px(26.)).px(px(8.)).rounded(px(6.)).border_1().border_color(t::border()).bg(t::surface());
        let live = chip("tl-live").child(div().size(px(6.)).rounded(px(3.)).bg(dot)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(label)).children(sub.map(|s| sans(12.).text_color(t::fg2()).child(s)));
        let days = (*status == Status::Ready && retention > 0).then(|| {
            let text = if retention == 1 { "1 day".to_string() } else { format!("{retention} days") };
            let open = self.retention_open;
            let mut wrap = div().relative().flex_none().child(
                chip("tl-days")
                    .cursor_pointer()
                    .hover(|s| s.bg(t::hover()))
                    .child(icon("history", 13., t::fg2()))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).child(text.clone()))
                    .child(icon("chevron-down", 12., t::fg2()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.retention_open = !this.retention_open;
                        cx.notify();
                    })),
            );
            if open {
                let ns = timeline::namespace(&self.context);
                let pop = div()
                    .id("tl-days-pop")
                    .occlude()
                    .w(px(272.))
                    .mt(px(32.))
                    .flex()
                    .flex_col()
                    .rounded(px(8.))
                    .bg(t::elevated())
                    .border_1()
                    .border_color(t::border_strong())
                    .shadow(t::popover_shadow())
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.retention_open = false;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .p(px(14.))
                            .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child(format!("History is kept for {text}")))
                            .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child(format!(
                                "The recorder in {ns} saves every change around the clock. Anything older than {text} is removed on its own."
                            ))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .px(px(14.))
                            .py(px(10.))
                            .border_t_1()
                            .border_color(t::border())
                            .child(sans(12.).text_color(t::fg2()).child(oldest.map_or("No changes yet".to_string(), |o| format!("Oldest change {}", DateTime::from_timestamp_millis(o).unwrap_or_default().with_timezone(&Local).format("%b %-d")))))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("tl-days-change")
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .cursor_pointer()
                                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::primary()).child("Change"))
                                    .child(icon("arrow-right", 12., t::primary()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.retention_open = false;
                                        this.open_settings(cx);
                                    })),
                            ),
                    );
                wrap = wrap.child(gpui::deferred(gpui::anchored().child(pop)).with_priority(2));
            }
            wrap
        });
        let search = div().w(px(220.)).flex_none().child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(30.))
                .px(px(10.))
                .rounded(px(6.))
                .bg(t::input_bg())
                .border_1()
                .border_color(t::border_strong())
                .child(icon("search", 14., t::fg2()))
                .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_size(px(12.)).child(self.search.clone())),
        );
        let mut ranges = div().flex().flex_none().p(px(2.)).gap(px(2.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for (i, (label, _)) in RANGES.iter().enumerate() {
            let on = self.range == i;
            ranges = ranges.child(
                div()
                    .id(("tl-range", i))
                    .h(px(24.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .bg(if on { t::selected() } else { t::transparent() })
                    .child(sans(12.).text_color(if on { t::fg() } else { t::fg2() }).child(*label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.range = i;
                        this.brush = None;
                        cx.notify();
                    })),
            );
        }
        let gear = div()
            .id("tl-settings")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(30.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border())
            .cursor_pointer()
            .hover(|s| s.bg(t::hover()))
            .child(icon("settings", 14., t::fg2()))
            .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx)));
        let top = header.child(div().flex_1()).child(div().flex().items_center().gap(px(8.)).child(live).children(days).child(search).child(ranges).when(*status == Status::Ready, |d| d.child(gear)));
        let mut out = div().flex().flex_col().flex_none().child(top);
        if let Some(counts) = counts {
            let mut tabs = div().flex().items_center().gap(px(4.)).px(px(20.)).pb(px(12.));
            for (i, (f, label)) in [(Filter::All, "All"), (Filter::Changes, "Changes"), (Filter::Warnings, "Warnings"), (Filter::Deleted, "Deleted")].into_iter().enumerate() {
                let on = self.filter == f;
                tabs = tabs.child(
                    div()
                        .id(("tl-filter", i))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(26.))
                        .px(px(10.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(t::selected()))
                        .child(sans(12.5).text_color(if on { t::fg() } else { t::fg2() }).child(label))
                        .child(mono(11.).text_color(t::fg2()).child(counts[i].to_string()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.filter = f;
                            cx.notify();
                        })),
                );
            }
            out = out.child(tabs);
        }
        out
    }

    /// The Activity chart: stacked bars over the whole range, a brush picking
    /// the window the waterfall shows, and zoom buttons.
    fn render_chart(&mut self, rows: &[Row], coverage: &[(i64, i64)], start: i64, end: i64, cx: &mut Context<Self>) -> gpui::Div {
        let span = (end - start).max(1);
        let mut bins = [[0usize; 3]; BINS];
        for r in rows {
            let i = (((r.t - start) as f64 / span as f64) * BINS as f64).floor().clamp(0., (BINS - 1) as f64) as usize;
            let k = match r.op {
                Op::Warning => 1,
                op if op.is_delete() => 2,
                _ => 0,
            };
            bins[i][k] += 1;
        }
        let max = bins.iter().map(|b| b.iter().sum::<usize>()).max().unwrap_or(0).max(1) as f32;
        let frac = |t: i64| ((t - start) as f32 / span as f32).clamp(0., 1.);
        let mut plot = div().relative().h(px(CHART_H)).flex().items_end().gap(px(2.)).rounded(px(4.)).bg(t::sunken()).px(px(2.));
        for (a, b) in gaps(coverage, start, end) {
            plot = plot.child(div().absolute().top_0().bottom_0().left(relative(frac(a))).w(relative(frac(b) - frac(a))).bg(t::white_a(0x08)));
        }
        let colors = [t::white_a(0x73), t::warn(), t::bad()];
        for b in bins {
            let mut bar = div().flex_1().flex().flex_col_reverse();
            for (k, n) in b.into_iter().enumerate() {
                if n > 0 {
                    bar = bar.child(div().h(px((n as f32 / max * (CHART_H - 12.)).max(3.))).bg(colors[k]));
                }
            }
            plot = plot.child(bar);
        }
        let (b0, b1) = self.brush.unwrap_or((0., 1.));
        let bx = self.chart_box.clone();
        plot = plot.child(
            gpui::canvas(
                move |bounds, _, _| {
                    bx.set((f32::from(bounds.origin.x), f32::from(bounds.size.width).max(1.)));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        // The brush: dimmed outside, handles at the edges, span on top.
        if self.brush.is_some() {
            let dim = t::black_a(0x99);
            plot = plot
                .child(div().absolute().top_0().bottom_0().left_0().w(relative(b0)).bg(dim))
                .child(div().absolute().top_0().bottom_0().right_0().w(relative(1. - b1)).bg(dim))
                .child(
                    div()
                        .absolute()
                        .top(px(4.))
                        .left(relative((b0 + b1) / 2.))
                        .ml(px(-30.))
                        .w(px(60.))
                        .flex()
                        .justify_center()
                        .child(mono(10.5).px(px(5.)).rounded(px(3.)).bg(t::elevated()).border_1().border_color(t::border_strong()).child(span_label(((b1 - b0) * span as f32) as i64))),
                );
        }
        for at in [b0, b1] {
            plot = plot.child(div().absolute().top_0().bottom_0().left(relative(at)).w(px(1.)).bg(t::primary())).child(
                div()
                    .absolute()
                    .top(px(CHART_H / 2. - 12.))
                    .left(relative(at))
                    .ml(px(-4.))
                    .w(px(8.))
                    .h(px(24.))
                    .rounded(px(3.))
                    .bg(t::primary())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().w(px(2.)).h(px(10.)).rounded(px(1.)).bg(t::inverse().alpha(0.5))),
            );
        }
        let plot = plot
            .id("tl-chart")
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                let f = this.chart_frac(f32::from(e.position.x));
                let (l, w) = this.chart_box.get();
                let near = 8. / w;
                let (b0, b1) = this.brush.unwrap_or((0., 1.));
                this.drag = Some(if (f - b0).abs() <= near {
                    Drag::Left
                } else if (f - b1).abs() <= near {
                    Drag::Right
                } else if this.brush.is_some() && f > b0 && f < b1 {
                    Drag::Move { anchor: f, from: (b0, b1) }
                } else {
                    Drag::New { anchor: f }
                });
                let _ = l;
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                let Some(drag) = this.drag else { return };
                if !e.dragging() {
                    this.end_drag();
                    cx.notify();
                    return;
                }
                let f = this.chart_frac(f32::from(e.position.x));
                let (b0, b1) = this.brush.unwrap_or((0., 1.));
                const MIN: f32 = 0.005;
                this.brush = Some(match drag {
                    Drag::Left => (f.min(b1 - MIN), b1),
                    Drag::Right => (b0, f.max(b0 + MIN)),
                    Drag::Move { anchor, from } => {
                        let w = from.1 - from.0;
                        let a = (from.0 + f - anchor).clamp(0., 1. - w);
                        (a, a + w)
                    }
                    Drag::New { anchor } => (anchor.min(f), anchor.max(f)),
                });
                cx.notify();
            }))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.end_drag();
                cx.notify();
            }))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.end_drag();
                cx.notify();
            }));
        // Flags under the handles, and time labels between them.
        let flag = |at: f32, text: String| {
            div().absolute().top(px(6.)).left(relative(at)).ml(px(-28.)).w(px(56.)).flex().justify_center().child(mono(10.5).font_weight(FontWeight::SEMIBOLD).px(px(5.)).py(px(1.)).rounded(px(3.)).bg(t::primary()).text_color(t::inverse()).child(text))
        };
        let at_label = |f: f32| {
            if f >= 0.999 {
                "now".to_string()
            } else {
                DateTime::from_timestamp_millis(start + (f * span as f32) as i64).unwrap_or_default().with_timezone(&Local).format("%H:%M").to_string()
            }
        };
        let mut axis = div().relative().h(px(24.));
        for (t, label) in ticks(start, end, 8) {
            let f = frac(t);
            if self.brush.is_some() && ((f - b0).abs() < 0.06 || (f - b1).abs() < 0.06) {
                continue;
            }
            axis = axis.child(mono(10.).absolute().top(px(7.)).left(relative(f)).ml(px(-24.)).w(px(48.)).flex().justify_center().text_color(t::fg2()).child(label));
        }
        if self.brush.is_some() {
            axis = axis.child(flag(b0, at_label(b0))).child(flag(b1, at_label(b1)));
        } else {
            axis = axis.child(mono(10.).absolute().top(px(7.)).right_0().text_color(t::fg2()).child("now"));
        }
        let legend_item = |c: gpui::Rgba, label: &'static str| div().flex().items_center().gap(px(6.)).child(div().size(px(8.)).rounded(px(2.)).bg(c)).child(sans(12.).text_color(t::fg2()).child(label));
        let round = |id: &'static str, ic: &'static str| {
            div().id(id).flex().items_center().justify_center().size(px(32.)).rounded_full().border_1().border_color(t::border_strong()).cursor_pointer().hover(|s| s.bg(t::hover())).child(icon(ic, 15., t::fg()))
        };
        let tools = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(round("tl-zoom-out", "zoom-out").on_click(cx.listener(|this, _, _, cx| {
                if let Some(b) = this.brush {
                    this.brush = zoom(b, 2.);
                } else if this.range + 1 < RANGES.len() {
                    this.range += 1;
                }
                cx.notify();
            })))
            .child(round("tl-zoom-in", "zoom-in").on_click(cx.listener(|this, _, _, cx| {
                this.brush = zoom(this.brush.unwrap_or((0., 1.)), 0.5);
                cx.notify();
            })))
            .child(ui::button("tl-zoom-reset", None, "Reset").on_click(cx.listener(|this, _, _, cx| {
                this.brush = None;
                cx.notify();
            })));
        div().flex_none().px(px(20.)).pb(px(12.)).child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(14.))
                .rounded(px(8.))
                .bg(t::surface())
                .border_1()
                .border_color(t::border())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child("Activity"))
                        .child(legend_item(t::white_a(0x73), "changes"))
                        .child(legend_item(t::warn(), "warnings"))
                        .child(legend_item(t::bad(), "deletions"))
                        .child(legend_item(t::white_a(0x14), "Recorder offline"))
                        .child(div().flex_1())
                        .child(tools),
                )
                .child(div().flex().flex_col().child(plot).child(axis)),
        )
    }

    fn chart_frac(&self, x: f32) -> f32 {
        let (l, w) = self.chart_box.get();
        ((x - l) / w).clamp(0., 1.)
    }

    fn end_drag(&mut self) {
        if self.drag.take().is_some() {
            if let Some((a, b)) = self.brush {
                if b - a < 0.006 || (a <= 0.001 && b >= 0.999) {
                    self.brush = None;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_group(
        &mut self,
        store: &Store,
        ctx: &str,
        idx: &Arc<std::sync::RwLock<timeline::Index>>,
        gi: usize,
        g: &Group,
        ticks: &[(i64, String)],
        holes: &[(i64, i64)],
        v0: i64,
        v1: i64,
        newest: &HashMap<ObjKey, (i64, u64)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let nested = g.lanes.len() > 1;
        let expanded = nested && self.expanded.contains(&g.top);
        // An open mark inside a collapsed group opens the group.
        let open_lane = self.open.as_ref().and_then(|o| g.lanes.iter().position(|l| l.rows.iter().any(|r| (&r.day, r.offset) == (&o.0, o.1))));
        let expanded = expanded || open_lane.is_some_and(|i| i > 0);
        let mut card = div().flex().flex_col().flex_none().rounded(px(8.)).border_1().overflow_hidden();
        card = if expanded { card.bg(t::sunken()).border_color(t::border_strong()) } else { card.bg(t::surface()).border_color(t::border()) };
        let lanes: Vec<&Lane> = if expanded { g.lanes.iter().collect() } else { vec![&g.lanes[0]] };
        for (li, lane) in lanes.iter().enumerate() {
            // Collapsed, the top lane shows every mark in the group.
            let merged: Vec<Row>;
            let rows: &[Row] = if !expanded && nested {
                merged = {
                    let mut v: Vec<Row> = g.lanes.iter().flat_map(|l| l.rows.iter().cloned()).collect();
                    v.sort_by_key(|r| r.t);
                    v
                };
                &merged
            } else {
                &lane.rows
            };
            let earlier = {
                let r = idx.read().unwrap();
                r.of(&lane.key.0, &lane.key.1, &lane.key.2).into_iter().filter(|x| x.t < v0).map(|x| x.t).max()
            };
            let top = li == 0;
            let key = g.top.clone();
            let label = {
                let (kind, _, name) = &lane.key;
                let what = crate::kinds::KINDS.iter().find(|k| k.name == kind).map_or(kind.as_str(), |k| k.kind);
                let what = if kind == "replicasets" { "ReplicaSet" } else { what };
                div()
                    .id(SharedString::from(format!("tl-lane-label-{gi}-{li}")))
                    .w(px(LABEL_W))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pl(px(14. + 18. * lane.depth as f32))
                    .pr(px(12.))
                    .border_r_1()
                    .border_color(t::border())
                    .when(top && nested, |d| {
                        d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            if !this.expanded.remove(&key) {
                                this.expanded.insert(key.clone());
                            } else if this.open.is_some() {
                                this.open = None;
                            }
                            cx.notify();
                        }))
                    })
                    .child(div().w(px(12.)).flex_none().children((top && nested).then(|| icon(if expanded { "chevron-down" } else { "chevron-right" }, 12., t::fg2()))))
                    .child(sans(11.5).flex_none().text_color(t::fg2()).child(what.to_string()))
                    .child(mono(if top { 13. } else { 12. }).when(top, |d| d.font_weight(FontWeight::SEMIBOLD)).min_w(px(0.)).truncate().child(name.clone()))
                    .when(top && !lane.key.1.is_empty(), |d| d.child(sans(11.).flex_none().text_color(t::fg2()).child(lane.key.1.clone())))
            };
            let track = self.render_track(gi, li, rows, earlier, ticks, holes, v0, v1, top, cx);
            let h = if top { 56. } else { 32. };
            card = card.child(div().flex().h(px(h)).when(li > 0, |d| d.border_t_1().border_color(t::border())).child(label).child(track));
            if let Some(row) = self.open.clone().and_then(|o| rows.iter().find(|r| (&r.day, r.offset) == (&o.0, o.1)).cloned()) {
                card = card.child(self.render_detail(store, ctx, &row, newest, cx));
            }
        }
        card.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_track(&self, gi: usize, li: usize, rows: &[Row], earlier: Option<i64>, ticks: &[(i64, String)], holes: &[(i64, i64)], v0: i64, v1: i64, top: bool, cx: &mut Context<Self>) -> gpui::Div {
        let frac = |t: i64| ((t - v0) as f32 / (v1 - v0).max(1) as f32).clamp(0., 1.);
        let mut track = div().relative().flex_1().overflow_hidden();
        for (a, b) in holes {
            track = track.child(div().absolute().top_0().bottom_0().left(relative(frac(*a))).w(relative(frac(*b) - frac(*a))).bg(t::white_a(0x08)));
        }
        for (t, _) in ticks {
            track = track.child(div().absolute().top_0().bottom_0().left(relative(frac(*t))).w(px(1.)).bg(t::white_a(0x08)));
        }
        let mid = if top { 28. } else { 16. };
        let first = rows.first().map(|r| frac(r.t)).unwrap_or(1.);
        let from = if earlier.is_some() { 0. } else { first };
        let to = match rows.last() {
            Some(r) if r.op.is_delete() => frac(r.t),
            _ => 1.,
        };
        if to > from {
            track = track.child(div().absolute().top(px(mid - 0.5)).h(px(1.)).left(relative(from)).w(relative(to - from)).bg(t::white_a(0x29)));
        }
        if let Some(e) = earlier.filter(|_| top) {
            let when = DateTime::from_timestamp_millis(e).unwrap_or_default().with_timezone(&Local).format("%b %-d").to_string();
            track = track.child(mono(10.).absolute().top(px(8.)).left(px(6.)).text_color(t::fg2()).child(format!("← {when}")));
        }
        for (ri, r) in rows.iter().enumerate() {
            let id = (r.day.clone(), r.offset);
            let on = self.open.as_ref() == Some(&id);
            let color = match r.op {
                Op::Warning => t::warn(),
                op if op.is_delete() => t::bad(),
                Op::Created | Op::CreatedWhileClosed => t::ok(),
                _ => t::fg(),
            };
            let size = if on { 14. } else if top { 11. } else { 9. };
            let square = r.op.is_delete();
            track = track.child(
                div()
                    .id(SharedString::from(format!("tl-mark-{gi}-{li}-{ri}")))
                    .absolute()
                    .top(px(mid - size / 2.))
                    .left(relative(frac(r.t)))
                    .ml(px(-size / 2.))
                    .size(px(size))
                    .rounded(px(if square { 2. } else { size / 2. }))
                    .bg(color)
                    .when(on, |d| d.border_2().border_color(t::primary()))
                    .cursor_pointer()
                    .tooltip({
                        let tip = format!("{} · {}", r.summary, stamp(r.t));
                        move |_, cx| cx.new(|_| crate::ui::TextTip(tip.clone().into())).into()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open = if this.open.as_ref() == Some(&id) { None } else { Some(id.clone()) };
                        cx.notify();
                    })),
            );
        }
        track
    }

    fn render_detail(&mut self, store: &Store, ctx: &str, row: &Row, newest: &HashMap<ObjKey, (i64, u64)>, cx: &mut Context<Self>) -> AnyElement {
        let id = (row.day.clone(), row.offset);
        let whom = [Some(stamp(row.t)), who(row)].into_iter().flatten().collect::<Vec<_>>().join(" ");
        let kind_word = crate::kinds::KINDS.iter().find(|k| k.name == row.kind).map_or(row.kind.as_str(), |k| k.kind);
        let left = div()
            .w(px(LABEL_W))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(4.))
            .pl(px(40.))
            .pr(px(12.))
            .py(px(12.))
            .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child(if row.summary.is_empty() { "Changed".to_string() } else { row.summary.clone() }))
            .child(sans(12.).text_color(t::fg2()).child(whom))
            .when(row.kind == "pods", |d| d.child(sans(12.).text_color(t::fg2()).child(format!("{kind_word} {}", row.name))));
        let mut right = div().flex_1().min_w(px(0.)).flex().flex_col().gap(px(10.)).p(px(12.)).border_l_1().border_color(t::border());
        if !row.op.is_change() {
            right = right.child(sans(12.).text_color(t::fg2()).child("A Warning event. The cluster forgets these after an hour; the recorder keeps them."));
        } else if timeline::entry(ctx, row).is_none() {
            right = right.child(sans(12.).text_color(t::fg2()).child(if timeline::fetching(ctx, row) { "Loading the change…" } else { "This change couldn't be read." }));
        } else {
            if self.diff.as_ref().map(|(k, _)| k) != Some(&id) {
                self.diff = Some((id.clone(), work_out(ctx, row)));
            }
            let diff = &self.diff.as_ref().unwrap().1;
            right = right.children(diff.note.map(|n| sans(11.5).text_color(t::fg2()).child(n)));
            if !diff.text.is_empty() {
                right = right.child(ui::diff_view(SharedString::from(format!("tl-diff-{}-{}", row.day, row.offset)), &diff.text, 320.));
            }
            let present = exists(store, &row.kind, &row.ns, &row.name);
            let is_newest = newest.get(&(row.kind.clone(), row.ns.clone(), row.name.clone())) == Some(&(row.t, row.offset));
            let mut buttons = div().flex().flex_wrap().gap(px(8.));
            if let Some(yaml) = diff.rollback.clone().filter(|_| present) {
                let a = apply_action(format!("Roll back {}: {}", row.name, row.summary), yaml);
                buttons = buttons.child(ui::button(SharedString::from(format!("tl-rollback-{}", row.offset)), Some("rotate-ccw"), "Roll back").on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(TimelineEvent::Confirm(a.clone()));
                })));
            }
            if let (Some(obj), Some(kind), true, false) = (diff.obj.clone(), static_kind(&row.kind), present, row.op.is_delete() || is_newest) {
                let (key, label) = ((row.ns.clone(), row.name.clone()), stamp(row.t));
                buttons = buttons.child(ui::button(SharedString::from(format!("tl-compare-{}", row.offset)), Some("arrow-right-left"), "Compare with current").on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(TimelineEvent::CompareVersion((kind, key.clone()), label.clone(), obj.clone()));
                })));
            }
            let restore_ok = if row.op.is_delete() { !present } else { !is_newest };
            if let Some(yaml) = diff.restore.clone().filter(|_| restore_ok) {
                let label = if row.op.is_delete() { format!("Restore deleted {kind_word} {}", row.name) } else { format!("Restore {} to the version from {}", row.name, stamp(row.t)) };
                let a = apply_action(label, yaml);
                buttons = buttons.child(ui::button(SharedString::from(format!("tl-restore-{}", row.offset)), Some("history"), if row.op.is_delete() { "Restore" } else { "Restore this version" }).on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(TimelineEvent::Confirm(a.clone()));
                })));
            }
            if let Some(target) = static_kind(&row.kind).and_then(|k| crate::list_parity::panel_for(k).map(|p| (p, (k, (row.ns.clone(), row.name.clone()))))).filter(|_| present) {
                let (panel, rid) = target;
                buttons = buttons.child(ui::button(SharedString::from(format!("tl-open-{}", row.offset)), Some("arrow-right"), "Open").on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(TimelineEvent::Open(panel, rid.clone()));
                })));
            }
            let (hk, hn, hm) = (row.kind.clone(), row.ns.clone(), row.name.clone());
            buttons = buttons.child(ui::button(SharedString::from(format!("tl-hide-{}", row.offset)), Some("eye-off"), "Hide this object").on_click(cx.listener(move |this, _, _, cx| {
                timeline::set_hidden(&hk, &hn, &hm, true);
                this.open = None;
                cx.notify();
            })));
            if row.kind == "secrets" {
                right = right.child(sans(11.5).text_color(t::fg2()).child("Secret values are never stored, so a Secret can't be restored from history."));
            }
            right = right.child(buttons);
        }
        div().flex().border_t_1().border_color(t::border()).bg(t::surface()).child(left).child(right).into_any_element()
    }

    fn render_error(&self, ctx: &str, message: &str, cx: &mut Context<Self>) -> AnyElement {
        let ctx = ctx.to_string();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .p(px(40.))
            .child(sans(15.).font_weight(FontWeight::SEMIBOLD).child("Can't reach the recorder"))
            .child(sans(12.).max_w(px(520.)).text_color(t::fg2()).child(message.to_string()))
            .child(ui::button("tl-retry", Some("rotate-ccw"), "Try again").on_click(cx.listener(move |_, _, _, cx| {
                timeline::refresh(&ctx);
                cx.notify();
            })))
            .into_any_element()
    }
}

fn empty(text: &'static str) -> AnyElement {
    div().flex_1().flex().items_center().justify_center().p(px(40.)).child(sans(13.).text_color(t::fg2()).child(text)).into_any_element()
}

/// The Timeline page's kinds: what the recorder records.
pub const KINDS: [&str; 12] = timeline::RECORDED;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pod_owner() {
        assert_eq!(pod_owner_guess("web-6774d4bdfd-jdwk8").as_deref(), Some("web"));
        assert_eq!(pod_owner_guess("my-app-796cf5c97c-9hwrk").as_deref(), Some("my-app"));
        assert_eq!(pod_owner_guess("db-0"), None);
    }

    #[test]
    fn coverage_gaps() {
        let m = 60_000;
        assert_eq!(gaps(&[], 0, 10 * m), vec![(0, 10 * m)]);
        assert_eq!(gaps(&[(2 * m, 4 * m)], 0, 10 * m), vec![(0, 2 * m), (5 * m, 10 * m)]);
        assert_eq!(gaps(&[(0, 10 * m)], m, 9 * m), vec![]);
    }

    fn row(t: i64, op: Op, kind: &str, name: &str) -> Row {
        Row { t, op, kind: kind.into(), ns: "apps".into(), name: name.into(), summary: String::new(), by: None, action: None, uid: None, owner: None, via: None, has_obj: true, day: String::new(), offset: t as u64 }
    }

    #[test]
    fn suspects_are_recent_changes_to_related_objects() {
        let m = 60_000;
        let onset = 100 * m;
        let rows = vec![
            row(onset - 4 * m, Op::Changed, "configmaps", "app-config"),
            row(onset - 40 * m, Op::Changed, "configmaps", "app-config"),
            row(onset - 2 * m, Op::Changed, "configmaps", "other"),
            row(onset - m, Op::Warning, "pods", "web-6774d4bdfd-jdwk8"),
            row(onset - 3 * m, Op::ChangedWhileClosed, "deployments", "web"),
            row(onset - 10 * m, Op::Changed, "deployments", "web"),
        ];
        let objs = vec![("deployments".into(), "apps".into(), "web".into()), ("configmaps".into(), "apps".into(), "app-config".into())];
        let got: Vec<i64> = suspects(&rows, &objs, onset).iter().map(|r| r.t).collect();
        assert_eq!(got, vec![onset - 4 * m, onset - 10 * m]);
        assert_eq!(suspect_line(&rows[0], onset), "ConfigMap app-config changed 4 min before this started");
    }

    #[test]
    fn suspect_objects_follow_pods_to_their_config() {
        use crate::model::{Deployment, Pod};
        use crate::source::{Obj, Update};
        let mut store = Store::default();
        let dep = serde_json::json!({"metadata": {"name": "web", "namespace": "apps"}, "spec": {"template": {"spec": {
            "containers": [{"name": "c", "envFrom": [{"configMapRef": {"name": "app-config"}}]}],
            "volumes": [{"name": "s", "secret": {"secretName": "web-tls"}}]}}}});
        let pod = serde_json::json!({"metadata": {"name": "web-6774d4bdfd-jdwk8", "namespace": "apps",
            "ownerReferences": [{"kind": "ReplicaSet", "name": "web-6774d4bdfd"}]}, "spec": {"containers": [{"name": "c"}]}});
        store.apply(Update::Snapshot("deployments", vec![Obj::Deployment(Deployment::from_json(&dep))]));
        store.apply(Update::Snapshot("pods", vec![Obj::Pod(Pod::from_json(&pod))]));
        let got = suspect_objects(&store, &[("pods".into(), "apps".into(), "web-6774d4bdfd-jdwk8".into())]);
        for want in [("deployments", "web"), ("configmaps", "app-config"), ("secrets", "web-tls")] {
            assert!(got.iter().any(|(k, n, m)| k == want.0 && n == "apps" && m == want.1), "{want:?} in {got:?}");
        }
    }

    #[test]
    fn search_words_and_exclusions() {
        let mut r = row(0, Op::Changed, "configmaps", "app-config");
        r.by = Some("rigel-assistant".into());
        assert!(search_ok(&r, ""));
        assert!(search_ok(&r, "app config"));
        assert!(!search_ok(&r, "app -assistant"));
        assert!(search_ok(&r, "-web"));
        assert!(search_ok(&r, "-"));
    }

    #[test]
    fn deleted_services_get_a_new_ip() {
        let v = serde_json::json!({"spec": {"clusterIP": "10.0.0.5", "clusterIPs": ["10.0.0.5"], "ports": []}});
        assert!(restorable("services", &v, true)["spec"].get("clusterIP").is_none());
        assert!(restorable("services", &v, false)["spec"].get("clusterIP").is_some());
    }
}
