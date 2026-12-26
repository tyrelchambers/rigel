//! Several chats at once. `ChatPane::conv` is the chat on screen; the ones the
//! user left are kept in `others`, where their replies, approved actions and
//! watches carry on. `within` puts such a chat in `conv` for the length of one
//! step, so the same code drives a chat whether or not it is on screen.

use super::*;

/// One chat: its transcript, and whatever is running in it.
#[derive(Default)]
pub(super) struct Conversation {
    pub conversation_id: String,
    pub created_at: u64,
    pub messages: Vec<ChatMessage>,
    pub session_by_agent: HashMap<String, String>,
    /// The agent the running turn was started on.
    pub turn_agent: String,
    pub turn: Option<Turn>,
    pub started: Option<Instant>,
    pub live_thinking: String,
    /// The running turn's number, unique across chats; 0 once it was stopped,
    /// so its late events are ignored.
    pub generation: u64,
    /// Where the running turn's messages start, to find its watch blocks.
    pub turn_start: usize,
    /// The automatic retry after a reply promised to watch but started no
    /// watch: 0 none, 1 queued, 2 running.
    pub watch_nudge: u8,
    /// Messages sent while a reply runs that the agent can't take mid-reply
    /// (or that arrived as it ended): sent together once it finishes.
    pub queued: Vec<String>,
    /// "Approve all" for this chat, and the actions it is running.
    pub approval: approve::Approval,
    pub auto: Option<approve::AutoRun>,
    /// Messages that couldn't be sent while the chat was off screen: they go
    /// back in the composer when it is opened.
    pub unsent: Vec<String>,
    /// A reply ended, or a watch did, while the chat was off screen.
    pub unread: bool,
}

impl Conversation {
    pub fn new() -> Self {
        Conversation { conversation_id: new_id(), created_at: now_ms(), ..Default::default() }
    }

    /// A saved chat. `agent` owns the session id of entries from before
    /// sessions were kept per agent.
    pub fn from_entry(e: ChatHistoryEntry, agent: &str) -> Self {
        let mut session_by_agent = e.session_by_agent;
        if let Some(s) = e.session_id.filter(|_| session_by_agent.is_empty()) {
            session_by_agent.insert(agent.to_string(), s);
        }
        Conversation {
            conversation_id: e.id,
            created_at: e.created_at,
            messages: e.messages,
            session_by_agent,
            approval: approve::Approval::on(e.approve_all),
            ..Default::default()
        }
    }

    /// A reply or approved actions are running.
    pub fn busy(&self) -> bool {
        self.turn.is_some() || self.auto.is_some()
    }
}

impl ChatPane {
    /// The chat on screen.
    pub fn conversation_id(&self) -> String {
        self.conv.conversation_id.clone()
    }

    /// Run `f` with the chat `pick` matches as `conv`. `None` when no chat in
    /// memory matches. Calls don't nest.
    pub(super) fn within<R>(&mut self, pick: impl Fn(&Conversation) -> bool, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        if pick(&self.conv) {
            return Some(f(self));
        }
        let i = self.others.iter().position(pick)?;
        std::mem::swap(&mut self.conv, &mut self.others[i]);
        self.offscreen = true;
        let r = f(self);
        self.offscreen = false;
        std::mem::swap(&mut self.conv, &mut self.others[i]);
        Some(r)
    }

    /// `within` by id, reading the chat back from the history when it isn't in
    /// memory. False when it was deleted.
    pub(super) fn within_id(&mut self, id: &str, f: impl FnOnce(&mut Self)) -> bool {
        if self.conv.conversation_id != id && !self.others.iter().any(|c| c.conversation_id == id) {
            let Some(e) = load_sessions().into_iter().find(|e| e.id == id) else { return false };
            self.others.push(Conversation::from_entry(e, &self.active_agent));
        }
        self.within(|c| c.conversation_id == id, f).is_some()
    }

    /// Every chat in memory, the one on screen first.
    pub(super) fn conversations(&self) -> impl Iterator<Item = &Conversation> {
        std::iter::once(&self.conv).chain(&self.others)
    }

