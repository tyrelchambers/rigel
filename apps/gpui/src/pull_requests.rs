//! The Overview's Pull requests card: every PR Rigel opened, from chat (the
//! rigel-pull-requests ledger) or by the in-cluster assistant (its state
//! ConfigMap), with its live status from GitHub.
//!
//! The status comes from polling, not webhooks: a webhook needs a public
//! address to deliver to, which a desktop app and most clusters don't have.
//! One GraphQL request covers every PR that can still change, so asking every
//! 30 s while the Overview is open is far below GitHub's rate limit. Merged
//! PRs are final and are only read once.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use gpui::{AnyElement, Context, EventEmitter, FontWeight, Rgba, SharedString, div, prelude::*, px};
use serde_json::{Value, json};

use crate::app::PageEvent;
use crate::panels::Panel;
use crate::repo_fix::pr_parts;
use crate::store::Store;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

/// How long a PR's status stays fresh.
const STALE: Duration = Duration::from_secs(30);
/// PRs per GraphQL request.
const BATCH: usize = 25;
/// Merged and closed PRs shown before "Show more".
const FINISHED_SHOWN: usize = 3;
/// Checks and files listed in an expanded row.
const LISTED: usize = 8;

// ── model ──────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrState {
    Open,
    Draft,
    Merged,
    Closed,
}

impl PrState {
    fn label(self) -> &'static str {
        match self {
            PrState::Open => "Open",
            PrState::Draft => "Draft",
            PrState::Merged => "Merged",
            PrState::Closed => "Closed",
        }
    }

    fn look(self) -> (&'static str, Rgba) {
        match self {
            PrState::Open => ("git-pull-request", t::ok()),
            PrState::Draft => ("git-pull-request-draft", t::fg2()),
            PrState::Merged => ("git-merge", t::violet()),
            PrState::Closed => ("git-pull-request-closed", t::bad()),
        }
    }

    fn finished(self) -> bool {
        matches!(self, PrState::Merged | PrState::Closed)
    }
}

/// How a check or commit status stands. Ordered worst first, as listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    Failed,
    Running,
    Passed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub name: String,
    pub outcome: Outcome,
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileChange {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

/// What GitHub says about one PR.
#[derive(Clone, Debug, PartialEq)]
pub struct PrDetail {
    pub state: PrState,
    pub title: String,
    /// When it was merged, closed or opened, whichever the state is about.
    pub at: Option<DateTime<Utc>>,
    pub merged_by: Option<String>,
    pub merge_commit: Option<String>,
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub files: Vec<FileChange>,
    pub head: String,
    pub base: String,
    /// GitHub's reviewDecision; None when the repo requires no review.
    pub decision: Option<String>,
    /// (login, state) of each reviewer's standing review.
    pub reviews: Vec<(String, String)>,
    pub conflicts: bool,
    pub checks: Vec<Check>,
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn some(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(String::from)
}

fn time(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.as_str()?).ok().map(|d| d.with_timezone(&Utc))
}

fn nodes(v: &Value) -> impl Iterator<Item = &Value> {
    v["nodes"].as_array().into_iter().flatten()
}

fn parse_check(v: &Value) -> Check {
    if v["__typename"] == "StatusContext" {
        let outcome = match v["state"].as_str() {
            Some("SUCCESS") => Outcome::Passed,
            Some("PENDING" | "EXPECTED") => Outcome::Running,
            _ => Outcome::Failed,
        };
        return Check { name: s(v, "context"), outcome, url: some(&v["targetUrl"]) };
    }
    let outcome = match (v["status"].as_str(), v["conclusion"].as_str()) {
        (Some("COMPLETED"), Some("SUCCESS" | "NEUTRAL" | "SKIPPED")) => Outcome::Passed,
        (Some("COMPLETED"), _) => Outcome::Failed,
        _ => Outcome::Running,
    };
    Check { name: s(v, "name"), outcome, url: some(&v["detailsUrl"]) }
}

/// One `pullRequest` object of [`status_query`]'s answer.
pub fn parse_detail(pr: &Value) -> PrDetail {
    let (state, at) = match pr["state"].as_str() {
        Some("MERGED") => (PrState::Merged, &pr["mergedAt"]),
        Some("CLOSED") => (PrState::Closed, &pr["closedAt"]),
        _ if pr["isDraft"] == true => (PrState::Draft, &pr["createdAt"]),
        _ => (PrState::Open, &pr["createdAt"]),
    };
    let mut checks: Vec<Check> = nodes(&pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]).map(parse_check).collect();
    checks.sort_by_key(|c| c.outcome);
    PrDetail {
        state,
        title: s(pr, "title"),
        at: time(at),
        merged_by: some(&pr["mergedBy"]["login"]),
        merge_commit: some(&pr["mergeCommit"]["abbreviatedOid"]),
        additions: pr["additions"].as_u64().unwrap_or(0),
        deletions: pr["deletions"].as_u64().unwrap_or(0),
        changed_files: pr["changedFiles"].as_u64().unwrap_or(0),
        files: nodes(&pr["files"])
            .map(|f| FileChange { path: s(f, "path"), additions: f["additions"].as_u64().unwrap_or(0), deletions: f["deletions"].as_u64().unwrap_or(0) })
            .collect(),
        head: s(pr, "headRefName"),
        base: s(pr, "baseRefName"),
        decision: some(&pr["reviewDecision"]),
        reviews: nodes(&pr["latestOpinionatedReviews"]).map(|r| (some(&r["author"]["login"]).unwrap_or_else(|| "ghost".into()), s(r, "state"))).collect(),
        conflicts: pr["mergeable"] == "CONFLICTING",
        checks,
    }
}

