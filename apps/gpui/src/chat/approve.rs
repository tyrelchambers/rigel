//! "Approve all" in the chat: once the user turns it on for a chat, the
//! actions a reply ends with run one after another without a confirm, and the
//! result goes back to the assistant so it can carry on. `assistant::approve`
//! decides which actions still wait for a click.

use std::collections::VecDeque;

use super::*;
use crate::assistant::approve::waits_for_yes;

/// Replies in a row that may run actions without a word from the user.
const MAX_ROUNDS: u32 = 25;
/// Failed rounds in a row before Rigel stops and asks.
const MAX_FAILURES: u32 = 3;

/// The actions running now.
pub(super) struct AutoRun {
    /// Matches a finished action to its run, in case the chat has moved on.
    id: u64,
    /// The running action: its message, its place there, its label.
    current: (String, usize, String),
    queue: VecDeque<(String, usize, SuggestedAction)>,
    total: usize,
    ran: Vec<blocks::BatchRun>,
    /// The first action that needs a click, and everything after it.
    held: Vec<String>,
    stopped: bool,
}

/// This chat's approval, and how long it has gone without the user.
#[derive(Default)]
pub(super) struct Approval {
    /// The cluster approved for this chat. Another cluster asks again.
    pub cluster: Option<String>,
    /// The cluster the last reply was about.
    pub turn_cluster: Option<String>,
    rounds: u32,
    failures: u32,
}

impl Approval {
    /// A saved chat's approval.
    pub fn on(cluster: Option<String>) -> Self {
        Approval { cluster, ..Default::default() }
    }

    pub fn user_spoke(&mut self) {
        self.rounds = 0;
        self.failures = 0;
    }
}

/// An action "Approve all" already ran, in place of its button.
pub(super) fn ran_row(label: &str) -> gpui::Div {
    sans(12.)
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .py(px(4.))
        .text_color(t::fg3())
        .child(div().flex_none().child(icon("circle-check", 12., t::ok())))
        .child(div().flex_1().min_w_0().child(label.to_string()))
}

impl ChatPane {
    pub(super) fn cluster(&self) -> String {
        self.context.clone().unwrap_or_default()
    }

    /// Whether "Approve all" is on for this chat and the current cluster.
    pub(super) fn approving(&self) -> bool {
        self.conv.approval.cluster.as_ref() == Some(&self.cluster())
    }

    /// A reply or approved actions are running.
    pub(super) fn busy(&self) -> bool {
        self.conv.busy()
    }

    pub(super) fn set_approving(&mut self, on: bool, cx: &mut Context<Self>) {
        self.conv.approval.cluster = on.then(|| self.cluster());
        self.conv.approval.user_spoke();
        self.conv.messages.push(make_message(
            "system",
            if on {
                "Approve all is on for this chat, on this cluster. Rigel runs the assistant's changes as it goes. Deletes, drains, commands inside pods or on servers, and pull requests still ask you."
            } else {
                "Approve all is off. Every change asks you again."
            },
        ));
        if !on {
            self.stop_auto();
        }
        self.follow();
        self.persist();
        cx.notify();
    }

    /// The proposed actions of the last reply, unless it also asks a question
    /// (the answer comes first).
    fn proposed(&self) -> Vec<(String, usize, SuggestedAction)> {
        let start = self.conv.turn_start.min(self.conv.messages.len());
        let mut out = Vec::new();
        for m in self.conv.messages[start..].iter().filter(|m| m.role == "assistant") {
            let p = blocks::parse(&m.text);
            if !p.questions.is_empty() {
                return Vec::new();
            }
            out.extend(p.actions.into_iter().enumerate().filter(|(i, _)| !m.ran.contains(i)).map(|(i, a)| (m.id.clone(), i, a)));
        }
        out
    }

