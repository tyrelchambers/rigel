//! Compare two resources: a sheet that diffs the object the user started
//! from (the left side) against another object of the same kind, its
//! previous revision or its copy in Git. Both sides are cleaned
//! (`clean::clean`) and diffed (`diff::diff`); objects are read from the
//! store on every render, so the diff follows the cluster while it is open.
//!
//! In the diff, `-` lines are the left side and `+` lines the right side.

use gpui::{AnyElement, Context, Entity, EventEmitter, FontWeight, Subscription, Window, div, prelude::*, px, relative};
use serde_json::Value;

use crate::actions::Action;
use crate::diff::{self, Context as DiffContext, Diff};
use crate::input::{InputEvent, TextInput};
use crate::model::Key;
use crate::panels::RowId;
use crate::store::Store;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

/// The app handles every page's events in one place (`app/pages.rs`).
pub type CompareEvent = crate::app::PageEvent;

/// What the left side is compared with.
#[derive(Clone, Debug, PartialEq)]
pub enum Right {
    /// Another object of the same kind, from the store.
    Object(Key),
    /// A Deployment's pod template one revision back (from its ReplicaSets).
    Revision,
    /// The object's manifest in its linked GitOps repo.
    Git,
    /// A version the change timeline recorded, with its label ("Dec 18, 10:42").
    Version(String, Value),
}

enum GitLoad {
    Loading,
    Failed(String),
    /// (file path in the repo, the object)
    Ready(String, Value),
}

/// The most candidates the picker lists at once.
const PICK_LIMIT: usize = 60;

pub struct CompareSheet {
    left: Option<RowId>,
    right: Option<Right>,
    /// The picker shows instead of the diff.
    picking: bool,
    /// Full file instead of changes only.
    full: bool,
    search: Entity<TextInput>,
    context: String,
    git: Option<GitLoad>,
    /// The picker's best match, for Enter.
    first: Option<Key>,
    seq: u64,
    _subs: Vec<Subscription>,
}

impl EventEmitter<CompareEvent> for CompareSheet {}

