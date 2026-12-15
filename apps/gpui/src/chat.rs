//! The assistant pane: transcript, markdown, tool-call cards, action/question
//! buttons and the composer. One `claude` turn at a time runs through
//! `assistant::bridge`; the conversation continues with `--resume`.
//!
//! Actions the model proposes are not run here: the pane emits
//! `ChatPaneEvent::RunAction` and the app opens its confirm sheet. When that
//! finishes, the app calls `report_action_result`, which shows the outcome and
//! hands it back to the same session so the model can verify and continue.

use std::time::Instant;

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, EventEmitter, Focusable, FontStyle, FontWeight, Hsla, Rgba, ScrollHandle, SharedString,
    StyledText, TextRun, Window, div, prelude::*, px,
};
use pulldown_cmark::{BlockQuoteKind, Event as Md, Options, Parser, Tag, TagEnd};

use crate::assistant::blocks::{self, SuggestedAction, SuggestedQuestion};
use crate::assistant::bridge::{self, AgentEvent, MODELS, Turn, TurnOpts};
use crate::input::{InputEvent, TextInput};
use crate::theme::{self as t, MONO, SANS};
use crate::ui::{icon, icon_button, mono, sans};

pub enum ChatPaneEvent {
    /// The user clicked an action button: open the confirm sheet for it.
    RunAction(SuggestedAction),
    Close,
}

enum Part {
    Text(String),
    Thinking { text: String, open: bool },
    Tool { id: String, name: String, command: Option<String>, description: Option<String>, input: String, result: Option<(bool, String)>, open: bool },
}

enum Msg {
    User(String),
    Assistant(Vec<Part>),
    /// A ✓/✗ line after an approved action ran.
    System { ok: bool, text: String },
    Error(String),
}

pub struct ChatPane {
    messages: Vec<Msg>,
    input: Entity<TextInput>,
    turn: Option<Turn>,
    started: Option<Instant>,
    session_id: Option<String>,
    context: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    scroll: ScrollHandle,
    /// Bumped by "New chat" so a stopped turn's late events are dropped.
    generation: u64,
}

impl EventEmitter<ChatPaneEvent> for ChatPane {}

const SUGGESTIONS: [&str; 3] = [
    "Investigate the cluster and tell me what needs attention.",
    "Summarize the warnings from the last hour.",
    "Which workloads are using the most CPU and memory?",
];

