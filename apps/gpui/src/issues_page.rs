//! The Issues page (IssuesPanel.tsx + IssueRow.tsx): live problems detected
//! from the watched objects, rolled up by rule and cause, with severity chips,
//! search and category filters, an expandable explanation per issue, and a
//! Muted section. Mutes live in the cluster's rigel-user-config Secret
//! (issues.json); every change to them goes through the confirm sheet.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use gpui::{AnyElement, Context, Entity, EventEmitter, FontWeight, SharedString, Subscription, div, prelude::*, px};

use crate::actions::Action;
use crate::input::{InputEvent, TextInput};
use crate::issues::{self, Group, Issue, Mutes};
use crate::list_parity::panel_for;
use crate::store::Store;
use crate::theme as t;
use crate::timeline_page::{self as tl, HistoryDiff};
use crate::timeline_store::Row;
use crate::ui::{self, icon, mono, sans};

/// The app handles every page's events in one place (`app/pages.rs`).
pub type IssuesEvent = crate::app::PageEvent;

/// The most often issue detection re-runs while the cluster keeps changing.
const DETECT_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

pub struct IssuesPage {
    search: Entity<TextInput>,
    severity: Option<usize>,
    category: Option<&'static str>,
    expanded: HashSet<String>,
    menu: Option<String>,
    muted_open: bool,
    /// Detected issues (every namespace) for a store generation.
    cache: Option<(u64, Vec<Issue>)>,
    /// When `cache` was last computed, and whether a deferred recompute is
    /// scheduled: detection scans every object, so a busy cluster re-runs it
    /// at most every [`DETECT_EVERY`] instead of on every watch event.
    detected_at: Option<std::time::Instant>,
    recheck_pending: bool,
    updated_at: DateTime<Utc>,
    mutes: Mutes,
    /// The context the mutes were read for, and whether its Secret exists
    /// (None: the read failed).
    mutes_for: Option<String>,
    secret_exists: Option<bool>,
    loading: bool,
    /// GitOps sources (rigel-git-sources): the context and when they were read.
    sources: Option<(String, std::time::Instant, Vec<crate::gitops::GitSource>)>,
    sources_loading: bool,
    /// "Fix in Git" actions by issue fingerprint, for leads whose Deployment
    /// is linked to a repo.
    git_fixes: std::collections::HashMap<String, Action>,
    /// Recorded changes shortly before each issue started, by fingerprint,
    /// for (store generation, timeline generation).
    suspects: ((u64, u64), HashMap<String, Vec<Suspect>>),
    context: String,
    suspect_open: Option<(String, u64)>,
    suspect_diff: RefCell<Option<((String, u64), HistoryDiff)>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<IssuesEvent> for IssuesPage {}

impl IssuesPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search issues", cx));
        let subs = vec![cx.subscribe(&search, |_: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                cx.notify();
            }
        })];
        IssuesPage {
            search,
            severity: None,
            category: None,
            expanded: HashSet::new(),
            menu: None,
            muted_open: false,
            cache: None,
            detected_at: None,
            recheck_pending: false,
            updated_at: Utc::now(),
            mutes: Mutes::new(),
            mutes_for: None,
            secret_exists: None,
            loading: false,
            sources: None,
            sources_loading: false,
            git_fixes: Default::default(),
            suspects: ((u64::MAX, 0), HashMap::new()),
            context: String::new(),
            suspect_open: None,
            suspect_diff: RefCell::new(None),
            _subs: subs,
        }
    }

    /// Read the mutes again (after a write to the Secret).
    pub fn reload_mutes(&mut self, cx: &mut Context<Self>) {
        self.mutes_for = None;
        cx.notify();
    }

    fn ensure_mutes(&mut self, context: &str, demo: bool, cx: &mut Context<Self>) {
        if demo || self.loading || self.mutes_for.as_deref() == Some(context) {
            return;
        }
        self.loading = true;
        let ctx = context.to_string();
        cx.spawn(async move |this, cx| {
            let c2 = ctx.clone();
            let read = cx
                .background_spawn(async move { crate::assistant::agents::read_user_config_secret((!c2.is_empty()).then_some(c2.as_str())) })
                .await;
            let _ = this.update(cx, |p, cx| {
                p.loading = false;
                p.mutes_for = Some(ctx);
                match read {
                    Ok(data) => {
                        p.secret_exists = Some(data.is_some());
                        p.mutes = issues::parse_mutes(data.as_ref().and_then(|d| d.get(issues::MUTES_KEY)).map(String::as_str));
                    }
                    Err(_) => {
                        p.secret_exists = None;
                        p.mutes = Mutes::new();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Read the GitOps sources for useRepoLink's lookup, again after a minute
    /// so a repo linked meanwhile shows up.
    fn ensure_sources(&mut self, context: &str, demo: bool, cx: &mut Context<Self>) {
        let fresh = |(c, at, _): &(String, std::time::Instant, _)| c == context && at.elapsed() < std::time::Duration::from_secs(60);
        if demo || self.sources_loading || self.sources.as_ref().is_some_and(fresh) {
            return;
        }
        self.sources_loading = true;
        let ctx = context.to_string();
        cx.spawn(async move |this, cx| {
            let c2 = ctx.clone();
            let list = cx.background_spawn(async move { crate::gitops::parse_sources(&crate::repo_fix::load_sources(&c2)) }).await;
            let _ = this.update(cx, |p, cx| {
                p.sources_loading = false;
                p.sources = Some((ctx, std::time::Instant::now(), list));
                cx.notify();
            });
        })
        .detach();
    }

    /// "Fix in Git" for a Deployment scale fix whose Deployment carries a
    /// provenance annotation naming a known source (IssueRow.tsx runFixInGit).
    fn fix_in_git(&self, store: &Store, lead: &Issue) -> Option<Action> {
        let replicas = issues::repo_scale_edit(lead)?;
        let d = store.deployments.get(&(lead.subject.namespace.clone(), lead.subject.name.clone()))?;
        let source = crate::gitops::linked_source(&d.annotations)?.trim();
        let (_, _, sources) = self.sources.as_ref()?;
        crate::gitops::find_by_deployment(sources, source)?;
        Some(Action {
            kind: "proposeRepoFix".into(),
            label: Some("Fix in Git".into()),
            name: Some(lead.subject.name.clone()),
            namespace: Some(lead.subject.namespace.clone()),
            resource_kind: Some("deployment".into()),
            source: Some(source.to_string()),
            title: Some(format!("{}: {}", lead.title, lead.subject.label())),
            body: Some(format!("{}\n\n{}", lead.whats_wrong, lead.next_step)),
            edit: Some(serde_json::json!({"op": "scale", "replicas": replicas})),
            ..Default::default()
        })
    }

    fn detected(&mut self, store: &Store, ns: Option<&String>, cx: &mut Context<Self>) -> Vec<Issue> {
        let stale = self.cache.as_ref().is_none_or(|(g, _)| *g != store.generation);
        let wait = self.detected_at.map(|t| DETECT_EVERY.saturating_sub(t.elapsed())).unwrap_or_default();
        if stale && self.cache.is_some() && !wait.is_zero() {
            // Too soon: keep the last result and look again once the interval is up.
            if !self.recheck_pending {
                self.recheck_pending = true;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |p, cx| {
                        p.recheck_pending = false;
                        cx.notify();
                    });
                })
                .detach();
            }
        } else if stale {
            self.detected_at = Some(std::time::Instant::now());
            let input = issues::Input::from_store(store);
            let found = issues::merge_agent(issues::detect(&input, Utc::now()), issues::agent_state(store).as_ref());
            if self.cache.as_ref().is_none_or(|c| c.1 != found) {
                self.updated_at = Utc::now();
            }
            self.cache = Some((store.generation, found));
        }
        let all = self.cache.as_ref().map(|c| c.1.as_slice()).unwrap_or_default();
        all.iter().filter(|i| ns.is_none_or(|n| i.subject.namespace.is_empty() || &i.subject.namespace == n)).cloned().collect()
    }

    /// Unmuted issues in `ns`, most urgent first: what the Overview and the
    /// top bar read, from the same engine and mutes as this page.
    pub fn live(&mut self, store: &Store, ns: Option<&String>, context: &str, demo: bool, cx: &mut Context<Self>) -> Vec<Issue> {
        self.ensure_mutes(context, demo, cx);
        let now = Utc::now();
        self.detected(store, ns, cx).into_iter().filter(|i| !issues::is_muted(&self.mutes, &i.fingerprint, now)).collect()
    }

    /// The whole map goes back on every edit, so a clear can't be resurrected.
    fn write_mutes(&self, next: &Mutes, label: String, cx: &mut Context<Self>) {
        let ns = crate::assistant::agents::user_config_namespace();
        let secret = crate::assistant::agents::USER_CONFIG_SECRET;
        let value = issues::serialize_mutes(next);
        let notice = Some(format!("Mutes are stored in the {secret} Secret in {ns}, so they follow this cluster."));
        let action = if self.secret_exists == Some(false) {
            let manifest = serde_json::json!({
                "apiVersion": "v1",
                "kind": "Secret",
                "metadata": { "name": secret, "namespace": ns, "labels": { "app.kubernetes.io/managed-by": "rigel" } },
                "type": "Opaque",
                "stringData": { issues::MUTES_KEY: value },
            });
            Action { label: Some(label), manifest: Some(crate::ui::to_yaml(&manifest)), notice, ..Action::new("applyManifest") }
        } else {
            let patch = serde_json::json!({ "stringData": { issues::MUTES_KEY: value } }).to_string();
            Action {
                label: Some(label),
                args: Some(vec!["patch".into(), "secret".into(), secret.into(), "-n".into(), ns, "--type".into(), "merge".into(), "-p".into(), patch]),
                destructive: Some(false),
                notice,
                ..Action::new("command")
            }
        };
        cx.emit(IssuesEvent::Confirm(action));
    }

    /// Changes the recorder kept to each lead's objects in the half hour
    /// before it started.
    fn find_suspects(&mut self, store: &Store, context: &str, groups: &[Group]) {
        let stamp = (store.generation, crate::timeline::generation());
        if self.suspects.0 == stamp && self.context == context {
            return;
        }
        self.context = context.to_string();
        let index = crate::timeline::index(context);
        let index = index.read().unwrap();
        let mut found = HashMap::new();
        for g in groups {
            let lead = g.lead();
            let Some(onset) = lead.onset_time().map(|o| o.timestamp_millis()) else { continue };
            let subjects: Vec<tl::ObjKey> = std::iter::once(&lead.subject)
                .chain(&lead.related)
                .filter_map(|s| Some((issues::store_kind(&s.kind)?.to_string(), s.namespace.clone(), s.name.clone())))
                .collect();
            let objs = tl::suspect_objects(store, &subjects);
            let rows = tl::suspects(&index.rows, &objs, onset);
            if !rows.is_empty() {
                let list = rows
                    .into_iter()
                    .take(3)
                    .map(|row| Suspect { line: tl::suspect_line(&row, onset), present: tl::exists(store, &row.kind, &row.ns, &row.name), row })
                    .collect();
                found.insert(lead.fingerprint.clone(), list);
            }
        }
        self.suspects = (stamp, found);
    }

    fn suspects_of(&self, lead: &Issue) -> &[Suspect] {
        self.suspects.1.get(&lead.fingerprint).map(Vec::as_slice).unwrap_or_default()
    }

    /// Diagnose, with what changed just before the issue started.
    fn diagnose(&self, lead: &Issue) -> String {
        let changes: Vec<String> = self.suspects_of(lead).iter().map(|s| if s.row.summary.is_empty() { s.line.clone() } else { format!("{} ({})", s.line, s.row.summary) }).collect();
        issues::diagnose_prompt(lead, &changes)
    }

    fn render_suspects(&self, lead: &Issue, key: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let list = self.suspects_of(lead);
        if list.is_empty() {
            return None;
        }
        let mut col = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border()).bg(t::sunken());
        for (i, s) in list.iter().enumerate() {
            let id = (s.row.day.clone(), s.row.offset);
            let open = self.suspect_open.as_ref() == Some(&id);
            let toggle = id.clone();
            let (ic, color) = tl::op_look(s.row.op);
            let sub = [Some(s.row.summary.clone()).filter(|x| !x.is_empty()), tl::who(&s.row)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            let mut line = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(12.))
                .py(px(9.))
                .child(icon(ic, 13., color))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .flex_1()
                        .min_w(px(0.))
                        .child(sans(12.).font_weight(FontWeight::MEDIUM).child(s.line.clone()))
                        .when(!sub.is_empty(), |d| d.child(sans(11.).text_color(t::fg3()).child(sub))),
                );
            if s.row.has_obj {
                line = line.child(action_btn(&format!("iss-sus-diff-{i}"), key, if open { "Hide diff" } else { "View diff" }, false).on_click(cx.listener(move |this, _, _, cx| {
                    this.suspect_open = if this.suspect_open.as_ref() == Some(&toggle) { None } else { Some(toggle.clone()) };
                    cx.notify();
                })));
            }
            let mut item = div().flex().flex_col().when(i > 0, |d| d.border_t_1().border_color(t::border())).child(line);
            if open {
                let mut cache = self.suspect_diff.borrow_mut();
                if cache.as_ref().map(|(k, _)| k) != Some(&id) {
                    *cache = Some((id.clone(), tl::work_out(&self.context, &s.row)));
                }
                let diff = &cache.as_ref().unwrap().1;
                let mut detail = div().flex().flex_col().gap(px(8.)).px(px(12.)).pb(px(12.));
                detail = detail.children(diff.note.map(|n| sans(11.).text_color(t::fg3()).child(n)));
                if !diff.text.is_empty() {
                    detail = detail.child(ui::diff_view(SharedString::from(format!("iss-sus-view-{key}-{i}")), &diff.text, 320.));
                }
                if let Some(yaml) = diff.rollback.clone().filter(|_| s.present) {
                    let a = tl::apply_action(format!("Roll back {}: {}", s.row.name, s.row.summary), yaml);
                    detail = detail.child(div().flex().child(action_btn(&format!("iss-sus-rb-{i}"), key, "Roll back", true).on_click(cx.listener(move |_, _, _, cx| cx.emit(IssuesEvent::Confirm(a.clone()))))));
                } else if s.row.kind == "secrets" {
                    detail = detail.child(sans(11.).text_color(t::fg3()).child("Secret values are never stored, so this change can't be rolled back from here."));
                }
                item = item.child(detail);
            }
            col = col.child(item);
        }
        Some(col.into_any_element())
    }

    fn open_subject(&self, s: &issues::Subject, cx: &mut Context<Self>) {
        let Some(kind) = issues::store_kind(&s.kind) else { return };
        let Some(panel) = panel_for(kind) else { return };
        cx.emit(IssuesEvent::Open(panel, (kind, (s.namespace.clone(), s.name.clone()))));
    }

    pub fn render_page(&mut self, store: &Store, ns: Option<String>, context: String, demo: bool, header: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_mutes(&context, demo, cx);
        let now = Utc::now();
        let scoped = self.detected(store, ns.as_ref(), cx);
        let (live, muted): (Vec<Issue>, Vec<Issue>) = scoped.into_iter().partition(|i| !issues::is_muted(&self.mutes, &i.fingerprint, now));
        let groups = issues::roll_up(&live);
        if groups.iter().any(|g| issues::repo_scale_edit(g.lead()).is_some()) {
            self.ensure_sources(&context, demo, cx);
        }
        self.find_suspects(store, &context, &groups);
        self.git_fixes = groups.iter().filter_map(|g| self.fix_in_git(store, g.lead()).map(|a| (g.lead().fingerprint.clone(), a))).collect();
        let q = self.search.read(cx).text().trim().to_lowercase();
        let matches = |i: &Issue| {
            q.is_empty()
                || i.title.to_lowercase().contains(&q)
                || i.cause.to_lowercase().contains(&q)
                || i.subject.name.to_lowercase().contains(&q)
                || i.subject.namespace.to_lowercase().contains(&q)
        };
        let visible: Vec<&Group> = groups
            .iter()
            .filter(|g| self.severity.is_none_or(|s| g.lead().severity == s) && self.category.is_none_or(|c| g.lead().category == c) && g.members.iter().any(matches))
            .collect();
        let mut counts = [0usize; 3];
        for i in &live {
            counts[i.severity] += 1;
        }

        let search = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w(px(224.))
            .h(px(36.))
            .px(px(12.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(icon("search", 16., t::fg2()))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_size(px(12.)).child(self.search.clone()));
        let header = header
            .child(ui::count_pill(live.len()))
            .child(div().flex_1())
            .child(search)
            .child(
                ui::select("iss-sev", self.severity.map_or("All severities", |s| issues::SEVERITY_LABELS[s]), 150., 36.).on_click(cx.listener(|this, _, _, cx| {
                    this.severity = match this.severity {
                        None => Some(0),
                        Some(2) => None,
                        Some(s) => Some(s + 1),
                    };
                    cx.notify();
                })),
            )
            .child(
                ui::select("iss-cat", self.category.map_or("All categories", issues::category_label), 160., 36.).on_click(cx.listener(|this, _, _, cx| {
                    let ids: Vec<&'static str> = issues::CATEGORIES.iter().map(|c| c.0).collect();
                    this.category = match this.category.and_then(|c| ids.iter().position(|x| *x == c)) {
                        None => Some(ids[0]),
                        Some(i) if i + 1 == ids.len() => None,
                        Some(i) => Some(ids[i + 1]),
                    };
                    cx.notify();
                })),
            );

        let mut chips = div().flex().flex_none().items_center().gap(px(8.)).px(px(20.)).py(px(10.)).border_b_1().border_color(t::border());
        for sev in 0..3 {
            let active = self.severity == Some(sev);
            chips = chips.child(
                div()
                    .id(("iss-chip", sev))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if active { t::border_strong() } else { t::border() })
                    .bg(if active { t::elevated() } else { t::sunken() })
                    .cursor_pointer()
                    .child(glyph(sev, false))
                    .child(sans(12.).font_weight(FontWeight::BOLD).text_color(if active { t::fg() } else { t::fg2() }).child(issues::SEVERITY_LABELS[sev]))
                    .child(mono(11.).font_weight(FontWeight::SEMIBOLD).text_color(if active { t::fg() } else { t::fg3() }).child(counts[sev].to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.severity = if this.severity == Some(sev) { None } else { Some(sev) };
                        cx.notify();
                    })),
            );
        }
        chips = chips
            .child(div().flex_1())
            .child(div().size(px(6.)).rounded_full().bg(t::ok()))
            .child(sans(11.).text_color(t::fg3()).child(format!("Auto-updating, updated {} ago", crate::model::age(Some(self.updated_at)))));

        let filtered = !q.is_empty() || self.severity.is_some() || self.category.is_some();
        let mut list = div().flex().flex_col().gap(px(8.)).px(px(20.)).pt(px(14.)).pb(px(20.));
        if visible.is_empty() {
            let (title, body) = if filtered {
                ("No matching issues".to_string(), format!("None of the {} live issues match the current filters.", live.len()))
            } else {
                let mut namespaces = HashSet::new();
                let mut objects = 0;
                for k in issues::KINDS {
                    match *k {
                        "pods" => {
                            objects += store.pods.len();
                            namespaces.extend(store.pods.keys().map(|k| k.0.as_str()));
                        }
                        "deployments" => {
                            objects += store.deployments.len();
                            namespaces.extend(store.deployments.keys().map(|k| k.0.as_str()));
                        }
                        "nodes" => objects += store.nodes.len(),
                        "events" => {
                            objects += store.events.len();
                            namespaces.extend(store.events.keys().map(|k| k.0.as_str()));
                        }
                        other => {
                            objects += store.of(other).len();
                            namespaces.extend(store.of(other).keys().map(|k| k.0.as_str()).filter(|n| !n.is_empty()));
                        }
                    }
                }
                namespaces.remove("");
                (
                    "No issues right now".to_string(),
                    format!("Rigel is watching {objects} resources across {} namespaces. Anything that breaks lands here.", namespaces.len()),
                )
            };
            let mut empty = div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .py(px(64.))
                .px(px(24.))
                .rounded(px(8.4))
                .border_1()
                .border_color(t::border())
                .bg(t::elevated())
                .child(icon("circle-check", 20., t::ok()))
                .child(sans(14.).font_weight(FontWeight::BOLD).child(title))
                .child(sans(12.).text_color(t::fg3()).child(body));
            if !muted.is_empty() {
                let n = muted.len();
                empty = empty.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .pt(px(6.))
                        .child(icon("bell-off", 12., t::fg3()))
                        .child(sans(11.).text_color(t::fg3()).child(format!("{n} muted {} hidden", if n == 1 { "issue is" } else { "issues are" })))
                        .child(sans(11.).id("iss-show-muted").font_weight(FontWeight::BOLD).text_color(t::accent()).cursor_pointer().child("Show").on_click(cx.listener(|this, _, _, cx| {
                            this.muted_open = true;
                            cx.notify();
                        }))),
                );
            }
            list = list.child(empty);
        }
        for g in visible {
            list = list.child(self.render_group(g, now, cx));
        }

        let mut page = div().flex().flex_col().child(list);
        if !muted.is_empty() {
            let open = self.muted_open;
            let mut sec = div().flex().flex_col().gap(px(14.)).px(px(20.)).pb(px(20.)).child(
                div()
                    .id("iss-muted")
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .child(icon(if open { "chevron-down" } else { "chevron-right" }, 12., t::fg3()))
                    .child(sans(12.).font_weight(FontWeight::BOLD).child("Muted"))
                    .child(
                        mono(11.)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t::fg3())
                            .px(px(6.))
                            .rounded(px(3.6))
                            .border_1()
                            .border_color(t::border())
                            .bg(t::white_a(0x0d))
                            .child(muted.len().to_string()),
                    )
                    .child(div().h(px(1.)).flex_1().bg(t::border()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.muted_open = !this.muted_open;
                        cx.notify();
                    })),
            );
            if open {
                let mut rows = div().flex().flex_col().gap(px(8.));
                for (i, issue) in muted.iter().enumerate() {
                    rows = rows.child(self.render_muted(i, issue, now, cx));
                }
                sec = sec.child(rows);
            }
            page = page.child(sec);
        }

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(chips)
            .child(div().id("iss-scroll").flex_1().overflow_y_scroll().child(page))
            .into_any_element()
    }

    fn render_group(&self, g: &Group, now: DateTime<Utc>, cx: &mut Context<Self>) -> AnyElement {
        let lead = g.lead().clone();
        let key = g.key.clone();
        let open = self.expanded.contains(&key);
        let rolled = g.members.len() > 1;
        let toggle_key = key.clone();
        let diag = self.diagnose(&lead);
        let menu_key = key.clone();
        let row = div()
            .id(SharedString::from(format!("iss-row-{key}")))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .cursor_pointer()
            .child(glyph(lead.severity, false))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .min_w(px(0.))
                            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).flex_none().child(lead.title.clone()))
                            .child(category_pill(lead.category, false))
                            .child(sans(12.).text_color(t::fg3()).truncate().child(lead.cause.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .min_w(px(0.))
                            .child(kind_badge(&lead.subject.kind, false))
                            .child(if rolled {
                                sans(12.).font_weight(FontWeight::BOLD).text_color(t::fg2()).child(format!("{} affected", g.members.len()))
                            } else {
                                mono(12.).text_color(t::fg2()).truncate().child(lead.subject.label())
                            }),
                    ),
            )
            .child(mono(11.).text_color(t::fg3()).flex_none().child(lead.onset_time().map(|o| crate::model::age(Some(o.min(now)))).unwrap_or_default()))
            .child(action_btn("iss-diag-row", &key, "Diagnose", false).on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(IssuesEvent::AskRigel(diag.clone()));
            })))
            .child(
                ui::icon_button(SharedString::from(format!("iss-more-{key}")), "ellipsis", 26., t::fg2()).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.menu = if this.menu.as_ref() == Some(&menu_key) { None } else { Some(menu_key.clone()) };
                    cx.notify();
                })),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.expanded.remove(&toggle_key) {
                    this.expanded.insert(toggle_key.clone());
                }
                cx.notify();
            }));

        let mut card = div().flex().flex_col().rounded(px(8.4)).border_1().border_color(t::border()).bg(t::elevated()).overflow_hidden().child(row);
        if self.menu.as_ref() == Some(&key) {
            card = card.child(self.render_menu(&lead, &key, cx));
        }
        if open {
            card = card.child(self.render_expanded(g, &lead, &key, cx));
        }
        card.into_any_element()
    }

    /// The row's context menu: Open, Diagnose, then snooze or mute.
    fn render_menu(&self, lead: &Issue, key: &str, cx: &mut Context<Self>) -> gpui::Div {
        let mut m = div().flex().flex_wrap().gap(px(6.)).px(px(12.)).pb(px(10.));
        let subject = lead.subject.clone();
        m = m.child(action_btn("iss-m-open", key, "Open", false).on_click(cx.listener(move |this, _, _, cx| {
            this.menu = None;
            this.open_subject(&subject, cx);
        })));
        let diag = self.diagnose(lead);
        m = m.child(action_btn("iss-m-diag", key, "Diagnose", false).on_click(cx.listener(move |this, _, _, cx| {
            this.menu = None;
            cx.emit(IssuesEvent::AskRigel(diag.clone()));
        })));
        for (i, (label, hours)) in [("Snooze 1 hour", Some(1)), ("Snooze 24 hours", Some(24)), ("Snooze 7 days", Some(24 * 7)), ("Mute indefinitely", None)].into_iter().enumerate() {
            let (fp, title) = (lead.fingerprint.clone(), lead.title.clone());
            m = m.child(action_btn(&format!("iss-m-mute{i}"), key, label, false).on_click(cx.listener(move |this, _, _, cx| {
                this.menu = None;
                let next = issues::set_mute(&this.mutes, &fp, hours, Utc::now());
                this.write_mutes(&next, format!("{label}: {title}"), cx);
            })));
        }
        m
    }

    fn render_expanded(&self, g: &Group, lead: &Issue, key: &str, cx: &mut Context<Self>) -> gpui::Div {
        let explain = |label: &'static str, body: AnyElement| div().flex().flex_col().gap(px(8.)).flex_1().min_w(px(0.)).child(ui::section_title(label)).child(body);
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .px(px(14.))
            .pt(px(4.))
            .pb(px(14.))
            .border_t_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .gap(px(32.))
                    .pt(px(12.))
                    .child(explain("What's wrong", sans(12.).text_color(t::fg2()).child(lead.whats_wrong.clone()).into_any_element()))
                    .child(explain("Next step", sans(12.).text_color(t::fg2()).child(lead.next_step.clone()).into_any_element())),
            );
        if let Some(e) = &lead.evidence {
            body = body.child(explain(
                "Evidence",
                mono(11.)
                    .text_color(t::fg2())
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::border())
                    .bg(t::sunken())
                    .child(e.clone())
                    .into_any_element(),
            ));
        }
        if let Some(list) = self.render_suspects(lead, key, cx) {
            body = body.child(explain("Changed just before", list));
        }
        if !lead.related.is_empty() {
            let mut row = div().flex().flex_wrap().items_center().gap(px(8.));
            for (i, r) in lead.related.iter().enumerate() {
                let subject = r.clone();
                row = row.child(
                    div()
                        .id(SharedString::from(format!("iss-rel-{key}-{i}")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t::border())
                        .bg(t::elevated())
                        .cursor_pointer()
                        .hover(|d| d.border_color(t::border_strong()))
                        .child(sans(11.).font_weight(FontWeight::BOLD).text_color(t::fg3()).child(r.kind.clone()))
                        .child(mono(11.).text_color(t::fg2()).child(r.label()))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_subject(&subject, cx))),
                );
            }
            body = body.child(explain("Related", row.into_any_element()));
        }
        if g.members.len() > 1 {
            let mut list = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border()).bg(t::sunken());
            for (i, m) in g.members.iter().enumerate() {
                let subject = m.subject.clone();
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(9.))
                        .when(i > 0, |d| d.border_t_1().border_color(t::border()))
                        .child(kind_badge(&m.subject.kind, false))
                        .child(mono(11.).truncate().child(m.subject.name.clone()))
                        .children(m.related.first().map(|r| sans(11.).text_color(t::fg3()).truncate().child(format!("needs {}", r.label()))))
                        .child(div().flex_1())
                        .child(action_btn(&format!("iss-aff-{i}"), key, "Open", false).on_click(cx.listener(move |this, _, _, cx| this.open_subject(&subject, cx)))),
                );
            }
            body = body.child(explain("Affected", list.into_any_element()));
        }
        let subject = lead.subject.clone();
        let diag = self.diagnose(lead);
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .pt(px(4.))
            .child(action_btn("iss-open", key, "Open", false).on_click(cx.listener(move |this, _, _, cx| this.open_subject(&subject, cx))))
            .child(action_btn("iss-diag", key, "Diagnose", false).on_click(cx.listener(move |_, _, _, cx| cx.emit(IssuesEvent::AskRigel(diag.clone())))));
        if let Some(fix) = &lead.fix {
            let action = Action {
                label: Some(fix.label.clone()),
                args: Some(fix.command.clone()),
                destructive: Some(fix.destructive),
                namespace: (!lead.subject.namespace.is_empty()).then(|| lead.subject.namespace.clone()),
                ..Action::new("command")
            };
            actions = actions.child(action_btn("iss-fix", key, &fix.label, true).on_click(cx.listener(move |_, _, _, cx| cx.emit(IssuesEvent::Confirm(action.clone())))));
        }
        if let Some(action) = self.git_fixes.get(&lead.fingerprint).cloned() {
            actions = actions.child(action_btn("iss-git", key, "Fix in Git", false).on_click(cx.listener(move |_, _, _, cx| cx.emit(IssuesEvent::Confirm(action.clone())))));
        }
        body.child(actions)
    }

    fn render_muted(&self, i: usize, issue: &Issue, now: DateTime<Utc>, cx: &mut Context<Self>) -> AnyElement {
        let (fp, title) = (issue.fingerprint.clone(), issue.title.clone());
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border())
            .bg(t::surface())
            .child(glyph(issue.severity, true))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).flex_none().child(issue.title.clone()))
                            .child(category_pill(issue.category, true))
                            .child(sans(12.).text_color(t::fg3()).truncate().child(issue.cause.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(kind_badge(&issue.subject.kind, true))
                            .child(mono(12.).text_color(t::fg3()).truncate().child(issue.subject.label())),
                    ),
            )
            .child(mono(11.).text_color(t::fg3()).child(issue.onset_time().map(|o| crate::model::age(Some(o.min(now)))).unwrap_or_default()))
            .child(
                sans(12.)
                    .id(("iss-unmute", i))
                    .px(px(10.))
                    .py(px(6.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(t::accent())
                    .cursor_pointer()
                    .child("Unmute")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = issues::clear_mute(&this.mutes, &fp);
                        this.write_mutes(&next, format!("Unmute: {title}"), cx);
                    })),
            )
            .into_any_element()
    }
}

