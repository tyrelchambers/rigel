//! The Overview's entry points beyond the read-only cards: the header's
//! "Purge an app…" picker (PurgePickerSheet.tsx + pickerLogic.ts) and
//! "Investigate cluster", the warning hand-offs (buildWarningInvestigationPrompt),
//! the metrics-server empty state (MetricsServerEmptyState.tsx) and the Pending
//! PRs card (PendingPrsCard.tsx + pendingPrs.ts). The card reads the
//! rigel-pull-requests ledger and the agent's state ConfigMap from the store
//! and polls each PR's state from GitHub with the stored token (GET only).
//! Every mutation goes out as a PageEvent: the purge sheet, the confirm sheet
//! for the install, and the GitOps sync sheet.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use gpui::{AnyElement, Context, Entity, EventEmitter, Focusable, FontWeight, MouseButton, Rgba, SharedString, Subscription, Window, div, prelude::*, px};
use serde_json::Value;

use crate::actions::Action;
use crate::app::PageEvent;
use crate::input::{InputEvent, TextInput};
use crate::model::Event;
use crate::store::Store;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

/// App.tsx handleInvestigateCluster.
pub const INVESTIGATE_CLUSTER: &str = "Investigate the cluster's current health. Run kubectl read-only commands across nodes, pods, recent events, deployment status, and CNPG cluster health. Identify anything broken, broken-soon, or unusual. Be concise. Group findings by severity. If everything looks fine, say so briefly.";

/// How long a PR's state stays fresh (usePrStatus staleTime).
const PR_STALE: Duration = Duration::from_secs(60);

// ── pure logic ─────────────────────────────────────────────────────────────

/// buildWarningInvestigationPrompt: one warning, or a numbered list of several.
pub fn warning_prompt(events: &[&Event]) -> String {
    let describe = |e: &Event| {
        let ns = if e.obj_namespace.is_empty() { "default" } else { e.obj_namespace.as_str() };
        let target = match (e.obj_kind.is_empty(), e.obj_name.is_empty()) {
            (false, false) => format!("{} {} in namespace {ns}", e.obj_kind, e.obj_name),
            (true, false) => format!("{} in namespace {ns}", e.obj_name),
            _ => format!("a resource in namespace {ns}"),
        };
        let reason = if e.reason.is_empty() { "Warning" } else { e.reason.as_str() };
        let mut parts = format!("Reason: {reason}. Resource: {target}.");
        if !e.message.is_empty() {
            parts.push_str(&format!(" Message: \"{}\".", e.message));
        }
        parts
    };
    if events.len() == 1 {
        return format!("Investigate this Kubernetes warning. {} Find the root cause and suggest a fix. Use read-only kubectl. Be concise.", describe(events[0]));
    }
    let mut lines = vec![format!("Investigate these {} recent Kubernetes warnings, newest first.", events.len()), String::new()];
    lines.extend(events.iter().enumerate().map(|(i, e)| format!("{}. {}", i + 1, describe(e))));
    lines.push(String::new());
    lines.push("Group related warnings, find the root cause(s), and suggest fixes. Use read-only kubectl. Be concise.".into());
    lines.join("\n")
}

