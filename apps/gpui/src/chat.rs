//! The assistant pane, ported from apps/web/src/shell/ChatPane.tsx: transcript,
//! markdown, tool-call cards, action/question buttons and the composer. Each
//! chat runs one agent turn at a time through `assistant::bridge` and continues
//! with `--resume` (one CLI session id per agent, as in Electron). Chats run side
//! by side: leaving one doesn't stop it (`conversations.rs`).
//!
//! The message model is Electron's `ChatMessage` list, so the rules carry over
//! unchanged: text deltas join the last assistant message with a blank line,
//! tool calls are system messages carrying a card, thinking is stamped onto the
//! last assistant message at the end of the turn, and conversations are saved
//! (newest 50, last 200 messages each) and the most recent is restored at launch.
//!
//! Actions the model proposes are not run here: the pane emits
//! `ChatPaneEvent::RunAction` and the app opens its confirm sheet. When that
//! finishes, the app calls `report_action_result`, which shows the outcome and
//! hands it back to the same session so the model can verify and continue.
//! With "Approve all" on for the chat, most actions skip the sheet (`approve.rs`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, EventEmitter, Focusable, FontStyle, FontWeight, Hsla, ListAlignment, ListState, Rgba, ScrollHandle, SharedString,
    TextRun, Window, div, list, prelude::*, px,
};
use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event as Md, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};

use crate::assistant::blocks::{self, SuggestedAction, SuggestedQuestion};
use crate::assistant::bridge::{self, AgentEvent, MODELS, Turn, TurnOpts};
use crate::assistant::suggestions::{self, Kind as ChipKind, SuggestedPrompt};
use crate::assistant::agents;
use crate::assistant::watch::{self, State as WatchState, Watch};
use crate::input::{InputEvent, TextInput};
use crate::prefs::{data_file, load_json, save_json};
use crate::rich_text::RichText;
use crate::theme::{self as t, MONO, SANS};
use crate::ui::{icon, icon_button, mono, sans};

mod approve;
mod conversations;
mod watches;
use conversations::Conversation;
use watches::load_watches;

pub enum ChatPaneEvent {
    /// The user clicked an action button: open the confirm sheet for it.
    RunAction(SuggestedAction),
    /// "Run selected (N)": open the batch confirm for these (all batchable).
    RunBatch(Vec<SuggestedAction>),
    /// "Approve all" is on and covers this action: run it without the sheet,
    /// if `cluster` is still the active one, then call `approved_finished`.
    RunApproved { run: u64, action: SuggestedAction, cluster: String },
    /// The composer opened an @-mention picker: send `set_mentions` the live resources.
    WantMentions,
    /// "Open Settings" (empty state, `false`) or the header gear (`true`:
    /// straight to the AI agents tab, like /settings?tab=agents).
    OpenSettings(bool),
    /// A chat was opened from outside the pane: make sure the pane shows.
    Show,
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MentionKind {
    Deployment,
    Pod,
    Node,
}

/// An @-mention candidate (`MentionCandidate` in mentions.ts).
#[derive(Clone, Debug)]
pub struct MentionCandidate {
    pub kind: MentionKind,
    pub name: String,
    pub namespace: Option<String>,
}

/// The composer's open typeahead (`computeTrigger`).
enum Trigger {
    Command(Vec<usize>),
    Mention { start: usize, items: Vec<MentionCandidate> },
}

/// `filterCommands`: exact/prefix name matches above alias and description matches.
fn filter_commands(query: &str) -> Vec<usize> {
    let q = query.to_lowercase();
    let mut ranked: Vec<(u8, usize)> = CHAT_COMMANDS
        .iter()
        .enumerate()
        .filter_map(|(i, (name, _, desc))| {
            let aliases: &[&str] = if *name == "help" { &["?"] } else if *name == "logs" { &["tail"] } else { &[] };
            let r = if q.is_empty() || *name == q {
                0
            } else if name.starts_with(&q) {
                1
            } else if aliases.iter().any(|a| a.starts_with(&q)) {
                2
            } else if desc.to_lowercase().contains(&q) {
                3
            } else {
                return None;
            };
            Some((r, i))
        })
        .collect();
    ranked.sort_by_key(|(r, _)| *r);
    ranked.into_iter().map(|(_, i)| i).collect()
}

/// `filterMentions`: rank by name match, deployments boosted, top 8.
pub fn filter_mentions(candidates: &[MentionCandidate], query: &str) -> Vec<MentionCandidate> {
    let rank = |k: MentionKind| match k {
        MentionKind::Deployment => 0,
        MentionKind::Pod => 1,
        MentionKind::Node => 2,
    };
    let q = query.to_lowercase();
    if q.is_empty() {
        let mut v = candidates.to_vec();
        v.sort_by(|a, b| if a.kind == b.kind { a.name.cmp(&b.name) } else { rank(a.kind).cmp(&rank(b.kind)) });
        v.truncate(8);
        return v;
    }
    let mut scored: Vec<(i64, &MentionCandidate)> = Vec::new();
    for c in candidates {
        let name = c.name.to_lowercase();
        let ns = c.namespace.clone().unwrap_or_default().to_lowercase();
        let best = if name == q {
            1000
        } else if name.starts_with(&q) {
            500
        } else if let Some(i) = name.find(&q) {
            200 - i as i64
        } else if ns.contains(&q) {
            50
        } else {
            continue;
        };
        scored.push((best + if c.kind == MentionKind::Deployment { 20 } else { 0 }, c));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().take(8).map(|(_, c)| c.clone()).collect()
}

/// A tool call and its result, carried on a system message (`ToolActivity`).
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolActivity {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, rename = "inputJSON")]
    pub input_json: String,
    /// "running" | "ok" | "error"
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    /// "user" | "assistant" | "system"
    pub role: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolActivity>,
    /// A system notice with its own look: "noWatch" (the reply promised to
    /// keep watching but started no watch) or "watchEnded".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// Its actions that "Approve all" already ran, so they can't run twice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ran: Vec<usize>,
}

/// Which "watching" chip the watch list popover hangs from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WatchListAt {
    Header,
    StatusBar,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatHistoryEntry {
    pub id: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub session_id: Option<String>,
    #[serde(default)]
    pub session_by_agent: HashMap<String, String>,
    pub messages: Vec<ChatMessage>,
    /// The cluster "Approve all" is on for in this chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve_all: Option<String>,
}

const EMPTY_TURN_NOTICE: &str = "⚠︎ The assistant finished without replying. Try again, or start a new chat if it keeps happening.";
const THINKING_VERBS: [&str; 5] = ["Thinking", "Investigating", "Reasoning", "Inspecting", "Working"];
const MAX_SESSIONS: usize = 50;
const MAX_MESSAGES: usize = 200;

/// Chat slash commands (`CHAT_COMMANDS`). /help and /clear are handled here;
/// the rest go to the model as the prompt, as in Electron.
const CHAT_COMMANDS: [(&str, Option<&str>, &str); 6] = [
    ("help", None, "Show available commands"),
    ("clear", None, "Clear the visible chat history"),
    ("investigate", None, "Audit cluster health"),
    ("logs", Some("<deployment>"), "Open the Logs tab tailing a deployment"),
    ("restart", Some("<deployment>"), "Rollout-restart a deployment"),
    ("describe", Some("<type> <name>"), "Paste a kubectl describe into chat"),
];