    /// Put `next` on screen. The chat it replaces keeps running.
    fn show(&mut self, next: Conversation, cx: &mut Context<Self>) {
        let prev = std::mem::replace(&mut self.conv, next);
        if !prev.messages.is_empty() {
            self.others.push(prev);
        }
        self.conv.unread = false;
        self.history = None;
        let unsent = std::mem::take(&mut self.conv.unsent);
        self.fill_composer(unsent, cx);
        self.sync_placeholder(cx);
        self.follow();
        cx.notify();
    }

    /// New chat.
    pub(super) fn reset_conversation(&mut self, cx: &mut Context<Self>) {
        self.show(Conversation::new(), cx);
    }

    /// A chat's title, as the history shows it. `None` once it was deleted.
    pub(super) fn chat_title(&self, id: &str) -> Option<String> {
        let live = self.conversations().find(|c| c.conversation_id == id).map(|c| derive_title(&c.messages));
        live.or_else(|| self.watch_titles.get(id).cloned())
    }

    /// Open a chat by id, as it is now if it is still in memory, showing the pane if it's hidden.
    pub(super) fn open_by_id(&mut self, id: &str, cx: &mut Context<Self>) {
        // Reads it into memory if it isn't there; nothing to open once deleted.
        if !self.within_id(id, |_| {}) {
            return;
        }
        if self.conv.conversation_id == id {
            self.history = None;
            self.follow();
        } else if let Some(i) = self.others.iter().position(|c| c.conversation_id == id) {
            let next = self.others.remove(i);
            self.show(next, cx);
        }
        cx.emit(ChatPaneEvent::Show);
        cx.notify();
    }

    /// Delete a chat from the history, stopping it if it runs off screen.
    pub(super) fn delete_conversation(&mut self, id: &str, cx: &mut Context<Self>) {
        self.others.retain(|c| {
            let keep = c.conversation_id != id;
            if let Some(t) = c.turn.as_ref().filter(|_| !keep) {
                t.stop();
            }
            keep
        });
        let list: Vec<ChatHistoryEntry> = load_sessions().into_iter().filter(|e| e.id != id).collect();
        save_sessions(&list);
        self.history = Some(list);
        cx.notify();
    }

    /// Scroll the transcript to its end, if it's this chat's.
    pub(super) fn follow(&self) {
        if !self.offscreen {
            self.transcript.set_follow_mode(gpui::FollowMode::Tail);
        }
    }

    /// "2 working" / "1 new reply" in the header, about the chats that aren't
    /// on screen; opens the history.
    pub(super) fn others_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let working = self.others.iter().filter(|c| c.busy()).count();
        let unread = self.others.iter().filter(|c| c.unread && !c.busy()).count();
        let text = match (working, unread) {
            (0, 0) => return None,
            (0, 1) => "1 new reply".to_string(),
            (0, n) => format!("{n} new replies"),
            (n, _) => format!("{n} working"),
        };
        Some(
            sans(11.)
                .id("chat-others-chip")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .px(px(7.))
                .py(px(2.))
                .rounded_full()
                .bg(t::white_a(0x0d))
                .text_color(t::fg2())
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|s| s.text_color(t::fg()))
                .child(if working > 0 { crate::rigel_mark::rigel_loader(11., t::fg2()).into_any_element() } else { unread_dot().into_any_element() })
                .child(text)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_history(window, cx)))
                .into_any_element(),
        )
    }

    /// What a chat in the history is doing, ahead of its age.
    pub(super) fn history_status(&self, id: &str) -> Option<AnyElement> {
        let c = self.conversations().find(|c| c.conversation_id == id);
        let watching = self.watches.iter().any(|w| w.running() && w.conversation_id == id);
        let row = sans(11.).flex().flex_none().items_center().gap(px(5.)).text_color(t::fg()).font_weight(FontWeight::MEDIUM);
        if c.is_some_and(|c| c.busy()) {
            Some(row.child(crate::rigel_mark::rigel_loader(11., t::fg())).child("Working").into_any_element())
        } else if c.is_some_and(|c| c.unread) {
            Some(row.child(unread_dot()).child("New reply").into_any_element())
        } else if watching {
            Some(row.child(icon("radar", 11., t::accent())).child("Watching").into_any_element())
        } else {
            None
        }
    }
}

fn unread_dot() -> gpui::Div {
    div().flex_none().size(px(6.)).rounded_full().bg(t::accent())
}
