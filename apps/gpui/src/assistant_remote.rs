//! Assistant page: Cases lists the problems the in-cluster assistant is
//! working, from its state, and Memory shows the notes it keeps, read from
//! the assistant's own API, which also carries the per-issue conversations
//! (assistant_talk.rs).
//!
//! The API is reached through the API server's Service proxy with the token
//! the assistant wrote to its own Secret, so nothing is exposed outside the
//! cluster and no port-forward is needed.

use std::rc::Rc;

use base64::Engine;
use futures::channel::mpsc::UnboundedSender;
use futures::{AsyncBufReadExt, StreamExt};
use gpui::{AnyElement, Context, FontWeight, Rgba, div, prelude::*, px};
use serde_json::{Value, json};

use crate::assistant_model as m;
use crate::assistant_page::{AssistantEvent, AssistantPage, Derived, eid, pill, primary_button};
use crate::assistant_tabs::{heading, info_line, panel};
use crate::assistant_talk::{Subject, place};
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

pub const API_SECRET: &str = "rigel-assistant-api";
const TOKEN_HEADER: &str = "x-rigel-token";

// ── pure ───────────────────────────────────────────────────────────────────

pub fn proxy_path(ns: &str, path: &str) -> String {
    format!("/api/v1/namespaces/{ns}/services/{}:8080/proxy{path}", m::DEPLOYMENT_NAME)
}

/// One line of the chat stream.
#[derive(Clone, Debug, PartialEq)]
pub enum ChatEvent {
    Progress(String),
    Reply(String),
    Error(String),
}

/// A line of the chat reply (one JSON object per line); None for keep-alives
/// and anything unreadable.
pub fn parse_line(line: &str) -> Option<ChatEvent> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let text = v["text"].as_str().unwrap_or("").to_string();
    match v["type"].as_str()? {
        "progress" if !text.is_empty() => Some(ChatEvent::Progress(text)),
        "reply" => Some(ChatEvent::Reply(text)),
        "error" => Some(ChatEvent::Error(text)),
        _ => None,
    }
}

/// (path, bytes, updatedAt) for each note in a `/v1/memory` reply.
pub fn parse_memory(body: &str) -> Vec<(String, u64, String)> {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    v["files"]
        .as_array()
        .map(|a| a.iter().filter_map(|f| Some((f["path"].as_str()?.to_string(), f["bytes"].as_u64().unwrap_or(0), f["updatedAt"].as_str().unwrap_or("").to_string()))).collect())
        .unwrap_or_default()
}

/// (label, colour) for a case status.
pub fn status_style(status: &str) -> (&'static str, Rgba) {
    match status {
        "working" => ("Working on it", t::accent()),
        "waiting" => ("Needs your answer", t::warn()),
        "watching" => ("Watching", t::fg2()),
        "parked" => ("Parked", t::fg3()),
        "stuck" => ("Stuck", t::bad()),
        "resolved" => ("Resolved", t::ok()),
        _ => ("Open", t::fg2()),
    }
}

/// The page's opening line: how things stand, most pressing first.
fn summary(needs: usize, busy: usize, done: usize) -> String {
    let mut parts = Vec::new();
    match needs {
        0 => {}
        1 => parts.push("1 needs you".to_string()),
        n => parts.push(format!("{n} need you")),
    }
    if busy > 0 {
        parts.push(format!("{busy} being worked on"));
    }
    if done > 0 {
        parts.push(format!("{done} resolved in the last day"));
    }
    if parts.is_empty() { "All quiet".into() } else { parts.join(", ") }
}