/// SeverityGlyph: a red dot, an amber triangle, or a blue ring.
fn glyph(sev: usize, dimmed: bool) -> AnyElement {
    match sev {
        issues::WARNING => icon("triangle-alert", 11., if dimmed { t::fg3() } else { t::warn() }).into_any_element(),
        issues::INFO => div().size(px(10.)).flex_none().rounded_full().border_2().border_color(if dimmed { t::fg3() } else { t::accent() }).into_any_element(),
        _ => div().size(px(10.)).flex_none().rounded_full().bg(if dimmed { t::fg3() } else { t::bad() }).into_any_element(),
    }
}

fn kind_badge(kind: &str, dimmed: bool) -> gpui::Div {
    mono(10.)
        .flex_none()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t::fg3())
        .px(px(6.))
        .rounded(px(3.6))
        .border_1()
        .border_color(t::border())
        .bg(if dimmed { t::surface() } else { t::elevated() })
        .child(kind.to_uppercase())
}

fn category_pill(category: &str, dimmed: bool) -> gpui::Div {
    sans(10.)
        .flex_none()
        .font_weight(FontWeight::BOLD)
        .text_color(t::fg2())
        .px(px(6.))
        .rounded(px(3.6))
        .border_1()
        .border_color(t::border())
        .when(!dimmed, |d| d.bg(t::white_a(0x0d)))
        .child(issues::category_label(category))
}

fn action_btn(id: &str, key: &str, label: &str, accent: bool) -> gpui::Stateful<gpui::Div> {
    sans(12.)
        .id(SharedString::from(format!("{id}-{key}")))
        .flex_none()
        .px(px(12.))
        .py(px(6.))
        .rounded(px(6.))
        .border_1()
        .font_weight(FontWeight::BOLD)
        .cursor_pointer()
        .map(|d| {
            if accent {
                d.border_color(t::accent()).bg(t::accent_dim()).text_color(t::accent())
            } else {
                d.border_color(t::border_strong()).bg(t::elevated()).text_color(t::fg2()).hover(|s| s.text_color(t::fg()))
            }
        })
        .child(label.to_string())
}

/// A recorded change shortly before an issue started.
struct Suspect {
    row: Row,
    line: String,
    /// Whether the object is still there (Roll back needs it).
    present: bool,
}
