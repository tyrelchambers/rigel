//! Assistant page: talking to the in-cluster assistant about one thing. A
//! round chat button sits on every case and flagged issue, and opens a pop-up
//! with its own conversation. Each subject has its own thread on the
//! assistant, so what was said about one never leaks into another.

use std::rc::Rc;

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{AnyElement, Context, Entity, Focusable, FontWeight, MouseButton, ScrollHandle, Subscription, div, prelude::*, px};

use crate::assistant_forms::input_box;
use crate::assistant_model as m;
use crate::assistant_page::{AssistantPage, Derived, eid, primary_button};
use crate::assistant_remote::{ChatEvent, chat, status_style};
use crate::assistant_tabs::close_x;
use crate::input::{InputEvent, TextInput};
use crate::theme as t;
use crate::ui::{icon, mono, sans};

/// What a conversation is about.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Subject {
    /// The thread's name on the assistant.
    pub thread: String,
    pub title: String,
    /// One line under the title: where it is and how it stands.
    pub place: String,
    /// What the assistant last said about it, shown as its opening message.
    pub said: String,
    /// What the assistant is told the first message is about.
    pub brief: String,
}

/// A short stable name for a thread (FNV-1a; the assistant limits what a
/// thread name may hold).
fn thread_name(kind: &str, key: &str) -> String {
    let h = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{kind}-{h:016x}")
}

impl Subject {
    pub fn case(c: &m::Case) -> Self {
        let said = c.ask.clone().filter(|_| c.status == "waiting").or_else(|| c.report.clone()).unwrap_or_default();
        let mut brief = format!("case {}, \"{}\" ({}, {})", c.id, c.title, c.scope, status_style(&c.status).0.to_lowercase());
        if !c.fingerprints.is_empty() {
            brief.push_str(&format!(". Detected (kind|namespace|name|reason): {}", c.fingerprints.join("; ")));
        }
        Subject { thread: thread_name("case", &c.id), title: c.title.clone(), place: format!("{} · {}", place(&c.scope), status_style(&c.status).0), said, brief }
    }

    pub fn flagged(raw: &str, fp: &m::Fingerprint, chip: &str, detail: &str) -> Self {
        Subject {
            thread: thread_name("issue", raw),
            title: fp.name.clone(),
            place: if fp.namespace.is_empty() { chip.to_string() } else { format!("{chip} in {}", fp.namespace) },
            said: detail.to_string(),
            brief: format!("a detected issue you judged harmless (kind|namespace|name|reason): {raw}. Your reason: {detail}"),
        }
    }

    pub fn approval(q: &m::Queued) -> Self {
        Subject {
            thread: thread_name("fix", &format!("{}|{}|{}", q.at, q.incident, q.suggestion)),
            title: q.suggestion.clone(),
            place: q.incident.clone(),
            said: q.reason.clone(),
            brief: format!("a fix you left waiting for approval: \"{}\" for {}. Your reason: {}", q.suggestion, q.incident, q.reason),
        }
    }

    /// The operator's words, with what they are about when the thread is new.
    pub fn message(&self, text: &str, first: bool) -> String {
        if first { format!("[This conversation is about {}]\n\n{text}", self.brief) } else { text.to_string() }
    }
}

/// `ns:web` as people say it.
pub fn place(scope: &str) -> String {
    match scope.split_once(':') {
        Some(("ns", n)) => n.to_string(),
        Some(("node", n)) => format!("node {n}"),
        _ => scope.to_string(),
    }
}

pub struct Message {
    pub mine: bool,
    pub failed: bool,
    pub text: String,
}

struct Talk {
    subject: Subject,
    messages: Vec<Message>,
    /// What the assistant is doing right now, newest last.
    progress: Vec<String>,
    busy: bool,
    /// Answered while the pop-up was closed.
    unread: bool,
}

pub struct TalkState {
    input: Entity<TextInput>,
    scroll: ScrollHandle,
    talks: Vec<Talk>,
    /// The thread shown in the pop-up.
    open: Option<String>,
}

impl TalkState {
    pub fn new(cx: &mut Context<AssistantPage>, subs: &mut Vec<Subscription>) -> Self {
        let input = crate::assistant_tabs::text_input(cx, subs, "Ask about this, or say what to do…", "");
        input.update(cx, |i, _| i.set_multiline(1, 6));
        subs.push(cx.subscribe(&input, |this: &mut AssistantPage, _, ev: &InputEvent, cx| {
            match ev {
                InputEvent::Submit => this.send_talk(cx),
                InputEvent::Cancel => {
                    this.close_talk(cx);
                }
                _ => {}
            }
        }));
        TalkState { input, scroll: ScrollHandle::new(), talks: Vec::new(), open: None }
    }