const FIELDS: &str = "fragment F on PullRequest { title state isDraft mergeable createdAt mergedAt closedAt mergedBy { login } mergeCommit { abbreviatedOid } additions deletions changedFiles headRefName baseRefName reviewDecision files(first: 20) { nodes { path additions deletions } } latestOpinionatedReviews(first: 10) { nodes { state author { login } } } commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 100) { nodes { __typename ... on CheckRun { name status conclusion detailsUrl } ... on StatusContext { context state targetUrl } } } } } } } }";

/// One GraphQL request for several PRs; the nth is aliased `p{n}`.
pub fn status_query(prs: &[(String, String, u64)]) -> Value {
    let (mut params, mut body, mut vars) = (Vec::new(), String::new(), serde_json::Map::new());
    for (i, (owner, repo, number)) in prs.iter().enumerate() {
        params.push(format!("$o{i}: String!, $r{i}: String!, $n{i}: Int!"));
        body.push_str(&format!("p{i}: repository(owner: $o{i}, name: $r{i}) {{ pullRequest(number: $n{i}) {{ ...F }} }} "));
        vars.insert(format!("o{i}"), json!(owner));
        vars.insert(format!("r{i}"), json!(repo));
        vars.insert(format!("n{i}"), json!(number));
    }
    json!({"query": format!("query({}) {{ {body}}} {FIELDS}", params.join(", ")), "variables": vars})
}

/// The answer to [`status_query`], in the order asked. A PR GitHub won't show
/// is None; an answer with no data at all is an error.
pub fn parse_answer(v: &Value, n: usize) -> Result<Vec<Option<PrDetail>>, String> {
    if !v["data"].is_object() {
        return Err(some(&v["errors"][0]["message"]).unwrap_or_else(|| "GitHub sent an empty answer".into()));
    }
    Ok((0..n).map(|i| Some(&v["data"][format!("p{i}")]["pullRequest"]).filter(|p| p.is_object()).map(parse_detail)).collect())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Origin {
    Chat,
    Agent,
}

/// One row of the card, from what Rigel recorded when it opened the PR.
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
    /// How the agent last saw it end, for when GitHub can't be asked.
    pub recorded: Option<PrState>,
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
            recorded: None,
        })
        .collect();
    rows.extend(agent.iter().map(|a| {
        let url = some(&a["prUrl"]);
        let repo = s(a, "repo");
        PrRow {
            key: format!("{}|{}|{}", s(a, "fingerprint"), s(a, "filePath"), s(a, "at")),
            origin: Origin::Agent,
            number: url.as_deref().and_then(pr_parts).map(|p| p.2),
            pr_url: url,
            repo_slug: crate::repo_fix::parse_repo_slug(&repo).map(|(o, r)| format!("{o}/{r}")).unwrap_or_else(|| if repo.is_empty() { s(a, "app") } else { repo }),
            title: s(a, "title"),
            source: s(a, "app"),
            created_at: s(a, "at"),
            failed: a["status"] == "failed",
            recorded: match a["status"].as_str() {
                Some("merged") => Some(PrState::Merged),
                Some("closed") => Some(PrState::Closed),
                _ => None,
            },
        }
    }));
    let at = |r: &PrRow| DateTime::parse_from_rfc3339(&r.created_at).map(|d| d.timestamp_millis()).unwrap_or(0);
    rows.sort_by_key(|r| std::cmp::Reverse(at(r)));
    let mut seen = HashSet::new();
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