impl ChatPane {
    /// `context` is the kubectl context the app is showing; `None` means the
    /// kubeconfig's current context, resolved when a turn starts.
    pub fn new(context: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new("Ask Rigel…", cx));
        cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, _w, cx| {
            if let InputEvent::Submit = ev {
                let text = input.read(cx).text().trim().to_string();
                if !text.is_empty() && this.turn.is_none() {
                    input.update(cx, |i, cx| i.set_text("", cx));
                    this.ask(text, cx);
                }
            }
        })
        .detach();
        ChatPane {
            messages: Vec::new(),
            input,
            turn: None,
            started: None,
            session_id: None,
            context,
            model: None,
            effort: None,
            scroll: ScrollHandle::new(),
            generation: 0,
        }
    }

    pub fn set_context(&mut self, context: Option<String>, cx: &mut Context<Self>) {
        if self.context != context {
            self.context = context;
            self.new_chat(cx);
        }
    }

    pub fn is_running(&self) -> bool {
        self.turn.is_some()
    }

    /// Send a message as the user (also used by "Investigate" buttons elsewhere).
    pub fn ask(&mut self, prompt: String, cx: &mut Context<Self>) {
        self.messages.push(Msg::User(prompt.clone()));
        self.run(prompt, cx);
    }

    /// Show how an approved action went and feed it back to the session.
    pub fn report_action_result(&mut self, label: &str, command: &str, code: i32, stdout: &str, stderr: &str, cx: &mut Context<Self>) {
        let short = |s: &str| {
            let s = s.trim();
            if s.chars().count() > 400 { format!("{}…", s.chars().take(400).collect::<String>()) } else { s.to_string() }
        };
        let text = if code == 0 {
            let out = short(stdout);
            format!("{label} — {}", if out.is_empty() { "ok".into() } else { out })
        } else {
            format!("{label} failed (exit {code}):\n{}", short(stderr))
        };
        self.messages.push(Msg::System { ok: code == 0, text });
        let feedback = blocks::action_feedback(command, code, stdout, stderr);
        if self.turn.is_none() {
            self.run(feedback, cx);
        } else {
            cx.notify();
        }
    }

    pub fn new_chat(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = self.turn.take() {
            t.stop();
        }
        self.generation += 1;
        self.messages.clear();
        self.session_id = None;
        self.started = None;
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = &self.turn {
            t.stop();
        }
        cx.notify();
    }

    fn run(&mut self, prompt: String, cx: &mut Context<Self>) {
        let context = self.context.clone().or_else(|| kube::config::Kubeconfig::read().ok().and_then(|k| k.current_context));
        let opts = TurnOpts { context, session_id: self.session_id.clone(), model: self.model.clone(), effort: self.effort.clone() };
        let (tx, mut rx) = unbounded::<AgentEvent>();
        self.turn = Some(bridge::start(prompt, opts, tx));
        self.started = Some(Instant::now());
        self.messages.push(Msg::Assistant(Vec::new()));
        self.scroll.scroll_to_bottom();
        let generation = self.generation;
        // Tick the "Working… Ns" line once a second while the turn runs.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                let running = this.update(cx, |pane, cx| {
                    cx.notify();
                    pane.turn.is_some() && pane.generation == generation
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(Some(e)) = rx.try_recv().map(Some) {
                    batch.push(e);
                }
                let alive = this.update(cx, |pane, cx| {
                    if pane.generation != generation {
                        return;
                    }
                    for e in batch {
                        pane.apply(e);
                    }
                    pane.scroll.scroll_to_bottom();
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn current(&mut self) -> &mut Vec<Part> {
        if !matches!(self.messages.last(), Some(Msg::Assistant(_))) {
            self.messages.push(Msg::Assistant(Vec::new()));
        }
        match self.messages.last_mut() {
            Some(Msg::Assistant(p)) => p,
            _ => unreachable!(),
        }
    }

    fn apply(&mut self, e: AgentEvent) {
        match e {
            AgentEvent::Session(id) => self.session_id = Some(id),
            AgentEvent::Text(text) => {
                // Each assistant message is a separate block of prose.
                let parts = self.current();
                match parts.last_mut() {
                    Some(Part::Text(s)) => {
                        s.push_str("\n\n");
                        s.push_str(&text);
                    }
                    _ => parts.push(Part::Text(text)),
                }
            }
            AgentEvent::Thinking(text) => {
                if !text.trim().is_empty() {
                    self.current().push(Part::Thinking { text, open: false });
                }
            }
            AgentEvent::Tool { id, name, command, description, input } => {
                self.current().push(Part::Tool { id, name, command, description, input, result: None, open: false })
            }
            AgentEvent::ToolResult { id, error, output } => {
                for m in self.messages.iter_mut().rev() {
                    if let Msg::Assistant(parts) = m {
                        if let Some(Part::Tool { result, .. }) = parts.iter_mut().find(|p| matches!(p, Part::Tool { id: i, .. } if *i == id)) {
                            // A permission denial arrives after the CLI's own result; keep the denial.
                            if result.is_none() || error {
                                *result = Some((error, output));
                            }
                            break;
                        }
                    }
                }
            }
            AgentEvent::Done => self.finish(),
            AgentEvent::Error(msg) => {
                self.messages.push(Msg::Error(msg));
                self.finish();
            }
        }
    }

    fn finish(&mut self) {
        self.turn = None;
        self.started = None;
        // Drop an empty assistant bubble (a turn that only errored).
        if let Some(pos) = self.messages.iter().rposition(|m| matches!(m, Msg::Assistant(p) if p.is_empty())) {
            self.messages.remove(pos);
        }
    }

    fn transcript(&self) -> String {
        let mut out = Vec::new();
        for m in &self.messages {
            match m {
                Msg::User(s) => out.push(format!("**You:** {s}")),
                Msg::Assistant(parts) => {
                    for p in parts {
                        match p {
                            Part::Text(s) => out.push(blocks::parse(s).display),
                            Part::Tool { command: Some(c), .. } => out.push(format!("`$ {c}`")),
                            _ => {}
                        }
                    }
                }
                Msg::System { ok, text } => out.push(format!("{} {text}", if *ok { "✓" } else { "✗" })),
                Msg::Error(e) => out.push(format!("Error: {e}")),
            }
        }
        out.join("\n\n")
    }

    fn cycle_model(&mut self) {
        let i = self.model.as_ref().and_then(|m| MODELS.iter().position(|(id, _)| id == m));
        self.model = match i {
            None => Some(MODELS[0].0.into()),
            Some(i) if i + 1 < MODELS.len() => Some(MODELS[i + 1].0.into()),
            Some(_) => None,
        };
    }

    fn cycle_effort(&mut self) {
        let i = self.effort.as_ref().and_then(|e| bridge::EFFORTS.iter().position(|x| x == e));
        self.effort = match i {
            None => Some(bridge::EFFORTS[0].into()),
            Some(i) if i + 1 < bridge::EFFORTS.len() => Some(bridge::EFFORTS[i + 1].into()),
            Some(_) => None,
        };
    }
}

// ── rendering ──────────────────────────────────────────────────────────────

impl Render for ChatPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.turn.is_some();
        let mut body = div().id("chat-scroll").flex().flex_col().flex_1().min_h(px(0.)).overflow_y_scroll().track_scroll(&self.scroll).px(px(14.)).py(px(12.)).gap(px(14.));
        if self.messages.is_empty() {
            body = body.child(self.render_empty(cx));
        }
        let last = self.messages.len().saturating_sub(1);
        for (mi, m) in self.messages.iter().enumerate() {
            body = body.child(match m {
                Msg::User(s) => user_bubble(s),
                Msg::Assistant(parts) => self.render_assistant(mi, parts, running && mi == last, cx),
                Msg::System { ok, text } => system_line(*ok, text),
                Msg::Error(e) => error_line(e),
            });
        }
        if running {
            let secs = self.started.map_or(0, |s| s.elapsed().as_secs());
            body = body.child(
                div().flex().items_center().gap(px(8.)).child(icon("sparkles", 13., t::accent())).child(sans(12.).text_color(t::fg3()).child(format!("Working… {secs}s"))),
            );
        }

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(t::elevated())
            .child(self.render_header(cx))
            .child(body)
            .child(self.render_composer(running, cx))
    }
}