    /// A different cluster is a different assistant.
    pub fn reset(&mut self) {
        self.talks.clear();
        self.open = None;
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    fn get(&mut self, thread: &str) -> Option<&mut Talk> {
        self.talks.iter_mut().find(|t| t.subject.thread == thread)
    }
}

impl AssistantPage {
    /// The round chat button. Lit while the assistant is answering or has
    /// answered something not read yet.
    pub fn talk_button(&self, s: Subject, cx: &mut Context<Self>) -> AnyElement {
        let talk = self.talk.talks.iter().find(|t| t.subject.thread == s.thread);
        let lit = talk.is_some_and(|t| t.busy || t.unread);
        div()
            .id(eid(format!("as-talk-{}", s.thread)))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(28.))
            .rounded_full()
            .border_1()
            .border_color(if lit { t::accent() } else { t::border_strong() })
            .bg(t::white_a(0x0a))
            .cursor_pointer()
            .hover(|s| s.bg(t::white_a(0x1a)))
            .tooltip(crate::ui::tip("Talk to the assistant about this"))
            .child(icon("message-circle", 14., if lit { t::accent() } else { t::fg2() }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                match this.talk.get(&s.thread) {
                    Some(t) => {
                        t.subject = s.clone();
                        t.unread = false;
                    }
                    None => this.talk.talks.push(Talk { subject: s.clone(), messages: Vec::new(), progress: Vec::new(), busy: false, unread: false }),
                }
                this.talk.open = Some(s.thread.clone());
                this.talk.scroll.scroll_to_bottom();
                window.focus(&this.talk.input.read(cx).focus_handle(cx), cx);
                cx.notify();
            }))
            .into_any_element()
    }

    /// Closes the pop-up; an answer on its way still arrives.
    pub fn close_talk(&mut self, cx: &mut Context<Self>) -> bool {
        let was = self.talk.open.take().is_some();
        if was {
            self.talk.input.update(cx, |i, cx| i.set_text("", cx));
            cx.notify();
        }
        was
    }

    fn send_talk(&mut self, cx: &mut Context<Self>) {
        let text = self.talk.input.read(cx).text().trim().to_string();
        let Some(ns) = self.cache.as_ref().map(|c| c.2.ns()) else { return };
        let Some(thread) = self.talk.open.clone() else { return };
        let demo = self.demo;
        let Some(talk) = self.talk.get(&thread).filter(|t| !t.busy && !text.is_empty()) else { return };
        // Until something was answered, the assistant may not know the subject.
        let first = !talk.messages.iter().any(|m| !m.mine && !m.failed);
        let message = talk.subject.message(&text, first);
        talk.messages.push(Message { mine: true, failed: false, text });
        if demo {
            talk.messages.push(Message { mine: false, failed: false, text: "This is the demo cluster, so there is no assistant to answer. On a real cluster it replies here and acts on what you say.".into() });
        } else {
            talk.busy = true;
            talk.progress.clear();
        }
        self.talk.input.update(cx, |i, cx| i.set_text("", cx));
        self.talk.scroll.scroll_to_bottom();
        cx.notify();
        if demo {
            return;
        }
        let ctx = self.context.clone();
        let for_ctx = ctx.clone();
        let (tx, mut rx) = unbounded::<ChatEvent>();
        let to = thread.clone();
        cx.background_spawn(async move { chat(&ctx, &ns, &to, &message, &tx) }).detach();
        cx.spawn(async move |this, cx| {
            while let Some(ev) = rx.next().await {
                let alive = this.update(cx, |p, cx| {
                    if p.context != for_ctx {
                        return;
                    }
                    let shown = p.talk.open.as_deref() == Some(thread.as_str());
                    let Some(talk) = p.talk.get(&thread) else { return };
                    match ev {
                        ChatEvent::Progress(s) => {
                            talk.progress.push(s);
                            let extra = talk.progress.len().saturating_sub(4);
                            talk.progress.drain(..extra);
                        }
                        ChatEvent::Reply(s) | ChatEvent::Error(s) if !talk.busy && s.is_empty() => {}
                        ChatEvent::Reply(s) => {
                            talk.busy = false;
                            talk.unread = !shown;
                            let text = if s.trim().is_empty() { "Done. The assistant had nothing to add.".to_string() } else { s };
                            talk.messages.push(Message { mine: false, failed: false, text });
                        }
                        ChatEvent::Error(s) => {
                            talk.busy = false;
                            talk.unread = !shown;
                            talk.messages.push(Message { mine: false, failed: true, text: s });
                        }
                    }
                    if shown {
                        p.talk.scroll.scroll_to_bottom();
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

    pub fn talk_dialog(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread = self.talk.open.clone()?;
        let typed = !self.talk.input.read(cx).text().trim().is_empty();
        let talk = self.talk.get(&thread)?;
        let bubble = |i: usize, mine: bool, failed: bool, text: &str| {
            let body = if mine || failed {
                sans(13.).line_height(px(19.)).text_color(if failed { t::bad() } else { t::fg() }).child(text.to_string()).into_any_element()
            } else {
                crate::chat::markdown(&format!("as-talk-md-{i}"), text).into_any_element()
            };
            div().flex().when(mine, |d| d.justify_end()).child(
                div()
                    .max_w(px(480.))
                    .min_w(px(0.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.4))
                    .border_1()
                    .border_color(if failed { t::bad().alpha(0.4) } else { t::border() })
                    .bg(if failed { t::bad().alpha(0.08) } else if mine { t::white_a(0x14) } else { t::sunken() })
                    .child(body),
            )
        };
        let mut list = div().flex().flex_col().gap(px(10.));
        if !talk.subject.said.trim().is_empty() {
            list = list.child(bubble(0, false, false, &talk.subject.said));
        }
        for (i, msg) in talk.messages.iter().enumerate() {
            list = list.child(bubble(i + 1, msg.mine, msg.failed, &msg.text));
        }
        if talk.busy {
            let mut working = div().flex().flex_col().gap(px(4.)).child(div().flex().items_center().gap(px(8.)).child(icon("rigel", 14., t::accent())).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child("Working on it…")));
            for p in &talk.progress {
                working = working.child(sans(12.).pl(px(22.)).text_color(t::fg3()).child(p.clone()));
            }
            list = list.child(working);
        }
        let busy = talk.busy;
        let paused = !m::is_enabled(&d.config);
        let head = div()
            .flex()
            .items_start()
            .gap(px(12.))
            .px(px(20.))
            .pt(px(16.))
            .pb(px(12.))
            .border_b_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(3.))
                    .child(sans(15.).font_weight(FontWeight::SEMIBOLD).line_clamp(2).child(talk.subject.title.clone()))
                    .child(mono(11.).text_color(t::fg3()).child(talk.subject.place.clone())),
            )
            .child(close_x("as-talk-x").on_click(cx.listener(|this, _, _, cx| {
                this.close_talk(cx);
            })));
        let composer = div()
            .flex()
            .items_end()
            .gap(px(8.))
            .px(px(20.))
            .py(px(14.))
            .border_t_1()
            .border_color(t::border())
            .child(input_box(&self.talk.input, false, cx))
            .child(primary_button("as-talk-send", if busy { "Working…" } else { "Send" }, typed && !busy).on_click(cx.listener(|this, _, _, cx| this.send_talk(cx))));
        Some(
            crate::modal::backdrop("as-talk")
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.close_talk(cx);
                }))
                .child(
                    crate::modal::card("as-talk-card", 600., crate::modal::Kind::Run)
                        .child(head)
                        .child(div().id("as-talk-scroll").max_h(px(380.)).overflow_y_scroll().track_scroll(&self.talk.scroll).px(px(20.)).py(px(14.)).child(list))
                        .when(paused, |el| el.child(sans(12.).px(px(20.)).pb(px(10.)).text_color(t::warn()).child("The assistant is paused, so it won't act on this until you resume it.")))
                        .child(composer),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subject_names_its_thread_and_introduces_itself_once() {
        let c = m::Case { id: "c-1".into(), title: "api is down".into(), scope: "ns:web".into(), status: "waiting".into(), ask: Some("Roll back?".into()), report: Some("It crashed.".into()), ..Default::default() };
        let s = Subject::case(&c);
        assert_eq!((s.said.as_str(), s.place.as_str()), ("Roll back?", "web · Needs your answer"));
        assert!(s.message("yes", true).contains("case c-1") && s.message("yes", true).ends_with("\n\nyes"));
        assert_eq!(s.message("yes", false), "yes");
        // The assistant only takes short names of letters, digits and dashes.
        assert!(s.thread.len() <= 80 && s.thread.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        assert_eq!(s.thread, Subject::case(&m::Case { status: "resolved".into(), ..c }).thread);
        let q = |at: &str| Subject::approval(&m::Queued { at: at.into(), ..Default::default() }).thread;
        assert_ne!(q("1"), q("2"));
        assert_eq!((place("node:n1"), place("cluster")), ("node n1".to_string(), "cluster".to_string()));
    }
}