    /// Start on what the last reply proposed. Stops at the first action that
    /// needs a click: later ones may depend on it.
    pub(super) fn start_auto(&mut self, cx: &mut Context<Self>) {
        if !self.approving() || self.conv.approval.turn_cluster != self.conv.approval.cluster || self.busy() {
            return;
        }
        let actions = self.proposed();
        if actions.is_empty() {
            return;
        }
        let paused = if self.conv.approval.failures >= MAX_FAILURES {
            Some(format!("Approve all paused after {MAX_FAILURES} failed attempts in a row. Send a message to carry on, or run the next step yourself."))
        } else if self.conv.approval.rounds >= MAX_ROUNDS {
            Some(format!("Approve all paused after {MAX_ROUNDS} rounds of changes without hearing from you. Send a message to carry on."))
        } else {
            None
        };
        if let Some(text) = paused {
            watch::os_notify(&format!("approve-{}", self.conv.conversation_id), "Rigel paused", &text, cx);
            self.conv.messages.push(make_message("system", text));
            self.persist();
            return;
        }
        let n = actions.iter().position(|(_, _, a)| waits_for_yes(a).is_some()).unwrap_or(actions.len());
        let held: Vec<String> = actions[n..].iter().map(|(_, _, a)| a.label.clone()).collect();
        if let Some(first) = held.first() {
            watch::os_notify(&format!("approve-{}", self.conv.conversation_id), "Rigel needs your yes", first, cx);
        }
        if n == 0 {
            return;
        }
        self.conv.approval.rounds += 1;
        self.last_turn += 1;
        self.conv.auto = Some(AutoRun { id: self.last_turn, current: Default::default(), queue: actions.into_iter().take(n).collect(), total: n, ran: Vec::new(), held, stopped: false });
        self.conv.started = Some(Instant::now());
        self.sync_placeholder(cx);
        self.next_auto(cx);
    }

    fn next_auto(&mut self, cx: &mut Context<Self>) {
        let cluster = self.cluster();
        let on = self.approving();
        // A message from the user is read before anything else runs.
        let interrupted = !self.conv.queued.is_empty() || self.conv.turn.is_some() || !on;
        let Some(auto) = self.conv.auto.as_mut() else { return };
        let failed = auto.ran.last().is_some_and(|r| r.code != 0);
        if !auto.stopped && !failed && !interrupted {
            if let Some((message, index, action)) = auto.queue.pop_front() {
                auto.current = (message, index, action.label.clone());
                cx.emit(ChatPaneEvent::RunApproved { run: auto.id, action, cluster });
                cx.notify();
                return;
            }
        }
        let Some(auto) = self.conv.auto.take() else { return };
        self.conv.started = None;
        let not_run: Vec<String> = auto.queue.into_iter().map(|(_, _, a)| a.label).collect();
        if auto.stopped || self.conv.turn.is_some() || !on {
            if !not_run.is_empty() {
                self.conv.messages.push(make_message("system", format!("Not run: {}.", not_run.join(", "))));
            }
            if self.conv.turn.is_none() {
                let queued = std::mem::take(&mut self.conv.queued);
                self.return_unsent(queued, cx);
            }
            self.sync_placeholder(cx);
            self.persist();
            cx.notify();
            return;
        }
        if failed {
            self.conv.approval.failures += 1;
        } else {
            self.conv.approval.failures = 0;
        }
        let mut prompt = blocks::approved_feedback(&auto.ran, &not_run, &auto.held);
        let queued = std::mem::take(&mut self.conv.queued);
        if !queued.is_empty() {
            self.conv.approval.user_spoke();
            for q in &queued {
                self.conv.messages.push(make_message("user", q.clone()));
            }
            prompt = format!("{prompt}\n\nThe user wrote this meanwhile, so answer it first:\n{}", queued.join("\n\n"));
        }
        let session = self.conv.session_by_agent.get(&self.active_agent).cloned();
        self.run(prompt, session, cx);
    }

    /// One approved action finished: show it, then run the next or report back.
    pub fn approved_finished(&mut self, run: u64, command: String, ok: bool, output: String, cx: &mut Context<Self>) {
        self.within(|c| c.auto.as_ref().is_some_and(|a| a.id == run), |p| p.approved_step(command, ok, output, cx));
    }