/// "5 checks passed", "1 of 5 checks failed", "2 of 5 checks running".
fn checks_line(checks: &[Check]) -> Option<(Outcome, String)> {
    let worst = checks.iter().map(|c| c.outcome).min()?;
    let (n, total) = (checks.iter().filter(|c| c.outcome == worst).count(), checks.len());
    let noun = if total == 1 { "check" } else { "checks" };
    Some((
        worst,
        match worst {
            Outcome::Passed => format!("{total} {noun} passed"),
            Outcome::Failed => format!("{n} of {total} {noun} failed"),
            Outcome::Running => format!("{n} of {total} {noun} running"),
        },
    ))
}

fn outcome_color(o: Outcome) -> Rgba {
    match o {
        Outcome::Failed => t::bad(),
        Outcome::Running => t::warn(),
        Outcome::Passed => t::ok(),
    }
}

fn review_line(d: &PrDetail) -> Option<(&'static str, Rgba)> {
    let any = |state: &str| d.reviews.iter().any(|r| r.1 == state);
    match d.decision.as_deref() {
        Some("CHANGES_REQUESTED") => Some(("Changes requested", t::bad())),
        Some("APPROVED") => Some(("Approved", t::ok())),
        Some("REVIEW_REQUIRED") => Some(("Review needed", t::warn())),
        _ if any("CHANGES_REQUESTED") => Some(("Changes requested", t::bad())),
        _ if any("APPROVED") => Some(("Approved", t::ok())),
        _ => None,
    }
}

/// "2 open · 1 merged".
fn summary(states: &[Option<PrState>]) -> String {
    let count = |f: &dyn Fn(PrState) -> bool| states.iter().flatten().filter(|s| f(**s)).count();
    [(count(&|s| !s.finished()), "open"), (count(&|s| s == PrState::Merged), "merged"), (count(&|s| s == PrState::Closed), "closed")]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, w)| format!("{n} {w}"))
        .collect::<Vec<_>>()
        .join(" · ")
}

// ── polling ────────────────────────────────────────────────────────────────

/// Why the statuses couldn't be refreshed.
#[derive(Clone, Debug, PartialEq)]
enum Trouble {
    NotConnected,
    Failed(String),
}

type Answers = Vec<(String, Option<PrDetail>)>;

/// Blocking: the current status of each PR URL.
fn fetch(context: &str, urls: Vec<String>) -> (Answers, Option<Trouble>) {
    let Some(token) = crate::repo_fix::load_token(context) else { return (Vec::new(), Some(Trouble::NotConnected)) };
    let asked: Vec<(String, (String, String, u64))> = urls.into_iter().filter_map(|u| pr_parts(&u).map(|p| (u, p))).collect();
    let mut out = Vec::new();
    for batch in asked.chunks(BATCH) {
        let prs: Vec<_> = batch.iter().map(|b| b.1.clone()).collect();
        match crate::repo_fix::github(&token, "POST", "/graphql", Some(&status_query(&prs))).and_then(|v| parse_answer(&v, prs.len())) {
            Ok(details) => out.extend(batch.iter().map(|b| b.0.clone()).zip(details)),
            Err(e) => return (out, Some(Trouble::Failed(e))),
        }
    }
    (out, None)
}

struct Poll {
    context: String,
    at: Instant,
    urls: HashSet<String>,
}

pub struct PullRequests {
    /// What GitHub said by URL; None when the account can't see that PR.
    details: HashMap<String, Option<PrDetail>>,
    last: Option<Poll>,
    polling: bool,
    trouble: Option<Trouble>,
    /// Keys of the rows showing their details.
    expanded: HashSet<String>,
    show_all: bool,
}

impl EventEmitter<PageEvent> for PullRequests {}

