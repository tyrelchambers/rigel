//! The chat side of `assistant::watch`: starting the watches a turn wrote,
//! the once-a-second clock that runs their checks, handing an ended watch
//! back to the assistant, and the cards that show the user it is really
//! running.

use super::*;
use crate::assistant::blocks::SuggestedWatch;

const WATCHES_FILE: &str = "gpui-watches.json";
const KEEP_ENDED_MS: u64 = 7 * 24 * 3_600_000;
/// An ended watch older than this isn't reported when its chat is reopened.
const REPORT_WITHIN_MS: u64 = 24 * 3_600_000;

pub(super) fn load_watches() -> Vec<Watch> {
    let now = now_ms();
    let mut list: Vec<Watch> = load_json(WATCHES_FILE).unwrap_or_default();
    list.retain(|w| w.running() || w.ended_ms.is_some_and(|e| now.saturating_sub(e) < KEEP_ENDED_MS));
    for w in &mut list {
        if w.running() {
            // Rigel restarted: pick it back up, checking right away. A
            // reminder keeps its time (and fires at once if that has passed).
            w.resumed = true;
            if !w.spec.is_reminder() {
                w.next_ms = now;
            }
        } else if !w.reported && w.ended_ms.is_some_and(|e| now.saturating_sub(e) > REPORT_WITHIN_MS) {
            w.reported = true;
        }
    }
    list
}

/// Local wall-clock time, e.g. 19:41:10.
pub(super) fn clock(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
        .unwrap_or_default()
}

fn minutes(ms: u64) -> String {
    let m = ms / 60_000;
    if m < 1 { format!("{}s", ms / 1000) } else if m < 120 { format!("{m} min") } else { format!("{}h {}m", m / 60, m % 60) }
}

fn state_look(w: &Watch, now: u64) -> (&'static str, Rgba) {
    match w.state {
        WatchState::Running if w.overdue(now) => ("triangle-alert", t::warn()),
        WatchState::Running if w.spec.is_reminder() => ("bell", t::accent()),
        WatchState::Running => ("radar", t::accent()),
        WatchState::Done if w.spec.is_reminder() => ("bell", t::ok()),
        WatchState::Done => ("circle-check", t::ok()),
        WatchState::Failed => ("circle-x", t::bad()),
        WatchState::TimedOut => ("timer", t::warn()),
        WatchState::Stopped => ("square", t::fg3()),
    }
}

impl ChatPane {
    pub(super) fn save_watches(&self) {
        save_json(WATCHES_FILE, &self.watches);
    }

    /// Running watches, and whether any of them has stalled (status bar).
    pub fn watch_status(&self) -> Option<(usize, bool)> {
        let now = now_ms();
        let running: Vec<&Watch> = self.watches.iter().filter(|w| w.running()).collect();
        (!running.is_empty()).then(|| (running.len(), running.iter().any(|w| w.overdue(now))))
    }

    /// At the end of a turn: start every watch block it wrote, and say so
    /// when the reply promised to keep watching but started none.
    pub(super) fn start_turn_watches(&mut self) {
        let now = now_ms();
        self.import_watch_inbox();
        // A watch the agent started with `rigel watch` during this turn.
        let turn_began = now.saturating_sub(self.conv.started.map_or(0, |s| s.elapsed().as_millis() as u64));
        let registered = self.watches.iter().any(|w| w.conversation_id == self.conv.conversation_id && w.started_ms >= turn_began);
        let start = self.conv.turn_start.min(self.conv.messages.len());
        let context = self.context.clone().or_else(|| kube::config::Kubeconfig::read().ok().and_then(|k| k.current_context));
        let (mut blocks_seen, mut claims) = (false, false);
        let mut new = Vec::new();
        for m in self.conv.messages[start..].iter().filter(|m| m.role == "assistant") {
            let parsed = blocks::parse(&m.text);
            claims |= watch::claims_watching(&parsed.display);
            for (i, sw) in parsed.watches.iter().enumerate() {
                blocks_seen = true;
                let id = format!("{}#{i}", m.id);
                let Some(spec) = sw.spec.clone() else { continue };
                if self.watches.iter().any(|w| w.id == id) {
                    continue;
                }
                let mut w = Watch::new(id, self.conv.conversation_id.clone(), spec, context.clone(), now);
                if let Err(e) = watch::check_allowed(&w.spec, context.as_deref()) {
                    w.end(WatchState::Failed, e, now);
                }
                new.push(w);
            }
        }
        if !new.is_empty() {
            self.watches.extend(new);
            self.save_watches();
        }
        let retried = self.conv.watch_nudge == 2;
        self.conv.watch_nudge = 0;
        // The retry turn must start the watch: an empty or evasive answer
        // to it gets the warning too, not silence.
        if (claims || retried) && !blocks_seen && !registered {
            if retried {
                let mut m = make_message("system", "The assistant said it would keep watching but still didn't start a watch, so nothing is checking and it won't report back on its own.");
                m.notice = Some("noWatch".into());
                self.conv.messages.push(m);
            } else {
                // Ask it once, right away, to start the watch it promised.
                self.conv.watch_nudge = 1;
            }
        }
    }