    fn approved_step(&mut self, command: String, ok: bool, output: String, cx: &mut Context<Self>) {
        let Some(auto) = self.conv.auto.as_mut() else { return };
        let (stdout, stderr) = if ok { (output, String::new()) } else { (String::new(), output) };
        let code = if ok { 0 } else { 1 };
        let (message, index, label) = &auto.current;
        if let Some(m) = self.conv.messages.iter_mut().find(|m| ok && m.id == *message) {
            m.ran.push(*index);
        }
        self.conv.messages.push(make_message("system", format!("▶︎ {command}")));
        self.conv.messages.push(make_message("system", visible_summary(label, code, &stdout, &stderr)));
        auto.ran.push(blocks::BatchRun { command, code, stdout, stderr });
        self.follow();
        self.persist();
        self.next_auto(cx);
    }

    /// Stop after the action that is already running. True when there was one.
    pub(super) fn stop_auto(&mut self) -> bool {
        match self.conv.auto.as_mut() {
            Some(a) => {
                a.stopped = true;
                true
            }
            None => false,
        }
    }

    /// The composer's switch. It says what happens now, not what a click does.
    pub(super) fn approve_pill(&self, pill: gpui::Stateful<gpui::Div>, cx: &mut Context<Self>) -> AnyElement {
        let on = self.approving();
        // `pill` carries its own hover style, which only sets the text colour.
        pill.when(on, |d| d.bg(t::warn_a(0x1f)).border_color(t::warn_a(0x66)))
            .child(icon(if on { "shield-check" } else { "shield" }, 11., if on { t::warn_soft() } else { t::fg3() }))
            .child(div().text_color(if on { t::warn_soft() } else { t::fg3() }).child(if on { "Approve all" } else { "Ask first" }))
            .on_click(cx.listener(move |this, _, _, cx| this.set_approving(!on, cx)))
            .into_any_element()
    }

    /// Under the newest reply's buttons: approve these and the rest of the chat.
    pub(super) fn approve_offer(&self, mi: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let fresh = mi + 1 == self.conv.messages.len() && mi >= self.conv.turn_start && self.conv.approval.turn_cluster == Some(self.cluster());
        if self.approving() || self.busy() || !fresh || self.proposed().first().is_none_or(|(_, _, a)| waits_for_yes(a).is_some()) {
            return None;
        }
        Some(
            sans(11.)
                .id(("approve-offer", mi))
                .flex()
                .items_center()
                .gap(px(5.))
                .mt(px(2.))
                .text_color(t::fg2())
                .cursor_pointer()
                .hover(|s| s.text_color(t::fg()))
                .child(icon("shield-check", 11., t::fg2()))
                .child("Run now and approve all in this chat")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_approving(true, cx);
                    this.start_auto(cx);
                }))
                .into_any_element(),
        )
    }

    /// Why a button still waits while "Approve all" is on.
    pub(super) fn waits_note(&self, a: &SuggestedAction) -> Option<AnyElement> {
        let why = self.approving().then(|| waits_for_yes(a)).flatten()?;
        Some(sans(11.).text_color(t::fg3()).child(format!("Needs your yes: {why}.")).into_any_element())
    }

    /// The strip above the composer while approved actions run.
    pub(super) fn render_auto(&self) -> Option<AnyElement> {
        let a = self.conv.auto.as_ref()?;
        let step = (a.ran.len() + 1).min(a.total);
        Some(
            sans(12.)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .px(px(16.))
                .py(px(8.))
                .border_t_1()
                .border_color(t::border())
                .bg(t::white_a(0x06))
                .text_color(t::fg3())
                .child(crate::rigel_mark::rigel_loader(14., t::fg()))
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(a.current.2.clone()))
                .child(div().flex_none().child(if a.stopped { "stopping after this step".to_string() } else if a.total > 1 { format!("{step} of {} · esc to stop", a.total) } else { "esc to stop".to_string() }))
                .into_any_element(),
        )
    }
}