impl ChatPane {
    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(42.))
            .px(px(14.))
            .border_b_1()
            .border_color(t::border())
            .child(icon("sparkles", 16., t::accent()))
            .child(sans(12.).font_weight(FontWeight::SEMIBOLD).child("Rigel assistant"))
            .child(div().flex_1())
            .child(icon_button("chat-copy", "copy", 22., t::fg2()).on_click(cx.listener(|this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(this.transcript()));
            })))
            .child(icon_button("chat-new", "square-pen", 22., t::accent()).on_click(cx.listener(|this, _, _, cx| this.new_chat(cx))))
            .child(icon_button("chat-close", "x", 22., t::fg2()).on_click(cx.listener(|_, _, _, cx| cx.emit(ChatPaneEvent::Close))))
            .into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pt(px(24.))
            .child(div().flex().items_center().gap(px(8.)).child(icon("sparkles", 18., t::accent())).child(sans(15.).font_weight(FontWeight::BOLD).child("Ask about your cluster")))
            .child(
                sans(12.)
                    .text_color(t::fg2())
                    .line_height(px(18.))
                    .child("Rigel investigates with read-only kubectl. Anything that changes the cluster comes back as a button you confirm first."),
            );
        for (i, s) in SUGGESTIONS.iter().enumerate() {
            col = col.child(
                sans(12.)
                    .id(("suggest", i))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t::border())
                    .text_color(t::fg())
                    .cursor_pointer()
                    .hover(|s| s.bg(t::hover()).border_color(t::border_strong()))
                    .child(*s)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.turn.is_none() {
                            this.ask(SUGGESTIONS[i].to_string(), cx);
                        }
                    })),
            );
        }
        col.into_any_element()
    }

    fn render_assistant(&self, mi: usize, parts: &[Part], streaming: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col().gap(px(8.)).min_w(px(0.));
        for (pi, p) in parts.iter().enumerate() {
            match p {
                Part::Text(s) => {
                    let parsed = blocks::parse(s);
                    if !parsed.display.is_empty() {
                        col = col.child(markdown(&parsed.display));
                    }
                    for (ai, a) in parsed.actions.iter().enumerate() {
                        col = col.child(self.action_button(mi, pi, ai, a, streaming, cx));
                    }
                    for (qi, q) in parsed.questions.iter().enumerate() {
                        col = col.child(self.question_card(mi, pi, qi, q, streaming, cx));
                    }
                    for a in &parsed.alerts {
                        col = col.child(alert_card(&a.label));
                    }
                }
                Part::Thinking { text, open } => {
                    let open = *open;
                    col = col.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                sans(11.)
                                    .id(("think", mi * 1000 + pi))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_color(t::fg3())
                                    .cursor_pointer()
                                    .child(icon(if open { "chevron-down" } else { "chevron-right" }, 12., t::fg3()))
                                    .child("Thinking")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(Msg::Assistant(ps)) = this.messages.get_mut(mi) {
                                            if let Some(Part::Thinking { open, .. }) = ps.get_mut(pi) {
                                                *open = !*open;
                                            }
                                        }
                                        cx.notify();
                                    })),
                            )
                            .when(open, |d| d.child(sans(12.).text_color(t::fg3()).line_height(px(18.)).pl(px(18.)).child(text.clone()))),
                    );
                }
                Part::Tool { name, command, description, input, result, open, .. } => {
                    col = col.child(tool_card(mi, pi, name, command.as_deref(), description.as_deref(), input, result.as_ref(), *open, cx));
                }
            }
        }
        col.into_any_element()
    }

    fn action_button(&self, mi: usize, pi: usize, ai: usize, a: &SuggestedAction, streaming: bool, cx: &mut Context<Self>) -> AnyElement {
        let destructive = a.destructive();
        let color = if destructive { t::bad() } else { t::accent() };
        let action = a.clone();
        div()
            .flex()
            .child(
                sans(12.)
                    .id(("action", mi * 100_000 + pi * 100 + ai))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .h(px(28.))
                    .rounded(px(6.))
                    .bg(with_alpha(color, 0x1f))
                    .border_1()
                    .border_color(with_alpha(color, 0x4d))
                    .text_color(color)
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(!streaming, |d| d.cursor_pointer().hover(move |s| s.bg(with_alpha(color, 0x33))))
                    .when(streaming, |d| d.opacity(0.5))
                    .child(icon(if destructive { "trash-2" } else { "play" }, 13., color))
                    .child(a.label.clone())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if !streaming {
                            cx.emit(ChatPaneEvent::RunAction(action.clone()));
                        }
                    })),
            )
            .into_any_element()
    }

    fn question_card(&self, mi: usize, pi: usize, qi: usize, q: &SuggestedQuestion, streaming: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut opts = div().flex().flex_wrap().gap(px(6.));
        for (oi, o) in q.options.iter().enumerate() {
            let question = q.question.clone();
            let option = o.clone();
            opts = opts.child(
                sans(12.)
                    .id(("opt", mi * 1_000_000 + pi * 10_000 + qi * 100 + oi))
                    .px(px(10.))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::border_strong())
                    .bg(t::white_a(0x0d))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(!streaming, |d| d.cursor_pointer().hover(|s| s.bg(t::white_a(0x17))))
                    .child(o.label.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.turn.is_some() {
                            return;
                        }
                        if option.fields.is_empty() {
                            this.ask(blocks::question_answer(&question, &option, &[]), cx);
                        } else {
                            // Options with free-text fields: prefill the answer and let the user finish it.
                            let names: Vec<String> = option.fields.iter().map(|f| format!("{}: ", f.name)).collect();
                            let text = format!("{} — {}", option.value.clone().unwrap_or_else(|| option.label.clone()), names.join(", "));
                            this.input.update(cx, |i, cx| i.set_text(text, cx));
                            let f = this.input.focus_handle(cx);
                            window.focus(&f, cx);
                        }
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(t::border_strong())
            .child(sans(12.).font_weight(FontWeight::SEMIBOLD).child(q.question.clone()))
            .child(opts)
            .into_any_element()
    }

    fn render_composer(&self, running: bool, cx: &mut Context<Self>) -> AnyElement {
        let model_label = self.model.as_ref().and_then(|m| MODELS.iter().find(|(id, _)| id == m)).map_or("Default model", |(_, l)| *l);
        let effort_label = self.effort.clone().map_or("Default effort".to_string(), |e| format!("Effort: {e}"));
        let send = if running {
            icon_button("chat-stop", "square-dashed", 26., t::fg()).bg(t::white_a(0x17)).on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            icon_button("chat-send", "arrow-up", 26., t::inverse()).bg(t::accent()).hover(|s| s.bg(t::accent())).on_click(cx.listener(|this, _, _, cx| {
                let text = this.input.read(cx).text().trim().to_string();
                if !text.is_empty() {
                    this.input.update(cx, |i, cx| i.set_text("", cx));
                    this.ask(text, cx);
                }
            }))
        };
        div()
            .flex_none()
            .px(px(14.))
            .pb(px(12.))
            .pt(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(10.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border())
                    .child(div().min_h(px(22.)).font_family(SANS).text_size(px(13.)).child(self.input.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(chip("chat-model", model_label.to_string()).on_click(cx.listener(|this, _, _, cx| {
                                this.cycle_model();
                                cx.notify();
                            })))
                            .child(chip("chat-effort", effort_label).on_click(cx.listener(|this, _, _, cx| {
                                this.cycle_effort();
                                cx.notify();
                            })))
                            .child(div().flex_1())
                            .child(send),
                    ),
            )
            .into_any_element()
    }
}

fn chip(id: &'static str, label: String) -> gpui::Stateful<gpui::Div> {
    sans(11.)
        .id(id)
        .px(px(8.))
        .h(px(22.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(t::border())
        .text_color(t::fg2())
        .cursor_pointer()
        .hover(|s| s.bg(t::hover()).text_color(t::fg()))
        .child(label)
}

fn with_alpha(c: Rgba, a: u8) -> Rgba {
    Rgba { a: a as f32 / 255., ..c }
}

fn user_bubble(s: &str) -> AnyElement {
    div()
        .flex()
        .justify_end()
        .child(
            sans(13.)
                .max_w(px(300.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(10.))
                .bg(t::white_a(0x0f))
                .border_1()
                .border_color(t::border())
                .line_height(px(19.))
                .child(s.to_string()),
        )
        .into_any_element()
}

fn system_line(ok: bool, text: &str) -> AnyElement {
    let c = if ok { t::ok() } else { t::bad() };
    div()
        .flex()
        .gap(px(8.))
        .child(icon(if ok { "circle-check" } else { "circle-alert" }, 14., c))
        .child(mono(12.).flex_1().min_w(px(0.)).text_color(t::fg2()).line_height(px(17.)).child(text.to_string()))
        .into_any_element()
}

fn error_line(e: &str) -> AnyElement {
    div()
        .flex()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(with_alpha(t::bad(), 0x1a))
        .border_1()
        .border_color(with_alpha(t::bad(), 0x4d))
        .child(icon("circle-alert", 14., t::bad()))
        .child(sans(12.).flex_1().min_w(px(0.)).text_color(t::fg()).line_height(px(18.)).child(e.to_string()))
        .into_any_element()
}

fn alert_card(label: &str) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(t::border_strong())
        .child(icon("bell", 14., t::warn()))
        .child(
            div()
                .flex()
                .flex_col()
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).child(label.to_string()))
                .child(sans(11.).text_color(t::fg3()).child("Alert rules are created from the Electron app for now.")),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn tool_card(
    mi: usize,
    pi: usize,
    name: &str,
    command: Option<&str>,
    description: Option<&str>,
    input: &str,
    result: Option<&(bool, String)>,
    open: bool,
    cx: &mut Context<ChatPane>,
) -> AnyElement {
    let (status, color) = match result {
        None => ("running", t::accent()),
        Some((true, out)) if out.starts_with("Denied") || out.contains("denied:") || out.contains("can't run unattended") => ("denied", t::bad()),
        Some((true, _)) => ("failed", t::warn()),
        Some((false, _)) => ("done", t::ok()),
    };
    let title = description.map(String::from).or_else(|| command.map(String::from)).unwrap_or_else(|| name.to_string());
    let mut card = div()
        .flex()
        .flex_col()
        .rounded(px(8.))
        .border_1()
        .border_color(t::border())
        .bg(t::sunken())
        .child(
            div()
                .id(("tool", mi * 1000 + pi))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .h(px(30.))
                .cursor_pointer()
                .hover(|s| s.bg(t::hover()))
                .child(icon(if name == "Bash" { "terminal" } else { "puzzle" }, 13., t::fg2()))
                .child(sans(12.).flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(t::fg()).child(title))
                .child(div().size(px(7.)).rounded_full().bg(color))
                .child(sans(11.).text_color(t::fg3()).child(status))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(Msg::Assistant(ps)) = this.messages.get_mut(mi) {
                        if let Some(Part::Tool { open, .. }) = ps.get_mut(pi) {
                            *open = !*open;
                        }
                    }
                    cx.notify();
                })),
        );
    if open {
        let cmd = command.map(String::from).unwrap_or_else(|| input.to_string());
        card = card.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(10.))
                .py(px(8.))
                .border_t_1()
                .border_color(t::border())
                .child(mono(11.5).text_color(t::accent()).line_height(px(16.)).child(format!("$ {cmd}")))
                .children(result.map(|(_, out)| mono(11.5).text_color(t::fg2()).line_height(px(16.)).child(if out.is_empty() { "(no output)".to_string() } else { out.clone() }))),
        );
    }
    card.into_any_element()
}