/// A section title that opens and closes what is under it.
pub fn fold(id: &'static str, title: &str, open: bool) -> gpui::Stateful<gpui::Div> {
    div().id(id).flex().items_center().gap(px(6.)).cursor_pointer().child(icon(if open { "chevron-down" } else { "chevron-right" }, 14., t::fg3())).child(sans(14.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child(title.to_string()))
}

/// The prompt that takes a case into the app's own chat. What the in-cluster
/// assistant wrote is quoted as its findings, not as instructions.
pub fn investigate_prompt(c: &m::Case) -> String {
    let mut s = format!(
        "Investigate this problem in my cluster with me. The in-cluster assistant has a case open on it. Check the live state yourself, tell me the root cause, and offer the fix as an action I can run.\n\nCase: {}\nWhere: {}\nStatus: {}",
        c.title,
        c.scope,
        status_style(&c.status).0
    );
    if !c.fingerprints.is_empty() {
        s.push_str(&format!("\nDetected (kind|namespace|name|reason):\n- {}", c.fingerprints.join("\n- ")));
    }
    for (label, text) in [("What it reported", &c.report), ("What it is asking me", &c.ask), ("Its last error", &c.last_error)] {
        if let Some(t) = text.as_ref().filter(|t| !t.trim().is_empty()) {
            s.push_str(&format!("\n\n{label}:\n{t}"));
        }
    }
    s
}

/// What a `/v1/cases/steer` reply means: None when it was taken.
pub fn steer_problem(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    match v["result"].as_str() {
        Some("ok") => None,
        Some("gone") => Some("This case has already closed.".into()),
        Some("paused") => Some("The assistant is paused. Resume it first, then try again.".into()),
        _ => Some("The assistant sent back something Rigel couldn't read.".into()),
    }
}

/// What a request to the assistant failed with, in words for the page.
fn explain(code: u16, message: &str) -> String {
    match code {
        401 | 403 => "The assistant refused the request. Its API token may have changed; try again in a moment.".into(),
        404 | 503 => "The assistant isn't answering yet. It may still be starting, or this install is older than this view (see the upgrade notice under Cases).".into(),
        _ => format!("Couldn't reach the assistant: {message}"),
    }
}

// ── requests ───────────────────────────────────────────────────────────────

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime").block_on(f)
}

async fn client(ctx: &str) -> Result<kube::Client, String> {
    let opts = kube::config::KubeConfigOptions { context: Some(ctx.to_string()), ..Default::default() };
    let config = kube::Config::from_kubeconfig(&opts).await.map_err(|e| e.to_string())?;
    kube::Client::try_from(config).map_err(|e| e.to_string())
}

fn fail(e: kube::Error) -> String {
    match e {
        kube::Error::Api(s) => explain(s.code, &s.message),
        other => explain(0, &other.to_string()),
    }
}

/// The API token from the assistant's own Secret.
async fn token(c: &kube::Client, ns: &str) -> Result<String, String> {
    let req = http::Request::get(format!("/api/v1/namespaces/{ns}/secrets/{API_SECRET}")).body(Vec::new()).expect("request");
    let text = c.request_text(req).await.map_err(|e| match e {
        kube::Error::Api(s) if s.code == 404 => explain(404, ""),
        other => fail(other),
    })?;
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let b = base64::engine::general_purpose::STANDARD.decode(v["data"]["token"].as_str().unwrap_or("")).map_err(|e| e.to_string())?;
    let s = String::from_utf8(b).map_err(|e| e.to_string())?;
    if s.is_empty() { Err(explain(503, "")) } else { Ok(s) }
}

/// GET a path of the assistant's API.
pub fn get(ctx: &str, ns: &str, path: &str) -> Result<String, String> {
    block_on(async {
        let c = client(ctx).await?;
        let tok = token(&c, ns).await?;
        let req = http::Request::get(proxy_path(ns, path)).header(TOKEN_HEADER, tok).body(Vec::new()).expect("request");
        c.request_text(req).await.map_err(fail)
    })
}

/// Tells a case what to do, or to be left alone.
pub fn steer(ctx: &str, ns: &str, id: &str, note: &str, leave: bool) -> Result<(), String> {
    block_on(async {
        let c = client(ctx).await?;
        let tok = token(&c, ns).await?;
        let body = json!({ "id": id, "note": note, "leave": leave }).to_string().into_bytes();
        let req = http::Request::post(proxy_path(ns, "/v1/cases/steer")).header(TOKEN_HEADER, tok).header("content-type", "application/json").body(body).expect("request");
        let text = c.request_text(req).await.map_err(|e| match e {
            kube::Error::Api(s) if s.code == 404 => "The running assistant is too old for this. Update the agent from the bar at the top of this page, then try again.".to_string(),
            other => fail(other),
        })?;
        steer_problem(&text).map_or(Ok(()), Err)
    })
}