impl PullRequests {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        PullRequests { details: HashMap::new(), last: None, polling: false, trouble: None, expanded: HashSet::new(), show_all: false }
    }

    /// Ask GitHub again about the PRs that can still change, on a background
    /// thread. Called on every draw; the app's clock redraws at least every 10 s.
    fn poll(&mut self, rows: &[PrRow], context: &str, cx: &mut Context<Self>) {
        if self.polling {
            return;
        }
        if self.last.as_ref().is_some_and(|l| l.context != context) {
            self.details.clear();
            self.trouble = None;
            self.last = None;
        }
        let merged = |u: &String| matches!(self.details.get(u), Some(Some(d)) if d.state == PrState::Merged);
        let urls: Vec<String> = rows.iter().filter_map(|r| r.pr_url.clone()).filter(|u| !merged(u)).collect();
        if urls.is_empty() || self.last.as_ref().is_some_and(|l| l.at.elapsed() < STALE && urls.iter().all(|u| l.urls.contains(u))) {
            return;
        }
        self.polling = true;
        self.last = Some(Poll { context: context.to_string(), at: Instant::now(), urls: urls.iter().cloned().collect() });
        let ctx = context.to_string();
        let task = cx.background_spawn(async move { fetch(&ctx, urls) });
        cx.spawn(async move |this, cx| {
            let (answers, trouble) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.polling = false;
                this.details.extend(answers);
                this.trouble = trouble;
                cx.notify();
            });
        })
        .detach();
    }

    fn state_of(&self, row: &PrRow) -> Option<PrState> {
        row.pr_url.as_ref().and_then(|u| self.details.get(u)?.as_ref()).map(|d| d.state).or(row.recorded)
    }

    pub fn render_card(&mut self, store: &Store, context: &str, demo: bool, cx: &mut Context<Self>) -> AnyElement {
        let rows = if demo {
            let (rows, details) = demo_prs(Utc::now());
            self.details = details;
            rows
        } else {
            let (chat, agent) = pr_sources(store);
            let rows = merge_pr_rows(&chat, &agent);
            self.poll(&rows, context, cx);
            rows
        };
        let states: Vec<Option<PrState>> = rows.iter().filter(|r| !r.failed).map(|r| self.state_of(r)).collect();
        let header = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .py(px(14.))
            .border_b_1()
            .border_color(t::border())
            .child(div().size(px(30.)).rounded(px(8.4)).flex().items_center().justify_center().bg(t::white_a(0x14)).child(icon("git-pull-request", 16., t::fg())))
            .child(sans(16.).font_weight(FontWeight::BOLD).child("Pull requests"))
            .child(div().flex_1())
            .child(mono(11.).text_color(t::fg3()).child(summary(&states)))
            .when(!demo && !rows.is_empty(), |d| {
                d.child(ui::icon_button("ov-pr-refresh", "refresh-cw", 24., t::fg2()).tooltip(ui::tip("Check GitHub now")).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(l) = &mut this.last {
                        l.urls.clear();
                    }
                    cx.notify();
                })))
            });
        let card = div().flex().flex_col().rounded(px(8.4)).overflow_hidden().bg(t::elevated()).border_1().border_color(t::border()).child(header);
        if rows.is_empty() {
            return card.child(empty()).into_any_element();
        }
        let (finished, active): (Vec<PrRow>, Vec<PrRow>) = rows.into_iter().partition(|r| r.failed || self.state_of(r).is_some_and(PrState::finished));
        let hidden = if self.show_all { 0 } else { finished.len().saturating_sub(FINISHED_SHOWN) };
        let can_fold = finished.len() > FINISHED_SHOWN;
        let shown: Vec<PrRow> = active.into_iter().chain(finished.into_iter().take(if self.show_all { usize::MAX } else { FINISHED_SHOWN })).collect();
        let sources = crate::gitops::sources(store).unwrap_or_default();
        let last = shown.len() - 1;
        let mut list = div().flex().flex_col().children(self.trouble_line(cx));
        for (i, row) in shown.into_iter().enumerate() {
            let can_sync = crate::gitops::find_by_deployment(&sources, &row.source).is_some();
            list = list.child(self.render_row(i, row, can_sync, cx).when(i < last || can_fold, |d| d.border_b_1().border_color(t::border())));
        }
        let more = can_fold.then(|| {
            sans(12.)
                .id("ov-pr-more")
                .px(px(16.))
                .py(px(10.))
                .text_color(t::accent())
                .cursor_pointer()
                .hover(|s| s.bg(t::hover()))
                .child(if hidden > 0 { format!("Show {hidden} more") } else { "Show fewer".into() })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_all = !this.show_all;
                    cx.notify();
                }))
        });
        card.child(list).children(more).into_any_element()
    }

    /// Says why the statuses may be missing or out of date.
    fn trouble_line(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let text = match self.trouble.as_ref()? {
            Trouble::NotConnected => "Rigel has no GitHub account connected to this cluster, so it can't check these pull requests.".to_string(),
            Trouble::Failed(e) => format!("Couldn't check GitHub, so these may be out of date: {e}"),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(16.))
                .py(px(10.))
                .border_b_1()
                .border_color(t::border())
                .bg(t::warn_a(0x14))
                .child(icon("triangle-alert", 14., t::warn()))
                .child(sans(12.).flex_1().min_w(px(0.)).child(text))
                .when(self.trouble == Some(Trouble::NotConnected), |d| {
                    d.child(ui::button("ov-pr-connect", None, "Connect GitHub").on_click(cx.listener(|_, _, _, cx| cx.emit(PageEvent::OpenIn(Panel::GitOps, None, None)))))
                }),
        )
    }

    fn render_row(&self, i: usize, row: PrRow, can_sync: bool, cx: &mut Context<Self>) -> gpui::Div {
        let now = Utc::now();
        let answer = row.pr_url.as_ref().and_then(|u| self.details.get(u));
        let detail = answer.and_then(|d| d.as_ref());
        let state = self.state_of(&row);
        let (glyph, tint) = if row.failed { ("git-pull-request-closed", t::bad()) } else { state.map_or(("git-pull-request", t::fg2()), PrState::look) };
        let open = detail.is_some() && self.expanded.contains(&row.key);

        let mut meta = vec![format!("{}{}", row.repo_slug, row.number.map(|n| format!(" #{n}")).unwrap_or_default())];
        let opened = DateTime::parse_from_rfc3339(&row.created_at).ok().map(|d| ui::ago_words(d.with_timezone(&Utc), now));
        match detail {
            Some(d) => {
                let verb = match d.state {
                    PrState::Merged => "merged",
                    PrState::Closed => "closed",
                    _ => "opened",
                };
                let when = d.at.map(|at| ui::ago_words(at, now)).unwrap_or_default();
                let by = d.merged_by.as_ref().map(|b| format!(" by {b}")).unwrap_or_default();
                meta.push(format!("{verb} {when}{by}"));
                meta.push(format!("+{} −{} in {} file{}", d.additions, d.deletions, d.changed_files, if d.changed_files == 1 { "" } else { "s" }));
            }
            None => meta.extend(opened.map(|o| if row.failed { format!("tried {o}") } else { format!("opened {o}") })),
        }
        meta.push(if row.origin == Origin::Chat { "from chat".into() } else { "from the assistant".into() });
        let unseen = matches!(answer, Some(None));
        if unseen {
            meta.push("the connected GitHub account can't see it".into());
        }

        let chip = match state {
            _ if row.failed => Some(ui::status_chip("Failed to open", t::bad(), false)),
            Some(st) => Some(ui::status_chip(st.label(), tint, matches!(st, PrState::Draft | PrState::Merged))),
            None if unseen => Some(ui::status_chip("Unknown", t::fg2(), true)),
            None if self.polling => Some(ui::status_chip("Checking…", t::fg2(), true)),
            None => None,
        };
        let mut chips = div().flex().flex_none().items_center().gap(px(6.));
        if let Some(d) = detail.filter(|d| !d.state.finished()) {
            if d.conflicts {
                chips = chips.child(ui::status_chip("Merge conflicts", t::bad(), false));
            }
            chips = chips.children(checks_line(&d.checks).map(|(o, text)| ui::status_chip(text, outcome_color(o), false)));
            chips = chips.children(review_line(d).map(|(text, color)| ui::status_chip(text, color, false)));
        }
        let sync = (state == Some(PrState::Merged) && can_sync).then(|| {
            let source = row.source.clone();
            ui::button(("ov-pr-sync", i), Some("refresh-cw"), "Sync now").on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(PageEvent::SyncSource(source.clone()));
            }))
        });
        let link = row.pr_url.clone().map(|u| {
            ui::icon_button(("ov-pr-link", i), "external-link", 24., t::fg2()).tooltip(ui::tip("Open on GitHub")).on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.open_url(&u);
            })
        });
        let title = detail.map(|d| d.title.clone()).filter(|s| !s.is_empty()).unwrap_or(row.title);
        let key = row.key;
        let head = div()
            .id(("ov-pr-row", i))
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .py(px(12.))
            .when(detail.is_some(), |d| {
                d.cursor_pointer().hover(|s| s.bg(t::hover())).on_click(cx.listener(move |this, _, _, cx| {
                    if !this.expanded.remove(&key) {
                        this.expanded.insert(key.clone());
                    }
                    cx.notify();
                }))
            })
            .child(icon(glyph, 16., tint))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(3.))
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .min_w(px(0.))
                            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).min_w(px(0.)).truncate().child(title))
                            .children(chip),
                    )
                    .child(mono(11.).truncate().text_color(t::fg3()).child(meta.join(" · "))),
            )
            .child(chips)
            .children(sync)
            .children(link)
            .when(detail.is_some(), |d| d.child(icon(if open { "chevron-down" } else { "chevron-right" }, 14., t::fg2())));
        div().flex().flex_col().child(head).children(detail.filter(|_| open).map(|d| details(i, d)))
    }
}