/// groupDeploymentsByNamespace over the purgeable namespaces: names matching
/// the search (name or namespace, any case), sorted, by sorted namespace.
pub fn purge_groups<'a>(deployments: impl Iterator<Item = (&'a str, &'a str)>, search: &str) -> Vec<(String, Vec<String>)> {
    let q = search.trim().to_lowercase();
    let mut by_ns: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (ns, name) in deployments {
        let ns = if ns.is_empty() { "default" } else { ns };
        if crate::purge::is_protected_namespace(ns) {
            continue;
        }
        if q.is_empty() || name.to_lowercase().contains(&q) || ns.to_lowercase().contains(&q) {
            by_ns.entry(ns.to_string()).or_default().push(name.to_string());
        }
    }
    by_ns
        .into_iter()
        .map(|(ns, mut names)| {
            names.sort();
            (ns, names)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrState {
    Open,
    Merged,
    Closed,
}

impl PrState {
    fn word(self) -> &'static str {
        match self {
            PrState::Open => "open",
            PrState::Merged => "merged",
            PrState::Closed => "closed",
        }
    }
}

/// derivePrState: a merged PR reports state "closed" with merged_at set.
pub fn derive_pr_state(pr: &Value) -> PrState {
    if pr["merged_at"].as_str().is_some_and(|s| !s.is_empty()) {
        PrState::Merged
    } else if pr["state"] == "closed" {
        PrState::Closed
    } else {
        PrState::Open
    }
}

/// (owner, repo, number) from a github.com pull request URL.
pub fn parse_pr_url(url: &str) -> Option<(String, String, u64)> {
    let rest = &url[url.find("github.com/")? + "github.com/".len()..];
    let mut it = rest.split('/');
    let (owner, repo, pull, num) = (it.next()?, it.next()?, it.next()?, it.next()?);
    let digits: String = num.chars().take_while(|c| c.is_ascii_digit()).collect();
    (pull == "pull" && !owner.is_empty() && !repo.is_empty()).then_some(())?;
    Some((owner.to_string(), repo.to_string(), digits.parse().ok()?))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Origin {
    Chat,
    Agent,
}

/// One row of the Pending PRs card (PrRowModel).
#[derive(Clone, Debug, PartialEq)]
pub struct PrRow {
    pub key: String,
    pub origin: Origin,
    pub pr_url: Option<String>,
    pub number: Option<u64>,
    pub repo_slug: String,
    pub title: String,
    /// The deployment slug a Sync resolves through the GitOps sources.
    pub source: String,
    pub created_at: String,
    /// An agent fix that never opened a PR.
    pub failed: bool,
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// mergePrRows: chat- and agent-opened PRs, newest first, deduped by URL.
pub fn merge_pr_rows(chat: &[Value], agent: &[Value]) -> Vec<PrRow> {
    let mut rows: Vec<PrRow> = chat
        .iter()
        .map(|c| PrRow {
            key: s(c, "id"),
            origin: Origin::Chat,
            pr_url: c["prUrl"].as_str().map(String::from),
            number: c["number"].as_u64(),
            repo_slug: s(c, "repoSlug"),
            title: s(c, "title"),
            source: s(c, "source"),
            created_at: s(c, "createdAt"),
            failed: false,
        })
        .collect();
    rows.extend(agent.iter().map(|a| {
        let url = a["prUrl"].as_str().filter(|u| !u.is_empty()).map(String::from);
        let repo = s(a, "repo");
        PrRow {
            key: format!("{}|{}|{}", s(a, "fingerprint"), s(a, "filePath"), s(a, "at")),
            origin: Origin::Agent,
            number: url.as_deref().and_then(parse_pr_url).map(|p| p.2),
            pr_url: url,
            repo_slug: crate::repo_fix::parse_repo_slug(&repo).map(|(o, r)| format!("{o}/{r}")).unwrap_or_else(|| if repo.is_empty() { s(a, "app") } else { repo }),
            title: s(a, "title"),
            source: s(a, "app"),
            created_at: s(a, "at"),
            failed: a["status"] == "failed",
        }
    }));
    let at = |r: &PrRow| DateTime::parse_from_rfc3339(&r.created_at).map(|d| d.timestamp_millis()).unwrap_or(0);
    rows.sort_by_key(|r| std::cmp::Reverse(at(r)));
    let mut seen = std::collections::HashSet::new();
    rows.retain(|r| r.pr_url.as_ref().is_none_or(|u| seen.insert(u.clone())));
    rows
}

/// The chat ledger and the agent's PRs from the store's ConfigMaps.
fn pr_sources(store: &Store) -> (Vec<Value>, Vec<Value>) {
    use crate::repo_fix::{PULL_REQUESTS_CONFIGMAP, PULL_REQUESTS_DATA_KEY, state_namespace};
    let cms = store.of("configmaps");
    let chat = cms
        .get(&(state_namespace(), PULL_REQUESTS_CONFIGMAP.to_string()))
        .and_then(|c| c["data"][PULL_REQUESTS_DATA_KEY].as_str())
        .and_then(|j| serde_json::from_str::<Vec<Value>>(j).ok())
        .unwrap_or_default();
    use crate::assistant_model as m;
    let agent_ns = store.deployments.values().find(|d| d.name == m::DEPLOYMENT_NAME && m::is_managed(&d.labels)).map_or_else(|| "default".to_string(), |d| d.namespace.clone());
    let agent = cms
        .get(&(agent_ns, "assistant-state".to_string()))
        .and_then(|c| c["data"]["state.json"].as_str())
        .and_then(|j| serde_json::from_str::<Value>(j).ok())
        .and_then(|v| v["pullRequests"].as_array().cloned())
        .unwrap_or_default();
    (chat, agent)
}

// ── entity ─────────────────────────────────────────────────────────────────

pub struct OverviewTools {
    /// The purge picker's search, while it's open.
    picker: Option<Entity<TextInput>>,
    /// Each PR's state by URL; None when GitHub couldn't say.
    prs: HashMap<String, Option<PrState>>,
    /// (context, when) of the last poll.
    polled: Option<(String, Instant)>,
    polling: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<PageEvent> for OverviewTools {}

impl OverviewTools {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        OverviewTools { picker: None, prs: HashMap::new(), polled: None, polling: false, _subs: Vec::new() }
    }

    pub fn has_overlay(&self) -> bool {
        self.picker.is_some()
    }

    pub fn escape(&mut self, cx: &mut Context<Self>) {
        self.picker = None;
        self._subs.clear();
        cx.notify();
    }

    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::new("Search deployments or namespaces…", cx));
        self._subs = vec![
            cx.subscribe(&input, |this, _, ev: &InputEvent, cx| {
                if let InputEvent::Cancel = ev {
                    this.escape(cx);
                }
                cx.notify();
            }),
        ];
        window.focus(&input.focus_handle(cx), cx);
        self.picker = Some(input);
        cx.notify();
    }

    /// The header's "Purge an app" and "Investigate cluster" buttons.
    pub fn header_actions(&self, cx: &mut Context<Self>) -> gpui::Div {
        let btn = |id: &'static str, ic: &'static str, label: &'static str, fg: Rgba, bg: Rgba, line: Rgba, hover: Rgba| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(4.8))
                .bg(bg)
                .border_1()
                .border_color(line)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(icon(ic, 12., fg))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(fg).child(label))
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(btn("ov-purge", "trash-2", "Purge an app", t::bad(), t::bad().alpha(0.08), t::bad().alpha(0.35), t::bad().alpha(0.16)).on_click(cx.listener(
                |this, _, window, cx| this.open_picker(window, cx),
            )))
            .child(btn("ov-investigate", "rigel", "Investigate cluster", t::surface(), t::accent(), t::accent(), t::accent().alpha(0.85)).on_click(cx.listener(
                |_, _, _, cx| cx.emit(PageEvent::AskRigel(INVESTIGATE_CLUSTER.into())),
            )))
    }

    /// MetricsServerEmptyState: waiting while metrics-server answers without
    /// node data, else the one-click install through the confirm sheet.
    pub fn metrics_empty(&self, available: bool, cx: &mut Context<Self>) -> gpui::Div {
        let mut d = div().flex().flex_col().items_center().justify_center().gap(px(14.)).px(px(18.)).py(px(32.)).child(div().w(px(28.)).h(px(2.)).rounded(px(1.)).bg(t::border_strong()));
        if available {
            return d.child(sans(12.).text_color(t::fg3()).child("Waiting for node metrics — metrics-server is installed but hasn't reported node data yet."));
        }
        let install = Action {
            label: Some("Install metrics-server".into()),
            args: Some(vec!["apply".into(), "-f".into(), crate::plugins::METRICS_SERVER_URL.into()]),
            ..Action::new("command")
        };
        d = d.child(sans(12.).text_color(t::fg3()).child("Live node metrics aren't available — install metrics-server to see CPU and memory.")).child(
            ui::button("ov-install-ms", None, "Install metrics-server").on_click(cx.listener(move |_, _, _, cx| cx.emit(PageEvent::Confirm(install.clone())))),
        );
        d
    }

    /// Refresh PR states older than a minute, on a background thread.
    fn poll(&mut self, rows: &[PrRow], context: &str, demo: bool, cx: &mut Context<Self>) {
        let urls: Vec<String> = rows.iter().filter_map(|r| r.pr_url.clone()).collect();
        let fresh = self.polled.as_ref().is_some_and(|(c, at)| c == context && at.elapsed() < PR_STALE) && urls.iter().all(|u| self.prs.contains_key(u));
        if demo || self.polling || urls.is_empty() || fresh {
            return;
        }
        if self.polled.as_ref().is_some_and(|(c, _)| c != context) {
            self.prs.clear();
        }
        self.polling = true;
        self.polled = Some((context.to_string(), Instant::now()));
        let ctx = context.to_string();
        let task = cx.background_spawn(async move {
            let token = crate::repo_fix::load_token(&ctx);
            urls.into_iter()
                .map(|u| {
                    let state = token.as_deref().zip(parse_pr_url(&u)).and_then(|(tok, (o, r, n))| {
                        crate::repo_fix::github(tok, "GET", &format!("/repos/{o}/{r}/pulls/{n}"), None).ok().map(|v| derive_pr_state(&v))
                    });
                    (u, state)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                this.polling = false;
                this.prs.extend(res);
                cx.notify();
            });
        })
        .detach();
    }

    /// PendingPrsCard.
    pub fn prs_card(&mut self, store: &Store, context: &str, demo: bool, cx: &mut Context<Self>) -> AnyElement {
        let (chat, agent) = pr_sources(store);
        let rows = merge_pr_rows(&chat, &agent);
        self.poll(&rows, context, demo, cx);
        let sources = crate::gitops::sources(store).unwrap_or_default();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .px(px(16.))
            .py(px(14.))
            .border_b_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().size(px(30.)).rounded(px(8.4)).flex().items_center().justify_center().bg(t::white_a(0x14)).child(icon("git-pull-request", 16., t::fg())))
                    .child(sans(16.).font_weight(FontWeight::BOLD).child("Pending PRs")),
            )
            .child(mono(11.).text_color(t::fg3()).child(format!("{} opened by Rigel", rows.len())));
        let mut card = div().flex().flex_col().rounded(px(8.4)).overflow_hidden().bg(t::elevated()).border_1().border_color(t::border()).child(header);
        if rows.is_empty() {
            return card
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.))
                        .p(px(32.))
                        .child(div().size(px(46.)).rounded_full().flex().items_center().justify_center().bg(t::accent_dim()).child(icon("git-pull-request", 22., t::accent())))
                        .child(sans(15.).font_weight(FontWeight::SEMIBOLD).child("No open pull requests"))
                        .child(
                            sans(13.)
                                .max_w(px(320.))
                                .text_center()
                                .text_color(t::fg2())
                                .child("Fixes Rigel opens as pull requests — from chat or from the in-cluster agent — show up here, so you can track them and sync once they merge."),
                        ),
                )
                .into_any_element();
        }
        let now = Utc::now();
        let last = rows.len() - 1;
        for (i, row) in rows.into_iter().enumerate() {
            let state = row.pr_url.as_ref().and_then(|u| self.prs.get(u).copied().flatten());
            let shown = state.map(PrState::word).or(row.failed.then_some("failed"));
            let tint = match shown {
                Some("open") => t::warn(),
                Some("merged") => crate::theme::violet(),
                Some("failed") => t::bad(),
                _ => t::fg2(),
            };
            let age = DateTime::parse_from_rfc3339(&row.created_at).map(|d| crate::list_parity::fuzzy_rel(d.with_timezone(&Utc), now)).unwrap_or_default();
            let (origin_icon, origin) = match row.origin {
                Origin::Chat => ("message-circle", "CHAT"),
                Origin::Agent => ("bot", "AGENT"),
            };
            let label = format!("{}{}", row.repo_slug, row.number.map(|n| format!(" #{n}")).unwrap_or_default());
            let title = sans(14.).font_weight(FontWeight::SEMIBOLD).min_w(px(0.)).truncate().child(label);
            let title_el: AnyElement = match row.pr_url.clone() {
                Some(u) => title.id(SharedString::from(format!("ov-pr-link-{i}"))).cursor_pointer().hover(|s| s.underline()).on_click(move |_, _, cx| cx.open_url(&u)).into_any_element(),
                None => title.into_any_element(),
            };
            let found = crate::gitops::find_by_deployment(&sources, &row.source).is_some();
            let sync = (state == Some(PrState::Merged)).then(|| {
                let source = row.source.clone();
                div()
                    .id(SharedString::from(format!("ov-pr-sync-{i}")))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::border())
                    .bg(t::sunken())
                    .when(!found, |d| d.opacity(0.4))
                    .when(found, |d| d.cursor_pointer().hover(|s| s.bg(t::hover())))
                    .child(icon("refresh-cw", 12., t::fg2()))
                    .child(sans(12.).text_color(t::fg2()).child("Sync now"))
                    .when(found, |d| d.on_click(cx.listener(move |_, _, _, cx| cx.emit(PageEvent::SyncSource(source.clone())))))
            });
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(12.))
                    .when(i < last, |d| d.border_b_1().border_color(t::border()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .min_w(px(0.))
                            .child(icon("git-pull-request", 16., tint))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .min_w(px(0.))
                                    .child(
                                        div().flex().items_center().gap(px(8.)).min_w(px(0.)).child(title_el).child(
                                            div()
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .gap(px(6.))
                                                .px(px(8.))
                                                .py(px(2.))
                                                .rounded(px(4.8))
                                                .bg(t::white_a(0x0d))
                                                .child(icon(origin_icon, 10., t::fg3()))
                                                .child(mono(10.).text_color(t::fg3()).child(origin)),
                                        ),
                                    )
                                    .child(mono(11.).truncate().text_color(t::fg3()).child(format!("{} · {} · {age}", row.title, shown.unwrap_or("checking…")))),
                            ),
                    )
                    .children(sync),
            );
        }
        card.into_any_element()
    }

    /// PurgePickerSheet, over the page.
    pub fn render_picker(&self, store: &Store, cx: &mut Context<Self>) -> Option<AnyElement> {
        let input = self.picker.clone()?;
        let q = input.read(cx).text().to_string();
        let all = || store.deployments.values().map(|d| (d.namespace.as_str(), d.name.as_str()));
        let has_any = !purge_groups(all(), "").is_empty();
        let groups = purge_groups(all(), &q);
        let mut list = div().id("ov-purge-list").flex().flex_col().gap(px(12.)).max_h(px(420.)).overflow_y_scroll();
        if !has_any {
            list = list.child(sans(13.).py(px(12.)).text_color(t::fg2()).child("No purgeable deployments"));
        } else if groups.is_empty() {
            list = list.child(sans(13.).py(px(12.)).text_color(t::fg2()).child("No matches."));
        }
        for (gi, (ns, names)) in groups.into_iter().enumerate() {
            let mut rows = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border()).overflow_hidden();
            let n = names.len();
            for (i, name) in names.into_iter().enumerate() {
                let action = Action::named("purge", &ns, &name);
                rows = rows.child(
                    div()
                        .id(SharedString::from(format!("ov-purge-{gi}-{i}")))
                        .flex()
                        .items_center()
                        .px(px(10.))
                        .py(px(6.))
                        .when(i + 1 < n, |d| d.border_b_1().border_color(t::border()))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::hover()))
                        .child(mono(12.).child(name))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.escape(cx);
                            cx.emit(PageEvent::Confirm(action.clone()));
                        })),
                );
            }
            list = list.child(div().flex().flex_col().child(sans(10.).px(px(4.)).pb(px(4.)).font_weight(FontWeight::MEDIUM).text_color(t::fg3()).child(ns.to_uppercase())).child(rows));
        }
        let card = div()
            .id("ov-purge-picker")
            .mt(px(90.))
            .w(px(672.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(20.))
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("trash-2", 16., t::bad()))
                    .child(sans(16.).font_weight(FontWeight::SEMIBOLD).child("Purge an app"))
                    .child(div().flex_1())
                    .child(ui::icon_button("ov-purge-close", "x", 28., t::fg2()).on_click(cx.listener(|this, _, _, cx| this.escape(cx)))),
            )
            .child(sans(13.).text_color(t::fg2()).child("Pick a deployment to remove. The next step previews every resource and requires you to type the app name."))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(32.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border_strong())
                    .child(icon("search", 14., t::fg3()))
                    .child(div().flex_1().text_size(px(13.)).line_height(px(18.)).child(input)),
            )
            .child(list);
        Some(
            div()
                .id("ov-purge-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(crate::theme::black_a(0x99))
                .flex()
                .justify_center()
                .items_start()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.escape(cx)))
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(kind: &str, name: &str, ns: &str, reason: &str, msg: &str) -> Event {
        let mut e = Event::from_json(&json!({}));
        e.obj_kind = kind.into();
        e.obj_name = name.into();
        e.obj_namespace = ns.into();
        e.reason = reason.into();
        e.message = msg.into();
        e
    }

    #[test]
    fn warning_prompts_match_electron() {
        let a = ev("Pod", "web-1", "shop", "BackOff", "Back-off restarting");
        assert_eq!(
            warning_prompt(&[&a]),
            "Investigate this Kubernetes warning. Reason: BackOff. Resource: Pod web-1 in namespace shop. Message: \"Back-off restarting\". Find the root cause and suggest a fix. Use read-only kubectl. Be concise."
        );
        let b = ev("", "", "", "", "");
        let p = warning_prompt(&[&a, &b]);
        assert!(p.starts_with("Investigate these 2 recent Kubernetes warnings, newest first.\n\n1. Reason: BackOff."));
        assert!(p.contains("\n2. Reason: Warning. Resource: a resource in namespace default.\n\nGroup related"));
    }

    #[test]
    fn purge_picker_groups() {
        let deps = [("shop", "web"), ("shop", "api"), ("kube-system", "coredns"), ("blog", "site"), ("cattle-x", "agent")];
        let g = purge_groups(deps.iter().copied(), "");
        assert_eq!(g, vec![("blog".to_string(), vec!["site".to_string()]), ("shop".to_string(), vec!["api".to_string(), "web".to_string()])]);
        assert_eq!(purge_groups(deps.iter().copied(), "SHOP").len(), 1);
        assert_eq!(purge_groups(deps.iter().copied(), "sit"), vec![("blog".to_string(), vec!["site".to_string()])]);
    }

    #[test]
    fn pr_state_and_url() {
        assert_eq!(derive_pr_state(&json!({"state": "closed", "merged_at": "2026-01-01T00:00:00Z"})), PrState::Merged);
        assert_eq!(derive_pr_state(&json!({"state": "closed", "merged_at": null})), PrState::Closed);
        assert_eq!(derive_pr_state(&json!({"state": "open"})), PrState::Open);
        assert_eq!(parse_pr_url("https://github.com/o/r/pull/12"), Some(("o".into(), "r".into(), 12)));
        assert_eq!(parse_pr_url("https://github.com/o/r/issues/12"), None);
    }

    #[test]
    fn merges_chat_and_agent_rows() {
        let chat = vec![json!({"id": "c1", "prUrl": "https://github.com/o/r/pull/3", "number": 3, "repoSlug": "o/r", "title": "Fix", "source": "web", "createdAt": "2026-01-02T00:00:00Z"})];
        let agent = vec![
            json!({"fingerprint": "f", "filePath": "k.yaml", "at": "2026-01-03T00:00:00Z", "app": "api", "repo": "https://github.com/o/r.git", "prUrl": "https://github.com/o/r/pull/4", "title": "Bump", "status": "open"}),
            json!({"fingerprint": "g", "filePath": "k.yaml", "at": "2026-01-01T00:00:00Z", "app": "db", "repo": "", "title": "Nope", "status": "failed"}),
            json!({"fingerprint": "h", "filePath": "k.yaml", "at": "2026-01-01T12:00:00Z", "app": "web", "repo": "https://github.com/o/r", "prUrl": "https://github.com/o/r/pull/3", "title": "Dup", "status": "open"}),
        ];
        let rows = merge_pr_rows(&chat, &agent);
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Bump", "Fix", "Nope"]);
        assert_eq!((rows[0].origin, rows[0].number, rows[0].repo_slug.as_str()), (Origin::Agent, Some(4), "o/r"));
        assert!(rows[2].failed && rows[2].repo_slug == "db");
    }
}