    /// Once a second: run due checks, hand an ended watch back to its
    /// conversation, and repaint countdowns.
    pub(super) fn tick_watches(&mut self, cx: &mut Context<Self>) {
        if self.import_watch_inbox() {
            cx.notify();
        }
        let now = now_ms();
        // Reminders that are due fire now; they have nothing to run.
        let fired: Vec<String> = self.watches.iter().filter(|w| w.running() && w.spec.is_reminder() && w.next_ms <= now).map(|w| w.id.clone()).collect();
        for id in fired {
            if let Some(w) = self.watches.iter_mut().find(|w| w.id == id) {
                w.end(WatchState::Done, "reminder due", now);
            }
            self.watch_ended(&id, cx);
            self.save_watches();
        }
        let due: Vec<(String, String)> = self
            .watches
            .iter()
            .filter(|w| w.running() && !w.spec.is_reminder() && w.next_ms <= now && !self.watch_inflight.contains(&w.id))
            .map(|w| (w.id.clone(), w.spec.command.clone()))
            .collect();
        for (id, command) in due {
            self.watch_inflight.insert(id.clone());
            cx.spawn(async move |this, cx| {
                let result = cx.background_spawn(async move { watch::run_check(&command) }).await;
                let _ = this.update(cx, |p, cx| {
                    p.watch_inflight.remove(&id);
                    let Some(w) = p.watches.iter_mut().find(|w| w.id == id) else { return };
                    let was_running = w.running();
                    w.record(result, now_ms());
                    let ended = was_running && !w.running();
                    if ended {
                        p.watch_ended(&id, cx);
                    }
                    p.save_watches();
                    cx.notify();
                });
            })
            .detach();
        }
        if !self.not_configured() {
            let nudges: Vec<String> = self.conversations().filter(|c| c.watch_nudge == 1 && !c.busy()).map(|c| c.conversation_id.clone()).collect();
            for id in nudges {
                self.within_id(&id, |p| {
                    p.conv.watch_nudge = 2;
                    p.conv.messages.push(make_message("system", "No watch was started yet, so Rigel asked the assistant to start the one it promised."));
                    let session = p.conv.session_by_agent.get(&p.active_agent).cloned();
                    p.run(watch::NUDGE_PROMPT.into(), session, cx);
                });
            }
            // An ended watch goes back to the assistant once its chat is
            // idle, on screen or not, so it can report in its own words.
            let ended: Vec<Watch> = self.watches.iter().filter(|w| !w.running() && !w.reported).cloned().collect();
            for w in ended {
                let mut waiting = false;
                self.within_id(&w.conversation_id, |p| {
                    waiting = p.busy();
                    if !waiting {
                        let session = p.conv.session_by_agent.get(&p.active_agent).cloned();
                        p.run(watch::report_prompt(&w, &clock), session, cx);
                    }
                });
                // Reported, or its chat was deleted.
                if let Some(w) = self.watches.iter_mut().find(|x| x.id == w.id && !waiting) {
                    w.reported = true;
                    self.save_watches();
                }
            }
        }
        if self.watches.iter().any(|w| w.running()) {
            cx.notify();
        }
    }