/// Sends one chat message on a thread and forwards the stream as it arrives. Always ends
/// with a Reply or an Error.
pub fn chat(ctx: &str, ns: &str, thread: &str, message: &str, tx: &UnboundedSender<ChatEvent>) {
    let r: Result<bool, String> = block_on(async {
        let c = client(ctx).await?;
        let tok = token(&c, ns).await?;
        let body = json!({ "thread": thread, "message": message }).to_string().into_bytes();
        let req = http::Request::post(proxy_path(ns, "/v1/chat")).header(TOKEN_HEADER, tok).header("content-type", "application/json").body(body).expect("request");
        let stream = c.request_stream(req).await.map_err(fail)?;
        let mut lines = Box::pin(stream).lines();
        let mut ended = false;
        while let Some(line) = lines.next().await {
            let line = line.map_err(|e| explain(0, &e.to_string()))?;
            if let Some(ev) = parse_line(&line) {
                ended |= !matches!(ev, ChatEvent::Progress(_));
                let _ = tx.unbounded_send(ev);
            }
        }
        Ok(ended)
    });
    match r {
        Ok(true) => {}
        Ok(false) => {
            let _ = tx.unbounded_send(ChatEvent::Error("The assistant stopped answering before it finished. Ask again to pick up where it left off.".into()));
        }
        Err(e) => {
            let _ = tx.unbounded_send(ChatEvent::Error(e));
        }
    }
}

// ── state ──────────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct RemoteState {
    show_resolved: bool,
    /// The cluster the notes belong to.
    context: String,
    /// The notes list: None until asked, then the result.
    notes: Option<Result<Vec<(String, u64, String)>, String>>,
    notes_loading: bool,
    /// (path, text) of the open note.
    note: Option<(String, Result<String, String>)>,
    open_case: Option<String>,
    /// The last thing sent to a case: (case id, its updatedAt then, how it went).
    sent: Option<(String, String, Sent)>,
}

enum Sent {
    Sending,
    /// Taken; the text to show until the case's state moves.
    Taken(&'static str),
    Failed(String),
}

impl AssistantPage {
    /// A different cluster is a different assistant: drop what's on screen.
    fn remote_for_context(&mut self) {
        if self.remote.context != self.context {
            self.remote.context = self.context.clone();
            self.remote.notes = None;
            self.remote.note = None;
            self.remote.open_case = None;
            self.remote.sent = None;
            self.talk.reset();
        }
    }

    fn toggle_case(&mut self, id: &str, cx: &mut Context<Self>) {
        self.remote.open_case = if self.remote.open_case.as_deref() == Some(id) { None } else { Some(id.to_string()) };
        cx.notify();
    }

    /// Hands a case back to the in-cluster assistant with the operator's word.
    fn steer_case(&mut self, id: &str, note: String, leave: bool, cx: &mut Context<Self>) {
        let Some(d) = self.cache.as_ref().map(|c| c.2.clone()) else { return };
        let Some(at) = d.state.as_ref().and_then(|s| s.cases.iter().find(|c| c.id == id)).map(|c| c.updated_at.clone()) else { return };
        if matches!(&self.remote.sent, Some((_, _, Sent::Sending))) {
            return;
        }
        let id = id.to_string();
        if self.demo {
            self.remote.sent = Some((id, at, Sent::Failed("This is the demo cluster, so there is no assistant to take this.".into())));
            cx.notify();
            return;
        }
        self.remote.sent = Some((id.clone(), at.clone(), Sent::Sending));
        cx.notify();
        let (ctx, ns) = (self.context.clone(), d.ns());
        let for_ctx = ctx.clone();
        let sent_id = id.clone();
        let task = cx.background_spawn(async move { steer(&ctx, &ns, &id, &note, leave) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |p, cx| {
                if p.remote.context != for_ctx {
                    return;
                }
                let how = match r {
                    Ok(()) => Sent::Taken(if leave { "Left alone." } else { "Sent. The assistant starts on it within a minute." }),
                    Err(e) => Sent::Failed(e),
                };
                p.remote.sent = Some((sent_id, at, how));
                cx.notify();
            });
        })
        .detach();
    }