// ── markdown ───────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct Span {
    text: String,
    bold: bool,
    italic: bool,
    code: bool,
    link: bool,
}

enum Block {
    Para(Vec<Span>),
    Heading(Vec<Span>),
    Item { depth: usize, marker: String, spans: Vec<Span> },
    Code(String),
    Quote { kind: Option<BlockQuoteKind>, spans: Vec<Span> },
    Table(Vec<Vec<Vec<Span>>>),
    Rule,
}

fn parse_markdown(md: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut spans: Vec<Span> = Vec::new();
    let (mut bold, mut italic, mut link) = (0, 0, 0);
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut item_marker: Option<String> = None;
    let mut quote: Vec<Option<BlockQuoteKind>> = Vec::new();
    let mut code: Option<String> = None;
    let mut table: Option<Vec<Vec<Vec<Span>>>> = None;
    let mut heading = false;

    let flush = |spans: &mut Vec<Span>, out: &mut Vec<Block>, lists: &Vec<Option<u64>>, item_marker: &mut Option<String>, quote: &Vec<Option<BlockQuoteKind>>, heading: bool| {
        if spans.iter().all(|s| s.text.trim().is_empty()) {
            spans.clear();
            return;
        }
        let s = std::mem::take(spans);
        if let Some(kind) = quote.last() {
            out.push(Block::Quote { kind: *kind, spans: s });
        } else if heading {
            out.push(Block::Heading(s));
        } else if !lists.is_empty() {
            out.push(Block::Item { depth: lists.len() - 1, marker: item_marker.take().unwrap_or_default(), spans: s });
        } else {
            out.push(Block::Para(s));
        }
    };

    for ev in Parser::new_ext(md, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_GFM) {
        match ev {
            Md::Start(tag) => match tag {
                Tag::Heading { .. } => heading = true,
                Tag::BlockQuote(kind) => {
                    flush(&mut spans, &mut out, &lists, &mut item_marker, &quote, heading);
                    quote.push(kind);
                }
                Tag::CodeBlock(_) => code = Some(String::new()),
                Tag::List(start) => {
                    flush(&mut spans, &mut out, &lists, &mut item_marker, &quote, heading);
                    lists.push(start);
                }
                Tag::Item => {
                    flush(&mut spans, &mut out, &lists, &mut item_marker, &quote, heading);
                    item_marker = Some(match lists.last_mut() {
                        Some(Some(n)) => {
                            *n += 1;
                            format!("{}.", *n - 1)
                        }
                        _ => "•".into(),
                    });
                }
                Tag::Table(_) => table = Some(Vec::new()),
                Tag::TableHead | Tag::TableRow => {
                    if let Some(t) = &mut table {
                        t.push(Vec::new());
                    }
                }
                Tag::TableCell => spans.clear(),
                Tag::Strong => bold += 1,
                Tag::Emphasis => italic += 1,
                Tag::Link { .. } => link += 1,
                _ => {}
            },
            Md::End(tag) => match tag {
                TagEnd::Paragraph => flush(&mut spans, &mut out, &lists, &mut item_marker, &quote, heading),
                TagEnd::Heading(_) => {
                    flush(&mut spans, &mut out, &lists, &mut item_marker, &quote, true);
                    heading = false;
                }
                TagEnd::BlockQuote(_) => {
                    flush(&mut spans, &mut out, &lists, &mut item_marker, &quote, heading);
                    quote.pop();
                }
                TagEnd::CodeBlock => {
                    if let Some(c) = code.take() {
                        out.push(Block::Code(c.trim_end_matches('\n').to_string()));
                    }
                }
                TagEnd::Item => flush(&mut spans, &mut out, &lists, &mut item_marker, &quote, heading),
                TagEnd::List(_) => {
                    lists.pop();
                }
                TagEnd::TableCell => {
                    if let Some(row) = table.as_mut().and_then(|t| t.last_mut()) {
                        row.push(std::mem::take(&mut spans));
                    }
                }
                TagEnd::Table => {
                    if let Some(t) = table.take() {
                        out.push(Block::Table(t));
                    }
                }
                TagEnd::Strong => bold -= 1,
                TagEnd::Emphasis => italic -= 1,
                TagEnd::Link => link -= 1,
                _ => {}
            },
            Md::Text(s) => match &mut code {
                Some(c) => c.push_str(&s),
                None => spans.push(Span { text: s.into_string(), bold: bold > 0, italic: italic > 0, code: false, link: link > 0 }),
            },
            Md::Code(s) => spans.push(Span { text: s.into_string(), code: true, bold: bold > 0, ..Default::default() }),
            Md::SoftBreak => spans.push(Span { text: " ".into(), ..Default::default() }),
            Md::HardBreak => spans.push(Span { text: "\n".into(), ..Default::default() }),
            Md::Html(s) | Md::InlineHtml(s) => spans.push(Span { text: s.into_string(), ..Default::default() }),
            Md::Rule => out.push(Block::Rule),
            _ => {}
        }
    }
    flush(&mut spans, &mut out, &lists, &mut item_marker, &quote, heading);
    out
}