    /// A watch just ended on its own: a line in its conversation and a
    /// desktop notification.
    fn watch_ended(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(w) = self.watches.iter().find(|w| w.id == id) else { return };
        let (text, title, body) = if w.spec.is_reminder() {
            (
                format!("⏰ Reminder due at {}: {}. Rigel is checking now.", clock(w.ended_ms.unwrap_or(0)), w.spec.label),
                "Rigel reminder".to_string(),
                w.spec.label.clone(),
            )
        } else {
            self.watch_end_text(w)
        };
        watch::os_notify(&w.id, &title, &body, cx);
        let mut m = make_message("system", text);
        m.notice = Some("watchEnded".into());
        let conv = w.conversation_id.clone();
        self.within_id(&conv, |p| {
            p.conv.messages.push(m);
            p.conv.unread = p.offscreen;
            p.follow();
            p.persist();
        });
    }

    fn watch_end_text(&self, w: &Watch) -> (String, String, String) {
        let mark = match w.state {
            WatchState::Done => "✓",
            WatchState::Failed => "✗",
            _ => "⏱",
        };
        (
            format!("{mark} Watch {}: {} ({}) at {}.", w.state.word().to_lowercase(), w.spec.label, w.reason, clock(w.ended_ms.unwrap_or(0))),
            format!("Rigel watch {}", w.state.word().to_lowercase()),
            format!("{}: {}", w.spec.label, w.reason),
        )
    }

    /// Take the watches `rigel watch` / `rigel remind` handed over. True when
    /// any arrived.
    pub(super) fn import_watch_inbox(&mut self) -> bool {
        let items: Vec<serde_json::Value> = std::mem::take(&mut *watch::INBOX.lock().unwrap());
        if items.is_empty() {
            return false;
        }
        let now = now_ms();
        for (i, v) in items.into_iter().enumerate() {
            let (Some(conv), Some(spec)) = (v["conversation"].as_str(), watch::Spec::from_json(&v["spec"])) else { continue };
            let context = v["context"].as_str().map(String::from);
            let mut w = Watch::new(format!("cli-{now}-{i}"), conv.to_string(), spec, context, now);
            if let Err(e) = watch::check_allowed(&w.spec, w.context.as_deref()) {
                w.end(WatchState::Failed, e, now);
            }
            self.watches.push(w);
        }
        self.save_watches();
        true
    }

    pub(super) fn stop_watch(&mut self, id: &str, cx: &mut Context<Self>) {
        let now = now_ms();
        let Some(w) = self.watches.iter_mut().find(|w| w.id == id && w.running()) else { return };
        w.end(WatchState::Stopped, "stopped by you", now);
        // The user stopped it; nothing to report back.
        w.reported = true;
        let what = if w.spec.is_reminder() { "Cancelled the reminder" } else { "Stopped watching" };
        let mut m = make_message("system", format!("⏹ {what} {}.", w.spec.label));
        m.notice = Some("watchEnded".into());
        let conv = w.conversation_id.clone();
        self.within_id(&conv, |p| {
            p.conv.messages.push(m);
            p.persist();
        });
        self.save_watches();
        cx.notify();
    }

    /// Open the list of every chat's watches and reminders as a popover from
    /// `at` (the chat header chip or the status bar chip), or close it.
    pub fn show_watch_list(&mut self, at: Option<WatchListAt>, cx: &mut Context<Self>) {
        self.watch_list_at = at;
        if at.is_some() {
            self.watch_titles = load_sessions().into_iter().map(|e| (e.id, e.title)).collect();
        }
        cx.notify();
    }

    /// A chip click: open the list there, or close it if it's open (or just
    /// closed by this same click landing outside it).
    pub fn toggle_watch_list(&mut self, at: WatchListAt, cx: &mut Context<Self>) {
        let just_closed = self.watch_list_closed.is_some_and(|t| t.elapsed().as_millis() < 300);
        let open = self.watch_list_at == Some(at) || just_closed;
        self.show_watch_list((!open).then_some(at), cx);
    }