/// The visible ✓/✗ line after an action ran (`visibleSummary`).
fn visible_summary(title: &str, code: i32, stdout: &str, stderr: &str) -> String {
    let clip = |s: &str| {
        let s = s.trim();
        if s.chars().count() > 400 { format!("{}…", s.chars().take(400).collect::<String>()) } else { s.to_string() }
    };
    if code == 0 {
        let body = clip(stdout);
        format!("✓ {title} — {}", if body.is_empty() { "ok".into() } else { body })
    } else {
        format!("✗ {title} failed (exit {code}):\n{}", clip(stderr))
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn new_id() -> String {
    use rand::Rng;
    let mut r = rand::rng();
    format!("{:016x}{:016x}", r.random::<u64>(), r.random::<u64>())
}

fn make_message(role: &str, text: impl Into<String>) -> ChatMessage {
    ChatMessage { id: new_id(), role: role.into(), text: text.into(), thinking: None, thinking_seconds: None, tool: None, notice: None, ran: Vec::new() }
}

fn history_path() -> Option<PathBuf> {
    data_file("gpui-chat-sessions.json")
}

fn load_sessions() -> Vec<ChatHistoryEntry> {
    let Some(p) = history_path() else { return Vec::new() };
    let Ok(raw) = std::fs::read_to_string(p) else { return Vec::new() };
    let mut v: Vec<ChatHistoryEntry> = serde_json::from_str(&raw).unwrap_or_default();
    v.retain(|e| !e.messages.is_empty());
    v.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    v
}

fn save_sessions(list: &[ChatHistoryEntry]) {
    let Some(p) = history_path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string(list) {
        let _ = std::fs::write(p, json);
    }
}

fn derive_title(messages: &[ChatMessage]) -> String {
    let first = messages.iter().find(|m| m.role == "user").map(|m| m.text.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    if first.is_empty() {
        "New conversation".into()
    } else if first.chars().count() > 64 {
        format!("{}…", first.chars().take(64).collect::<String>())
    } else {
        first
    }
}

fn age(ms: u64) -> String {
    let s = now_ms().saturating_sub(ms) / 1000;
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", s / 60),
        3600..86400 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86400),
    }
}

pub struct ChatPane {
    /// The chat on screen, and the ones left that may still be running.
    conv: Conversation,
    others: Vec<Conversation>,
    /// `conv` is briefly one of `others` (`within`): leave the screen alone.
    offscreen: bool,
    /// The last turn's number, across chats.
    last_turn: u64,
    /// The agent turns run on (agents.json `activeAgentId`) and its picker lists.
    active_agent: String,
    agent_models: Vec<String>,
    agent_efforts: Vec<String>,
    /// Every agent with its connection, for the agent section of the model menu.
    agent_list: Vec<(&'static str, &'static str, agents::Connection)>,
    agent_saving: bool,
    /// Per-agent { model, effort } choices, persisted (`rigel.modelConfig.v2`).
    model_configs: HashMap<String, ModelConfig>,
    model_open: bool,
    model_query: Entity<TextInput>,
    /// Chat scope (`rigel.chat.scope`) and the kubeconfig contexts to pick from.
    scope: ScopeSelection,
    scope_open: bool,
    context_names: Vec<String>,
    input: Entity<TextInput>,
    thinking_open: bool,
    context: Option<String>,
    /// The chat-history list (not virtualized; it's short).
    scroll: ScrollHandle,
    /// The transcript: a virtualized list, so only messages on screen render.
    transcript: ListState,
    open_tools: HashSet<String>,
    open_thinking: HashSet<String>,
    /// Per assistant message: action indexes unticked from the batch.
    deselected: HashMap<String, HashSet<usize>>,
    /// SuggestedAlertList: per (message, alert index) the save outcome; and
    /// whether a save is in flight (all buttons wait on it, as in Electron).
    alert_saves: HashMap<(String, usize), Result<(), String>>,
    alert_pending: bool,
    history: Option<Vec<ChatHistoryEntry>>,
    suggestions: Vec<SuggestedPrompt>,
    mentions: Vec<MentionCandidate>,
    mentions_at: Option<Instant>,
    trigger: Option<Trigger>,
    trigger_sel: usize,
    /// The pane's own focus, so Cmd-C reaches it after a click in the transcript.
    focus: gpui::FocusHandle,
    /// SuggestedQuestionList state per (message, question): answered blocks
    /// lock, the option whose form is open, and each option's field inputs.
    q_locked: HashSet<(String, usize)>,
    q_open: HashMap<(String, usize), usize>,
    q_inputs: HashMap<(String, usize, usize), Vec<Entity<TextInput>>>,
    /// Git sources (repo badges for proposeRepoFix) and live PR states by URL.
    git_sources: Vec<crate::gitops::GitSource>,
    pr_status: HashMap<String, Option<(u64, &'static str)>>,
    /// Chat history's "Search title or messages…" filter.
    history_query: Entity<TextInput>,
    /// Watches the assistant handed to the app (`assistant::watch`), across
    /// conversations, saved to gpui-watches.json; and the ones mid-check.
    watches: Vec<Watch>,
    watch_inflight: HashSet<String>,
    open_watch_checks: HashSet<String>,
    /// Where the list of every chat's watches is open as a popover.
    pub watch_list_at: Option<WatchListAt>,
    /// When the list last closed from a click outside it, so the click on
    /// its own chip that caused it doesn't reopen it.
    watch_list_closed: Option<Instant>,
    /// The watch list's filter: 0 all, 1 reminders, 2 watches.
    watch_filter: u8,
    /// The saved chats' titles by id, read when the watch list opens.
    watch_titles: HashMap<String, String>,
}

impl EventEmitter<ChatPaneEvent> for ChatPane {}

impl ChatPane {
    /// chat.focusComposer: put the caret in the composer.
    pub fn focus_composer(&self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let f = self.input.focus_handle(cx);
        window.focus(&f, cx);
    }

    /// `context` is the kubectl context the app is showing; `None` means the
    /// kubeconfig's current context, resolved when a turn starts.
    pub fn new(context: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut i = TextInput::new("Ask Rigel…  (/ for commands, @ to mention a resource)", cx);
            // PaneComposer's textarea: 20px lines, 3 to 14 lines tall.
            i.set_multiline(3, 14);
            i
        });
        cx.subscribe_in(&input, window, |this, _input, ev: &InputEvent, _w, cx| {
            match ev {
                InputEvent::Changed => this.update_trigger(cx),
                InputEvent::Submit => {
                    if this.trigger_len() > 0 {
                        this.pick_trigger(cx);
                    } else {
                        this.handle_send(cx);
                    }
                }
                InputEvent::Up | InputEvent::Down if this.trigger_len() > 0 => {
                    let n = this.trigger_len();
                    this.trigger_sel = if matches!(ev, InputEvent::Up) { (this.trigger_sel + n - 1) % n } else { (this.trigger_sel + 1) % n };
                    cx.notify();
                }
                InputEvent::Cancel => {
                    // Esc closes the typeahead, else interrupts a running turn.
                    if !this.close_trigger(cx) && this.busy() {
                        this.stop(cx);
                    }
                }
                _ => {}
            }
        })
        .detach();
        let mut pane = ChatPane {
            conv: Conversation::new(),
            others: Vec::new(),
            offscreen: false,
            last_turn: 0,
            active_agent: "claude".into(),
            agent_models: bridge::MODELS.iter().map(|(id, _)| id.to_string()).collect(),
            agent_efforts: bridge::EFFORTS.iter().map(|e| e.to_string()).collect(),
            agent_list: Vec::new(),
            agent_saving: false,
            model_configs: load_json("gpui-model-config.json").unwrap_or_default(),
            model_open: false,
            model_query: {
                let q = cx.new(|cx| TextInput::new("Search models…", cx));
                cx.subscribe(&q, |_, _, _: &InputEvent, cx| cx.notify()).detach();
                q
            },
            scope: load_json("gpui-chat-scope.json").unwrap_or_default(),
            scope_open: false,
            context_names: kube::config::Kubeconfig::read().map(|k| k.contexts.into_iter().map(|c| c.name).collect()).unwrap_or_default(),
            input,
            thinking_open: false,
            context,
            scroll: ScrollHandle::new(),
            transcript: {
                let l = ListState::new(0, ListAlignment::Top, px(800.));
                l.set_follow_mode(gpui::FollowMode::Tail);
                l
            },
            open_tools: HashSet::new(),
            open_thinking: HashSet::new(),
            deselected: HashMap::new(),
            alert_saves: HashMap::new(),
            alert_pending: false,
            history: None,
            suggestions: Vec::new(),
            mentions: Vec::new(),
            mentions_at: None,
            trigger: None,
            trigger_sel: 0,
            focus: cx.focus_handle(),
            q_locked: HashSet::new(),
            q_open: HashMap::new(),
            q_inputs: HashMap::new(),
            git_sources: Vec::new(),
            pr_status: HashMap::new(),
            history_query: {
                let q = cx.new(|cx| TextInput::new("Search title or messages…", cx));
                cx.subscribe(&q, |_, _, _: &InputEvent, cx| cx.notify()).detach();
                q
            },
            watches: load_watches(),
            watch_inflight: HashSet::new(),
            open_watch_checks: HashSet::new(),
            watch_list_at: None,
            watch_list_closed: None,
            watch_filter: 0,
            watch_titles: HashMap::new(),
        };
        pane.save_watches();
        // The watch clock: runs due checks, hands ended watches back to the
        // assistant, and repaints the countdowns once a second.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                if this.update(cx, |p, cx| p.tick_watches(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        // A relaunch restores the most recent conversation, like a refresh in Electron.
        if let Some(e) = load_sessions().into_iter().next() {
            pane.conv = Conversation::from_entry(e, &pane.active_agent);
        }
        // Suggestion chips refresh every 30s (useSuggestions' refetchInterval).
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(ctx) = this.update(cx, |p, _| p.context.clone()) else { break };
                let (chips, agent, models) = cx
                    .background_executor()
                    .spawn(async move {
                        let user = agents::read_user_config(ctx.as_deref());
                        let agent = user.agents().active_agent_id;
                        let models = agents::agent_models(&agent);
                        let list: Vec<_> = agents::list_agents().iter().map(|d| (d.id, d.label, agents::agent_connection(d.id, &user))).collect();
                        let sources = crate::gitops::parse_sources(&crate::repo_fix::load_sources(ctx.as_deref().unwrap_or("")));
                        (suggestions::fetch(ctx.as_deref()), agent, (models, list, sources))
                    })
                    .await;
                let (models, list, sources) = models;
                if this.update(cx, |p, cx| {
                    p.git_sources = sources;
                    p.suggestions = chips;
                    p.active_agent = agent;
                    p.agent_models = models.models;
                    p.agent_efforts = models.efforts;
                    p.agent_list = list;
                    cx.notify();
                }).is_err() {
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_secs(30)).await;
            }
        })
        .detach();
        pane
    }

    /// The cluster rail switched or the kubeconfig changed. Like Electron the
    /// conversation stays; the next turn runs against the new context.
    pub fn set_context(&mut self, context: Option<String>, cx: &mut Context<Self>) {
        self.context = context;
        self.context_names = kube::config::Kubeconfig::read().map(|k| k.contexts.into_iter().map(|c| c.name).collect()).unwrap_or_default();
        cx.notify();
    }

    /// The live resources for @-mentions (deployments, pods, nodes).
    pub fn set_mentions(&mut self, mentions: Vec<MentionCandidate>, cx: &mut Context<Self>) {
        self.mentions = mentions;
        self.update_trigger(cx);
    }

    /// Closes the open `/` or `@` menu, keeping the typed text. False when none was open.
    pub fn close_trigger(&mut self, cx: &mut Context<Self>) -> bool {
        if self.trigger.take().is_none() {
            return false;
        }
        self.trigger_sel = 0;
        cx.notify();
        true
    }

    fn trigger_len(&self) -> usize {
        match &self.trigger {
            Some(Trigger::Command(v)) => v.len(),
            Some(Trigger::Mention { items, .. }) => items.len(),
            None => 0,
        }
    }

    /// `computeTrigger` with the caret at the end of the text.
    fn update_trigger(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().to_string();
        let mut next = None;
        if text.starts_with('/') && !text.contains(char::is_whitespace) {
            let items = filter_commands(&text[1..]);
            if !items.is_empty() {
                next = Some(Trigger::Command(items));
            }
        } else if let Some(at) = text.rfind('@') {
            let prev_ok = at == 0 || text[..at].ends_with(char::is_whitespace);
            let frag = &text[at + 1..];
            if prev_ok && !frag.contains(char::is_whitespace) {
                // Ask the app for fresh resources at most every 10s while picking.
                if self.mentions_at.is_none_or(|t| t.elapsed().as_secs() >= 10) {
                    self.mentions_at = Some(Instant::now());
                    cx.emit(ChatPaneEvent::WantMentions);
                }
                let items = filter_mentions(&self.mentions, frag);
                if !items.is_empty() {
                    next = Some(Trigger::Mention { start: at, items });
                }
            }
        }
        if next.is_none() || self.trigger.is_none() {
            self.trigger_sel = 0;
        }
        self.trigger = next;
        self.trigger_sel = self.trigger_sel.min(self.trigger_len().saturating_sub(1));
        cx.notify();
    }

    fn pick_trigger(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().to_string();
        let new_text = match &self.trigger {
            Some(Trigger::Command(items)) => items.get(self.trigger_sel).map(|&i| format!("/{} ", CHAT_COMMANDS[i].0)),
            Some(Trigger::Mention { start, items }) => items.get(self.trigger_sel).map(|c| format!("{}{} ", &text[..*start], c.name)),
            None => None,
        };
        self.trigger = None;
        if let Some(t) = new_text {
            self.input.update(cx, |i, cx| i.set_text(t, cx));
        }
        cx.notify();
    }

    pub fn is_running(&self) -> bool {
        self.busy()
    }

    /// The handoff other panels use ("Investigate", "Ask Rigel"): `new_thread`
    /// starts a new conversation, `fresh_session` keeps the transcript but starts
    /// a new CLI session. `display` is what the bubble shows, when it differs.
    pub fn submit(&mut self, prompt: String, display: Option<String>, new_thread: bool, fresh_session: bool, cx: &mut Context<Self>) {
        if prompt.trim().is_empty() {
            return;
        }
        if new_thread {
            self.reset_conversation(cx);
        }
        self.conv.watch_nudge = 0;
        self.conv.approval.user_spoke();
        self.conv.messages.push(make_message("user", display.unwrap_or_else(|| prompt.clone())));
        let session = if new_thread || fresh_session { None } else { self.conv.session_by_agent.get(&self.active_agent).cloned() };
        self.run(prompt, session, cx);
    }

    /// Send what the user typed (`handleSend`), handling /clear and /help locally.
    fn handle_send(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_string();
        if text.is_empty() || self.not_configured() {
            return;
        }
        self.input.update(cx, |i, cx| i.set_text("", cx));
        if let Some(turn) = self.conv.turn.as_ref().filter(|_| !text.starts_with('/')) {
            // Mid-reply: Claude reads it between steps of this reply; other
            // agents get it as the next turn, once this one ends.
            if self.conv.queued.is_empty() && turn.steer(&text) {
                self.conv.messages.push(make_message("user", text));
                self.follow();
                self.persist();
            } else {
                self.conv.queued.push(text);
            }
            cx.notify();
            return;
        }
        if self.conv.auto.is_some() && !matches!(text.as_str(), "/clear" | "/help" | "/?") {
            // Read before the next approved action runs.
            self.conv.queued.push(text);
            cx.notify();
            return;
        }
        if text == "/clear" {
            self.reset_conversation(cx);
            return;
        }
        if text == "/help" || text == "/?" {
            let lines: Vec<String> = CHAT_COMMANDS
                .iter()
                .map(|(n, arg, d)| format!("- `/{n}{}` — {d}", arg.map(|a| format!(" {a}")).unwrap_or_default()))
                .collect();
            self.conv.messages.push(make_message("system", format!("Available commands:\n{}", lines.join("\n"))));
            self.persist();
            cx.notify();
            return;
        }
        self.submit(text, None, false, false, cx);
    }

    /// After a confirmed batch ran (in order, stopping at the first failure):
    /// a ▶︎ line and a ✓/✗ summary per action, then one `batchFeedback` turn.
    /// `ran` holds (label, exact command, ok, output); `conversation` is the
    /// chat that proposed it.
    pub fn report_batch_result(&mut self, conversation: &str, ran: Vec<(String, String, bool, String)>, skipped: Vec<String>, cx: &mut Context<Self>) {
        self.within_id(conversation, |p| p.batch_result(ran, skipped, cx));
    }

    fn batch_result(&mut self, ran: Vec<(String, String, bool, String)>, skipped: Vec<String>, cx: &mut Context<Self>) {
        let mut runs = Vec::new();
        for (label, command, ok, output) in ran {
            self.conv.messages.push(make_message("system", format!("▶︎ {command}")));
            let (stdout, stderr) = if ok { (output, String::new()) } else { (String::new(), output) };
            let code = if ok { 0 } else { 1 };
            self.conv.messages.push(make_message("system", visible_summary(&label, code, &stdout, &stderr)));
            runs.push(blocks::BatchRun { command, code, stdout, stderr });
        }
        let feedback = blocks::batch_feedback(&runs, &skipped);
        let session = self.conv.session_by_agent.get(&self.active_agent).cloned();
        self.conv.approval.user_spoke();
        if !self.busy() {
            self.run(feedback, session, cx);
        } else {
            self.persist();
            cx.notify();
        }
    }

    /// Show how a confirmed action went in the chat that proposed it, and feed
    /// it back to the same session (`visibleSummary` + `chatFeedback`).
    #[allow(clippy::too_many_arguments)]
    pub fn report_action_result(&mut self, conversation: &str, label: &str, command: &str, code: i32, stdout: &str, stderr: &str, cx: &mut Context<Self>) {
        self.within_id(conversation, |p| p.action_result(label, command, code, stdout, stderr, cx));
    }

    fn action_result(&mut self, label: &str, command: &str, code: i32, stdout: &str, stderr: &str, cx: &mut Context<Self>) {
        let text = visible_summary(label, code, stdout, stderr);
        self.conv.messages.push(make_message("system", text));
        let feedback = blocks::action_feedback(command, code, stdout, stderr);
        self.conv.approval.user_spoke();
        if !self.busy() {
            let session = self.conv.session_by_agent.get(&self.active_agent).cloned();
            self.run(feedback, session, cx);
        } else {
            self.persist();
            cx.notify();
        }
    }

    fn persist(&mut self) {
        if self.conv.messages.is_empty() {
            return;
        }
        let start = self.conv.messages.len().saturating_sub(MAX_MESSAGES);
        let entry = ChatHistoryEntry {
            id: self.conv.conversation_id.clone(),
            title: derive_title(&self.conv.messages),
            created_at: self.conv.created_at,
            updated_at: now_ms(),
            session_id: self.conv.session_by_agent.get(&self.active_agent).cloned(),
            session_by_agent: self.conv.session_by_agent.clone(),
            messages: self.conv.messages[start..].to_vec(),
            approve_all: self.conv.approval.cluster.clone(),
        };
        let mut list: Vec<ChatHistoryEntry> = load_sessions().into_iter().filter(|e| e.id != entry.id).collect();
        list.insert(0, entry);
        list.truncate(MAX_SESSIONS);
        save_sessions(&list);
        if self.history.is_some() {
            self.history = Some(list);
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let mut unsent = Vec::new();
        if self.stop_auto() {
            // kubectl can't be called back: the running action finishes and is shown.
            let queued = std::mem::take(&mut self.conv.queued);
            self.return_unsent(queued, cx);
            cx.notify();
            return;
        }
        if let Some(t) = self.conv.turn.take() {
            t.stop();
            unsent = t.take_unanswered();
        }
        self.conv.generation = 0;
        self.conv.started = None;
        self.conv.live_thinking.clear();
        self.conv.messages.push(make_message("system", "⏹ Stopped by user."));
        unsent.append(&mut self.conv.queued);
        self.return_unsent(unsent, cx);
        self.sync_placeholder(cx);
        self.persist();
        cx.notify();
    }

    /// Messages that never reached the agent go back in the composer, ahead
    /// of anything typed since, so nothing the user wrote is lost.
    fn return_unsent(&mut self, unsent: Vec<String>, cx: &mut Context<Self>) {
        if unsent.is_empty() {
            return;
        }
        let n = unsent.len();
        if self.offscreen {
            self.conv.unsent.extend(unsent);
        } else {
            self.fill_composer(unsent, cx);
        }
        let what = if n == 1 { "Your message wasn't sent, so it's back in the box below.".to_string() } else { format!("Your {n} messages weren't sent, so they're back in the box below.") };
        self.conv.messages.push(make_message("system", what));
    }

    /// Put `texts` in the composer, ahead of what is typed there.
    fn fill_composer(&self, texts: Vec<String>, cx: &mut Context<Self>) {
        if texts.is_empty() {
            return;
        }
        let typed = self.input.read(cx).text().trim().to_string();
        let text = texts.into_iter().chain((!typed.is_empty()).then_some(typed)).collect::<Vec<_>>().join("\n\n");
        self.input.update(cx, |i, cx| i.set_text(text, cx));
    }

    /// Once a reply ends: send what was queued during it as one turn, or
    /// hand it back to the composer if the reply failed.
    fn after_turn(&mut self, failed: bool, cx: &mut Context<Self>) {
        let queued = std::mem::take(&mut self.conv.queued);
        if failed || self.not_configured() {
            self.return_unsent(queued, cx);
            self.persist();
        } else if !queued.is_empty() {
            for q in &queued {
                self.conv.messages.push(make_message("user", q.clone()));
            }
            self.conv.watch_nudge = 0;
            let session = self.conv.session_by_agent.get(&self.active_agent).cloned();
            self.conv.approval.user_spoke();
            self.run(queued.join("\n\n"), session, cx);
            return;
        } else {
            self.start_auto(cx);
        }
        self.sync_placeholder(cx);
    }

    /// The composer says what Send does while a reply runs.
    fn sync_placeholder(&self, cx: &mut Context<Self>) {
        if self.offscreen {
            return;
        }
        let p = match &self.conv.turn {
            None if self.conv.auto.is_some() => "Queue a message; it's read before the next step…",
            None => "Ask Rigel…  (/ for commands, @ to mention a resource)",
            Some(_) if self.active_agent == "claude" => "Add to this reply… (read between steps)",
            Some(_) => "Queue a message for when this reply ends…",
        };
        self.input.update(cx, |i, cx| {
            i.set_placeholder(p);
            cx.notify();
        });
    }

    fn run(&mut self, prompt: String, session_id: Option<String>, cx: &mut Context<Self>) {
        let context = self.context.clone().or_else(|| kube::config::Kubeconfig::read().ok().and_then(|k| k.current_context));
        let resolved = self.model_config();
        let read_contexts = resolve_read_contexts(&self.scope, context.as_deref(), &self.context_names);
        let opts = TurnOpts {
            context,
            session_id,
            model: resolved.as_ref().map(|c| c.model.clone()),
            effort: resolved.and_then(|c| c.effort),
            read_contexts,
            ssh_hosts: crate::actions::ssh::enabled_hosts(),
            conversation: Some(self.conv.conversation_id.clone()),
            approve_all: self.approving(),
        };
        let (tx, mut rx) = unbounded::<AgentEvent>();
        // A new turn: anything still arriving from an earlier one is stale.
        self.last_turn += 1;
        self.conv.generation = self.last_turn;
        self.conv.turn_agent = self.active_agent.clone();
        self.conv.turn_start = self.conv.messages.len();
        self.conv.approval.turn_cluster = Some(self.cluster());
        self.conv.turn = Some(bridge::start(prompt, opts, tx));
        self.sync_placeholder(cx);
        self.conv.started = Some(Instant::now());
        self.conv.live_thinking.clear();
        if !self.offscreen {
            self.history = None;
        }
        self.follow();
        self.persist();
        let generation = self.conv.generation;
        // Tick the elapsed time and the rotating verb while the turn runs.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                let running = this.update(cx, |pane, cx| {
                    cx.notify();
                    pane.conversations().any(|c| c.turn.is_some() && c.generation == generation)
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
                    pane.within(
                        |c| c.generation == generation,
                        |pane| {
                            let mut failed = false;
                            for e in batch {
                                failed = matches!(e, AgentEvent::Error(_));
                                pane.apply(e);
                            }
                            if pane.conv.turn.is_none() {
                                pane.after_turn(failed, cx);
                            }
                            pane.follow();
                            cx.notify();
                        },
                    );
                });
                if alive.is_err() {
                    return;
                }
            }
            // The channel closed without Done or Error: the agent's thread died
            // (a panic). Say so instead of spinning forever.
            let _ = this.update(cx, |pane, cx| {
                pane.within(
                    |c| c.turn.is_some() && c.generation == generation,
                    |pane| {
                        pane.apply(AgentEvent::Error("The assistant stopped unexpectedly before replying. Send your message again.".into()));
                        pane.after_turn(true, cx);
                        cx.notify();
                    },
                );
            });
        })
        .detach();
        cx.notify();
    }

    fn apply(&mut self, e: AgentEvent) {
        match e {
            AgentEvent::Session(id) => {
                self.conv.session_by_agent.insert(self.conv.turn_agent.clone(), id);
            }
            AgentEvent::Thinking(text) => self.conv.live_thinking.push_str(&text),
            AgentEvent::Text(delta) => match self.conv.messages.last_mut() {
                Some(last) if last.role == "assistant" => {
                    if !last.text.is_empty() && !delta.is_empty() {
                        last.text.push_str("\n\n");
                    }
                    last.text.push_str(&delta);
                }
                _ => self.conv.messages.push(make_message("assistant", delta)),
            },
            AgentEvent::Tool { id, name, command, description, input } => {
                let mut m = make_message("system", "");
                m.tool = Some(ToolActivity { id, name, command, description, input_json: input, status: "running".into(), output: None });
                self.conv.messages.push(m);
            }
            AgentEvent::ToolResult { id, error, output } => {
                for m in &mut self.conv.messages {
                    if let Some(t) = m.tool.as_mut().filter(|t| t.id == id) {
                        // A denial's own reason (e.g. the hook's "use rigel
                        // watch") beats the generic one the turn's end repeats.
                        if t.status == "error" && t.output.is_some() {
                            continue;
                        }
                        t.status = if error { "error".into() } else { "ok".into() };
                        t.output = Some(output.clone());
                    }
                }
            }
            AgentEvent::Done => {
                let secs = self.conv.started.map_or(0, |s| (s.elapsed().as_millis() as f64 / 1000.0).round() as u64);
                if !self.conv.live_thinking.trim().is_empty() {
                    if let Some(last) = self.conv.messages.last_mut().filter(|m| m.role == "assistant") {
                        last.thinking = Some(std::mem::take(&mut self.conv.live_thinking));
                        last.thinking_seconds = Some(secs);
                    }
                }
                if self.conv.messages.last().is_some_and(|m| m.role == "user") {
                    self.conv.messages.push(make_message("system", EMPTY_TURN_NOTICE));
                }
                if let Some(t) = &self.conv.turn {
                    let mut unsent = t.take_unanswered();
                    unsent.append(&mut self.conv.queued);
                    self.conv.queued = unsent;
                }
                self.start_turn_watches();
                self.finish();
            }
            AgentEvent::Error(text) => {
                // Messages handed in mid-reply that it never got to.
                if let Some(t) = &self.conv.turn {
                    let mut unsent = t.take_unanswered();
                    unsent.append(&mut self.conv.queued);
                    self.conv.queued = unsent;
                }
                self.conv.messages.push(make_message("system", format!("⚠︎ {text}")));
                self.start_turn_watches();
                self.finish();
            }
        }
    }

    fn finish(&mut self) {
        self.conv.turn = None;
        self.conv.started = None;
        self.conv.live_thinking.clear();
        self.conv.unread = self.offscreen;
        self.persist();
    }

    /// "Copy conversation" (`transcript`): role-labeled, action blocks hidden.
    fn transcript(&self) -> String {
        self.conv.messages
            .iter()
            .filter(|m| m.tool.is_none())
            .map(|m| match m.role.as_str() {
                "user" => format!("You: {}", m.text),
                "assistant" => format!("Rigel: {}", blocks::parse(&m.text).display),
                _ => format!("System: {}", m.text),
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// The active agent's selection (`resolveModelConfig`): the stored choice
    /// while the agent still offers it, else Claude's default, else the first.
    fn model_config(&self) -> Option<ModelConfig> {
        resolve_model_config(&self.active_agent, self.model_configs.get(&self.active_agent), &self.agent_models, &self.agent_efforts)
    }

    fn set_model_config(&mut self, c: ModelConfig, cx: &mut Context<Self>) {
        self.model_configs.insert(self.active_agent.clone(), c);
        save_json("gpui-model-config.json", &self.model_configs);
        cx.notify();
    }

    /// Switch the active agent (`setActiveAgent`, saved to the cluster's
    /// rigel-user-config like Electron's Settings), then load its models.
    fn switch_agent(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if id == self.active_agent || self.agent_saving {
            return;
        }
        self.agent_saving = true;
        cx.notify();
        let ctx = self.context.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { agents::set_active_agent(ctx.as_deref(), id).map(|_| agents::agent_models(id)) })
                .await;
            let _ = this.update(cx, |p, cx| {
                p.agent_saving = false;
                match res {
                    Ok(m) => {
                        p.active_agent = id.to_string();
                        p.agent_models = m.models;
                        p.agent_efforts = m.efforts;
                    }
                    Err(e) => p.conv.messages.push(make_message("system", format!("⚠︎ Couldn't switch the agent: {e}"))),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `notConfigured`: the active agent isn't connected (or not known yet).
    fn not_configured(&self) -> bool {
        !self.agent_list.iter().any(|(id, _, c)| *id == self.active_agent && *c == agents::Connection::Connected)
    }

    /// Is the active agent connected? None until the agents have been looked up.
    pub fn agent_ready(&self) -> Option<bool> {
        (!self.agent_list.is_empty()).then(|| !self.not_configured())
    }

    /// Before a frame: field inputs for open question forms, and a PR status
    /// fetch for each pull-request URL not seen yet (`usePrStatus`).
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut wanted: Vec<(String, usize, usize, Vec<blocks::QuestionField>)> = Vec::new();
        let mut urls: Vec<String> = Vec::new();
        for m in &self.conv.messages {
            if let Some(u) = pr_url_from_text(&m.text) {
                urls.push(u);
            }
            if m.role != "assistant" {
                continue;
            }
            for (qi, q) in blocks::parse(&m.text).questions.iter().enumerate() {
                let lone = q.options.len() == 1 && !q.options[0].fields.is_empty();
                for (oi, o) in q.options.iter().enumerate() {
                    let open = lone || self.q_open.get(&(m.id.clone(), qi)) == Some(&oi);
                    if open && !o.fields.is_empty() && !self.q_inputs.contains_key(&(m.id.clone(), qi, oi)) {
                        wanted.push((m.id.clone(), qi, oi, o.fields.clone()));
                    }
                }
            }
        }
        for (mid, qi, oi, fields) in wanted {
            let inputs: Vec<Entity<TextInput>> = fields
                .iter()
                .map(|f| {
                    let input = cx.new(|cx| TextInput::new(f.placeholder.clone().unwrap_or_default(), cx));
                    let key = (mid.clone(), qi, oi);
                    cx.subscribe_in(&input, window, move |this, _, ev: &InputEvent, _, cx| match ev {
                        InputEvent::Submit => this.submit_question(&key, cx),
                        _ => cx.notify(),
                    })
                    .detach();
                    input
                })
                .collect();
            self.q_inputs.insert((mid, qi, oi), inputs);
        }
        let context = self.context.clone().unwrap_or_default();
        for url in urls {
            if self.pr_status.contains_key(&url) {
                continue;
            }
            self.pr_status.insert(url.clone(), None);
            let ctx = context.clone();
            cx.spawn(async move |this, cx| {
                let u = url.clone();
                let st = cx.background_spawn(async move { crate::repo_fix::pr_status(&ctx, &u) }).await;
                let _ = this.update(cx, |p, cx| {
                    p.pr_status.insert(url, st);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// `QuestionForm` submit: every required field filled, then the answer is
    /// sent and the block locks.
    fn submit_question(&mut self, key: &(String, usize, usize), cx: &mut Context<Self>) {
        let (mid, qi, oi) = key;
        if self.busy() || self.q_locked.contains(&(mid.clone(), *qi)) {
            return;
        }
        let Some(m) = self.conv.messages.iter().find(|m| &m.id == mid) else { return };
        let Some(q) = blocks::parse(&m.text).questions.into_iter().nth(*qi) else { return };
        let Some(option) = q.options.get(*oi).cloned() else { return };
        let values: Vec<(String, String)> = match self.q_inputs.get(key) {
            Some(inputs) => option.fields.iter().zip(inputs).map(|(f, i)| (f.name.clone(), i.read(cx).text().to_string())).collect(),
            None => Vec::new(),
        };
        if !form_complete(&option.fields, &values) {
            return;
        }
        self.q_locked.insert((mid.clone(), *qi));
        self.submit(blocks::question_answer(&q.question, &option, &values), None, false, false, cx);
    }

    fn set_scope(&mut self, scope: ScopeSelection, cx: &mut Context<Self>) {
        self.scope = scope;
        save_json("gpui-chat-scope.json", &self.scope);
        cx.notify();
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct ModelConfig {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

pub fn resolve_model_config(agent: &str, stored: Option<&ModelConfig>, models: &[String], efforts: &[String]) -> Option<ModelConfig> {
    const DEFAULT_MODEL: &str = "claude-opus-5-6";
    const DEFAULT_EFFORT: &str = "high";
    let first = models.first()?;
    let model = match stored {
        Some(s) if models.contains(&s.model) => s.model.clone(),
        _ if agent == "claude" && models.iter().any(|m| m == DEFAULT_MODEL) => DEFAULT_MODEL.into(),
        _ => first.clone(),
    };
    if efforts.is_empty() {
        return Some(ModelConfig { model, effort: None });
    }
    let effort = match stored.and_then(|s| s.effort.clone()) {
        Some(e) if efforts.contains(&e) => e,
        _ if efforts.iter().any(|e| e == DEFAULT_EFFORT) => DEFAULT_EFFORT.into(),
        _ => efforts[0].clone(),
    };
    Some(ModelConfig { model, effort: Some(effort) })
}

/// "Opus 5.6" for a known Claude id; the raw id otherwise (`modelName`).
fn model_name(agent: &str, model: &str) -> String {
    if agent == "claude" {
        if let Some((_, n)) = MODELS.iter().find(|(id, _)| *id == model) {
            return n.to_string();
        }
    }
    model.to_string()
}

/// `effortName`.
fn effort_name(effort: &str) -> String {
    match effort {
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "max" => "Max",
        other => other,
    }
    .to_string()
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug, Default)]
pub struct ScopeSelection {
    /// "active" | "all" | "pick"
    #[serde(default = "active_mode")]
    pub mode: String,
    #[serde(default)]
    pub picked: Vec<String>,
}

fn active_mode() -> String {
    "active".into()
}

/// `scopeLabel`.
fn scope_label(s: &ScopeSelection) -> String {
    match s.mode.as_str() {
        "all" => "All clusters".into(),
        "pick" if s.picked.is_empty() => "Pick clusters".into(),
        "pick" => format!("{} cluster{}", s.picked.len(), if s.picked.len() == 1 { "" } else { "s" }),
        _ => "Active cluster".into(),
    }
}

/// `scopeToWire` + `resolveReadContexts`: the active-first, deduped contexts the
/// model may read; a pick that resolves to nothing falls back to the active one.
pub fn resolve_read_contexts(scope: &ScopeSelection, active: Option<&str>, all: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push = |c: &str, out: &mut Vec<String>| {
        if !out.iter().any(|x| x == c) {
            out.push(c.to_string());
        }
    };
    match scope.mode.as_str() {
        "all" => {
            if let Some(a) = active {
                push(a, &mut out);
            }
            for c in all {
                push(c, &mut out);
            }
        }
        "pick" if !scope.picked.is_empty() => {
            let real: Vec<&String> = scope.picked.iter().filter(|c| all.contains(c)).collect();
            if real.is_empty() {
                if let Some(a) = active {
                    push(a, &mut out);
                }
            } else {
                if let Some(a) = active.filter(|a| real.iter().any(|c| c == a)) {
                    push(a, &mut out);
                }
                for c in real {
                    push(c, &mut out);
                }
            }
        }
        _ => {
            if let Some(a) = active {
                push(a, &mut out);
            }
        }
    }
    out
}

// ── rendering ──────────────────────────────────────────────────────────────

impl Render for ChatPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare(window, cx);
        ORDER.with(|o| o.set(0));
        let running = self.busy();
        let not_configured = self.not_configured();
        // The transcript is a virtualized list: only messages on screen are
        // built each frame. Every message is remeasured (cheap: only visible
        // ones lay out) since streaming text and action states change heights.
        let empty = self.history.is_none() && not_configured && self.conv.messages.is_empty();
        let count = self.conv.messages.len() + empty as usize;
        if self.transcript.item_count() != count {
            self.transcript.reset(count);
            self.follow();
        } else {
            self.transcript.remeasure_items(0..count);
        }
        let body = if let Some(list) = &self.history {
            div().id("chat-scroll").flex().flex_col().size_full().overflow_y_scroll().track_scroll(&self.scroll).px(px(14.)).py(px(12.)).child(self.render_history(list, cx)).into_any_element()
        } else {
            list(self.transcript.clone(), cx.processor(move |this: &mut Self, ix: usize, _w, cx| this.render_transcript_item(ix, empty, count, cx))).size_full().into_any_element()
        };
        // MessageScroller.Button: "Jump to newest" once scrolled up from the end.
        let scrolled_up = self.history.is_none() && count > 0 && !self.transcript.is_following_tail();
        let transcript = div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, window, cx| {
                // A click in the transcript (to select text) gives Cmd-C a path here.
                if !this.focus.contains_focused(window, cx) {
                    window.focus(&this.focus, cx);
                }
            }))
            .child(body)
            .when(scrolled_up, |d| {
                d.child(
                    div().absolute().bottom(px(12.)).left_0().right_0().flex().justify_center().child(
                        div()
                            .id("chat-jump")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(28.))
                            .rounded_full()
                            .border_1()
                            .border_color(t::border_strong())
                            .bg(t::elevated())
                            .shadow(crate::theme::popover_shadow())
                            .cursor_pointer()
                            .hover(|s| s.bg(t::selected()))
                            .child(icon("arrow-down", 16., t::fg()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.transcript.set_follow_mode(gpui::FollowMode::Tail);
                                cx.notify();
                            })),
                    ),
                )
            });

        div()
            .id("chat-pane")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .bg(t::elevated())
            .child(self.render_header(cx))
            .child(transcript)
            .when(self.conv.turn.is_some(), |d| d.child(self.render_thinking_pane(cx)))
            .children(self.render_auto())
            .when(!self.conv.queued.is_empty(), |d| d.child(self.render_queued(cx)))
            .when(!running && !self.suggestions.is_empty() && self.trigger.is_none(), |d| d.child(self.render_chips(cx)))
            .when(self.trigger.is_some(), |d| d.child(self.render_trigger(cx)))
            .child(self.render_composer(running, not_configured, cx))
    }
}

impl ChatPane {
    /// One transcript row: the empty state, or a message with its repo badges,
    /// padded so the list reads like the old 12px-gap column.
    fn render_transcript_item(&mut self, ix: usize, empty: bool, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = div().px(px(14.)).pt(px(12.)).when(ix + 1 == count, |d| d.pb(px(12.)));
        if empty {
            return row.child(empty_state(cx)).into_any_element();
        }
        let Some(m) = self.conv.messages.get(ix) else { return div().into_any_element() };
        let running = self.busy();
        let last_assistant = self.conv.messages.iter().rposition(|m| m.role == "assistant");
        let mi = ix;
        let parsed = (m.role == "assistant").then(|| blocks::parse(&m.text));
        let msg = match m.role.as_str() {
            "user" => user_bubble(&m.id, &m.text),
            "assistant" => self.render_assistant(mi, m, parsed.as_ref().unwrap(), running && Some(mi) == last_assistant, cx),
            _ => match &m.tool {
                Some(tool) => self.tool_card(tool, cx),
                None if m.notice.as_deref() == Some("noWatch") => self.no_watch_notice(m),
                None => system_line(&m.id, &m.text),
            },
        };
        let actions = parsed.as_ref().map(|p| p.actions.as_slice()).unwrap_or(&[]);
        let badges = collect_repo_badges(actions, &m.text, &self.git_sources);
        row.child(if badges.is_empty() {
            msg
        } else {
            // Under the reply's text, not its avatar (24px and an 8px gap).
            div().flex().flex_col().gap(px(8.)).child(msg).child(div().when(parsed.is_some(), |d| d.pl(px(32.))).child(self.badge_row(mi, &badges))).into_any_element()
        })
        .into_any_element()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let session = self.conv.session_by_agent.get(&self.active_agent).map(|s| s.chars().take(8).collect::<String>());
        let others = self.others_chip(cx);
        let watching = self.watch_header_chip(cx);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(42.))
            .px(px(14.))
            .border_b_1()
            .border_color(t::border())
            .child(crate::rigel_mark::rigel_mark(18., t::fg()))
            // The title gives way to the chips, so the buttons always fit.
            .when(others.is_none() || watching.is_none(), |d| d.child(sans(12.).min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child("Rigel assistant")))
            .children(session.filter(|_| others.is_none()).map(|s| mono(10.).text_color(t::fg3()).child(s)))
            .child(div().flex_1())
            .children(others)
            .children(watching)
            .child(icon_button("chat-copy", "copy", 22., t::fg2()).on_click(cx.listener(|this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(this.transcript()));
            })))
            .child(icon_button("chat-new", "square-pen", 22., t::accent()).on_click(cx.listener(|this, _, _, cx| this.reset_conversation(cx))))
            .child(icon_button("chat-history", "history", 22., if self.history.is_some() { t::accent() } else { t::fg2() }).on_click(cx.listener(|this, _, window, cx| this.toggle_history(window, cx))))
            .child(icon_button("chat-settings", "settings", 22., t::fg2()).on_click(cx.listener(|_, _, _, cx| cx.emit(ChatPaneEvent::OpenSettings(true)))))
            .child(icon_button("chat-close", "x", 22., t::fg2()).on_click(cx.listener(|_, _, _, cx| cx.emit(ChatPaneEvent::Close))))
            .into_any_element()
    }

    fn toggle_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history = if self.history.is_some() { None } else { Some(load_sessions()) };
        if self.history.is_some() {
            self.history_query.update(cx, |i, cx| i.set_text("", cx));
            let f = self.history_query.focus_handle(cx);
            window.focus(&f, cx);
        }
        cx.notify();
    }

    fn render_history(&self, list: &[ChatHistoryEntry], cx: &mut Context<Self>) -> AnyElement {
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(sans(10.).font_weight(FontWeight::BOLD).text_color(t::fg3()).pb(px(4.)).child(format!("CHAT HISTORY · {}", list.len())))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .mb(px(4.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.4))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border())
                    .child(icon("search", 13., t::fg3()))
                    .child(div().flex_1().font_family(MONO).text_size(px(12.)).child(self.history_query.clone())),
            );
        // ChatHistorySheet's filter: the title or any message contains the query.
        let q = self.history_query.read(cx).text().trim().to_lowercase();
        let shown: Vec<(usize, &ChatHistoryEntry)> = list.iter().enumerate().filter(|(_, e)| q.is_empty() || e.title.to_lowercase().contains(&q) || e.messages.iter().any(|m| m.text.to_lowercase().contains(&q))).collect();
        if shown.is_empty() {
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .py(px(24.))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(if list.is_empty() { "No saved chats yet" } else { "No matches" }))
                    .child(sans(12.).text_color(t::fg3()).child(if list.is_empty() { "Conversations are saved once you send a message." } else { "Try a different search." })),
            );
        }
        for (i, e) in shown {
            let id = e.id.clone();
            let open = e.id.clone();
            let current = e.id == self.conv.conversation_id;
            col = col.child(
                div()
                    .id(("hist", i))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(current, |d| d.bg(t::white_a(0x0d)))
                    .hover(|s| s.bg(t::hover()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(sans(12.).text_color(t::fg()).overflow_hidden().text_ellipsis().whitespace_nowrap().child(e.title.clone()))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .children(self.history_status(&e.id))
                                    .child(sans(11.).text_color(t::fg3()).child(format!("{} · {} messages", age(e.updated_at), e.messages.len()))),
                            ),
                    )
                    .child(icon_button(("hist-del", i), "trash-2", 22., t::fg3()).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.delete_conversation(&id, cx);
                    })))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_by_id(&open, cx))),
            );
        }
        col.into_any_element()
    }

    fn render_assistant(&self, mi: usize, m: &ChatMessage, parsed: &blocks::Parsed, streaming: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col().gap(px(8.)).min_w(px(0.));
        if let (Some(thinking), Some(secs)) = (&m.thinking, m.thinking_seconds) {
            let open = self.open_thinking.contains(&m.id);
            let id = m.id.clone();
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        sans(11.)
                            .id(("think", mi))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_color(t::fg3())
                            .cursor_pointer()
                            .child(icon(if open { "chevron-down" } else { "chevron-right" }, 12., t::fg3()))
                            .child(format!("Thought for {secs}s"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.open_thinking.remove(&id) {
                                    this.open_thinking.insert(id.clone());
                                }
                                cx.notify();
                            })),
                    )
                    .when(open, |d| d.child(sans(12.).text_color(t::fg3()).line_height(px(18.)).pl(px(18.)).child(thinking.clone()))),
            );
        }
        if !parsed.display.is_empty() {
            col = col.child(markdown(&m.id, &parsed.display));
        }
        if !parsed.actions.is_empty() {
            col = col.child(self.action_list(mi, &m.id, &parsed.actions, streaming, cx));
        }
        if !parsed.questions.is_empty() {
            let mut qs = div().flex().flex_col().gap(px(12.)).mt(px(4.));
            for (qi, q) in parsed.questions.iter().enumerate() {
                qs = qs.child(self.question_card(&m.id, mi, qi, q, streaming, cx));
            }
            col = col.child(qs);
        }
        if !parsed.alerts.is_empty() {
            col = col.child(self.alert_list(&m.id, &parsed.alerts, cx));
        }
        for (i, w) in parsed.watches.iter().enumerate() {
            // A running watch shows in the Watching row above the composer.
            let id = format!("{}#{i}", m.id);
            if !self.watches.iter().any(|x| x.id == id && x.running()) {
                col = col.child(self.watch_card(&m.id, i, w, streaming, cx));
            }
        }
        // MessageAvatar: the Rigel mark in an accent-tinted circle beside each reply.
        let avatar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(24.))
            .mt(px(2.))
            .rounded_full()
            .bg(t::accent().alpha(0.15))
            .border_1()
            .border_color(t::accent().alpha(0.3))
            .child(crate::rigel_mark::rigel_mark(14., t::fg()));
        div().flex().items_start().gap(px(8.)).child(avatar).child(col.flex_1()).into_any_element()
    }

    /// `SuggestedAlertList`: one "Create alert" button per ```alert block; a
    /// click saves the rule into the agent's `alertRules` (saveAlert).
    fn alert_list(&self, msg_id: &str, alerts: &[blocks::SuggestedAlert], cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().gap(px(4.)).mt(px(4.));
        for (i, a) in alerts.iter().enumerate() {
            let key = (msg_id.to_string(), i);
            let state = self.alert_saves.get(&key);
            let saved = matches!(state, Some(Ok(())));
            let (color, bg, border) = if saved { (t::ok(), t::ok_a(0x26), t::ok_a(0x66)) } else { (t::accent(), t::accent_dim(), crate::theme::accent_a(0x66)) };
            let pending = self.alert_pending;
            let raw = a.raw.clone();
            let mut btn = sans(12.)
                .id(SharedString::from(format!("alert-{msg_id}-{i}")))
                .flex()
                .items_center()
                .gap(px(6.))
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(4.8))
                .border_1()
                .border_color(border)
                .bg(bg)
                .text_color(color)
                .font_weight(FontWeight::SEMIBOLD)
                .when(pending && !saved, |d| d.opacity(0.6))
                .child(icon(if saved { "check" } else { "bell" }, 11., color))
                .child(div().flex_1().child(if saved { format!("Saved: {}", a.label) } else { a.label.clone() }));
            if !saved && !pending {
                btn = btn.cursor_pointer().hover(|s| s.bg(crate::theme::accent_a(0x38))).on_click(cx.listener(move |this, _, _, cx| {
                    if this.alert_pending {
                        return;
                    }
                    this.alert_pending = true;
                    this.alert_saves.remove(&key);
                    let (ctx, raw, key) = (this.context.clone().unwrap_or_default(), raw.clone(), key.clone());
                    cx.spawn(async move |this, cx| {
                        let r = cx.background_spawn(async move { crate::channels::save_alert(&ctx, &crate::channels::assistant_namespace(&ctx), &raw) }).await;
                        let _ = this.update(cx, |this, cx| {
                            this.alert_pending = false;
                            this.alert_saves.insert(key, r);
                            cx.notify();
                        });
                    })
                    .detach();
                    cx.notify();
                }));
            }
            list = list.child(btn);
            if let Some(Err(e)) = state {
                list = list.child(sans(11.).pl(px(4.)).mt(px(-2.)).text_color(t::bad()).child(e.clone()));
            }
        }
        list.into_any_element()
    }

    /// `SuggestedActionList`: the buttons, plus batch checkboxes and
    /// All / None / Run selected (N) when two or more are batchable.
    fn action_list(&self, mi: usize, msg_id: &str, actions: &[SuggestedAction], streaming: bool, cx: &mut Context<Self>) -> AnyElement {
        let ran: &[usize] = self.conv.messages.get(mi).map_or(&[], |m| &m.ran);
        let batchable: Vec<usize> = actions.iter().enumerate().filter(|(i, a)| a.batchable() && !ran.contains(i)).map(|(i, _)| i).collect();
        let show_batch = batchable.len() >= 2;
        let off = self.deselected.get(msg_id).cloned().unwrap_or_default();
        let selected: Vec<usize> = batchable.iter().copied().filter(|i| !off.contains(i)).collect();
        let mut list = div().flex().flex_col().gap(px(4.)).mt(px(4.));
        for (ai, a) in actions.iter().enumerate() {
            if ran.contains(&ai) {
                list = list.child(approve::ran_row(&a.label));
                continue;
            }
            let mut row = div().flex().items_center().gap(px(6.));
            if show_batch && a.batchable() {
                let on = !off.contains(&ai);
                let color = if a.destructive() { t::bad() } else { t::accent() };
                let id = msg_id.to_string();
                row = row.child(
                    div()
                        .id(("batch-tick", mi * 100 + ai))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(16.))
                        .rounded(px(4.8))
                        .border_1()
                        .border_color(with_alpha(color, 0x66))
                        .when(on, |d| d.bg(with_alpha(color, 0x26)).child(icon("circle-check", 11., color)))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let set = this.deselected.entry(id.clone()).or_default();
                            if !set.remove(&ai) {
                                set.insert(ai);
                            }
                            cx.notify();
                        })),
                );
            }
            list = list.child(row.child(div().flex_1().min_w_0().child(self.action_button(mi, ai, a, streaming, cx))));
            list = list.children(self.waits_note(a));
        }
        if show_batch {
            let mini = |id: &'static str, label: String, disabled: bool| {
                sans(11.)
                    .id((id, mi))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(4.8))
                    .border_1()
                    .border_color(t::border_strong())
                    .text_color(if disabled { t::fg3() } else { t::fg2() })
                    .when(!disabled, |d| d.cursor_pointer().hover(|s| s.bg(t::hover())))
                    .child(label)
            };
            let all_on = selected.len() == batchable.len();
            let (id_all, id_none) = (msg_id.to_string(), msg_id.to_string());
            let batch_actions: Vec<SuggestedAction> = selected.iter().map(|&i| actions[i].clone()).collect();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .mt(px(2.))
                    .child(mini("batch-all", "All".into(), all_on).on_click(cx.listener(move |this, _, _, cx| {
                        this.deselected.remove(&id_all);
                        cx.notify();
                    })))
                    .child({
                        let all: HashSet<usize> = batchable.iter().copied().collect();
                        mini("batch-none", "None".into(), selected.is_empty()).on_click(cx.listener(move |this, _, _, cx| {
                            this.deselected.insert(id_none.clone(), all.clone());
                            cx.notify();
                        }))
                    })
                    .child(
                        sans(12.)
                            .id(("batch-run", mi))
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(4.8))
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(with_alpha(t::accent(), if selected.is_empty() || streaming { 0x10 } else { 0x26 }))
                            .border_1()
                            .border_color(with_alpha(t::accent(), 0x66))
                            .text_color(t::accent())
                            .when(!selected.is_empty() && !streaming, |d| d.cursor_pointer().hover(|s| s.bg(with_alpha(t::accent(), 0x38))))
                            .child(format!("Run selected ({})", selected.len()))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                if !batch_actions.is_empty() && !streaming {
                                    cx.emit(ChatPaneEvent::RunBatch(batch_actions.clone()));
                                }
                            })),
                    ),
            );
        }
        list.children(self.approve_offer(mi, cx)).into_any_element()
    }

    /// One action button, styled like Electron's SuggestedActionList: per-kind
    /// icon, label, trailing arrow, red when destructive.
    fn action_button(&self, mi: usize, ai: usize, a: &SuggestedAction, streaming: bool, cx: &mut Context<Self>) -> AnyElement {
        let destructive = a.destructive();
        let color = if destructive { t::bad() } else { t::accent() };
        let (bg, bg_hover, border) = if destructive { (0x26, 0x38, 0x66) } else { (0x26, 0x38, 0x66) };
        let action = a.clone();
        sans(12.)
            .id(("action", mi * 100 + ai))
            .flex()
            .items_center()
            .gap(px(6.))
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .rounded(px(4.8))
            .bg(with_alpha(color, bg))
            .border_1()
            .border_color(with_alpha(color, border))
            .text_color(color)
            .font_weight(FontWeight::SEMIBOLD)
            .when(!streaming, |d| d.cursor_pointer().hover(move |s| s.bg(with_alpha(color, bg_hover))))
            .when(streaming, |d| d.opacity(0.5))
            .child(div().flex_none().child(icon(action_icon(&a.kind), 11., color)))
            .child(div().flex_1().min_w_0().child(a.label.clone()))
            .child(div().flex_none().opacity(0.6).child(icon("arrow-right", 9., color)))
            .on_click(cx.listener(move |_, _, _, cx| {
                if !streaming {
                    cx.emit(ChatPaneEvent::RunAction(action.clone()));
                }
            }))
            .into_any_element()
    }

    /// `SuggestedQuestionList`: (a) a fieldless option sends at once, (b) an
    /// option with fields in a 2+ option block opens an inline form (one at a
    /// time), (c) a lone option with fields is an always-open form. Required
    /// fields gate the ↵ button; an answered block locks.
    fn question_card(&self, msg_id: &str, mi: usize, qi: usize, q: &SuggestedQuestion, streaming: bool, cx: &mut Context<Self>) -> AnyElement {
        let locked = self.q_locked.contains(&(msg_id.to_string(), qi)) || streaming;
        let lone = q.options.len() == 1 && !q.options[0].fields.is_empty();
        let open = self.q_open.get(&(msg_id.to_string(), qi)).copied();
        let mut col = div().flex().flex_col().gap(px(6.)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(q.question.clone()));
        for (oi, o) in q.options.iter().enumerate() {
            let id = mi * 10_000 + qi * 100 + oi;
            let has_fields = !o.fields.is_empty();
            if lone {
                col = col.child(question_row(("q-lone", id), "pencil", 1., &o.label, true)).child(self.question_form(msg_id, qi, oi, o, locked, cx));
                continue;
            }
            let row = question_row(("q-opt", id), "circle", if has_fields && open != Some(oi) { 0.35 } else { 1. }, &o.label, locked);
            let (mid, question, option) = (msg_id.to_string(), q.question.clone(), o.clone());
            col = col.child(row.on_click(cx.listener(move |this, _, _, cx| {
                if this.busy() || this.q_locked.contains(&(mid.clone(), qi)) {
                    return;
                }
                if option.fields.is_empty() {
                    // An answer to the model's own question stays in the same session.
                    this.q_locked.insert((mid.clone(), qi));
                    this.submit(blocks::question_answer(&question, &option, &[]), None, false, false, cx);
                } else {
                    this.q_open.insert((mid.clone(), qi), oi);
                    cx.notify();
                }
            })));
            if has_fields && open == Some(oi) {
                col = col.child(self.question_form(msg_id, qi, oi, o, locked, cx));
            }
        }
        col.into_any_element()
    }

    /// `QuestionForm`: labelled inputs (required ones starred) and a ↵ submit.
    fn question_form(&self, msg_id: &str, qi: usize, oi: usize, o: &blocks::QuestionOption, locked: bool, cx: &mut Context<Self>) -> AnyElement {
        let key = (msg_id.to_string(), qi, oi);
        let inputs = self.q_inputs.get(&key);
        let values: Vec<(String, String)> = o.fields.iter().zip(inputs.into_iter().flatten()).map(|(f, i)| (f.name.clone(), i.read(cx).text().to_string())).collect();
        let can_submit = !locked && inputs.is_some() && form_complete(&o.fields, &values);
        let mut form = div().flex().flex_col().gap(px(6.)).ml(px(16.)).mt(px(2.));
        for (fi, f) in o.fields.iter().enumerate() {
            let mut field = div().flex().flex_col().gap(px(2.)).child(
                sans(11.)
                    .flex()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t::accent())
                    .child(f.label.clone().unwrap_or_else(|| f.name.clone()))
                    .when(f.required, |d| d.child(div().opacity(0.6).child(" *"))),
            );
            if let Some(input) = inputs.and_then(|v| v.get(fi)) {
                field = field.child(
                    div()
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(4.8))
                        .bg(t::accent_dim())
                        .border_1()
                        .border_color(crate::theme::accent_a(0x66))
                        .text_size(px(12.))
                        .text_color(t::fg())
                        .when(locked, |d| d.opacity(0.6))
                        .child(input.clone()),
                );
            }
            form = form.child(field);
        }
        let k = key.clone();
        form.child(
            div()
                .id(SharedString::from(format!("q-submit-{msg_id}-{qi}-{oi}")))
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.8))
                .bg(t::accent_dim())
                .border_1()
                .border_color(crate::theme::accent_a(0x66))
                .opacity(if can_submit { 1. } else { 0.4 })
                .when(can_submit, |d| d.cursor_pointer().hover(|s| s.bg(crate::theme::accent_a(0x38))))
                .child(icon("corner-down-left", 11., t::accent()))
                .on_click(cx.listener(move |this, _, _, cx| this.submit_question(&k, cx))),
        )
        .child(div().flex_1())
        .into_any_element()
    }

    /// RepoBadge / ChatPrBadge: the GitHub mark per repo the message touches,
    /// tinted by the PR's state and opening it when it has a URL.
    fn badge_row(&self, mi: usize, badges: &[(String, Option<String>)]) -> AnyElement {
        let mut row = div().flex().flex_wrap().gap(px(6.));
        for (bi, (slug, href)) in badges.iter().enumerate() {
            let status = href.as_ref().and_then(|h| self.pr_status.get(h).copied().flatten());
            let (bg, border, border_hover) = match status.map(|s| s.1) {
                Some("open") => (t::warn_a(0x1f), t::warn_a(0x66), t::warn()),
                Some("merged") => (with_alpha(t::merged(), 0x1f), with_alpha(t::merged(), 0x66), t::merged()),
                _ => (t::white_a(0x0a), t::border_strong(), t::fg3()),
            };
            // The number is in the link, so it shows before GitHub answers.
            let number = href.as_deref().and_then(crate::repo_fix::pr_parts).map(|(_, _, n)| format!("#{n}"));
            let label = [Some(slug.clone()), number.clone(), status.map(|s| format!("· {}", s.1))].into_iter().flatten().collect::<Vec<_>>().join(" ");
            let href = href.clone();
            row = row.child(
                sans(12.)
                    .id(("repo-badge", mi * 100 + bi))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .px(px(9.))
                    .py(px(3.))
                    .rounded_full()
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .text_color(t::fg())
                    .font_weight(FontWeight::MEDIUM)
                    .child(icon("brand-github", 14., t::fg()))
                    .child(number.unwrap_or_else(|| slug.clone()))
                    .when(href.is_some(), |d| d.cursor_pointer().hover(move |s| s.border_color(border_hover)).child(icon("external-link", 12., t::fg2())))
                    .tooltip(move |_, cx| cx.new(|_| crate::ui::TextTip(label.clone().into())).into())
                    .on_click(move |_, _, cx| {
                        if let Some(h) = &href {
                            cx.open_url(h);
                        }
                    }),
            );
        }
        row.into_any_element()
    }

    fn tool_card(&self, tool: &ToolActivity, cx: &mut Context<Self>) -> AnyElement {
        let (label, ic, color) = match tool.status.as_str() {
            "ok" => ("Done", "circle-check", t::ok()),
            "error" => ("Error", "circle-alert", t::bad()),
            _ => ("Running", "activity", t::fg3()),
        };
        let open = self.open_tools.contains(&tool.id);
        let id = tool.id.clone();
        let mut card = div()
            .flex()
            .flex_col()
            .rounded(px(6.))
            .border_1()
            .border_color(t::border())
            .bg(t::sunken())
            .child(
                div()
                    .id(SharedString::from(format!("tool-{}", tool.id)))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .h(px(28.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t::hover()))
                    .child(icon("settings", 12., t::fg3()))
                    .child(mono(12.).flex_none().font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(tool.name.clone()))
                    .child(sans(12.).flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(t::fg3()).child(tool.description.clone().unwrap_or_default()))
                    .child(div().flex().flex_none().items_center().gap(px(4.)).child(icon(ic, 12., color)).child(sans(11.).text_color(t::fg2()).child(label)))
                    .child(icon(if open { "chevron-up" } else { "chevron-down" }, 12., t::fg3()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.open_tools.remove(&id) {
                            this.open_tools.insert(id.clone());
                        }
                        cx.notify();
                    })),
            );
        if open {
            let cmd = tool.command.clone().unwrap_or_else(|| tool.input_json.clone());
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(10.))
                    .pb(px(8.))
                    .child(div().px(px(8.)).py(px(4.)).rounded(px(4.8)).bg(t::sunken()).child(mono(11.).text_color(t::fg()).line_height(px(16.)).child(format!("$ {cmd}"))))
                    .children(tool.output.as_ref().map(|out| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(sans(10.).font_weight(FontWeight::MEDIUM).text_color(t::fg3()).child(if tool.status == "error" { "ERROR" } else { "OUTPUT" }))
                            .child(div().px(px(8.)).py(px(4.)).rounded(px(4.8)).bg(t::white_a(0x08)).child(mono(11.).text_color(if tool.status == "error" { t::bad() } else { t::fg2() }).line_height(px(15.)).child(if out.is_empty() { "(no output)".to_string() } else { out.clone() })))
                    })),
            );
        }
        card.into_any_element()
    }

    /// The working indicator for the whole in-flight turn (`ThinkingPane`):
    /// rotating verb, elapsed seconds, and the live reasoning once it arrives.
    fn render_thinking_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let ms = self.conv.started.map_or(0, |s| s.elapsed().as_millis());
        let verb = THINKING_VERBS[(ms / 2500) as usize % THINKING_VERBS.len()];
        let has = !self.conv.live_thinking.trim().is_empty();
        let open = self.thinking_open && has;
        div()
            .flex()
            .flex_col()
            .flex_none()
            .px(px(16.))
            .py(px(8.))
            .border_t_1()
            .border_color(t::border())
            .bg(t::white_a(0x06))
            .child(
                sans(12.)
                    .id("thinking-pane")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_color(t::fg3())
                    .when(has, |d| d.cursor_pointer())
                    .child(crate::rigel_mark::rigel_loader(14., t::fg()))
                    .child(div().font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(verb))
                    .child(format!("{}s", (ms as f64 / 1000.).round() as u64))
                    .child("· esc to interrupt")
                    .when(has, |d| d.child(div().flex_1()).child(icon(if open { "chevron-down" } else { "chevron-right" }, 14., t::fg3())))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.thinking_open = !this.thinking_open;
                        cx.notify();
                    })),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .id("thinking-body")
                        .mt(px(8.))
                        .max_h(px(90.))
                        .overflow_y_scroll()
                        .child(sans(12.).italic().text_color(t::fg3()).line_height(px(17.)).child(self.conv.live_thinking.clone())),
                )
            })
            .into_any_element()
    }

    /// Messages waiting for the running reply to end, each removable.
    fn render_queued(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().flex_none().gap(px(4.)).px(px(16.)).pt(px(8.));
        for (i, q) in self.conv.queued.iter().enumerate() {
            let first_line = q.lines().next().unwrap_or("").to_string();
            list = list.child(
                sans(12.)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::border())
                    .bg(t::white_a(0x06))
                    .child(div().flex_none().text_size(px(10.)).font_weight(FontWeight::MEDIUM).text_color(t::fg3()).child("QUEUED"))
                    .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(t::fg2()).child(first_line))
                    .child(
                        div()
                            .id(("chat-queued-remove", i))
                            .flex_none()
                            .cursor_pointer()
                            .child(icon("x", 12., t::fg3()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if i < this.conv.queued.len() {
                                    this.conv.queued.remove(i);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        list.child(sans(11.).text_color(t::fg3()).child(if self.conv.auto.is_some() { "Sends before the next step." } else { "Sends when this reply ends." })).into_any_element()
    }

    fn render_trigger(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().mx(px(14.)).p(px(4.)).rounded(px(8.4)).bg(t::sunken()).border_1().border_color(t::border_strong());
        let row = |i: usize, sel: bool| {
            div()
                .id(("trig", i))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .h(px(28.))
                .rounded(px(4.8))
                .cursor_pointer()
                .when(sel, |d| d.bg(t::white_a(0x12)))
                .hover(|s| s.bg(t::hover()))
        };
        match &self.trigger {
            Some(Trigger::Command(items)) => {
                for (k, &i) in items.iter().enumerate() {
                    let (name, arg, desc) = CHAT_COMMANDS[i];
                    list = list.child(
                        row(k, k == self.trigger_sel)
                            .child(mono(12.).text_color(t::fg()).child(format!("/{name}{}", arg.map(|a| format!(" {a}")).unwrap_or_default())))
                            .child(sans(12.).text_color(t::fg3()).child(desc))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.trigger_sel = k;
                                this.pick_trigger(cx);
                            })),
                    );
                }
            }
            Some(Trigger::Mention { items, .. }) => {
                for (k, c) in items.iter().enumerate() {
                    let label = match c.kind {
                        MentionKind::Deployment => "DEPLOY",
                        MentionKind::Pod => "POD",
                        MentionKind::Node => "NODE",
                    };
                    list = list.child(
                        row(k, k == self.trigger_sel)
                            .child(mono(10.).w(px(44.)).text_color(t::fg3()).child(label))
                            .child(mono(12.).flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(t::fg()).child(c.name.clone()))
                            .children(c.namespace.clone().map(|ns| mono(11.).text_color(t::fg3()).child(ns)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.trigger_sel = k;
                                this.pick_trigger(cx);
                            })),
                    );
                }
            }
            None => {}
        }
        list.into_any_element()
    }

    fn render_chips(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut row = div().id("chips").flex().flex_none().gap(px(6.)).px(px(12.)).py(px(6.)).border_t_1().border_color(t::border()).overflow_x_scroll();
        for (i, p) in self.suggestions.iter().enumerate() {
            let (ic, color) = match p.kind {
                ChipKind::Pod => ("triangle-alert", t::bad()),
                ChipKind::Deploy => ("layers", t::warn()),
                ChipKind::Warn => ("circle-alert", t::bad()),
                ChipKind::Node => ("server", t::warn()),
                ChipKind::Investigate => ("rigel", t::accent()),
            };
            let prompt = p.prompt.clone();
            row = row.child(
                sans(11.)
                    .id(("chip", i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(with_alpha(color, 0x4d))
                    .bg(with_alpha(color, 0x1f))
                    .text_color(color)
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .child(icon(ic, 11., color))
                    .child(p.label.clone())
                    // A chip keeps the transcript but starts a fresh CLI session.
                    .on_click(cx.listener(move |this, _, _, cx| this.submit(prompt.clone(), None, false, true, cx))),
            );
        }
        row.into_any_element()
    }

    /// PaneComposer: a wrapping text area, then the control row (model pill,
    /// scope pill when there are several clusters, commands pill, send/stop),
    /// with the model and scope menus opening upward.
    fn render_composer(&self, running: bool, not_configured: bool, cx: &mut Context<Self>) -> AnyElement {
        let config = self.model_config();
        let can_send = !self.input.read(cx).text().trim().is_empty() && !not_configured;
        let pill = |id: &'static str| {
            sans(10.)
                .id(id)
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(7.))
                .py(px(2.))
                .rounded_full()
                .bg(t::elevated())
                .border_1()
                .border_color(t::border_strong())
                .text_color(t::fg3())
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|s| s.text_color(t::fg2()))
        };
        let model_pill = pill("chat-model")
            .child(agent_glyph(&self.active_agent, 12.))
            .child(div().max_w(px(140.)).overflow_hidden().text_ellipsis().child(config.as_ref().map_or("Model".to_string(), |c| model_name(&self.active_agent, &c.model))))
            .child(icon("chevron-down", 11., t::fg3()))
            .on_click(cx.listener(|this, _, window, cx| {
                if crate::ui::popover_just_closed("chat-model") {
                    return;
                }
                this.model_open = !this.model_open;
                this.scope_open = false;
                if this.model_open && (this.active_agent == "opencode" || this.agent_models.len() > 8) {
                    this.model_query.update(cx, |i, cx| i.set_text("", cx));
                    let f = this.model_query.focus_handle(cx);
                    window.focus(&f, cx);
                }
                cx.notify();
            }));
        let send_button = || {
            div()
                .id("chat-send")
                .flex()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded(px(6.))
                .bg(if can_send { t::accent() } else { t::border_strong() })
                .when(can_send, |d| d.cursor_pointer())
                .child(icon("arrow-up", 12., if can_send { t::inverse() } else { t::fg() }))
                .on_click(cx.listener(|this, _, _, cx| this.handle_send(cx)))
        };
        let send = if running {
            // While it works: Send adds to the reply (or queues), Stop stays.
            let stop = div()
                .id("chat-stop")
                .flex()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded(px(6.))
                .bg(t::bad())
                .cursor_pointer()
                .child(div().size(px(10.)).rounded(px(1.)).bg(t::fg()))
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)));
            div().flex().items_center().gap(px(6.)).when(can_send, |d| d.child(send_button())).child(stop).into_any_element()
        } else {
            send_button().into_any_element()
        };
        let mut row = div().flex().items_center().gap(px(6.)).px(px(8.)).pt(px(6.)).pb(px(8.)).child(model_pill);
        if self.context_names.len() > 1 {
            row = row.child(pill("chat-scope").child(scope_label(&self.scope)).on_click(cx.listener(|this, _, _, cx| {
                if crate::ui::popover_just_closed("chat-scope") {
                    return;
                }
                this.scope_open = !this.scope_open;
                this.model_open = false;
                cx.notify();
            })));
        }
        if !not_configured {
            row = row.child(self.approve_pill(pill("chat-approve"), cx));
        }
        row = row
            .child(
                pill("chat-commands")
                    .child(mono(10.).child("</>"))
                    .child("commands")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let text = this.input.read(cx).text().to_string();
                        if !text.starts_with('/') {
                            this.input.update(cx, |i, cx| i.set_text(format!("/{text}"), cx));
                        }
                        let f = this.input.focus_handle(cx);
                        window.focus(&f, cx);
                    })),
            )
            .child(div().flex_1())
            .child(send);
        let mut wrap = div()
            .relative()
            .flex_none()
            .px(px(14.))
            .pb(px(12.))
            .pt(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(10.8))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border_strong())
                    .overflow_hidden()
                    .child(if not_configured {
                        // A disabled textarea: three lines, the unconfigured placeholder, 60% opacity.
                        div().id("chat-locked").px(px(10.)).pt(px(10.)).h(px(70.)).opacity(0.6).cursor(gpui::CursorStyle::OperationNotAllowed).font_family(MONO).text_size(px(12.)).line_height(px(20.)).text_color(t::fg3()).child("Connect an agent in Settings to chat").into_any_element()
                    } else {
                        div().px(px(10.)).pt(px(10.)).font_family(MONO).text_size(px(12.)).line_height(px(20.)).text_color(t::fg()).child(self.input.clone()).into_any_element()
                    })
                    .child(row),
            );
        if self.model_open {
            if let Some(c) = config {
                wrap = wrap.child(self.render_model_menu(c, cx));
            }
        }
        if self.scope_open && self.context_names.len() > 1 {
            wrap = wrap.child(self.render_scope_menu(cx));
        }
        wrap.into_any_element()
    }

    fn menu_shell(&self, id: &'static str) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .absolute()
            .left(px(22.))
            .bottom(px(46.))
            .w(px(280.))
            .p(px(8.))
            .rounded(px(10.8))
            .bg(crate::theme::raised())
            .border_1()
            .border_color(t::white_a(0x14))
            .shadow(crate::theme::popover_shadow())
            .occlude()
    }

    fn menu_row(id: (&'static str, usize), active: bool) -> gpui::Stateful<gpui::Div> {
        mono(12.)
            .id(id)
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.4))
            .cursor_pointer()
            .text_color(if active { t::fg() } else { t::fg2() })
            .when(active, |d| d.bg(with_alpha(t::accent(), 0x14)))
            .hover(|s| s.bg(t::hover()))
    }

    fn render_model_menu(&self, config: ModelConfig, cx: &mut Context<Self>) -> AnyElement {
        let label = |t: String| sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).px(px(8.)).pt(px(4.)).pb(px(6.)).child(t);
        let header = if self.active_agent == "opencode" { "OPENCODE · PROVIDER / MODEL".to_string() } else { format!("{} · MODEL", self.active_agent.to_uppercase()) };
        let searchable = self.active_agent == "opencode" || self.agent_models.len() > 8;
        let q = self.model_query.read(cx).text().to_lowercase();
        let models: Vec<&String> = self.agent_models.iter().filter(|m| q.is_empty() || m.to_lowercase().contains(&q) || model_name(&self.active_agent, m).to_lowercase().contains(&q)).collect();
        let mut list = div().id("model-list").flex().flex_col().max_h(px(220.)).overflow_y_scroll();
        if models.is_empty() {
            list = list.child(label("No matches".into()));
        }
        for (i, m) in models.iter().enumerate() {
            let active = config.model == **m;
            let pick = ModelConfig { model: (*m).clone(), effort: config.effort.clone() };
            list = list.child(
                Self::menu_row(("model-row", i), active)
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(model_name(&self.active_agent, m)))
                    .when(active, |d| d.child(icon("circle-check", 14., t::accent())))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_model_config(pick.clone(), cx))),
            );
        }
        let mut menu = self
            .menu_shell("model-menu")
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                crate::ui::popover_closed("chat-model");
                this.model_open = false;
                cx.notify();
            }));
        if !self.agent_list.is_empty() {
            menu = menu.child(label("AGENT".into()));
            for (i, (id, name, conn)) in self.agent_list.iter().enumerate() {
                let active = *id == self.active_agent;
                let usable = *conn == agents::Connection::Connected;
                let hint = match conn {
                    agents::Connection::Connected => None,
                    agents::Connection::NotInstalled => Some("not installed"),
                    agents::Connection::NotSignedIn => Some("not signed in"),
                    agents::Connection::ComingSoon => Some("coming soon"),
                };
                let id = *id;
                menu = menu.child(
                    Self::menu_row(("agent-row", i), active)
                        .when(!usable && !active, |d| d.opacity(0.5))
                        .child(agent_glyph(id, 14.))
                        .child(sans(12.).flex_1().child(*name))
                        .children(hint.map(|h| sans(10.).text_color(t::fg3()).child(h)))
                        .when(active, |d| d.child(icon("circle-check", 14., t::accent())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if usable {
                                this.switch_agent(id, cx);
                            }
                        })),
                );
            }
            menu = menu.child(div().h(px(1.)).mx(px(2.)).my(px(6.)).bg(t::white_a(0x12)));
        }
        menu = menu.child(label(header));
        if searchable {
            menu = menu.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .mx(px(2.))
                    .mb(px(6.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.4))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border())
                    .child(icon("search", 13., t::fg3()))
                    .child(div().flex_1().text_size(px(12.)).child(self.model_query.clone())),
            );
        }
        menu = menu.child(list);
        if !self.agent_efforts.is_empty() {
            let mut seg = div().flex().flex_wrap().gap(px(6.)).px(px(2.)).pb(px(2.));
            for (i, ef) in self.agent_efforts.iter().enumerate() {
                let active = config.effort.as_deref() == Some(ef.as_str());
                let pick = ModelConfig { model: config.model.clone(), effort: Some(ef.clone()) };
                seg = seg.child(
                    sans(11.)
                        .id(("effort", i))
                        .flex_auto()
                        .flex()
                        .justify_center()
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if active { with_alpha(t::accent(), 0x80) } else { t::border_strong() })
                        .bg(if active { with_alpha(t::accent(), 0x1f) } else { t::transparent() })
                        .text_color(if active { t::fg() } else { t::fg2() })
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .child(effort_name(ef))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_model_config(pick.clone(), cx))),
                );
            }
            menu = menu.child(div().h(px(1.)).mx(px(2.)).my(px(6.)).bg(t::white_a(0x12))).child(label("Reasoning effort".into())).child(seg);
        }
        menu.into_any_element()
    }

    fn render_scope_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = |t: &'static str| sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).px(px(8.)).pt(px(4.)).pb(px(6.)).child(t);
        let mode = self.scope.mode.clone();
        let check = |on: bool| if on { icon("circle-check", 14., t::accent()).into_any_element() } else { div().w(px(14.)).into_any_element() };
        let mut menu = self
            .menu_shell("scope-menu")
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                crate::ui::popover_closed("chat-scope");
                this.scope_open = false;
                cx.notify();
            }))
            .child(label("CHAT SCOPE"))
            .child(Self::menu_row(("scope-mode", 0), mode == "active").child(check(mode == "active")).child("Active cluster").on_click(cx.listener(|this, _, _, cx| {
                this.set_scope(ScopeSelection { mode: "active".into(), picked: Vec::new() }, cx);
                this.scope_open = false;
            })))
            .child(Self::menu_row(("scope-mode", 1), mode == "all").child(check(mode == "all")).child("All clusters").on_click(cx.listener(|this, _, _, cx| {
                this.set_scope(ScopeSelection { mode: "all".into(), picked: Vec::new() }, cx);
                this.scope_open = false;
            })))
            .child(div().pt(px(6.)).child(label("PICK CLUSTERS")));
        for (i, name) in self.context_names.iter().enumerate() {
            let picked = mode == "pick" && self.scope.picked.contains(name);
            let n = name.clone();
            menu = menu.child(Self::menu_row(("scope-ctx", i), picked).child(check(picked)).child(name.clone()).on_click(cx.listener(move |this, _, _, cx| {
                let mut picked = if this.scope.mode == "pick" { this.scope.picked.clone() } else { Vec::new() };
                if let Some(p) = picked.iter().position(|x| *x == n) {
                    picked.remove(p);
                } else {
                    picked.push(n.clone());
                }
                this.set_scope(ScopeSelection { mode: "pick".into(), picked }, cx);
            })));
        }
        menu.into_any_element()
    }
}