fn styled(spans: &[Span], size: f32, base: Rgba, weight: FontWeight) -> AnyElement {
    let mut text = String::new();
    let mut runs = Vec::new();
    for s in spans {
        if s.text.is_empty() {
            continue;
        }
        let mut font = gpui::font(if s.code { MONO } else { SANS });
        font.weight = if s.bold { FontWeight::BOLD } else { weight };
        if s.italic {
            font.style = FontStyle::Italic;
        }
        let color: Hsla = if s.code || s.link { t::accent().into() } else { base.into() };
        runs.push(TextRun {
            len: s.text.len(),
            font,
            color,
            background_color: s.code.then(|| t::white_a(0x12).into()),
            underline: None,
            strikethrough: None,
        });
        text.push_str(&s.text);
    }
    div()
        .min_w(px(0.))
        .text_size(px(size))
        .line_height(px((size * 1.5).round()))
        .child(StyledText::new(SharedString::from(text)).with_runs(runs))
        .into_any_element()
}

fn markdown(md: &str) -> AnyElement {
    let mut col = div().flex().flex_col().gap(px(8.)).min_w(px(0.));
    for b in parse_markdown(md) {
        col = col.child(match b {
            Block::Para(s) => styled(&s, 13., t::fg(), FontWeight::NORMAL),
            Block::Heading(s) => styled(&s, 14., t::fg(), FontWeight::BOLD),
            Block::Item { depth, marker, spans } => div()
                .flex()
                .gap(px(6.))
                .pl(px(depth as f32 * 14.))
                .child(sans(13.).flex_none().min_w(px(12.)).text_color(t::fg3()).line_height(px(20.)).child(marker))
                .child(div().flex_1().min_w(px(0.)).child(styled(&spans, 13., t::fg(), FontWeight::NORMAL)))
                .into_any_element(),
            Block::Code(c) => {
                let mut lines = div().flex().flex_col().p(px(10.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
                for l in c.lines() {
                    lines = lines.child(mono(11.5).text_color(t::fg2()).line_height(px(17.)).child(if l.is_empty() { " ".to_string() } else { l.to_string() }));
                }
                lines.into_any_element()
            }
            Block::Quote { kind, spans } => {
                let (label, ic, color) = match kind {
                    Some(BlockQuoteKind::Tip) => (Some("Tip"), "circle-check", t::ok()),
                    Some(BlockQuoteKind::Warning) => (Some("Warning"), "triangle-alert", t::warn()),
                    Some(BlockQuoteKind::Caution) => (Some("Caution"), "circle-alert", t::bad()),
                    Some(BlockQuoteKind::Important) => (Some("Important"), "info", Rgba { r: 0.66, g: 0.55, b: 0.98, a: 1. }),
                    Some(BlockQuoteKind::Note) => (Some("Note"), "info", t::accent()),
                    None => (None, "info", t::fg3()),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .pl(px(10.))
                    .pr(px(8.))
                    .py(px(6.))
                    .border_l_2()
                    .border_color(color)
                    .when(label.is_some(), |d| d.bg(with_alpha(color, 0x14)).rounded_r(px(6.)))
                    .children(label.map(|l| {
                        div().flex().items_center().gap(px(6.)).child(icon(ic, 12., color)).child(sans(10.).font_weight(FontWeight::BOLD).text_color(color).child(l.to_uppercase()))
                    }))
                    .child(styled(&spans, 12.5, if label.is_some() { t::fg() } else { t::fg2() }, FontWeight::NORMAL))
                    .into_any_element()
            }
            Block::Table(rows) => {
                let mut grid = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border()).overflow_hidden();
                for (ri, row) in rows.iter().enumerate() {
                    let mut r = div().flex().when(ri > 0, |d| d.border_t_1().border_color(t::border())).when(ri == 0, |d| d.bg(t::white_a(0x08)));
                    for cell in row {
                        r = r.child(div().flex_1().min_w(px(0.)).px(px(8.)).py(px(5.)).child(styled(cell, 12., t::fg(), if ri == 0 { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })));
                    }
                    grid = grid.child(r);
                }
                grid.into_any_element()
            }
            Block::Rule => div().h(px(1.)).bg(t::border()).into_any_element(),
        });
    }
    col.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_blocks() {
        let b = parse_markdown("Hi **there** `kubectl`.\n\n- one\n- two\n\n1. a\n2. b\n\n> [!WARNING]\n> careful\n\n```\ncode\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n");
        let kinds: Vec<&str> = b
            .iter()
            .map(|b| match b {
                Block::Para(_) => "p",
                Block::Heading(_) => "h",
                Block::Item { .. } => "li",
                Block::Code(_) => "code",
                Block::Quote { .. } => "quote",
                Block::Table(_) => "table",
                Block::Rule => "hr",
            })
            .collect();
        assert_eq!(kinds, ["p", "li", "li", "li", "li", "quote", "code", "table"]);
        assert!(matches!(&b[3], Block::Item { marker, .. } if marker == "1."));
        assert!(matches!(&b[5], Block::Quote { kind: Some(BlockQuoteKind::Warning), .. }));
        assert!(matches!(&b[7], Block::Table(rows) if rows.len() == 2 && rows[1].len() == 2));
    }
}