impl CompareSheet {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search by name or namespace…", cx));
        let subs = vec![cx.subscribe(&search, |this: &mut Self, _, ev: &InputEvent, cx| match ev {
            InputEvent::Cancel => this.close(cx),
            // Enter takes the best match.
            InputEvent::Submit => {
                if let Some(k) = this.first.clone() {
                    this.right = Some(Right::Object(k));
                    this.picking = false;
                }
                cx.notify();
            }
            _ => cx.notify(),
        })];
        CompareSheet { left: None, right: None, picking: true, full: false, search, context: String::new(), git: None, first: None, seq: 0, _subs: subs }
    }

    pub fn is_open(&self) -> bool {
        self.left.is_some()
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.left = None;
        self.right = None;
        self.git = None;
        cx.notify();
    }

    /// Open on `left`, with the picker showing. `context` is the kube context
    /// (empty in the demo), for reading the Git copy.
    pub fn open(&mut self, left: RowId, context: String, window: &mut Window, cx: &mut Context<Self>) {
        self.seq += 1;
        self.left = Some(left);
        self.right = None;
        self.git = None;
        self.picking = true;
        self.context = context;
        self.search.update(cx, |s, cx| s.set_text("", cx));
        let f = gpui::Focusable::focus_handle(self.search.read(cx), cx);
        window.focus(&f, cx);
        cx.notify();
    }

    /// Open on `left` already compared with `right` (History's "Compare with current").
    pub fn open_with(&mut self, left: RowId, context: String, right: Right, window: &mut Window, cx: &mut Context<Self>) {
        self.open(left, context, window, cx);
        self.right = Some(right);
        self.picking = false;
    }

    fn load_git(&mut self, store: &Store, cx: &mut Context<Self>) {
        let Some((kind, key)) = self.left.clone() else { return };
        let Some(v) = object(store, kind, &key) else { return };
        let Some(source) = crate::gitops::linked_source(&v["metadata"]["annotations"]).map(str::to_string) else { return };
        let what = crate::kinds::spec(kind).map_or_else(|| crate::yaml_sheet::kubectl_kind(kind), |s| s.kind.to_string());
        self.git = Some(GitLoad::Loading);
        let (seq, context) = (self.seq, self.context.clone());
        let task = cx.background_spawn(async move { git_copy(&context, &source, &what, &key) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.seq == seq {
                    this.git = Some(match r {
                        Ok((path, v)) => GitLoad::Ready(path, v),
                        Err(e) => GitLoad::Failed(e),
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn render_sheet(&mut self, store: &Store, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (kind, key) = self.left.clone()?;
        let left = object(store, kind, &key);
        let what = crate::yaml_sheet::kubectl_kind(kind);
        let title = format!("Compare {what}/{}", key.1);

        let mut actions = div().flex().items_center().gap(px(8.));
        if !self.picking && self.right.is_some() {
            actions = actions.child(self.context_toggle(cx)).child(ui::button("compare-change", Some("git-compare"), "Change…").on_click(cx.listener(|this, _, window, cx| {
                this.picking = true;
                let f = gpui::Focusable::focus_handle(this.search.read(cx), cx);
                window.focus(&f, cx);
                cx.notify();
            })));
        }
        actions = actions.child(ui::icon_button("compare-close", "x", 28., t::fg2()).on_click(cx.listener(|this, _, _, cx| this.close(cx))));

        let body: AnyElement = match (&left, self.picking || self.right.is_none()) {
            (None, _) => note(format!("{} no longer exists in {}.", key.1, ns_label(&key.0))),
            (Some(lv), true) => self.render_picker(store, kind, &key, lv, cx),
            (Some(lv), false) => self.render_diff(store, kind, &key, lv, cx),
        };

        let card = div()
            .w(px(896.))
            .max_w(relative(0.94))
            .flex()
            .flex_col()
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(20.))
                    .py(px(14.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(icon("git-compare", 18., t::accent()))
                    .child(mono(15.).flex_1().min_w(px(0.)).truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(actions),
            )
            .child(div().flex().flex_col().gap(px(12.)).p(px(20.)).child(body));
        Some(
            div()
                .id("compare-sheet")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(crate::theme::black_a(0x99))
                .occlude()
                .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                .child(div().id("compare-card").flex().flex_col().max_h(relative(0.92)).occlude().on_click(|_, _, cx| cx.stop_propagation()).child(card))
                .into_any_element(),
        )
    }

    /// "Changes only" / "Full file".
    fn context_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let seg = |id: &'static str, label: &'static str, on: bool, full: bool, cx: &mut Context<Self>| {
            sans(12.)
                .id(id)
                .px(px(10.))
                .h(px(26.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .cursor_pointer()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if on { t::fg() } else { t::fg3() })
                .when(on, |d| d.bg(t::white_a(0x17)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.full = full;
                    cx.notify();
                }))
        };
        div()
            .flex()
            .items_center()
            .p(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border_strong())
            .child(seg("compare-changes", "Changes only", !self.full, false, cx))
            .child(seg("compare-full", "Full file", self.full, true, cx))
            .into_any_element()
    }

    fn render_picker(&mut self, store: &Store, kind: &'static str, key: &Key, left: &Value, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col().gap(px(12.));
        col = col.child(sans(12.).text_color(t::fg2()).child(format!("Compare {} in {} with…", key.1, ns_label(&key.0))));

        let mut presets = Vec::new();
        if let Some((rev, _)) = (kind == "deployments").then(|| previous_template(store, left)).flatten() {
            presets.push(("compare-revision", "history", "Previous revision".to_string(), format!("The pod template at revision {rev}"), Right::Revision));
        }
        if let Some(source) = crate::gitops::linked_source(&left["metadata"]["annotations"]).filter(|_| !self.context.is_empty()) {
            presets.push(("compare-git", "git-branch", "Git copy".to_string(), format!("Its manifest in {source}, to see drift"), Right::Git));
        }
        if !presets.is_empty() {
            let mut list = div().flex().flex_col().gap(px(2.));
            for (id, ic, label, desc, right) in presets {
                list = list.child(
                    div()
                        .id(id)
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::hover()))
                        .child(icon(ic, 15., t::accent()))
                        .child(sans(12.5).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(label))
                        .child(sans(12.).text_color(t::fg3()).child(desc))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            // The store isn't at hand in a listener; Git reads it again on render.
                            this.right = Some(right.clone());
                            this.picking = false;
                            cx.notify();
                        })),
                );
            }
            col = col.child(list);
        }

        let query = self.search.read(cx).text().to_string();
        let found = candidates(store, kind, key, &query);
        self.first = found.first().cloned();
        col = col.child(ui::input_box(&self.search, false, cx));
        let mut rows = div().id("compare-candidates").flex().flex_col().max_h(px(360.)).overflow_y_scroll();
        if found.is_empty() {
            rows = rows.child(sans(12.).py(px(12.)).text_color(t::fg3()).child(if query.trim().is_empty() {
                format!("No other {} to compare with.", crate::yaml_sheet::kubectl_kind(kind))
            } else {
                "Nothing matches.".to_string()
            }));
        }
        for (i, k) in found.into_iter().enumerate() {
            let same_name = k.1 == key.1;
            let pick = k.clone();
            rows = rows.child(
                div()
                    .id(("compare-candidate", i))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t::hover()))
                    .child(mono(12.5).flex_1().min_w(px(0.)).truncate().text_color(t::fg()).child(k.1.clone()))
                    .when(same_name, |d| d.child(sans(11.).text_color(t::accent()).child("same name")))
                    .when(!k.0.is_empty(), |d| d.child(ui::ns_pill(k.0.clone())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.right = Some(Right::Object(pick.clone()));
                        this.picking = false;
                        cx.notify();
                    })),
            );
        }
        col.child(rows).into_any_element()
    }

    fn render_diff(&mut self, store: &Store, kind: &'static str, key: &Key, left: &Value, cx: &mut Context<Self>) -> AnyElement {
        let Some(right) = self.right.clone() else { return note("Pick something to compare with.") };
        if right == Right::Git && self.git.is_none() {
            self.load_git(store, cx);
        }
        let ctx = if self.full { DiffContext::Full } else { DiffContext::Lines(3) };
        let left_label = format!("{}/{}", key.0, key.1).trim_start_matches('/').to_string();
        let (ll, rl, d): (String, String, Diff) = match &right {
            Right::Object(rk) => match object(store, kind, rk) {
                Some(rv) => (left_label, format!("{}/{}", rk.0, rk.1).trim_start_matches('/').to_string(), compare_objects(kind, left, &rv, ctx)),
                None => return note(format!("{} no longer exists in {}.", rk.1, ns_label(&rk.0))),
            },
            Right::Revision => match previous_template(store, left) {
                Some((rev, tpl)) => {
                    let cur = crate::deployments::revision(left).unwrap_or("current").to_string();
                    let mine = pod_template(&left["spec"]["template"]);
                    (format!("revision {cur} (current)"), format!("revision {rev}"), diff::diff(&ui::to_yaml(&crate::clean::sorted(&mine)), &ui::to_yaml(&crate::clean::sorted(&tpl)), ctx))
                }
                None => return note("There is no earlier revision of this Deployment in the cluster any more."),
            },
            Right::Version(label, v) => (format!("{left_label} (current)"), format!("recorded {label}"), compare_objects(kind, left, v, ctx)),
            Right::Git => match &self.git {
                None | Some(GitLoad::Loading) => return note("Reading the manifest from Git…"),
                Some(GitLoad::Failed(e)) => return error(e.clone()),
                Some(GitLoad::Ready(path, gv)) => (format!("{left_label} (cluster)"), format!("{path} (Git)"), compare_git(kind, left, gv, ctx)),
            },
        };
        let legend = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(14.))
            .child(div().flex().items_center().gap(px(6.)).child(mono(12.).text_color(t::bad()).child("−")).child(mono(12.).text_color(t::fg()).child(ll)))
            .child(div().flex().items_center().gap(px(6.)).child(mono(12.).text_color(t::ok()).child("+")).child(mono(12.).text_color(t::fg()).child(rl)))
            .child(div().flex_1())
            .child(sans(12.).text_color(t::fg3()).child(if d.is_empty() { "identical".to_string() } else { format!("{} added, {} removed", d.added, d.removed) }));
        let mut col = div().flex().flex_col().gap(px(12.)).child(legend);
        col = col.child(if d.is_empty() {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(28.))
                .justify_center()
                .child(icon("circle-check", 15., t::ok()))
                .child(sans(13.).text_color(t::fg2()).child("No differences, once server-set fields are ignored."))
                .into_any_element()
        } else {
            ui::diff_view("compare-diff", &d.text, 520.).into_any_element()
        });
        // "Make the same": bring the left side's image and replicas in line.
        if let (Right::Object(rk), "deployments") = (&right, kind) {
            if let Some(rv) = object(store, kind, rk) {
                let fixes = make_same(key, left, &rv);
                if !fixes.is_empty() {
                    let n = fixes.len();
                    let what = fixes.iter().map(|a| a.title()).collect::<Vec<_>>().join(", ");
                    col = col.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(sans(12.).flex_1().min_w(px(0.)).text_color(t::fg2()).child(format!("Make {} match: {what}", key.1)))
                            .child(ui::button("compare-make-same", Some("copy"), "Make the same…").on_click(cx.listener(move |_, _, _, cx| {
                                if n == 1 {
                                    cx.emit(CompareEvent::Confirm(fixes[0].clone()));
                                } else {
                                    cx.emit(CompareEvent::Batch(fixes.clone()));
                                }
                            }))),
                    );
                }
            }
        }
        col.into_any_element()
    }
}