/// Per-kind icon (actionIcons.ts), mapped onto the bundled Lucide set.
fn action_icon(kind: &str) -> &'static str {
    match kind {
        "restart" => "rotate-cw",
        "scale" => "arrow-right-left",
        "rollback" => "refresh-cw",
        "setEnv" => "sliders-horizontal",
        "setImage" => "box",
        "setResources" => "gauge",
        "pause" | "suspendCronJob" => "clock",
        "resume" | "resumeCronJob" => "play",
        "deletePod" | "deleteWorkload" | "deleteNamespace" | "deleteResource" | "purge" => "trash-2",
        "cordon" => "lock",
        "uncordon" => "lock-open",
        "drain" => "boxes",
        "triggerCronJob" => "activity",
        "createNamespace" => "file-plus",
        "linkCatalogApp" | "unlinkCatalogApp" => "git-branch",
        "command" | "sshCommand" => "terminal",
        "helmUpgrade" => "circle-arrow-up",
        "applyManifest" => "package",
        _ => "settings",
    }
}

fn with_alpha(c: Rgba, a: u8) -> Rgba {
    Rgba { a: a as f32 / 255., ..c }
}

/// The agent vendor's brand mark in its brand colour (Electron's AgentGlyph).
fn agent_glyph(agent: &str, size: f32) -> AnyElement {
    let (name, color) = match agent {
        "claude" => ("agent-claude", gpui::rgb(0xD97757)),
        "codex" => ("agent-codex", gpui::rgb(0xECECEC)),
        "gemini" => ("agent-gemini", gpui::rgb(0x4796E3)),
        "opencode" => ("agent-opencode", gpui::rgb(0xECECEC)),
        _ => return icon("rigel", size, t::fg()).into_any_element(),
    };
    icon(name, size, color).into_any_element()
}

