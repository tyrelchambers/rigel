//! The Timeline page: every change the recorder (timeline.rs) kept for this
//! cluster, newest first and grouped by workload, with a density strip (one
//! lane per group, a tick per change, shaded where Rigel wasn't running) and
//! Recently deleted objects that can be restored. A row expands to its diff
//! with Roll back, Compare with current and Restore. Also home to the diff
//! and button logic the drawer's History section shares.

use std::collections::{BTreeMap, HashMap};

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
use crate::ui::{self, icon, mono, ns_pill, sans};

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
            Some(if row.op == Op::ChangedWhileClosed { "Changed while Rigel was closed, and no earlier version was recorded. This is the version found at launch." } else { "No earlier version was recorded. This is the version after the change." }),
        ),
        _ if obj.is_some() => (
            diff::diff(&ui::to_yaml(obj.as_ref().unwrap()), "", DiffContext::Full).text,
            Some("Deleted. This is the last version Rigel saw, and Restore puts it back."),
        ),
        _ => (String::new(), Some("Deleted while Rigel was closed, and no version of it was recorded.")),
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

pub const RANGES: [(&str, i64); 4] = [("Last hour", 1), ("Last 6 hours", 6), ("Last 24 hours", 24), ("Last 7 days", 24 * 7)];

/// The workload a row belongs to: a pod's warnings go under its Deployment.
pub fn group_of(store: &Store, row: &Row) -> (String, String, String) {
    owner_of(store, &row.kind, &row.ns, &row.name)
}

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

/// Runs of rows that are the same kind of change to the same object by the
/// same writer (a controller rewriting a ConfigMap all day): (start, len),
/// rows newest first. A run shows as its newest row plus "N more like this".
pub fn runs(rows: &[Row]) -> Vec<(usize, usize)> {
    let same = |a: &Row, b: &Row| a.op == Op::Changed && b.op == Op::Changed && a.kind == b.kind && a.ns == b.ns && a.name == b.name && a.by == b.by && a.action.is_none() && b.action.is_none();
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        match out.last_mut() {
            Some((s, n)) if same(&rows[*s + *n - 1], r) => *n += 1,
            _ => out.push((i, 1)),
        }
    }
    out
}

/// Runs shorter than this show every row.
const RUN_MIN: usize = 4;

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
const STRIP_LANES: usize = 12;