fn note(s: impl Into<String>) -> AnyElement {
    div().py(px(28.)).flex().justify_center().child(sans(13.).text_color(t::fg2()).child(s.into())).into_any_element()
}

fn error(e: String) -> AnyElement {
    div().px(px(12.)).py(px(8.)).rounded(px(8.4)).bg(t::bad().alpha(0.1)).child(sans(12.).text_color(t::bad()).child(e)).into_any_element()
}

fn ns_label(ns: &str) -> String {
    if ns.is_empty() { "the cluster".into() } else { format!("namespace {ns}") }
}

// ── pure helpers ────────────────────────────────────────────────────────────

/// A watched object as JSON, for any store kind.
pub fn object(store: &Store, kind: &'static str, key: &Key) -> Option<Value> {
    match kind {
        "deployments" => store.deployments.get(key).map(|d| (*d.raw).clone()),
        "pods" => store.pods.get(key).map(|p| (*p.raw).clone()),
        "nodes" => store.nodes.get(key).map(|n| (*n.raw).clone()),
        _ => store.of(kind).get(key).cloned(),
    }
}

fn keys<'a>(store: &'a Store, kind: &'static str) -> Box<dyn Iterator<Item = &'a Key> + 'a> {
    match kind {
        "deployments" => Box::new(store.deployments.keys()),
        "pods" => Box::new(store.pods.keys()),
        "nodes" => Box::new(store.nodes.keys()),
        _ => Box::new(store.of(kind).keys()),
    }
}