fn user_bubble(id: &str, s: &str) -> AnyElement {
    div()
        .flex()
        .justify_end()
        .child(
            div()
                .max_w(gpui::relative(0.85))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(10.8))
                .bg(t::white_a(0x0f))
                .border_1()
                .border_color(t::border())
                .text_size(px(13.))
                .line_height(px(19.))
                .child(plain(SharedString::from(format!("{id}-u")), s, SANS, t::fg())),
        )
        .into_any_element()
}

/// System messages: a muted, pre-wrapped box (Electron's system bubble).
/// /help output is markdown, so it renders as markdown.
fn system_line(id: &str, text: &str) -> AnyElement {
    if text.is_empty() {
        return div().into_any_element();
    }
    let body = if text.starts_with("Available commands:") {
        markdown(id, text)
    } else {
        div().text_size(px(11.5)).line_height(px(16.)).child(plain(SharedString::from(format!("{id}-s")), text, SANS, t::fg2())).into_any_element()
    };
    div().w_full().min_w(px(0.)).px(px(10.)).py(px(6.)).rounded(px(6.)).border_1().border_color(t::border()).bg(t::white_a(0x06)).child(body).into_any_element()
}

/// `ChatPaneEmptyState`: shown while no agent is connected and the chat is empty.
fn empty_state(cx: &mut Context<ChatPane>) -> AnyElement {
    div()
        .my(px(8.))
        .p(px(14.))
        .rounded(px(10.8))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border_strong())
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(crate::rigel_mark::rigel_mark(15., t::fg()))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child("The Rigel assistant isn't set up yet")),
        )
        .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child("Chat needs an AI agent. Open Settings, then Agents, to connect one."))
        .child(
            div().flex().child(
                sans(12.)
                    .id("chat-open-settings")
                    .mt(px(2.))
                    .px(px(12.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .bg(t::accent())
                    .text_color(t::inverse())
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .child("Open Settings")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatPaneEvent::OpenSettings(false)))),
            ),
        )
        .into_any_element()
}