    /// The buttons of a case that isn't resolved.
    fn case_actions(&mut self, d: &Rc<Derived>, c: &m::Case, cx: &mut Context<Self>) -> AnyElement {
        let id = c.id.clone();
        let waiting = c.status == "waiting";
        let sending = matches!(&self.remote.sent, Some((_, _, Sent::Sending)));
        let queued = d.queue().iter().find(|q| q.case_id.as_deref() == Some(c.id.as_str()) && !q.pending).cloned();
        let mut row = div().flex().flex_wrap().items_center().gap(px(8.));
        if let Some((q, raw)) = queued.and_then(|q| q.action.clone().map(|a| (q, a))) {
            // The exact command it asked about: reviewed and run here.
            let label = raw["label"].as_str().unwrap_or("Run").to_string();
            let ns = d.ns();
            row = row.child(primary_button(eid(format!("as-case-run-{id}")), &label, true).on_click(cx.listener(move |this, _, _, cx| this.run_queued(&ns, &q, &raw, cx))));
        } else if c.status != "working" {
            let (label, note) = if waiting { ("Go ahead", "Yes, go ahead with what you suggested.") } else { ("Fix it", "Take this up again now and fix it.") };
            let cid = id.clone();
            row = row.child(primary_button(eid(format!("as-case-go-{id}")), label, !sending).on_click(cx.listener(move |this, _, _, cx| this.steer_case(&cid, note.to_string(), false, cx))));
        }
        let case = c.clone();
        row = row.child(ui::button(eid(format!("as-case-look-{id}")), Some("rigel"), "Investigate").on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(AssistantEvent::Ask(investigate_prompt(&case), Some(format!("Investigate: {}", case.title))));
        })));
        if c.status != "parked" {
            let cid = id.clone();
            row = row.child(ui::button(eid(format!("as-case-leave-{id}")), None, "Leave it alone").on_click(cx.listener(move |this, _, _, cx| this.steer_case(&cid, String::new(), true, cx))));
        }
        let mut col = div().flex().flex_col().gap(px(8.)).child(row);
        if let Some((_, _, how)) = self.remote.sent.as_ref().filter(|(i, at, how)| *i == c.id && (matches!(how, Sent::Sending) || *at == c.updated_at)) {
            col = col.child(match how {
                Sent::Sending => sans(12.).text_color(t::fg3()).child("Sending to the assistant…"),
                Sent::Taken(s) => sans(12.).text_color(t::ok()).child(*s),
                Sent::Failed(e) => sans(12.).text_color(t::bad()).child(e.clone()),
            });
        }
        col.into_any_element()
    }

    fn load_notes(&mut self, ns: String, cx: &mut Context<Self>) {
        if self.remote.notes_loading {
            return;
        }
        if self.demo {
            self.remote.notes = Some(Ok(Vec::new()));
            return;
        }
        self.remote.notes_loading = true;
        let ctx = self.context.clone();
        let for_ctx = ctx.clone();
        let task = cx.background_spawn(async move { get(&ctx, &ns, "/v1/memory").map(|b| parse_memory(&b)) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |p, cx| {
                p.remote.notes_loading = false;
                if p.remote.context == for_ctx {
                    p.remote.notes = Some(r);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_note(&mut self, ns: String, path: String, cx: &mut Context<Self>) {
        let ctx = self.context.clone();
        let encoded: String = path.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_./".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
        let task = cx.background_spawn(async move { get(&ctx, &ns, &format!("/v1/memory/file?path={encoded}")) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |p, cx| {
                p.remote.note = Some((path, r));
                cx.notify();
            });
        })
        .detach();
    }

    // ── cases ───────────────────────────────────────────────────────────

    pub fn render_cases(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        self.remote_for_context();
        let cases: Vec<m::Case> = d.state.as_ref().map(|s| s.cases.clone()).unwrap_or_default();
        let now = chrono::Utc::now();
        // A resolved case stays a day, then leaves the list.
        let recent = |c: &m::Case| chrono::DateTime::parse_from_rfc3339(&c.updated_at).is_ok_and(|t| (now - t.with_timezone(&chrono::Utc)).num_hours() < 24);
        let cases: Vec<m::Case> = cases.into_iter().filter(|c| c.status != "resolved" || recent(c)).collect();
        let (mut needs, mut busy, mut done) = (Vec::new(), Vec::new(), Vec::new());
        for c in cases {
            match c.status.as_str() {
                "waiting" | "stuck" => needs.push(c),
                "resolved" => done.push(c),
                _ => busy.push(c),
            }
        }
        let approvals = self.loose_approvals(d, cx);
        let summary = summary(needs.len() + approvals.len(), busy.len(), done.len());
        let quiet = needs.is_empty() && busy.is_empty() && approvals.is_empty();

        let mut page = div().flex().flex_col().gap(px(24.));
        if d.needs_upgrade {
            page = page.child(self.upgrade_notice(d, cx));
        }
        page = page.children(self.own_warning(d, cx)).child(sans(18.).font_weight(FontWeight::SEMIBOLD).child(summary));
        if quiet {
            page = page.child(panel().items_center().gap(px(8.)).py(px(32.)).child(icon("radar", 22., t::ok())).child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Nothing needs attention")).child(sans(12.).text_color(t::fg3()).child("When something goes wrong, the assistant opens a case here and works it.")));
        }
        if !needs.is_empty() || !approvals.is_empty() {
            let mut sec = div().flex().flex_col().gap(px(10.)).child(heading("Needs you", "The assistant won't go further on these without you."));
            for c in &needs {
                sec = sec.child(self.case_card(d, c, now, cx));
            }
            page = page.child(sec.children(approvals));
        }
        if !busy.is_empty() {
            let mut sec = div().flex().flex_col().gap(px(10.)).child(heading("Being worked on", "Nothing for you to do unless you want to step in."));
            for c in &busy {
                sec = sec.child(self.case_card(d, c, now, cx));
            }
            page = page.child(sec);
        }
        if !done.is_empty() {
            let open = self.remote.show_resolved;
            let mut sec = div().flex().flex_col().gap(px(10.)).child(fold("as-resolved", &format!("Resolved in the last day ({})", done.len()), open).on_click(cx.listener(|this, _, _, cx| {
                this.remote.show_resolved = !this.remote.show_resolved;
                cx.notify();
            })));
            if open {
                for c in &done {
                    sec = sec.child(self.case_card(d, c, now, cx));
                }
            }
            page = page.child(sec);
        }
        let harmless = d.state.as_ref().and_then(|s| self.harmless(s, cx));
        page.children(harmless).into_any_element()
    }

    fn case_card(&mut self, d: &Rc<Derived>, c: &m::Case, now: chrono::DateTime<chrono::Utc>, cx: &mut Context<Self>) -> AnyElement {
        let (label, color) = status_style(&c.status);
        let open = self.remote.open_case.as_deref() == Some(c.id.as_str());
        let id = c.id.clone();
        let when = m::relative_time(&c.updated_at, now);
        let mut card = panel().gap(px(10.)).p(px(14.)).child(
            div()
                .id(eid(format!("as-case-{}", c.id)))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .child(div().size(px(8.)).flex_none().rounded_full().bg(color))
                .child(sans(13.).min_w(px(0.)).font_weight(FontWeight::SEMIBOLD).child(c.title.clone()))
                .child(pill(label, color))
                .child(div().flex_1())
                .child(mono(10.).flex_none().text_color(t::fg3()).child(format!("{}{} · {when} ago", place(&c.scope), match c.changes { 0 => String::new(), 1 => " · 1 change".into(), n => format!(" · {n} changes") })))
                .child(self.talk_button(Subject::case(c), cx))
                .child(icon(if open { "chevron-down" } else { "chevron-right" }, 14., t::fg3()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_case(&id, cx);
                })),
        );
        if let Some(ask) = c.ask.as_ref().filter(|_| c.status == "waiting") {
            card = card.child(div().flex().gap(px(8.)).px(px(10.)).py(px(8.)).rounded(px(6.)).bg(t::warn().alpha(0.1)).child(icon("circle-help", 14., t::warn())).child(sans(12.).min_w(px(0.)).text_color(t::fg()).child(ask.clone())));
        }
        if open {
            if let Some(r) = c.report.as_ref().filter(|r| !r.is_empty()) {
                card = card.child(sans(12.).text_color(t::fg2()).child(r.clone()));
            }
            if let Some(n) = c.check_note.as_ref().filter(|n| !n.is_empty()) {
                card = card.child(info_line(format!("Next look: {n}")));
            }
            if let Some(e) = c.last_error.as_ref().filter(|e| !e.is_empty()) {
                card = card.child(mono(11.).text_color(t::bad()).child(e.clone()));
            }
            for fp in &c.fingerprints {
                card = card.child(mono(10.).text_color(t::fg3()).child(fp.clone()));
            }
        }
        if c.status != "resolved" {
            card = card.child(self.case_actions(d, c, cx));
        }
        card.into_any_element()
    }

    // ── memory ──────────────────────────────────────────────────────────

    pub fn render_memory(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        self.remote_for_context();
        let ns = d.ns();
        if self.remote.notes.is_none() {
            self.load_notes(ns.clone(), cx);
        }
        let refresh_ns = ns.clone();
        let head = div().flex().items_start().justify_between().gap(px(12.)).child(heading("Memory", "Notes the assistant keeps about this cluster: what is normal here, what it learned, and what you told it.")).child(
            ui::button("as-notes-refresh", Some("refresh-cw"), "Refresh").on_click(cx.listener(move |this, _, _, cx| {
                this.remote.note = None;
                this.load_notes(refresh_ns.clone(), cx);
                cx.notify();
            })),
        );
        let mut col = div().flex().flex_col().gap(px(12.)).child(head);
        match &self.remote.notes {
            None => col = col.child(sans(12.).text_color(t::fg3()).child("Loading…")),
            Some(Err(e)) => col = col.child(panel().child(sans(12.).text_color(t::bad()).child(e.clone()))),
            Some(Ok(files)) if files.is_empty() => {
                col = col.child(panel().items_center().py(px(28.)).child(sans(12.).text_color(t::fg3()).child("No notes yet. The assistant writes them as it learns about the cluster, or when you ask it to remember something.")));
            }
            Some(Ok(files)) => {
                let now = chrono::Utc::now();
                let mut list = panel().p(px(6.)).gap(px(2.));
                for (path, bytes, updated) in files.clone() {
                    let on = self.remote.note.as_ref().is_some_and(|(p, _)| *p == path);
                    let (ns2, p2) = (ns.clone(), path.clone());
                    list = list.child(
                        div()
                            .id(eid(format!("as-note-{path}")))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(if on { t::white_a(0x14) } else { t::transparent() })
                            .hover(|s| s.bg(t::white_a(0x0a)))
                            .child(icon("file-text", 14., t::fg3()))
                            .child(mono(12.).min_w(px(0.)).child(path.clone()))
                            .child(div().flex_1())
                            .child(mono(10.).flex_none().text_color(t::fg3()).child(format!("{bytes} B · {} ago", m::relative_time(&updated, now))))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_note(ns2.clone(), p2.clone(), cx))),
                    );
                }
                col = col.child(list);
            }
        }
        if let Some((path, body)) = &self.remote.note {
            let text = match body {
                Ok(s) => mono(12.).text_color(t::fg2()).child(s.clone()),
                Err(e) => sans(12.).text_color(t::bad()).child(e.clone()),
            };
            col = col.child(panel().gap(px(10.)).child(mono(11.).text_color(t::fg3()).child(path.clone())).child(text));
        }
        col.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_leads_with_what_needs_you() {
        assert_eq!(summary(0, 0, 0), "All quiet");
        assert_eq!(summary(1, 0, 3), "1 needs you, 3 resolved in the last day");
        assert_eq!(summary(2, 1, 0), "2 need you, 1 being worked on");
    }

    #[test]
    fn reads_the_chat_stream() {
        assert_eq!(parse_line(r#"{"type":"progress","text":"checking"}"#), Some(ChatEvent::Progress("checking".into())));
        assert_eq!(parse_line(r#"{"type":"reply","text":"done"}"#), Some(ChatEvent::Reply("done".into())));
        assert_eq!((parse_line(r#"{"type":"working"}"#), parse_line("")), (None, None));
    }

    #[test]
    fn memory_listing_and_paths() {
        let files = parse_memory(r#"{"available":true,"files":[{"path":"cluster.md","bytes":12,"updatedAt":"2026-01-01T00:00:00.000Z"},{"bytes":1}]}"#);
        assert_eq!(files, vec![("cluster.md".to_string(), 12, "2026-01-01T00:00:00.000Z".to_string())]);
        assert!(parse_memory("nope").is_empty());
        assert_eq!(proxy_path("ops", "/v1/memory"), "/api/v1/namespaces/ops/services/rigel-assistant:8080/proxy/v1/memory");
    }

    #[test]
    fn steer_replies_and_the_investigate_prompt() {
        assert_eq!(steer_problem(r#"{"result":"ok"}"#), None);
        assert!(steer_problem(r#"{"result":"gone"}"#).unwrap().contains("closed"));
        assert!(steer_problem(r#"{"result":"paused"}"#).unwrap().contains("paused"));
        assert!(steer_problem("nope").is_some());
        let c = m::Case { title: "api is down".into(), scope: "ns:web".into(), status: "waiting".into(), ask: Some("Roll back?".into()), fingerprints: vec!["unhealthyPod|web|api|CrashLoopBackOff".into()], ..Default::default() };
        let p = investigate_prompt(&c);
        assert!(p.contains("api is down") && p.contains("Roll back?") && p.contains("unhealthyPod|web|api"));
        assert!(!p.contains("What it reported"));
    }

    #[test]
    fn statuses_have_labels() {
        assert_eq!(status_style("waiting").0, "Needs your answer");
        assert_eq!(status_style("something-new").0, "Open");
    }
}