/// An expanded row: branch, reviews, checks and changed files.
fn details(row: usize, d: &PrDetail) -> gpui::Div {
    let line = |label: &'static str, body: AnyElement| {
        div().flex().gap(px(12.)).child(sans(12.).w(px(72.)).flex_none().text_color(t::fg2()).child(label)).child(div().flex_1().min_w(px(0.)).child(body))
    };
    let more = |n: usize| (n > 0).then(|| sans(12.).text_color(t::fg2()).child(format!("and {n} more")));
    let mut out = div().flex().flex_col().gap(px(10.)).pl(px(44.)).pr(px(16.)).pb(px(14.)).child(line("Branch", mono(12.).truncate().child(format!("{} → {}", d.head, d.base)).into_any_element()));
    if let Some(c) = &d.merge_commit {
        out = out.child(line("Merged as", mono(12.).child(c.clone()).into_any_element()));
    }
    if !d.reviews.is_empty() {
        let mut list = div().flex().flex_col().gap(px(4.));
        for (who, state) in &d.reviews {
            let (word, color) = match state.as_str() {
                "APPROVED" => ("approved", t::ok()),
                "CHANGES_REQUESTED" => ("requested changes", t::bad()),
                _ => ("review dismissed", t::fg2()),
            };
            list = list.child(div().flex().gap(px(6.)).child(mono(12.).child(who.clone())).child(sans(12.).text_color(color).child(word)));
        }
        out = out.child(line("Reviews", list.into_any_element()));
    }
    if !d.checks.is_empty() {
        let mut list = div().flex().flex_col().gap(px(4.));
        for (i, c) in d.checks.iter().take(LISTED).enumerate() {
            let glyph = match c.outcome {
                Outcome::Failed => "circle-x",
                Outcome::Running => "clock",
                Outcome::Passed => "circle-check",
            };
            let url = c.url.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("ov-pr-check-{row}-{i}")))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(icon(glyph, 12., outcome_color(c.outcome)))
                    .child(sans(12.).min_w(px(0.)).truncate().child(c.name.clone()))
                    .when_some(url, |d, u| d.cursor_pointer().hover(|s| s.underline()).on_click(move |_, _, cx| cx.open_url(&u))),
            );
        }
        out = out.child(line("Checks", list.children(more(d.checks.len().saturating_sub(LISTED))).into_any_element()));
    }
    let mut files = div().flex().flex_col().gap(px(4.));
    for f in d.files.iter().take(LISTED) {
        files = files.child(
            div()
                .flex()
                .gap(px(8.))
                .child(mono(12.).min_w(px(0.)).truncate().child(f.path.clone()))
                .child(mono(12.).flex_none().text_color(t::ok_soft()).child(format!("+{}", f.additions)))
                .child(mono(12.).flex_none().text_color(t::bad_soft()).child(format!("−{}", f.deletions))),
        );
    }
    let unlisted = (d.changed_files as usize).saturating_sub(d.files.len().min(LISTED));
    out.child(line("Files", files.children(more(unlisted)).into_any_element()))
}