/// One SuggestedQuestionList row: accent text on the dim accent fill, a
/// leading glyph, full width.
fn question_row(id: (&'static str, usize), glyph: &'static str, glyph_opacity: f32, label: &str, disabled: bool) -> gpui::Stateful<gpui::Div> {
    sans(12.)
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .w_full()
        .px(px(10.))
        .py(px(7.))
        .rounded(px(4.8))
        .bg(t::accent_dim())
        .border_1()
        .border_color(crate::theme::accent_a(0x66))
        .text_color(t::accent())
        .font_weight(FontWeight::SEMIBOLD)
        .when(!disabled, |d| d.cursor_pointer().hover(|s| s.bg(crate::theme::accent_a(0x38))))
        .when(disabled && glyph == "circle", |d| d.opacity(0.5))
        .child(div().flex_none().opacity(glyph_opacity).child(icon(glyph, 10., t::accent())))
        .child(div().flex_1().min_w_0().child(label.to_string()))
}

/// Every required field has a non-blank value.
fn form_complete(fields: &[blocks::QuestionField], values: &[(String, String)]) -> bool {
    fields.iter().all(|f| !f.required || values.iter().any(|(n, v)| *n == f.name && !v.trim().is_empty()))
}

/// The first GitHub pull-request URL in free text (`prUrlFromText`).
fn pr_url_from_text(text: &str) -> Option<String> {
    // Compiled once: this runs for every message on every chat render.
    static RE: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| regex_lite::Regex::new(r"https?://github\.com/[^/\s]+/[^/\s]+/pull/\d+").unwrap());
    RE.find(text).map(|m| m.as_str().to_string())
}