pub struct TimelinePage {
    filter: Filter,
    range: usize,
    search: Entity<TextInput>,
    /// The expanded row, by (day, offset), and its diff.
    open: Option<(String, u64)>,
    diff: Option<((String, u64), HistoryDiff)>,
    /// Runs of repeated changes shown in full, by their newest row.
    runs_open: std::collections::HashSet<(String, u64)>,
    /// History settings, under the coverage line.
    settings_open: bool,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<TimelineEvent> for TimelinePage {}

impl TimelinePage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search, or -word to hide", cx));
        let subs = vec![cx.subscribe(&search, |_: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                cx.notify();
            }
        })];
        TimelinePage { filter: Filter::All, range: 2, search, open: None, diff: None, runs_open: Default::default(), settings_open: false, scroll: ScrollHandle::new(), _subs: subs }
    }

    pub fn render_page(&mut self, store: &Store, ns: Option<String>, context: String, demo: bool, header: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        let now = Utc::now().timestamp_millis();
        let start = now - RANGES[self.range].1 * 3_600_000;
        let q = self.search.read(cx).text().trim().to_lowercase();
        let idx = timeline::index(&context);
        let (in_range, coverage, loaded): (Vec<Row>, Vec<(i64, i64)>, bool) = {
            let r = idx.read().unwrap();
            let p = timeline::prefs();
            let rows = r
                .rows
                .iter()
                .filter(|row| row.t >= start && ns.as_ref().is_none_or(|n| &row.ns == n) && !timeline::is_hidden_in(&p, &row.kind, &row.ns, &row.name) && search_ok(row, &q))
                .cloned()
                .collect();
            (rows, r.coverage.clone(), r.loaded)
        };
        let count = |f: Filter| in_range.iter().filter(|r| matches(r, f, store)).count();
        let counts = [count(Filter::All), count(Filter::Changes), count(Filter::Warnings), count(Filter::Deleted)];
        // Newest row per object (over everything kept), so the newest version
        // doesn't offer to restore itself.
        let mut newest: HashMap<(String, String, String), (i64, u64)> = HashMap::new();
        for r in idx.read().unwrap().rows.iter().filter(|r| r.has_obj) {
            let e = newest.entry((r.kind.clone(), r.ns.clone(), r.name.clone())).or_insert((r.t, r.offset));
            if (r.t, r.offset) >= *e {
                *e = (r.t, r.offset);
            }
        }
        // Group by workload, groups ordered by their newest row.
        let mut groups: BTreeMap<(String, String, String), Vec<Row>> = BTreeMap::new();
        for r in in_range.into_iter().filter(|r| matches(r, self.filter, store)) {
            groups.entry(group_of(store, &r)).or_default().push(r);
        }
        let hidden = timeline::prefs();
        let mut groups: Vec<((String, String, String), Vec<Row>)> = groups.into_iter().filter(|((k, n, m), _)| !timeline::is_hidden_in(&hidden, k, n, m)).collect();
        for (_, rows) in &mut groups {
            rows.sort_by(|a, b| b.t.cmp(&a.t).then(b.offset.cmp(&a.offset)));
            // Recently deleted: each object once, at its latest deletion.
            if self.filter == Filter::Deleted {
                let mut seen = std::collections::HashSet::new();
                rows.retain(|r| seen.insert((r.kind.clone(), r.ns.clone(), r.name.clone())));
            }
        }
        groups.sort_by(|a, b| b.1[0].t.cmp(&a.1[0].t));
        groups.truncate(MAX_GROUPS);

        let header = self.render_header(header, counts, cx);
        let since = coverage.iter().map(|(s, _)| *s).min();
        let cov_line = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .pb(px(12.))
            .child(icon("history", 13., t::fg3()))
            .child(sans(12.).text_color(t::fg3()).child(match (since, timeline::prefs().enabled) {
                (_, false) => "Recording is off. Turn it on in History settings.".to_string(),
                (Some(s), true) => format!("Recording since {}. Shaded stretches on the strip are times Rigel wasn't running.", stamp(s)),
                (None, true) => "Recording starts once the cluster's objects have loaded.".to_string(),
            }));
        let hidden = timeline::prefs().hidden.len();
        let open = self.settings_open;
        let cov_line = cov_line.child(div().flex_1()).child(
            div()
                .id("tl-settings-toggle")
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .child(icon("settings", 13., t::fg2()))
                .child(sans(12.).text_color(t::fg2()).child(if hidden > 0 { format!("History settings · {hidden} hidden") } else { "History settings".to_string() }))
                .child(icon(if open { "chevron-down" } else { "chevron-right" }, 12., t::fg3()))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings_open = !this.settings_open;
                    cx.notify();
                })),
        );
        let settings = open.then(|| div().px(px(20.)).pb(px(12.)).child(self.render_settings(&context, cx)));
        let body: AnyElement = if demo {
            empty("The demo cluster has no change history. Connect a real cluster and Rigel records every change it sees.")
        } else if !loaded {
            empty("Loading history…")
        } else if groups.is_empty() {
            empty(match self.filter {
                Filter::Deleted => "Nothing was deleted in this time range.",
                Filter::Warnings => "No warnings in this time range.",
                _ => "No changes recorded in this time range.",
            })
        } else {
            // The strip starts where the history does, not before recording began.
            let first = coverage.iter().map(|(s, _)| *s).chain(groups.iter().flat_map(|(_, rows)| rows.iter().map(|r| r.t))).min().unwrap_or(start);
            let strip = self.render_strip(&groups, &coverage, start.max(first - 60_000), now, cx);
            let mut list = div().id("timeline-list").flex_1().min_h(px(0.)).overflow_y_scroll().track_scroll(&self.scroll).flex().flex_col().px(px(20.)).pb(px(20.)).gap(px(12.));
            for (key, rows) in &groups {
                list = list.child(self.render_group(store, &context, key, rows, &newest, cx));
            }
            div().flex().flex_col().flex_1().min_h(px(0.)).child(strip).child(list).into_any_element()
        };
        div().flex().flex_col().size_full().child(header).child(cov_line).children(settings).child(body).into_any_element()
    }

    /// History settings: recording on or off, how long to keep it, hidden
    /// objects, and clearing it.
    fn render_settings(&mut self, context: &str, cx: &mut Context<Self>) -> gpui::Div {
        let p = timeline::prefs();
        let mut retention = div().flex().p(px(3.)).gap(px(2.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for days in timeline::RETENTION_CHOICES {
            let on = p.retention_days == days;
            let label = if days == 1 { "1 day".to_string() } else { format!("{days} days") };
            retention = retention.child(
                div()
                    .id(gpui::ElementId::Name(format!("tl-keep-{days}").into()))
                    .h(px(24.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(4.8))
                    .cursor_pointer()
                    .bg(if on { t::white_a(0x14) } else { t::transparent() })
                    .child(sans(12.).text_color(if on { t::fg() } else { t::fg2() }).child(label))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        timeline::set_prefs(timeline::Prefs { retention_days: days, ..timeline::prefs() });
                        cx.notify();
                    })),
            );
        }
        let ctx = context.to_string();
        let row = |label: &'static str, hint: &'static str| {
            div().flex().flex_col().gap(px(2.)).child(sans(13.).font_weight(FontWeight::MEDIUM).child(label)).child(sans(11.).text_color(t::fg3()).child(hint))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(18.))
            .rounded(px(13.2))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .child(sans(16.).font_weight(FontWeight::SEMIBOLD).child("Change history"))
            .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child(
                "Rigel keeps every spec change it sees to workloads, config, services and nodes on this machine, so drawers can show History and roll back. Secret values are never stored, only which keys changed.",
            ))
            .child(
                div().flex().items_center().gap(px(12.)).child(row("Record changes", "Watches the recorded kinds from launch. Takes effect on the next connect.")).child(div().flex_1()).child(crate::settings_page::switch("tl-enabled".into(), p.enabled).on_click(cx.listener(|_, _, _, cx| {
                    let p = timeline::prefs();
                    timeline::set_prefs(timeline::Prefs { enabled: !p.enabled, ..p });
                    cx.notify();
                }))),
            )
            .child(div().flex().items_center().gap(px(12.)).child(row("Keep history for", "Older days are deleted at launch.")).child(div().flex_1()).child(retention))
            .children((!p.hidden.is_empty()).then(|| {
                let mut list = div().flex().flex_col().gap(px(6.));
                for (i, key) in p.hidden.iter().enumerate() {
                    let k = key.clone();
                    let label = match crate::timeline_store::parse_state_key(key) {
                        Some((kind, ns, name)) => {
                            let kind = crate::kinds::KINDS.iter().find(|x| x.name == kind).map_or(kind, |x| x.kind);
                            if ns.is_empty() { format!("{kind} {name}") } else { format!("{kind} {ns}/{name}") }
                        }
                        None => key.clone(),
                    };
                    list = list.child(
                        div().flex().items_center().gap(px(10.)).child(mono(12.).text_color(t::fg2()).flex_1().min_w(px(0.)).truncate().child(label)).child(
                            ui::button(gpui::ElementId::NamedInteger("tl-unhide".into(), i as u64), Some("eye"), "Show again").on_click(cx.listener(move |_, _, _, cx| {
                                let mut p = timeline::prefs();
                                p.hidden.retain(|h| *h != k);
                                timeline::set_prefs(p);
                                cx.notify();
                            })),
                        ),
                    );
                }
                div().flex().flex_col().gap(px(8.)).child(row("Hidden objects", "Their changes aren't recorded or shown.")).child(list)
            }))
            .child(
                div().flex().items_center().gap(px(12.)).child(row("Clear history", "Deletes this cluster's recorded changes.")).child(div().flex_1()).child(ui::button("tl-clear", Some("trash-2"), "Clear history").on_click(cx.listener(move |_, _, _, cx| {
                    timeline::clear(&ctx);
                    cx.notify();
                }))),
            )
    }

    fn render_header(&self, header: gpui::Div, counts: [usize; 4], cx: &mut Context<Self>) -> gpui::Div {
        let mut tabs = div().flex().items_center().gap(px(4.)).px(px(20.)).pb(px(12.));
        for (i, (f, label)) in [(Filter::All, "All"), (Filter::Changes, "Changes"), (Filter::Warnings, "Warnings"), (Filter::Deleted, "Recently deleted")].into_iter().enumerate() {
            let on = self.filter == f;
            tabs = tabs.child(
                div()
                    .id(("tl-filter", i))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(28.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(t::white_a(0x0d)).border_1().border_color(t::border_strong()))
                    .child(sans(12.8).text_color(if on { t::fg() } else { t::fg2() }).child(label))
                    .child(mono(11.).text_color(t::fg3()).child(counts[i].to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter = f;
                        cx.notify();
                    })),
            );
        }
        let mut ranges = div().flex().p(px(3.)).gap(px(2.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for (i, (label, _)) in RANGES.iter().enumerate() {
            let on = self.range == i;
            ranges = ranges.child(
                div()
                    .id(("tl-range", i))
                    .h(px(28.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(4.8))
                    .cursor_pointer()
                    .bg(if on { t::white_a(0x14) } else { t::transparent() })
                    .child(sans(12.).text_color(if on { t::fg() } else { t::fg2() }).child(*label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.range = i;
                        cx.notify();
                    })),
            );
        }
        let search = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w(px(240.))
            .h(px(36.))
            .px(px(12.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(icon("search", 16., t::fg2()))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_size(px(12.)).child(self.search.clone()));
        div().flex().flex_col().child(header.child(div().flex_1()).child(search).child(ranges)).child(tabs)
    }

    /// One lane per group (the first few), a tick per row, gaps shaded.
    fn render_strip(&self, groups: &[((String, String, String), Vec<Row>)], coverage: &[(i64, i64)], start: i64, end: i64, cx: &mut Context<Self>) -> gpui::Div {
        let span = (end - start).max(1) as f32;
        let frac = |t: i64| ((t - start) as f32 / span).clamp(0., 1.);
        let holes = gaps(coverage, start, end);
        let mut lanes = div().flex().flex_col().gap(px(4.)).p(px(12.)).rounded(px(8.4)).bg(t::elevated()).border_1().border_color(t::border());
        for (gi, ((_, _, name), rows)) in groups.iter().enumerate().take(STRIP_LANES) {
            let mut track = div().relative().flex_1().h(px(14.)).rounded(px(3.)).bg(t::white_a(0x06)).overflow_hidden();
            for (a, b) in &holes {
                track = track.child(div().absolute().top_0().bottom_0().left(relative(frac(*a))).w(relative(frac(*b) - frac(*a))).bg(t::white_a(0x0a)));
            }
            for (ri, r) in rows.iter().enumerate() {
                let (_, color) = op_look(r.op);
                let id = (r.day.clone(), r.offset);
                track = track.child(
                    div()
                        .id(SharedString::from(format!("tl-tick-{gi}-{ri}")))
                        .absolute()
                        .top(px(2.))
                        .bottom(px(2.))
                        .left(relative(frac(r.t)))
                        .w(px(3.))
                        .rounded(px(1.))
                        .bg(color)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open = Some(id.clone());
                            this.scroll.scroll_to_item(gi);
                            cx.notify();
                        })),
                );
            }
            lanes = lanes.child(div().flex().items_center().gap(px(10.)).child(mono(11.).w(px(160.)).flex_none().overflow_hidden().whitespace_nowrap().text_color(t::fg2()).child(name.clone())).child(track));
        }
        if groups.len() > STRIP_LANES {
            lanes = lanes.child(sans(11.).text_color(t::fg3()).child(format!("{} more groups in the list below", groups.len() - STRIP_LANES)));
        }
        let axis = div()
            .flex()
            .justify_between()
            .pl(px(170.))
            .child(sans(11.).text_color(t::fg3()).child(stamp(start)))
            .child(sans(11.).text_color(t::fg3()).child("now"));
        div().px(px(20.)).pb(px(12.)).child(lanes.child(axis))
    }

    fn render_group(&mut self, store: &Store, ctx: &str, key: &(String, String, String), rows: &[Row], newest: &HashMap<(String, String, String), (i64, u64)>, cx: &mut Context<Self>) -> AnyElement {
        let (kind, ns, name) = key;
        let what = crate::kinds::KINDS.iter().find(|k| k.name == kind).map_or(kind.as_str(), |k| k.kind);
        let gone = !exists(store, kind, ns, name);
        let target = static_kind(kind).and_then(|k| crate::list_parity::panel_for(k).map(|p| (p, (k, (ns.clone(), name.clone())))));
        let mut head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .h(px(40.))
            .border_b_1()
            .border_color(t::border())
            .child(sans(11.).text_color(t::fg3()).child(what.to_string()))
            .child(mono(13.).font_weight(FontWeight::SEMIBOLD).child(name.clone()))
            .when(!ns.is_empty(), |d| d.child(ns_pill(ns.clone())))
            .when(gone, |d| d.child(sans(11.).text_color(t::fg3()).child("gone")))
            .child(div().flex_1())
            .child(mono(11.).text_color(t::fg3()).child(rows.len().to_string()));
        let (hk, hn, hm) = key.clone();
        head = head.child(
            ui::icon_button(SharedString::from(format!("tl-hide-{kind}-{ns}-{name}")), "eye-off", 24., t::fg3())
                .tooltip(|_, cx| cx.new(|_| crate::ui::TextTip("Hide this object's changes. History settings can bring them back.".into())).into())
                .on_click(cx.listener(move |_, _, _, cx| {
                    timeline::set_hidden(&hk, &hn, &hm, true);
                    cx.notify();
                })),
        );
        if let (Some((panel, id)), false) = (target.clone(), gone) {
            head = head.child(ui::icon_button(SharedString::from(format!("tl-open-{kind}-{ns}-{name}")), "arrow-right", 24., t::fg2()).on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(TimelineEvent::Open(panel, id.clone()));
            })));
        }
        let mut col = div().flex().flex_none().flex_col().rounded(px(8.4)).bg(t::elevated()).border_1().border_color(t::border()).overflow_hidden().child(head);
        let mut i = 0;
        for (start, len) in runs(rows) {
            let first = &rows[start];
            let run_id = (first.day.clone(), first.offset);
            let fold = len >= RUN_MIN && !self.runs_open.contains(&run_id);
            for row in &rows[start..start + if fold { 1 } else { len }] {
                let is_newest = newest.get(&(row.kind.clone(), row.ns.clone(), row.name.clone())) == Some(&(row.t, row.offset));
                col = col.child(self.render_row(store, ctx, i, row, is_newest, cx));
                i += 1;
            }
            if len >= RUN_MIN {
                let oldest = rows[start + len - 1].t;
                let label = if fold {
                    format!("{} more changes like this{} since {}", len - 1, first.by.as_ref().map(|b| format!(" by {b}")).unwrap_or_default(), stamp(oldest))
                } else {
                    "Fold these repeats".to_string()
                };
                col = col.child(
                    div()
                        .id(SharedString::from(format!("tl-run-{}-{}", first.day, first.offset)))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(14.))
                        .py(px(7.))
                        .pl(px(37.))
                        .border_t_1()
                        .border_color(t::border())
                        .cursor_pointer()
                        .hover(|s| s.bg(t::hover()))
                        .child(icon(if fold { "chevron-right" } else { "chevron-down" }, 12., t::fg3()))
                        .child(sans(11.5).text_color(t::fg2()).child(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.runs_open.remove(&run_id) {
                                this.runs_open.insert(run_id.clone());
                            }
                            cx.notify();
                        })),
                );
                i += 1;
            }
        }
        col.into_any_element()
    }

    fn render_row(&mut self, store: &Store, ctx: &str, i: usize, row: &Row, is_newest: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = (row.day.clone(), row.offset);
        let open = self.open.as_ref() == Some(&id);
        let (ic, color) = op_look(row.op);
        let toggle = id.clone();
        let subject = if row.kind == "pods" { format!("pod {} · ", row.name) } else { String::new() };
        let line = div()
            .id(SharedString::from(format!("tl-row-{}-{}", row.day, row.offset)))
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(14.))
            .py(px(9.))
            .cursor_pointer()
            .hover(|s| s.bg(t::hover()))
            .when(i > 0, |d| d.border_t_1().border_color(t::border()))
            .child(div().pt(px(2.)).child(icon(ic, 13., color)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(2.))
                    .child(sans(12.5).font_weight(FontWeight::MEDIUM).child(row.summary.clone()))
                    .child(sans(11.).text_color(t::fg3()).child(format!("{subject}{}", [Some(stamp(row.t)), who(row)].into_iter().flatten().collect::<Vec<_>>().join(" · ")))),
            )
            .when(row.op.is_change(), |d| d.child(icon(if open { "chevron-down" } else { "chevron-right" }, 13., t::fg3())))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open = if this.open.as_ref() == Some(&toggle) { None } else { Some(toggle.clone()) };
                cx.notify();
            }));
        let mut d = div().flex().flex_col().child(line);
        if open && row.op.is_change() {
            if self.diff.as_ref().map(|(k, _)| k) != Some(&id) {
                self.diff = Some((id.clone(), work_out(ctx, row)));
            }
            let diff = &self.diff.as_ref().unwrap().1;
            let mut detail = div().flex().flex_col().gap(px(8.)).px(px(14.)).pb(px(12.)).pl(px(37.));
            detail = detail.children(diff.note.map(|n| sans(11.).text_color(t::fg3()).child(n)));
            if !diff.text.is_empty() {
                detail = detail.child(ui::diff_view(SharedString::from(format!("tl-diff-{}-{}", row.day, row.offset)), &diff.text, 360.));
            }
            let present = exists(store, &row.kind, &row.ns, &row.name);
            let mut buttons = div().flex().flex_wrap().gap(px(8.));
            if let Some(yaml) = diff.rollback.clone().filter(|_| present) {
                let a = apply_action(format!("Roll back {}: {}", row.name, row.summary), yaml);
                buttons = buttons.child(ui::button(SharedString::from(format!("tl-rollback-{}", row.offset)), Some("rotate-ccw"), "Roll back this change").on_click(cx.listener(move |_, _, _, cx| {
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
                let label = if row.op.is_delete() { format!("Restore deleted {} {}", crate::kinds::KINDS.iter().find(|k| k.name == row.kind).map_or(row.kind.as_str(), |k| k.kind), row.name) } else { format!("Restore {} to the version from {}", row.name, stamp(row.t)) };
                let a = apply_action(label, yaml);
                buttons = buttons.child(ui::button(SharedString::from(format!("tl-restore-{}", row.offset)), Some("history"), if row.op.is_delete() { "Restore" } else { "Restore this version" }).on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(TimelineEvent::Confirm(a.clone()));
                })));
            }
            if row.kind == "secrets" {
                detail = detail.child(sans(11.).text_color(t::fg3()).child("Secret values are never stored, so a Secret can't be restored from history."));
            }
            d = d.child(detail.child(buttons));
        }
        d.into_any_element()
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
        Row { t, op, kind: kind.into(), ns: "apps".into(), name: name.into(), summary: String::new(), by: None, action: None, uid: None, has_obj: true, day: String::new(), offset: t as u64 }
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
    fn repeats_fold_into_runs() {
        let mut rows: Vec<Row> = (0..5).map(|i| row(100 - i, Op::Changed, "configmaps", "state")).collect();
        rows.push(row(10, Op::Changed, "configmaps", "other"));
        rows.push(row(9, Op::Deleted, "configmaps", "state"));
        rows.push(row(8, Op::Changed, "configmaps", "state"));
        assert_eq!(runs(&rows), vec![(0, 5), (5, 1), (6, 1), (7, 1)]);
        let mut by_rigel = rows[..2].to_vec();
        by_rigel[1].action = Some("Scale".into());
        assert_eq!(runs(&by_rigel), vec![(0, 1), (1, 1)]);
    }

    #[test]
    fn deleted_services_get_a_new_ip() {
        let v = serde_json::json!({"spec": {"clusterIP": "10.0.0.5", "clusterIPs": ["10.0.0.5"], "ports": []}});
        assert!(restorable("services", &v, true)["spec"].get("clusterIP").is_none());
        assert!(restorable("services", &v, false)["spec"].get("clusterIP").is_some());
    }
}