/// Objects of `kind` to compare `left` with, best first: with no query, the
/// same name in other namespaces (staging against prod) leads; with one,
/// the command palette's scoring on name and namespace.
pub fn candidates(store: &Store, kind: &'static str, left: &Key, query: &str) -> Vec<Key> {
    let mut scored: Vec<(i32, &Key)> = keys(store, kind)
        .filter(|k| *k != left)
        .map(|k| {
            let s = if query.trim().is_empty() { i32::from(k.1 == left.1) } else { crate::nav::score(&k.1, &k.0, query) };
            (s, k)
        })
        .filter(|(s, _)| *s >= 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    scored.into_iter().take(PICK_LIMIT).map(|(_, k)| k.clone()).collect()
}

/// Two objects of one kind, cleaned. Their own name and namespace are
/// expected to differ, so they are left out of the diff.
pub fn compare_objects(kind: &str, left: &Value, right: &Value, ctx: DiffContext) -> Diff {
    let side = |v: &Value| ui::to_yaml(&unnamed(&crate::clean::clean(kind, v)));
    diff::diff(&side(left), &side(right), ctx)
}

fn unnamed(v: &Value) -> Value {
    let mut v = v.clone();
    if let Some(m) = v.get_mut("metadata").and_then(Value::as_object_mut) {
        m.remove("name");
        m.remove("namespace");
    }
    if v.get("metadata").and_then(Value::as_object).is_some_and(|m| m.is_empty()) {
        v.as_object_mut().map(|o| o.remove("metadata"));
    }
    v
}

/// The live object against its Git manifest. Fields the manifest never set
/// (defaults the API server filled in) are dropped from the live side, so
/// the diff shows drift rather than defaulting.
pub fn compare_git(kind: &str, live: &Value, git: &Value, ctx: DiffContext) -> Diff {
    let mut git = git.clone();
    // Manifests often leave the namespace to the folder they're applied in.
    if git["metadata"].get("namespace").is_none() {
        if let (Some(m), Some(ns)) = (git.get_mut("metadata").and_then(Value::as_object_mut), live["metadata"]["namespace"].as_str()) {
            m.insert("namespace".into(), ns.into());
        }
    }
    let git = crate::clean::clean(kind, &git);
    let live = only_set(&crate::clean::clean(kind, live), &git);
    diff::diff(&ui::to_yaml(&live), &ui::to_yaml(&git), ctx)
}

/// `live` limited to the keys `shape` has, recursively. Lists of objects are
/// matched by `name` (containers, ports, env) and otherwise by position;
/// extra list items in `live` stay, since they are real drift.
fn only_set(live: &Value, shape: &Value) -> Value {
    match (live, shape) {
        (Value::Object(l), Value::Object(s)) => Value::Object(l.iter().filter_map(|(k, v)| s.get(k).map(|sv| (k.clone(), only_set(v, sv)))).collect()),
        (Value::Array(l), Value::Array(s)) => Value::Array(
            l.iter()
                .enumerate()
                .map(|(i, v)| {
                    let by_name = v["name"].as_str().and_then(|n| s.iter().find(|x| x["name"].as_str() == Some(n)));
                    match by_name.or_else(|| s.get(i)) {
                        Some(sv) => only_set(v, sv),
                        None => v.clone(),
                    }
                })
                .collect(),
        ),
        _ => live.clone(),
    }
}

/// A pod template without the per-ReplicaSet `pod-template-hash` label.
fn pod_template(tpl: &Value) -> Value {
    let mut tpl = tpl.clone();
    if let Some(m) = tpl.get_mut("metadata").and_then(Value::as_object_mut) {
        if let Some(l) = m.get_mut("labels").and_then(Value::as_object_mut) {
            l.remove("pod-template-hash");
        }
        if m.get("labels").and_then(Value::as_object).is_some_and(|l| l.is_empty()) {
            m.remove("labels");
        }
    }
    if tpl.get("metadata").and_then(Value::as_object).is_some_and(|m| m.is_empty()) {
        tpl.as_object_mut().map(|o| o.remove("metadata"));
    }
    tpl
}

/// A Deployment's newest earlier revision still held by one of its
/// ReplicaSets: (revision, pod template).
pub fn previous_template(store: &Store, dep: &Value) -> Option<(i64, Value)> {
    let uid = dep["metadata"]["uid"].as_str().filter(|u| !u.is_empty())?;
    let current: i64 = crate::deployments::revision(dep)?.parse().ok().filter(|c| *c > 0)?;
    store
        .of("replicasets")
        .values()
        .filter(|rs| rs["metadata"]["ownerReferences"].as_array().is_some_and(|o| o.iter().any(|o| o["uid"] == uid)))
        .filter_map(|rs| crate::deployments::revision(rs).and_then(|r| r.parse::<i64>().ok()).filter(|r| *r > 0 && *r < current).map(|r| (r, rs)))
        .max_by_key(|(r, _)| *r)
        .map(|(r, rs)| (r, pod_template(&rs["spec"]["template"])))
}

/// Actions that bring Deployment `left` in line with `right`: each
/// container's image (matched by name) and the replica count.
pub fn make_same(key: &Key, left: &Value, right: &Value) -> Vec<Action> {
    let (ns, name) = (key.0.as_str(), key.1.as_str());
    let containers = |v: &Value| v["spec"]["template"]["spec"]["containers"].as_array().cloned().unwrap_or_default();
    let theirs = containers(right);
    let mut out = Vec::new();
    for c in containers(left) {
        let cname = c["name"].as_str().unwrap_or_default();
        let Some(img) = theirs.iter().find(|r| r["name"].as_str() == Some(cname)).and_then(|r| r["image"].as_str()) else { continue };
        if !cname.is_empty() && c["image"].as_str() != Some(img) {
            out.push(Action { container: Some(cname.into()), image: Some(img.into()), label: Some(format!("Set {cname} image to {img}")), ..Action::named("setImage", ns, name) });
        }
    }
    let replicas = |v: &Value| v["spec"]["replicas"].as_i64().unwrap_or(1);
    if replicas(left) != replicas(right) {
        out.push(Action { replicas: Some(replicas(right)), label: Some(format!("Scale {name} to {}", replicas(right))), ..Action::named("scale", ns, name) });
    }
    out
}

/// Clone the repo the `source` annotation names and read the manifest that
/// defines `kind` `key` from its folder: (path in the repo, the object).
fn git_copy(context: &str, source: &str, kind: &str, key: &Key) -> Result<(String, Value), String> {
    let (_, target) = crate::repo_fix::find_target(&crate::repo_fix::load_sources(context), source).ok_or_else(|| format!("The GitOps source {source} is no longer configured."))?;
    let token = crate::repo_fix::load_token(context);
    let dir = crate::repo_fix::checkout(&target, token.as_deref(), true)?;
    let files = crate::manifest_edit::read_tree(&dir, &target.path);
    let t = crate::manifest_edit::Target { kind, name: &key.1, namespace: &key.0, dir: &target.path };
    let (path, text) = crate::manifest_edit::find(&files, &t)?;
    let doc = crate::clean::parse_yaml(&text)?.into_iter().next().ok_or_else(|| format!("{path} is empty."))?;
    Ok((path, doc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn k(ns: &str, n: &str) -> Key {
        (ns.into(), n.into())
    }

    #[test]
    fn candidates_lead_with_the_same_name() {
        let mut store = Store::default();
        let cms = store.raw.entry("configmaps").or_default();
        for (ns, n) in [("prod", "app"), ("staging", "app"), ("prod", "other"), ("dev", "zeta")] {
            cms.insert(k(ns, n), json!({}));
        }
        let left = k("prod", "app");
        assert_eq!(candidates(&store, "configmaps", &left, ""), vec![k("staging", "app"), k("dev", "zeta"), k("prod", "other")]);
        assert_eq!(candidates(&store, "configmaps", &left, "zet"), vec![k("dev", "zeta")]);
        assert_eq!(candidates(&store, "configmaps", &left, "staging"), vec![k("staging", "app")]);
        assert!(candidates(&store, "secrets", &left, "").is_empty());
    }

    #[test]
    fn objects_ignore_their_own_names() {
        let a = json!({"metadata": {"name": "app", "namespace": "prod", "uid": "1"}, "data": {"LOG": "info", "MODE": "x"}});
        let b = json!({"metadata": {"name": "app", "namespace": "staging", "uid": "2"}, "data": {"LOG": "debug", "MODE": "x"}});
        let d = compare_objects("configmaps", &a, &b, DiffContext::Lines(0));
        assert_eq!(d.text, "@@ -2,1 +2,1 @@\n-  LOG: info\n+  LOG: debug\n");
        assert!(!compare_objects("configmaps", &a, &b, DiffContext::Full).text.contains("metadata"));
    }

    #[test]
    fn git_drift_ignores_defaults() {
        let live = json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": {"name": "web", "namespace": "prod", "uid": "u", "labels": {"app": "web"}},
            "spec": {"replicas": 3, "revisionHistoryLimit": 10, "template": {"spec": {"containers": [{"name": "web", "image": "web:2", "imagePullPolicy": "IfNotPresent"}]}}}
        });
        let git = json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": {"name": "web", "labels": {"app": "web"}},
            "spec": {"replicas": 2, "template": {"spec": {"containers": [{"name": "web", "image": "web:2"}]}}}
        });
        let d = compare_git("deployments", &live, &git, DiffContext::Lines(0));
        assert_eq!((d.added, d.removed), (1, 1), "{}", d.text);
        assert!(d.text.contains("-  replicas: 3\n+  replicas: 2\n"));
        assert!(!d.text.contains("revisionHistoryLimit") && !d.text.contains("imagePullPolicy"));
    }

    #[test]
    fn revision_lookup_picks_the_newest_earlier_one() {
        let mut store = Store::default();
        let rs = |rev: &str, image: &str, uid: &str| {
            json!({
                "metadata": {"annotations": {"deployment.kubernetes.io/revision": rev}, "ownerReferences": [{"uid": uid}]},
                "spec": {"template": {"metadata": {"labels": {"app": "web", "pod-template-hash": "abc"}}, "spec": {"containers": [{"name": "web", "image": image}]}}}
            })
        };
        let m = store.raw.entry("replicasets").or_default();
        m.insert(k("prod", "a"), rs("1", "web:1", "u1"));
        m.insert(k("prod", "b"), rs("3", "web:3", "u1"));
        m.insert(k("prod", "c"), rs("4", "web:4", "u1"));
        m.insert(k("prod", "x"), rs("3", "other:9", "u2"));
        let dep = json!({"metadata": {"uid": "u1", "annotations": {"deployment.kubernetes.io/revision": "4"}}});
        let (rev, tpl) = previous_template(&store, &dep).unwrap();
        assert_eq!(rev, 3);
        assert_eq!(tpl["spec"]["containers"][0]["image"], "web:3");
        assert_eq!(tpl["metadata"]["labels"], json!({"app": "web"}));
        let first = json!({"metadata": {"uid": "u1", "annotations": {"deployment.kubernetes.io/revision": "1"}}});
        assert!(previous_template(&store, &first).is_none());
    }

    #[test]
    fn make_same_sets_images_and_replicas() {
        let dep = |img: &str, sidecar: &str, r: i64| json!({"spec": {"replicas": r, "template": {"spec": {"containers": [{"name": "web", "image": img}, {"name": "proxy", "image": sidecar}]}}}});
        let key = k("prod", "web");
        let a = make_same(&key, &dep("web:1", "envoy:1", 2), &dep("web:2", "envoy:1", 3));
        assert_eq!(a.len(), 2);
        assert_eq!(crate::actions::build_args(&a[0]).unwrap()[..4], ["set", "image", "deployment/web", "web=web:2"]);
        assert_eq!((a[1].kind.as_str(), a[1].replicas), ("scale", Some(3)));
        assert!(make_same(&key, &dep("web:1", "envoy:1", 2), &dep("web:1", "envoy:1", 2)).is_empty());
    }
}