/// `collectRepoBadges`: a badge per proposeRepoFix source's repo (unlinked),
/// then one for a PR URL in the text (linked), deduped by `owner/repo`.
fn collect_repo_badges(actions: &[SuggestedAction], text: &str, sources: &[crate::gitops::GitSource]) -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let mut add = |slug: Option<String>, href: Option<String>| {
        if let Some(slug) = slug {
            if !out.iter().any(|(s, _)| *s == slug) {
                out.push((slug, href));
            }
        }
    };
    for a in actions.iter().filter(|a| a.kind == "proposeRepoFix") {
        let slug = a.raw["source"].as_str().and_then(|src| crate::gitops::find_by_deployment(sources, src)).and_then(|(repo, _)| crate::repo_fix::parse_repo_slug(&repo.repo_url)).map(|(o, r)| format!("{o}/{r}"));
        add(slug, None);
    }
    if let Some(url) = pr_url_from_text(text) {
        add(crate::repo_fix::pr_parts(&url).map(|(o, r, _)| format!("{o}/{r}")), Some(url));
    }
    out
}


// ── markdown ───────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct Span {
    text: String,
    bold: bool,
    italic: bool,
    code: bool,
    /// The link target, when this span is inside `[text](url)`.
    url: Option<String>,
}

enum Block {
    Para(Vec<Span>),
    Heading(Vec<Span>),
    Item { depth: usize, marker: String, spans: Vec<Span> },
    /// A fenced block and its language (`codeLang`: "text" when none).
    Code { lang: String, code: String },
    Quote { kind: Option<BlockQuoteKind>, spans: Vec<Span> },
    Table(Vec<Vec<Vec<Span>>>),
    Rule,
}