    /// "N watching" in the pane header while any watch runs; opens the list.
    pub(super) fn watch_header_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (n, late) = self.watch_status()?;
        let color = if late { t::warn() } else { t::accent() };
        let chip = sans(11.)
            .id("watch-header-chip")
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(7.))
            .py(px(2.))
            .rounded_full()
            .bg(with_alpha(color, 0x1f))
            .text_color(color)
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .child(icon(if late { "triangle-alert" } else { "radar" }, 11., color))
            .child(format!("{n} watching"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_watch_list(WatchListAt::Header, cx)));
        let open = self.watch_list_at == Some(WatchListAt::Header);
        Some(
            div()
                .relative()
                .child(chip)
                .when(open, |d| {
                    d.child(
                        div().absolute().top(gpui::relative(1.)).right_0().child(
                            gpui::deferred(gpui::anchored().anchor(gpui::Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(div().pt(px(6.)).child(self.watch_list(cx))))
                                .with_priority(2),
                        ),
                    )
                })
                .into_any_element(),
        )
    }

    /// Every chat's running watches and reminders: the popover the
    /// "watching" chips open. Each row leads with the time that matters (left
    /// until due, or how long a stalled watch has been silent), then the name
    /// the agent gave it, when it was set and when it's due, the chat it
    /// reports to (a click opens it), and Cancel.
    pub fn watch_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let now = now_ms();
        let running: Vec<&Watch> = self.watches.iter().filter(|w| w.running()).collect();
        let reminders = running.iter().filter(|w| w.spec.is_reminder()).count();
        let counts = [running.len(), reminders, running.len() - reminders];
        let shown: Vec<&Watch> = running
            .into_iter()
            .filter(|w| match self.watch_filter {
                1 => w.spec.is_reminder(),
                2 => !w.spec.is_reminder(),
                _ => true,
            })
            .collect();
        let hm = |ms: u64| {
            let c = clock(ms);
            match c.rsplit_once(':') {
                Some((h, _)) if c.matches(':').count() == 2 => h.to_string(),
                _ => c,
            }
        };
        // Selectable text (drag to select, Cmd-C), like the chat's messages.
        let sel = |id: String, text: String, size: f32, color: Rgba, weight: FontWeight| {
            let font = gpui::Font { weight, ..gpui::font(crate::theme::SANS) };
            let run = gpui::TextRun { len: text.len(), font, color: color.into(), background_color: None, underline: None, strikethrough: None };
            div().min_w(px(0.)).text_size(px(size)).line_height(px((size * 1.4).round())).child(crate::rich_text::RichText::new(SharedString::from(id), text, vec![run]).order(super::next_order()))
        };
        let span = |ms: u64| {
            let m = ms / 60_000;
            if m < 1 { format!("{}s", ms / 1000) } else if m < 60 { format!("{m}m") } else { format!("{}h", m / 60) }
        };
        let mut segs = div().flex().p(px(3.)).gap(px(2.)).rounded(px(8.)).bg(t::sunken());
        for (i, name) in ["All", "Reminders", "Watches"].into_iter().enumerate() {
            let on = self.watch_filter as usize == i;
            segs = segs.child(
                sans(12.)
                    .id(("watch-filter", i))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .when(on, |d| d.bg(t::border_strong()))
                    .text_color(if on { t::fg() } else { t::fg3() })
                    .child(format!("{name} {}", counts[i]))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.watch_filter = i as u8;
                        cx.notify();
                    })),
            );
        }
        let mut rows = div().flex().flex_col().px(px(8.)).pt(px(4.)).pb(px(10.));
        if shown.is_empty() {
            rows = rows.child(sans(12.).px(px(8.)).py(px(10.)).text_color(t::fg3()).child("None running."));
        }
        for (i, w) in shown.into_iter().enumerate() {
            let late = w.overdue(now);
            let due = if w.spec.is_reminder() { w.next_ms } else { w.deadline_ms() };
            let (big, unit) = if late {
                (span(now.saturating_sub(w.last_check().map_or(w.started_ms, |c| c.at_ms))), "stuck")
            } else {
                (span(due.saturating_sub(now)), "left")
            };
            let color = if late { t::warn() } else { t::accent() };
            let id = w.id.clone();
            let conv = w.conversation_id.clone();
            let title = self.chat_title(&conv);
            let gone = title.is_none();
            let chat = sans(12.)
                .id(("watch-chat", i))
                .flex()
                .items_center()
                .gap(px(5.))
                .min_w_0()
                .text_color(t::fg2())
                .child(div().flex_none().child(icon("message-square", 11., t::fg3())))
                .child(div().min_w_0().truncate().child(title.unwrap_or_else(|| "Deleted chat".into())))
                .when(!gone, |d| {
                    d.cursor_pointer().hover(|s| s.text_color(t::fg())).on_click(cx.listener(move |this, _, _, cx| {
                        this.show_watch_list(None, cx);
                        this.open_by_id(&conv, cx);
                    }))
                });
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(8.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .when(late, |d| d.bg(with_alpha(t::warn(), 0x12)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .w(px(44.))
                            .flex_none()
                            .child(mono(15.).font_weight(FontWeight::SEMIBOLD).text_color(color).child(big))
                            .child(sans(9.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child(unit)),
                    )
                    .child(div().w(px(1.)).h(px(30.)).flex_none().bg(t::border()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(sel(format!("watch-name-{}", w.id), w.spec.label.clone(), 13., t::fg(), FontWeight::SEMIBOLD))
                            .child(sel(format!("watch-times-{}", w.id), format!("Set {} · due {}", hm(w.started_ms), hm(due)), 12., if late { t::warn() } else { t::fg3() }, FontWeight::NORMAL))
                            .child(chat),
                    )
                    .child(
                        sans(12.)
                            .id(("watch-cancel", i))
                            .flex_none()
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(t::border_strong())
                            .text_color(t::fg2())
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(|s| s.text_color(t::fg()))
                            .child("Cancel")
                            .on_click(cx.listener(move |this, _, _, cx| this.stop_watch(&id, cx))),
                    ),
            );
        }
        div()
            .id("watch-list")
            .flex()
            .flex_col()
            .w(px(380.))
            .max_h(px(460.))
            .overflow_y_scroll()
            .rounded(px(12.))
            .border_1()
            .border_color(t::border_strong())
            .bg(t::elevated())
            .shadow(crate::theme::popover_shadow())
            // Hovering and clicking stay in the popover, not the page behind it.
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.watch_list_closed = Some(Instant::now());
                this.show_watch_list(None, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .px(px(16.))
                    .pt(px(14.))
                    .pb(px(12.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(sel("watch-list-title".into(), "Reminders and watches".into(), 14., t::fg(), FontWeight::BOLD)),
            )
            .child(div().flex().px(px(16.)).pt(px(10.)).pb(px(4.)).child(segs))
            .child(rows)
            .into_any_element()
    }

    /// The card for one ```watch block: its live state, the last and next
    /// check, Stop, and the check history.
    pub(super) fn watch_card(&self, msg_id: &str, i: usize, sw: &SuggestedWatch, streaming: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = format!("{msg_id}#{i}");
        let now = now_ms();
        let shell = |color: Rgba| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .mt(px(4.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .border_1()
                .border_color(with_alpha(color, 0x66))
                .bg(with_alpha(color, 0x14))
        };
        let title = |name: &'static str, color: Rgba, label: String| {
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(icon(name, 13., color))
                .child(sans(12.).flex_1().min_w(px(0.)).truncate().font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child(label))
        };
        let line = |text: String, color: Rgba| sans(11.).line_height(px(15.)).text_color(color).child(text);
        let Some(w) = self.watches.iter().find(|w| w.id == id) else {
            let (name, color, msg) = match (&sw.spec, streaming) {
                (None, _) => ("circle-x", t::bad(), "Couldn't start this watch: it needs a label and either a command with done values, or a time and a note.".to_string()),
                (Some(_), true) => ("radar", t::fg3(), "Starts when this reply finishes.".to_string()),
                (Some(_), false) => ("square", t::fg3(), "Not started.".to_string()),
            };
            return shell(color).child(title(name, color, sw.label.clone())).child(line(msg, t::fg2())).into_any_element();
        };
        let (name, color) = state_look(w, now);
        let last = w.last_check();
        let status = match w.state {
            WatchState::Running if w.spec.is_reminder() => {
                let mut s = String::new();
                if w.resumed {
                    s.push_str("Resumed after Rigel restarted · ");
                }
                if w.overdue(now) {
                    s.push_str(&format!("Was due at {}. The reminder may be stuck", clock(w.next_ms)));
                } else {
                    let left = w.next_ms.saturating_sub(now);
                    s.push_str(&format!("Reminder · wakes the assistant at {} (in {})", clock(w.next_ms), minutes(left)));
                }
                s
            }
            _ if w.spec.is_reminder() => match w.state {
                WatchState::Stopped => format!("Stopped · was due at {}", clock(w.next_ms)),
                _ => format!("Woke the assistant at {}", clock(w.ended_ms.unwrap_or(w.next_ms))),
            },
            WatchState::Running => {
                let mut parts = Vec::new();
                if w.resumed {
                    parts.push("Resumed after Rigel restarted".to_string());
                }
                if w.overdue(now) {
                    parts.push(format!("No check since {}. The watch may be stuck", clock(last.map_or(w.started_ms, |c| c.at_ms))));
                } else {
                    parts.push(match last {
                        Some(c) if c.ok => format!("Watching · checked {} → {}", clock(c.at_ms), watch::short(&c.output)),
                        Some(c) => format!("Watching · check at {} failed ({} in a row)", clock(c.at_ms), w.errors_in_row),
                        None => "Watching · first check now".to_string(),
                    });
                    parts.push(if self.watch_inflight.contains(&w.id) || w.next_ms <= now {
                        "checking…".to_string()
                    } else {
                        format!("next in {}s", w.next_ms.saturating_sub(now).div_ceil(1000))
                    });
                }
                parts.push(format!("gives up at {}", clock(w.deadline_ms())));
                parts.join(" · ")
            }
            _ => {
                let ended = w.ended_ms.unwrap_or(w.started_ms);
                format!(
                    "{} · {} at {} · {} check{} over {}",
                    w.state.word(),
                    w.reason,
                    clock(ended),
                    w.check_count,
                    if w.check_count == 1 { "" } else { "s" },
                    minutes(ended.saturating_sub(w.started_ms))
                )
            }
        };
        let mut head = title(name, color, w.spec.label.clone());
        if w.running() {
            let wid = w.id.clone();
            head = head.child(
                sans(11.)
                    .id(SharedString::from(format!("watch-stop-{id}")))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(t::border_strong())
                    .text_color(t::fg2())
                    .cursor_pointer()
                    .hover(|s| s.bg(t::white_a(0x12)))
                    .child(icon("square", 9., t::fg2()))
                    .child("Stop")
                    .on_click(cx.listener(move |this, _, _, cx| this.stop_watch(&wid, cx))),
            );
        }
        let open = self.open_watch_checks.contains(&w.id);
        let toggle_id = w.id.clone();
        let mut card = shell(color)
            .child(head)
            .child(line(status, if w.overdue(now) { t::warn() } else { t::fg2() }))
            .child(if w.spec.is_reminder() {
                sans(11.).line_height(px(15.)).text_color(t::fg3()).child(format!("Note: {}", w.spec.note))
            } else {
                mono(10.5).text_color(t::fg3()).truncate().child(format!("$ {}", w.spec.command))
            });
        if !w.checks.is_empty() {
            card = card.child(
                sans(11.)
                    .id(SharedString::from(format!("watch-checks-{id}")))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_color(t::fg3())
                    .cursor_pointer()
                    .child(icon(if open { "chevron-down" } else { "chevron-right" }, 11., t::fg3()))
                    .child(format!("Checks ({})", w.check_count))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.open_watch_checks.remove(&toggle_id) {
                            this.open_watch_checks.insert(toggle_id.clone());
                        }
                        cx.notify();
                    })),
            );
            if open {
                let mut list = div().flex().flex_col().pl(px(15.)).gap(px(1.));
                for c in w.checks.iter().rev().take(12) {
                    list = list.child(
                        mono(10.5)
                            .flex()
                            .gap(px(8.))
                            .child(div().text_color(t::fg3()).child(clock(c.at_ms)))
                            .child(div().truncate().text_color(if c.ok { t::fg2() } else { t::bad() }).child(c.output.lines().next().unwrap_or("").to_string())),
                    );
                }
                card = card.child(list);
            }
        }
        card.into_any_element()
    }

    /// The warning when a reply promised to watch, was asked to start the
    /// watch, and still didn't.
    pub(super) fn no_watch_notice(&self, m: &ChatMessage) -> AnyElement {
        div()
            .flex()
            .w_full()
            .min_w(px(0.))
            .gap(px(7.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(with_alpha(t::warn(), 0x66))
            .bg(with_alpha(t::warn(), 0x14))
            .child(icon("triangle-alert", 13., t::warn()).mt(px(1.)))
            .child(sans(11.5).flex_1().min_w(px(0.)).line_height(px(16.)).text_color(t::fg()).child(m.text.clone()))
            .into_any_element()
    }
}