fn empty() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.))
        .p(px(32.))
        .child(div().size(px(46.)).rounded_full().flex().items_center().justify_center().bg(t::accent_dim()).child(icon("git-pull-request", 22., t::accent())))
        .child(sans(15.).font_weight(FontWeight::SEMIBOLD).child("No pull requests yet"))
        .child(
            sans(13.)
                .max_w(px(320.))
                .text_center()
                .text_color(t::fg2())
                .child("Fixes Rigel opens as pull requests — from chat or from the in-cluster agent — show up here, so you can track them and sync once they merge."),
        )
}

/// The `--demo` cluster's pull requests: one of each state.
fn demo_prs(now: DateTime<Utc>) -> (Vec<PrRow>, HashMap<String, Option<PrDetail>>) {
    let ago = |mins: i64| (now - chrono::Duration::minutes(mins)).to_rfc3339();
    let url = |n: u64| format!("https://github.com/acme/shop/pull/{n}");
    let run = |name: &str, conclusion: &str| json!({"__typename": "CheckRun", "name": name, "status": if conclusion.is_empty() { "IN_PROGRESS" } else { "COMPLETED" }, "conclusion": conclusion});
    let commits = |checks: Vec<Value>| json!({"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"nodes": checks}}}}]});
    let file = |path: &str, a: u64, d: u64| json!({"path": path, "additions": a, "deletions": d});
    let prs = [
        (
            Origin::Agent,
            42,
            35,
            json!({"title": "Handle an empty cart at checkout", "state": "OPEN", "createdAt": ago(35), "additions": 33, "deletions": 3, "changedFiles": 2, "headRefName": "rigel/empty-cart", "baseRefName": "main",
                "files": {"nodes": [file("src/checkout.ts", 12, 3), file("src/checkout.test.ts", 21, 0)]},
                "commits": commits(vec![run("build", "SUCCESS"), run("test", "FAILURE"), run("lint", "SUCCESS")])}),
        ),
        (
            Origin::Chat,
            41,
            190,
            json!({"title": "Raise the api memory limit to 512Mi", "state": "OPEN", "createdAt": ago(190), "additions": 1, "deletions": 1, "changedFiles": 1, "headRefName": "rigel/api-memory", "baseRefName": "main", "reviewDecision": "APPROVED",
                "latestOpinionatedReviews": {"nodes": [{"state": "APPROVED", "author": {"login": "octocat"}}]},
                "files": {"nodes": [file("k8s/api.yaml", 1, 1)]},
                "commits": commits(vec![run("build", "SUCCESS"), run("test", "SUCCESS")])}),
        ),
        (
            Origin::Chat,
            38,
            2900,
            json!({"title": "Add a readiness probe to web", "state": "MERGED", "mergedAt": ago(1500), "additions": 6, "deletions": 0, "mergedBy": {"login": "octocat"}, "mergeCommit": {"abbreviatedOid": "3f9c1ab"}, "changedFiles": 1, "headRefName": "rigel/web-probe", "baseRefName": "main",
                "files": {"nodes": [file("k8s/web.yaml", 6, 0)]},
                "commits": commits(vec![run("build", "SUCCESS"), run("test", "SUCCESS")])}),
        ),
        (
            Origin::Chat,
            35,
            7300,
            json!({"title": "Pin redis to 7.2", "state": "CLOSED", "closedAt": ago(6100), "additions": 1, "deletions": 1, "changedFiles": 1, "headRefName": "rigel/pin-redis", "baseRefName": "main", "files": {"nodes": [file("k8s/redis.yaml", 1, 1)]}}),
        ),
    ];
    let mut details = HashMap::new();
    let rows = prs
        .into_iter()
        .map(|(origin, n, mins, pr)| {
            details.insert(url(n), Some(parse_detail(&pr)));
            PrRow {
                key: n.to_string(),
                origin,
                pr_url: Some(url(n)),
                number: Some(n),
                repo_slug: "acme/shop".into(),
                title: s(&pr, "title"),
                source: String::new(),
                created_at: ago(mins),
                failed: false,
                recorded: None,
            }
        })
        .collect();
    (rows, details)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_chat_and_agent_rows() {
        let chat = vec![json!({"id": "c1", "prUrl": "https://github.com/o/r/pull/3", "number": 3, "repoSlug": "o/r", "title": "Fix", "source": "web", "createdAt": "2026-01-02T00:00:00Z"})];
        let agent = vec![
            json!({"fingerprint": "f", "filePath": "k.yaml", "at": "2026-01-03T00:00:00Z", "app": "api", "repo": "https://github.com/o/r.git", "prUrl": "https://github.com/o/r/pull/4", "title": "Bump", "status": "merged"}),
            json!({"fingerprint": "g", "filePath": "k.yaml", "at": "2026-01-01T00:00:00Z", "app": "db", "repo": "", "title": "Nope", "status": "failed"}),
            json!({"fingerprint": "h", "filePath": "k.yaml", "at": "2026-01-01T12:00:00Z", "app": "web", "repo": "https://github.com/o/r", "prUrl": "https://github.com/o/r/pull/3", "title": "Dup", "status": "open"}),
        ];
        let rows = merge_pr_rows(&chat, &agent);
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Bump", "Fix", "Nope"]);
        assert_eq!((rows[0].origin, rows[0].number, rows[0].repo_slug.as_str()), (Origin::Agent, Some(4), "o/r"));
        assert_eq!(rows[0].recorded, Some(PrState::Merged));
        assert!(rows[2].failed && rows[2].repo_slug == "db");
    }

    #[test]
    fn asks_for_several_prs_at_once() {
        let q = status_query(&[("o".into(), "r".into(), 7), ("p".into(), "s".into(), 8)]);
        let text = q["query"].as_str().unwrap();
        assert!(text.starts_with("query($o0: String!, $r0: String!, $n0: Int!, $o1: String!"));
        assert!(text.contains("p1: repository(owner: $o1, name: $r1) { pullRequest(number: $n1) { ...F } }"));
        assert_eq!(q["variables"], json!({"o0": "o", "r0": "r", "n0": 7, "o1": "p", "r1": "s", "n1": 8}));
    }

    #[test]
    fn reads_the_answer() {
        let v = json!({
            "data": {"p0": {"pullRequest": {"title": "Fix", "state": "MERGED", "mergedAt": "2026-01-02T00:00:00Z", "mergedBy": {"login": "octocat"}}}, "p1": null},
            "errors": [{"path": ["p1"], "message": "Could not resolve to a Repository"}],
        });
        let a = parse_answer(&v, 2).unwrap();
        let d = a[0].as_ref().unwrap();
        assert_eq!((d.state, d.merged_by.as_deref(), d.at.is_some()), (PrState::Merged, Some("octocat"), true));
        assert!(a[1].is_none());
        assert_eq!(parse_answer(&json!({"errors": [{"message": "rate limited"}]}), 1), Err("rate limited".into()));
        assert_eq!(parse_detail(&json!({"state": "OPEN", "isDraft": true})).state, PrState::Draft);
        assert_eq!(parse_detail(&json!({"state": "CLOSED", "isDraft": true})).state, PrState::Closed);
    }

    #[test]
    fn sums_up_checks() {
        let check = |v: Value| parse_check(&v);
        let ok = check(json!({"__typename": "CheckRun", "name": "a", "status": "COMPLETED", "conclusion": "SKIPPED"}));
        let bad = check(json!({"__typename": "CheckRun", "name": "b", "status": "COMPLETED", "conclusion": "TIMED_OUT"}));
        let run = check(json!({"__typename": "CheckRun", "name": "c", "status": "QUEUED", "conclusion": null}));
        let status = check(json!({"__typename": "StatusContext", "context": "d", "state": "PENDING"}));
        assert_eq!(status, Check { name: "d".into(), outcome: Outcome::Running, url: None });
        assert_eq!(checks_line(&[]), None);
        assert_eq!(checks_line(&[ok.clone()]), Some((Outcome::Passed, "1 check passed".into())));
        assert_eq!(checks_line(&[ok.clone(), run.clone()]), Some((Outcome::Running, "1 of 2 checks running".into())));
        assert_eq!(checks_line(&[ok, run, bad]), Some((Outcome::Failed, "1 of 3 checks failed".into())));
    }

    #[test]
    fn sums_up_states() {
        assert_eq!(summary(&[Some(PrState::Merged), None, Some(PrState::Open), Some(PrState::Draft)]), "2 open · 1 merged");
        assert_eq!(summary(&[None]), "");
    }
}