fn parse_markdown(md: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut spans: Vec<Span> = Vec::new();
    let (mut bold, mut italic) = (0, 0);
    let mut links: Vec<String> = Vec::new();
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut item_marker: Option<String> = None;
    let mut quote: Vec<Option<BlockQuoteKind>> = Vec::new();
    let mut code: Option<(String, String)> = None;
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
                Tag::CodeBlock(kind) => {
                    // `language-([\w-]+)` on the fence's info string, else "text".
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => info.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')).next().unwrap_or("").to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code = Some((if lang.is_empty() { "text".into() } else { lang }, String::new()));
                }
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
                Tag::Link { dest_url, .. } => links.push(dest_url.into_string()),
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
                    if let Some((lang, c)) = code.take() {
                        out.push(Block::Code { lang, code: c.trim_end_matches('\n').to_string() });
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
                TagEnd::Link => {
                    links.pop();
                }
                _ => {}
            },
            Md::Text(s) => match &mut code {
                Some((_, c)) => c.push_str(&s),
                None => spans.push(Span { text: s.into_string(), bold: bold > 0, italic: italic > 0, code: false, url: links.last().cloned() }),
            },
            Md::Code(s) => spans.push(Span { text: s.into_string(), code: true, bold: bold > 0, url: links.last().cloned(), ..Default::default() }),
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

/// Selectable text for one block; links open in the browser.
fn styled(id: SharedString, spans: &[Span], size: f32, base: Rgba, weight: FontWeight) -> AnyElement {
    let mut text = String::new();
    let mut runs = Vec::new();
    let mut links = Vec::new();
    for s in spans {
        if s.text.is_empty() {
            continue;
        }
        let mut font = gpui::font(if s.code { MONO } else { SANS });
        font.weight = if s.bold { FontWeight::SEMIBOLD } else { weight };
        if s.italic {
            font.style = FontStyle::Italic;
        }
        let color: Hsla = if s.code || s.url.is_some() { t::accent().into() } else { base.into() };
        runs.push(TextRun {
            len: s.text.len(),
            font,
            color,
            background_color: s.code.then(|| t::border().into()),
            underline: s.url.as_ref().map(|_| gpui::UnderlineStyle { thickness: px(1.), color: Some(t::accent().into()), wavy: false }),
            strikethrough: None,
        });
        if let Some(u) = &s.url {
            links.push((text.len()..text.len() + s.text.len(), u.clone()));
        }
        text.push_str(&s.text);
    }
    div()
        .min_w(px(0.))
        .text_size(px(size))
        .line_height(px((size * 1.55).round()))
        .child(RichText::new(id, text, runs).links(links).order(next_order()))
        .into_any_element()
}

/// Plain selectable text in one font (user bubbles, system lines, code bodies).
fn plain(id: SharedString, text: &str, font: &'static str, color: Rgba) -> RichText {
    let run = TextRun { len: text.len(), font: gpui::font(font), color: color.into(), background_color: None, underline: None, strikethrough: None };
    RichText::new(id, text.to_string(), vec![run]).order(next_order())
}

thread_local! {
    /// Reading order of the selectable runs built this frame (reset per chat
    /// render), so a drag across messages copies them top to bottom.
    static ORDER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The code block whose Copy button was just pressed, and when.
    static CODE_COPIED: std::cell::RefCell<Option<(SharedString, Instant)>> = const { std::cell::RefCell::new(None) };
}

fn next_order() -> u64 {
    ORDER.with(|o| {
        o.set(o.get() + 1);
        o.get()
    })
}

/// `CodeBlock`: a framed block with a language header and a Copy button that
/// reads "Copied" for 1.5s.
fn code_block(id: SharedString, lang: &str, code: &str) -> AnyElement {
    let copied = CODE_COPIED.with(|c| c.borrow().as_ref().is_some_and(|(k, at)| *k == id && at.elapsed().as_millis() < 1500));
    let text = code.to_string();
    let key = id.clone();
    let color = if copied { t::ok() } else { t::fg2() };
    div()
        .flex()
        .flex_col()
        .my(px(2.))
        .rounded(px(6.))
        .border_1()
        .border_color(t::border())
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(12.))
                .py(px(4.))
                .bg(t::elevated())
                .border_b_1()
                .border_color(t::border())
                .child(mono(10.).text_color(t::fg3()).child(lang.to_uppercase()))
                .child(
                    sans(11.)
                        .id(SharedString::from(format!("{id}-copy")))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .cursor_pointer()
                        .text_color(color)
                        .when(!copied, |d| d.hover(|s| s.text_color(t::fg())))
                        .child(icon(if copied { "check" } else { "copy" }, 12., color))
                        .child(if copied { "Copied" } else { "Copy" })
                        .on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                            CODE_COPIED.with(|c| *c.borrow_mut() = Some((key.clone(), Instant::now())));
                            window.refresh();
                            window
                                .spawn(cx, async move |cx| {
                                    cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                                    let _ = cx.update(|window, _| window.refresh());
                                })
                                .detach();
                        }),
                ),
        )
        .child(div().px(px(12.)).py(px(10.)).bg(t::sunken()).text_size(px(12.)).line_height(px(18.)).child(plain(SharedString::from(format!("{id}-code")), code, MONO, t::fg())))
        .into_any_element()
}

