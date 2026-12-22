//! Assistant page: the tabs that talk to the in-cluster assistant itself.
//! Chat sends a message to the assistant's own API (the same assistant that
//! answers on the chat channels), Cases lists the problems it is working from
//! its state, and Memory shows the notes it keeps.
//!
//! The API is reached through the API server's Service proxy with the token
//! the assistant wrote to its own Secret, so nothing is exposed outside the
//! cluster and no port-forward is needed.

use std::rc::Rc;

use base64::Engine;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::{AsyncBufReadExt, StreamExt};
use gpui::{AnyElement, Context, Entity, FontWeight, Rgba, Subscription, div, prelude::*, px};
use serde_json::{Value, json};

use crate::assistant_forms::input_box;
use crate::assistant_model as m;
use crate::assistant_page::{AssistantPage, Derived, eid, pill, primary_button};
use crate::assistant_tabs::{heading, info_line, panel};
use crate::input::{InputEvent, TextInput};
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

pub const API_SECRET: &str = "rigel-assistant-api";
const TOKEN_HEADER: &str = "x-rigel-token";
/// One conversation per app, kept by the assistant across restarts.
const THREAD: &str = "app";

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

/// What a request to the assistant failed with, in words for the page.
fn explain(code: u16, message: &str) -> String {
    match code {
        401 | 403 => "The assistant refused the request. Its API token may have changed; try again in a moment.".into(),
        404 | 503 => "The assistant isn't answering yet. It may still be starting, or this install is older than the in-app chat (see the upgrade notice on Overview).".into(),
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

/// Sends one chat message and forwards the stream as it arrives. Always ends
/// with a Reply or an Error.
pub fn chat(ctx: &str, ns: &str, message: &str, tx: &UnboundedSender<ChatEvent>) {
    let r: Result<bool, String> = block_on(async {
        let c = client(ctx).await?;
        let tok = token(&c, ns).await?;
        let body = json!({ "thread": THREAD, "message": message }).to_string().into_bytes();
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

pub struct Message {
    pub mine: bool,
    pub failed: bool,
    pub text: String,
}

pub struct RemoteState {
    pub input: Entity<TextInput>,
    pub messages: Vec<Message>,
    /// What the assistant is doing right now, newest last.
    pub progress: Vec<String>,
    pub busy: bool,
    /// The cluster the conversation and notes belong to.
    context: String,
    /// The notes list: None until asked, then the result.
    notes: Option<Result<Vec<(String, u64, String)>, String>>,
    notes_loading: bool,
    /// (path, text) of the open note.
    note: Option<(String, Result<String, String>)>,
    open_case: Option<String>,
}

impl RemoteState {
    pub fn new(cx: &mut Context<AssistantPage>, subs: &mut Vec<Subscription>) -> Self {
        let input = crate::assistant_tabs::text_input(cx, subs, "Ask the assistant to check, fix or change something…", "");
        input.update(cx, |i, _| i.set_multiline(1, 6));
        subs.push(cx.subscribe(&input, |this: &mut AssistantPage, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Submit) {
                this.send_chat(cx);
            }
        }));
        RemoteState { input, messages: Vec::new(), progress: Vec::new(), busy: false, context: String::new(), notes: None, notes_loading: false, note: None, open_case: None }
    }
}

impl AssistantPage {
    /// A different cluster is a different assistant: drop what's on screen.
    fn remote_for_context(&mut self) {
        if self.remote.context != self.context {
            self.remote.context = self.context.clone();
            self.remote.messages.clear();
            self.remote.progress.clear();
            self.remote.notes = None;
            self.remote.note = None;
            self.remote.open_case = None;
        }
    }

    fn send_chat(&mut self, cx: &mut Context<Self>) {
        let text = self.remote.input.read(cx).text().trim().to_string();
        let Some(ns) = self.cache.as_ref().map(|c| c.2.ns()) else { return };
        if text.is_empty() || self.remote.busy {
            return;
        }
        self.remote.input.update(cx, |i, cx| i.set_text("", cx));
        self.remote.messages.push(Message { mine: true, failed: false, text: text.clone() });
        self.remote.busy = true;
        self.remote.progress.clear();
        cx.notify();
        if self.demo {
            self.remote.busy = false;
            self.remote.messages.push(Message { mine: false, failed: false, text: "This is the demo cluster, so there is no assistant to answer. On a real cluster the assistant replies here and acts on what you ask.".into() });
            return;
        }
        let ctx = self.context.clone();
        let (tx, mut rx) = unbounded::<ChatEvent>();
        cx.background_spawn(async move { chat(&ctx, &ns, &text, &tx) }).detach();
        let for_ctx = self.context.clone();
        cx.spawn(async move |this, cx| {
            while let Some(ev) = rx.next().await {
                let alive = this.update(cx, |p, cx| {
                    if p.remote.context != for_ctx {
                        return;
                    }
                    match ev {
                        ChatEvent::Progress(s) => {
                            p.remote.progress.push(s);
                            let extra = p.remote.progress.len().saturating_sub(6);
                            p.remote.progress.drain(..extra);
                        }
                        ChatEvent::Reply(s) => {
                            p.remote.busy = false;
                            p.remote.progress.clear();
                            let text = if s.trim().is_empty() { "Done. The assistant had nothing to add.".to_string() } else { s };
                            p.remote.messages.push(Message { mine: false, failed: false, text });
                        }
                        ChatEvent::Error(s) => {
                            p.remote.busy = false;
                            p.remote.progress.clear();
                            p.remote.messages.push(Message { mine: false, failed: true, text: s });
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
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

    // ── chat ────────────────────────────────────────────────────────────

    pub fn render_chat(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        self.remote_for_context();
        let mut list = div().flex().flex_col().gap(px(12.));
        if self.remote.messages.is_empty() {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .py(px(36.))
                    .child(icon("rigel", 26., t::accent()))
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Talk to the assistant in this cluster"))
                    .child(sans(12.).max_w(px(520.)).text_color(t::fg3()).child("It can look at anything and change almost anything. It acts on its own for ordinary fixes, and asks you first before anything that can't be undone.")),
            );
        }
        for msg in &self.remote.messages {
            let bubble = div()
                .max_w(px(720.))
                .min_w(px(0.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.4))
                .border_1()
                .border_color(if msg.failed { t::bad().alpha(0.4) } else { t::border() })
                .bg(if msg.mine { t::white_a(0x14) } else if msg.failed { t::bad().alpha(0.08) } else { t::elevated() })
                .child(sans(13.).text_color(if msg.failed { t::bad() } else { t::fg() }).child(msg.text.clone()));
            list = list.child(div().flex().when(msg.mine, |d| d.justify_end()).child(bubble));
        }
        if self.remote.busy {
            let mut working = div().flex().flex_col().gap(px(4.)).child(div().flex().items_center().gap(px(8.)).child(icon("rigel", 14., t::accent())).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child("Working on it…")));
            for p in &self.remote.progress {
                working = working.child(mono(11.).pl(px(22.)).text_color(t::fg3()).child(p.clone()));
            }
            list = list.child(working);
        }
        let can_send = !self.remote.busy && !self.remote.input.read(cx).text().trim().is_empty();
        let composer = div()
            .flex()
            .items_end()
            .gap(px(8.))
            .child(input_box(&self.remote.input, false, cx).child(self.remote.input.clone()))
            .child(primary_button("as-chat-send", if self.remote.busy { "Working…" } else { "Send" }, can_send).on_click(cx.listener(|this, _, _, cx| this.send_chat(cx))));
        let mut col = div().flex().flex_col().gap(px(16.));
        if d.needs_upgrade {
            col = col.child(info_line("This install is older than the in-app chat. Upgrade it from the notice on Overview."));
        }
        col.child(panel().gap(px(16.)).child(list).child(composer)).into_any_element()
    }

    // ── cases ───────────────────────────────────────────────────────────

    pub fn render_cases(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        self.remote_for_context();
        let cases: Vec<m::Case> = d.state.as_ref().map(|s| s.cases.clone()).unwrap_or_default();
        let now = chrono::Utc::now();
        let mut col = div().flex().flex_col().gap(px(12.)).child(heading("Cases", "Each problem the assistant is working, from first sign to resolved. It keeps one line of investigation per case."));
        if cases.is_empty() {
            return col
                .child(panel().items_center().gap(px(8.)).py(px(32.)).child(icon("radar", 22., t::ok())).child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Nothing open")).child(sans(12.).text_color(t::fg3()).child("When something goes wrong, the assistant opens a case here and works it.")))
                .into_any_element();
        }
        for c in cases {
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
                    .child(mono(10.).flex_none().text_color(t::fg3()).child(format!("{} · {} change{} · {when} ago", c.scope, c.changes, if c.changes == 1 { "" } else { "s" })))
                    .child(icon(if open { "chevron-down" } else { "chevron-right" }, 14., t::fg3()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remote.open_case = if this.remote.open_case.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) };
                        cx.notify();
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
            col = col.child(card);
        }
        col.child(info_line("Answer a question, or steer a case, by replying to the assistant in Chat or on your chat channel.")).into_any_element()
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
    fn chat_lines() {
        assert_eq!(parse_line(r#"{"type":"progress","text":"kubectl get pods"}"#), Some(ChatEvent::Progress("kubectl get pods".into())));
        assert_eq!(parse_line(r#"{"type":"reply","text":"All good."}"#), Some(ChatEvent::Reply("All good.".into())));
        assert_eq!(parse_line(r#"{"type":"error","text":"boom"}"#), Some(ChatEvent::Error("boom".into())));
        assert_eq!(parse_line(r#"{"type":"working"}"#), None);
        assert_eq!(parse_line("not json"), None);
    }

    #[test]
    fn memory_listing_and_paths() {
        let files = parse_memory(r#"{"available":true,"files":[{"path":"cluster.md","bytes":12,"updatedAt":"2026-01-01T00:00:00.000Z"},{"bytes":1}]}"#);
        assert_eq!(files, vec![("cluster.md".to_string(), 12, "2026-01-01T00:00:00.000Z".to_string())]);
        assert!(parse_memory("nope").is_empty());
        assert_eq!(proxy_path("ops", "/v1/chat"), "/api/v1/namespaces/ops/services/rigel-assistant:8080/proxy/v1/chat");
    }

    #[test]
    fn statuses_have_labels() {
        assert_eq!(status_style("waiting").0, "Needs your answer");
        assert_eq!(status_style("something-new").0, "Open");
    }
}