/// Assistant markdown. `id` must be unique among the markdown on screen: it
/// keys each block's selection state.
pub(crate) fn markdown(id: &str, md: &str) -> AnyElement {
    let mut col = div().flex().flex_col().gap(px(8.)).min_w(px(0.));
    for (bi, b) in parse_markdown(md).into_iter().enumerate() {
        let bid = |n: usize| SharedString::from(format!("{id}-md{bi}-{n}"));
        col = col.child(match b {
            Block::Para(s) => styled(bid(0), &s, 13., t::fg(), FontWeight::NORMAL),
            Block::Heading(s) => styled(bid(0), &s, 14., t::fg(), FontWeight::BOLD),
            Block::Item { depth, marker, spans } => div()
                .flex()
                .gap(px(6.))
                .pl(px(depth as f32 * 14.))
                .child(sans(13.).flex_none().min_w(px(12.)).text_color(t::fg3()).line_height(px(20.)).child(marker))
                .child(div().flex_1().min_w(px(0.)).child(styled(bid(0), &spans, 13., t::fg(), FontWeight::NORMAL)))
                .into_any_element(),
            Block::Code { lang, code } => code_block(bid(0), &lang, &code),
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
                    .child(styled(bid(0), &spans, 12.5, if label.is_some() { t::fg() } else { t::fg2() }, FontWeight::NORMAL))
                    .into_any_element()
            }
            Block::Table(rows) => {
                let mut grid = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border()).overflow_hidden();
                let mut n = 0;
                for (ri, row) in rows.iter().enumerate() {
                    let mut r = div().flex().when(ri > 0, |d| d.border_t_1().border_color(t::border())).when(ri == 0, |d| d.bg(t::white_a(0x08)));
                    for cell in row {
                        n += 1;
                        r = r.child(div().flex_1().min_w(px(0.)).px(px(8.)).py(px(5.)).child(styled(bid(n), cell, 12., t::fg(), if ri == 0 { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })));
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
    fn command_and_mention_filters() {
        let names: Vec<&str> = filter_commands("re").iter().map(|&i| CHAT_COMMANDS[i].0).collect();
        assert_eq!(names, ["restart"]);
        assert_eq!(CHAT_COMMANDS[filter_commands("tail")[0]].0, "logs");
        let c = |kind, name: &str, ns: Option<&str>| MentionCandidate { kind, name: name.into(), namespace: ns.map(String::from) };
        let all = vec![c(MentionKind::Pod, "api-7f9", Some("prod")), c(MentionKind::Deployment, "api", Some("prod")), c(MentionKind::Node, "k8s", None)];
        let got: Vec<String> = filter_mentions(&all, "api").into_iter().map(|m| m.name).collect();
        assert_eq!(got, ["api", "api-7f9"]);
        assert_eq!(filter_mentions(&all, "")[0].name, "api");
        assert_eq!(filter_mentions(&all, "prod").len(), 2);
    }

    #[test]
    fn model_and_scope_resolution() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let models = v(&["claude-sonnet-5-6", "claude-opus-5-6"]);
        let efforts = v(&["low", "high"]);
        assert_eq!(resolve_model_config("claude", None, &models, &efforts), Some(ModelConfig { model: "claude-opus-5-6".into(), effort: Some("high".into()) }));
        let stale = ModelConfig { model: "gone".into(), effort: Some("low".into()) };
        assert_eq!(resolve_model_config("claude", Some(&stale), &models, &efforts).unwrap(), ModelConfig { model: "claude-opus-5-6".into(), effort: Some("low".into()) });
        assert_eq!(resolve_model_config("codex", None, &v(&["gpt-5"]), &[]), Some(ModelConfig { model: "gpt-5".into(), effort: None }));
        assert_eq!(resolve_model_config("gemini", None, &[], &[]), None);
        let all = v(&["a", "b", "c"]);
        let sc = |mode: &str, picked: &[&str]| ScopeSelection { mode: mode.into(), picked: v(picked) };
        assert_eq!(resolve_read_contexts(&sc("active", &[]), Some("b"), &all), v(&["b"]));
        assert_eq!(resolve_read_contexts(&sc("all", &[]), Some("b"), &all), v(&["b", "a", "c"]));
        assert_eq!(resolve_read_contexts(&sc("pick", &["c", "b", "zz"]), Some("b"), &all), v(&["b", "c"]));
        assert_eq!(resolve_read_contexts(&sc("pick", &["zz"]), Some("b"), &all), v(&["b"]));
        assert_eq!(scope_label(&sc("pick", &["a"])), "1 cluster");
    }

    #[test]
    fn markdown_blocks() {
        let b = parse_markdown("Hi **there** `kubectl`.\n\n- one\n- two\n\n1. a\n2. b\n\n> [!WARNING]\n> careful\n\n```\ncode\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n");
        let kinds: Vec<&str> = b
            .iter()
            .map(|b| match b {
                Block::Para(_) => "p",
                Block::Heading(_) => "h",
                Block::Item { .. } => "li",
                Block::Code { .. } => "code",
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

    #[test]
    fn code_langs_and_links() {
        let b = parse_markdown("```yaml\nkind: Pod\n```\n\n```\nplain\n```\n\nSee [the docs](https://example.com/x) now.\n");
        assert!(matches!(&b[0], Block::Code { lang, code } if lang == "yaml" && code == "kind: Pod"));
        assert!(matches!(&b[1], Block::Code { lang, .. } if lang == "text"));
        let Block::Para(spans) = &b[2] else { panic!("para") };
        let link: Vec<&Span> = spans.iter().filter(|s| s.url.is_some()).collect();
        assert_eq!(link.len(), 1);
        assert_eq!((link[0].text.as_str(), link[0].url.as_deref()), ("the docs", Some("https://example.com/x")));
    }

    #[test]
    fn question_forms_gate_on_required_fields() {
        let f = |name: &str, required: bool| blocks::QuestionField { name: name.into(), label: None, placeholder: None, required };
        let fields = vec![f("host", true), f("note", false)];
        let v = |pairs: &[(&str, &str)]| pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        assert!(!form_complete(&fields, &v(&[("host", "  "), ("note", "x")])));
        assert!(form_complete(&fields, &v(&[("host", "db-1"), ("note", "")])));
    }

    #[test]
    fn repo_badges_follow_sources_and_pr_urls() {
        let sources = crate::gitops::parse_sources(r#"[{"name":"repo","repoURL":"https://github.com/acme/app","deployments":[{"name":"api","path":"k8s"}]}]"#);
        let fix = SuggestedAction { label: "Fix".into(), kind: "proposeRepoFix".into(), raw: serde_json::json!({"kind":"proposeRepoFix","source":"api"}) };
        let text = "Opened https://github.com/acme/app/pull/12 and https://github.com/other/lib/pull/3";
        // Deduped by slug: the PR URL's repo is already badged by the fix.
        assert_eq!(collect_repo_badges(std::slice::from_ref(&fix), text, &sources), vec![("acme/app".to_string(), None)]);
        assert_eq!(collect_repo_badges(&[], "see https://github.com/other/lib/pull/3.", &sources), vec![("other/lib".to_string(), Some("https://github.com/other/lib/pull/3".to_string()))]);
        assert!(collect_repo_badges(&[], "no links", &sources).is_empty());
        assert_eq!(crate::repo_fix::pr_parts("https://github.com/o/r/pull/42"), Some(("o".into(), "r".into(), 42)));
        assert_eq!(crate::repo_fix::pr_state(&serde_json::json!({"state":"closed","merged_at":"2026-01-01"})), "merged");
    }
}
