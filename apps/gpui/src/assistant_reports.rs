//! Assistant page, Reports and Audits tabs: port of tabs/ReportsTab.tsx
//! (scheduled digests + the digest editor) and tabs/AuditSkillsTab.tsx with
//! audits/AuditSkillCard.tsx. Digest writes are merge patches of
//! assistant-config (`digests`, `digestRunNow`) through the confirm sheet;
//! running an audit hands its skill to a new chat thread.

use std::rc::Rc;

use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use crate::assistant_forms::{input_box, segmented};
use crate::assistant_page::{AssistantEvent, AssistantPage, Derived, eid, primary_button};
use crate::assistant_rules::{self as r, ListOp};
use crate::assistant_tabs::{caption, close_x, dialog_title, ghost, number, pro_pill, read, set_text, switch};
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

const DAYS: [(u8, &str); 7] = [(0, "S"), (1, "M"), (2, "T"), (3, "W"), (4, "T"), (5, "F"), (6, "S")];

impl AssistantPage {
    pub fn render_reports(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let digests = r::parse_digests(d.config.get("digests").map(String::as_str));
        let state = d.state.as_ref().and_then(|s| s.digest_state.clone()).unwrap_or_default();
        self.settle_awaiting(&state);
        let ns = d.ns();
        let active = digests.iter().filter(|s| s.enabled).count();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Scheduled reports"))
                    .child(sans(12.).text_color(t::fg3()).child("Wake up to a synopsis of how your cluster did overnight, sent to a channel you pick. Reports still arrive while the agent is paused.")),
            )
            .child(div().flex_none().child(primary_button("as-new-digest", "New digest", true).on_click(cx.listener(|this, _, _, cx| this.open_digest(None, cx)))));
        let mut list = div()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(14.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Your digests"))
                    .when(!digests.is_empty(), |d| d.child(mono(12.).text_color(t::fg3()).child(format!("{active} active · {} paused", digests.len() - active)))),
            );
        if digests.is_empty() {
            list = list.child(sans(13.).px(px(14.)).py(px(24.)).text_color(t::fg3()).child("No scheduled digests yet. Create one to get a morning synopsis."));
        }
        for (i, sub) in digests.iter().enumerate() {
            let (ch_label, ch_icon) = r::channel_meta(&sub.channel);
            let last = state.last_sent_at.get(&sub.id).map_or("never sent".to_string(), |at| format!("sent {} ago", crate::assistant_model::relative_time(at, chrono::Utc::now())));
            let (id, enabled) = (sub.id.clone(), sub.enabled);
            let (ns_t, ns_s, ns_d) = (ns.clone(), ns.clone(), ns.clone());
            let (id_s, id_p, id_e, id_d) = (id.clone(), id.clone(), id.clone(), id.clone());
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(12.))
                    .when(i > 0, |d| d.border_t_1().border_color(t::border()))
                    .child(
                        div()
                            .flex()
                            .min_w(px(0.))
                            .items_center()
                            .gap(px(12.))
                            .child(icon(ch_icon, 17., if enabled { t::accent() } else { t::fg3() }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w(px(0.))
                                    .child(sans(14.).font_weight(FontWeight::MEDIUM).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(if enabled { t::fg() } else { t::fg3() }).child(sub.label.clone()))
                                    .child(mono(12.).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(t::fg3()).child(format!("{} · {ch_label} · {last}", r::digest_schedule_summary(sub)))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(14.))
                            .child(switch(eid(format!("as-dg-on-{id}")), enabled, t::accent()).on_click(cx.listener(move |this, _, _, cx| {
                                let u = r::digest_updates(&this.cfg(), ListOp::Toggle(id.clone(), !enabled));
                                this.patch_config(&ns_t, if enabled { "Pause this digest" } else { "Enable this digest" }, u, None, cx);
                            })))
                            .child(div().w(px(1.)).h(px(18.)).bg(t::border()))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.))
                                    .child(ghost(eid(format!("as-dg-send-{id_s}")), "send", false).on_click(cx.listener(move |this, _, _, cx| this.send_digest_now(&ns_s, &id_s, false, cx))))
                                    .child(ghost(eid(format!("as-dg-prev-{id_p}")), "eye", false).on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_digest(Some(id_p.clone()), cx);
                                        let ns = this.cache.as_ref().map(|(_, _, d)| d.ns()).unwrap_or_default();
                                        this.send_digest_now(&ns, &id_p, true, cx);
                                    })))
                                    .child(ghost(eid(format!("as-dg-edit-{id_e}")), "square-pen", false).on_click(cx.listener(move |this, _, _, cx| this.open_digest(Some(id_e.clone()), cx))))
                                    .child(ghost(eid(format!("as-dg-del-{id_d}")), "trash-2", true).on_click(cx.listener(move |this, _, _, cx| {
                                        let u = r::digest_updates(&this.cfg(), ListOp::Delete(id_d.clone()));
                                        this.patch_config(&ns_d, "Delete this digest", u, None, cx);
                                    }))),
                            ),
                    ),
            );
        }
        div().flex().flex_col().gap(px(14.)).child(header).child(list).into_any_element()
    }

    /// Clear the "Generating…" state once the agent wrote a newer result.
    fn settle_awaiting(&mut self, state: &crate::assistant_model::DigestState) {
        if let Some((id, preview, baseline)) = &self.tabs.awaiting {
            let current = if *preview { state.last_preview.as_ref().map(|p| p.1.clone()) } else { state.last_sent_at.get(id).cloned() };
            if current.is_some() && current != *baseline {
                self.tabs.awaiting = None;
            }
        }
    }

    /// `fireSendNow`: a one-shot run token in assistant-config.
    fn send_digest_now(&mut self, ns: &str, id: &str, preview: bool, cx: &mut Context<Self>) {
        let state = self.cache.as_ref().and_then(|(_, _, d)| d.state.as_ref().and_then(|s| s.digest_state.clone())).unwrap_or_default();
        let baseline = if preview { state.last_preview.map(|p| p.1) } else { state.last_sent_at.get(id).cloned() };
        self.tabs.awaiting = Some((id.to_string(), preview, baseline));
        let u = r::digest_run_now_updates(id, preview, &crate::assistant_page::uuid(), chrono::Utc::now().timestamp_millis());
        let notice = if preview { "The agent renders the preview within about 30 seconds; it shows in the digest editor." } else { "The agent sends this digest to its channel within about 30 seconds." };
        self.patch_config(ns, if preview { "Generate a digest preview" } else { "Send this digest now" }, u, Some(notice), cx);
    }

    /// `openCreate` / `openEdit`.
    fn open_digest(&mut self, editing: Option<String>, cx: &mut Context<Self>) {
        let d = self.cache.as_ref().map(|(_, _, d)| d.clone());
        let sub = editing.as_ref().and_then(|id| d.as_ref().and_then(|d| r::parse_digests(d.config.get("digests").map(String::as_str)).into_iter().find(|s| s.id == *id)));
        let st = &mut self.tabs;
        match &sub {
            Some(s) => {
                st.digest_channel = s.channel.clone();
                st.digest_days = s.days.clone();
                st.digest_cadence = r::cadence_of(&s.days);
                st.digest_tz = s.timezone.clone();
                st.digest_fixed = s.lookback_hours.is_some();
                st.digest_enabled = s.enabled;
            }
            None => {
                let connected = d.as_ref().map(|d| r::connected_channels(&d.config, d.tabs.signal_bridge_ready)).unwrap_or_default();
                st.digest_channel = connected.first().map(|c| c.to_string()).unwrap_or_default();
                st.digest_days = (0..7).collect();
                st.digest_cadence = "daily";
                st.digest_tz = st.local_tz.clone();
                st.digest_fixed = false;
                st.digest_enabled = true;
            }
        }
        let (label, time, hours) = match &sub {
            Some(s) => (s.label.clone(), s.time.clone(), s.lookback_hours.unwrap_or(24).to_string()),
            None => (String::new(), "07:00".into(), "24".into()),
        };
        let (l, tm, h) = (st.digest_label.clone(), st.digest_time.clone(), st.digest_hours.clone());
        st.digest_editing = editing;
        st.digest_open = true;
        set_text(&l, label, cx);
        set_text(&tm, time, cx);
        set_text(&h, hours, cx);
        self.menu = None;
        cx.notify();
    }

    fn pick_cadence(&mut self, next: &'static str, cx: &mut Context<Self>) {
        let st = &mut self.tabs;
        st.digest_cadence = next;
        match next {
            "daily" => st.digest_days = (0..7).collect(),
            "weekly" => st.digest_days = vec![st.digest_days.first().copied().unwrap_or(1)],
            _ => {}
        }
        cx.notify();
    }

    fn toggle_day(&mut self, idx: u8, cx: &mut Context<Self>) {
        let st = &mut self.tabs;
        if st.digest_cadence == "weekly" {
            st.digest_days = vec![idx];
        } else {
            let mut next: Vec<u8> = if st.digest_days.contains(&idx) { st.digest_days.iter().copied().filter(|d| *d != idx).collect() } else { st.digest_days.iter().copied().chain([idx]).collect() };
            next.sort();
            if next.is_empty() {
                return;
            }
            st.digest_cadence = r::cadence_of(&next);
            st.digest_days = next;
        }
        cx.notify();
    }

    pub fn digest_dialog(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let st = &self.tabs;
        let editing = st.digest_editing.clone();
        let connected = r::connected_channels(&d.config, d.tabs.signal_bridge_ready);
        let mut channel_options: Vec<&str> = connected.clone();
        if !st.digest_channel.is_empty() && !connected.contains(&st.digest_channel.as_str()) {
            channel_options.insert(0, st.digest_channel.as_str());
        }
        let channel_options: Vec<(String, String)> = channel_options.iter().map(|c| (c.to_string(), r::channel_meta(c).0.to_string())).collect();
        let label = read(&st.digest_label, cx);
        let time = read(&st.digest_time, cx);
        let hours = number(&st.digest_hours, 1., 1., 168., cx);
        let valid = !label.trim().is_empty() && !st.digest_channel.is_empty() && !st.digest_days.is_empty() && r::is_valid_time(&time);

        let close = close_x("as-digest-x").on_click(cx.listener(|this, _, _, cx| {
            this.close_tab_dialogs();
            cx.notify();
        }));
        let title = dialog_title("calendar", if editing.is_some() { "Edit digest".into() } else { "New scheduled digest".into() }, None, close);

        let field = |cap: &str, body: AnyElement| div().flex().flex_col().gap(px(6.)).child(caption(cap)).child(body);

        let channel_select = if channel_options.is_empty() {
            div().flex().child(crate::assistant_forms::trigger("as-dg-channel-none".into(), "No connected channels".into(), false, false)).into_any_element()
        } else {
            let cur = st.digest_channel.clone();
            let lbl = if cur.is_empty() { "Select a channel".to_string() } else { r::channel_meta(&cur).0.to_string() };
            self.picker("digest-channel", lbl, false, channel_options.clone(), &cur, |p, v| p.tabs.digest_channel = v, cx).into_any_element()
        };
        let deliver = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(caption("Deliver to"))
            .child(channel_select)
            .child(sans(11.).text_color(t::fg3()).child(if channel_options.is_empty() { "Connect Signal, Matrix, or a webhook in Settings first." } else { "Only your connected channels appear here." }));

        let st = &self.tabs;
        let (rail, tabs) = segmented("as-dg-cad", [("daily", "Daily"), ("weekly", "Weekly"), ("custom", "Custom")].iter().map(|(v, l)| (l.to_string(), st.digest_cadence == *v)).collect());
        let mut cadence = rail.w_full();
        for (i, tab) in tabs.into_iter().enumerate() {
            let v = ["daily", "weekly", "custom"][i];
            cadence = cadence.child(tab.flex_1().justify_center().on_click(cx.listener(move |this, _, _, cx| this.pick_cadence(v, cx))));
        }
        let mut days = div().flex().gap(px(6.));
        for (idx, letter) in DAYS {
            let on = st.digest_days.contains(&idx);
            days = days.child(
                div()
                    .id(eid(format!("as-dg-day-{idx}")))
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .h(px(32.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if on { t::accent() } else { t::border() })
                    .bg(if on { t::accent_dim() } else { t::sunken() })
                    .cursor_pointer()
                    .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(if on { t::accent() } else { t::fg3() }).child(letter))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_day(idx, cx))),
            );
        }
        let tz = st.digest_tz.clone();
        let mut zones: Vec<(String, String)> = st.zones.iter().map(|z| (z.to_string(), z.to_string())).collect();
        if !st.zones.contains(&tz.as_str()) {
            zones.insert(0, (tz.clone(), tz.clone()));
        }
        let schedule = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(caption("Schedule"))
            .child(cadence)
            .child(days)
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(field("Send time", div().flex().child(input_box(&self.tabs.digest_time, true)).into_any_element()).flex_1())
                    .child(field("Timezone", self.picker("digest-tz", tz.clone(), false, zones, &tz, |p, v| p.tabs.digest_tz = v, cx).into_any_element()).flex_1()),
            );

        let st = &self.tabs;
        let (rail, tabs) = segmented("as-dg-lb", vec![("Since the last digest".into(), !st.digest_fixed), ("Fixed window".into(), st.digest_fixed)]);
        let mut lookback = rail.w_full();
        for (i, tab) in tabs.into_iter().enumerate() {
            lookback = lookback.child(tab.flex_1().justify_center().on_click(cx.listener(move |this, _, _, cx| {
                this.tabs.digest_fixed = i == 1;
                cx.notify();
            })));
        }
        let mut covers = div().flex().flex_col().gap(px(8.)).child(caption("What it covers")).child(lookback);
        if st.digest_fixed {
            covers = covers.child(div().flex().items_center().gap(px(8.)).pt(px(2.)).child(div().w(px(96.)).flex().child(input_box(&self.tabs.digest_hours, true))).child(sans(12.).text_color(t::fg3()).child("hours")));
        }

        let st = &self.tabs;
        let edit_preview = editing.as_ref().and_then(|id| d.state.as_ref().and_then(|s| s.digest_state.as_ref()).and_then(|ds| ds.last_preview.clone()).filter(|p| p.0 == *id));
        let awaiting_preview = st.awaiting.as_ref().is_some_and(|(id, preview, _)| *preview && Some(id) == editing.as_ref());
        let preview_body = match (&editing, awaiting_preview, &edit_preview) {
            (None, ..) => sans(12.).text_color(t::fg3()).child("Save the digest first, then generate a preview.").into_any_element(),
            (_, true, _) => sans(12.).text_color(t::fg3()).child("Generating… the agent renders this within ~30s.").into_any_element(),
            (_, _, Some(p)) => div().id("as-dg-preview").max_h(px(224.)).overflow_y_scroll().child(mono(11.).text_color(t::fg2()).child(p.2.clone())).into_any_element(),
            _ => sans(12.).text_color(t::fg3()).child("Generate a preview to see the digest text.").into_any_element(),
        };
        let gen_id = editing.clone();
        let ns = d.ns();
        let ns_gen = ns.clone();
        let preview = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div().flex().items_center().justify_between().child(caption("Preview")).child(ui::button("as-dg-gen", Some("eye"), "Generate preview").when(gen_id.is_none(), |d| d.opacity(0.5)).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(id) = &gen_id {
                        this.send_digest_now(&ns_gen, id, true, cx);
                    }
                }))),
            )
            .child(div().p(px(12.)).rounded(px(6.)).border_1().border_color(t::border()).bg(gpui::rgba(0x00000040)).child(preview_body));

        let enabled = st.digest_enabled;
        let save = primary_button("as-dg-save", "Save digest", valid).on_click(cx.listener(move |this, _, _, cx| {
            if !valid {
                return;
            }
            let st = &this.tabs;
            let input = r::Digest {
                id: String::new(),
                enabled: st.digest_enabled,
                label: read(&st.digest_label, cx),
                channel: st.digest_channel.clone(),
                days: st.digest_days.clone(),
                time: read(&st.digest_time, cx).trim().to_string(),
                timezone: st.digest_tz.clone(),
                lookback_hours: st.digest_fixed.then_some(hours.floor() as u32),
                created_at: String::new(),
            };
            let editing = st.digest_editing.clone();
            match r::save_digest_updates(&this.cfg(), &input, editing.as_deref(), &crate::assistant_page::uuid(), chrono::Utc::now().timestamp_millis()) {
                Ok(u) => {
                    this.close_tab_dialogs();
                    this.patch_config(&ns, if editing.is_some() { "Save this digest" } else { "Create this digest" }, u, None, cx);
                }
                Err(e) => {
                    this.error = Some(e);
                    cx.notify();
                }
            }
        }));
        let footer = div().child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(switch("as-dg-enabled", enabled, t::accent()).on_click(cx.listener(|this, _, _, cx| {
                            this.tabs.digest_enabled = !this.tabs.digest_enabled;
                            cx.notify();
                        })))
                        .child(sans(12.).text_color(t::fg2()).child("Enabled")),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(ui::button("as-dg-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                            this.close_tab_dialogs();
                            cx.notify();
                        })))
                        .child(save),
                ),
        );
        let body = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .pt(px(10.))
            .child(sans(12.).line_height(px(18.)).text_color(t::fg3()).child("A short synopsis of overnight incidents, fixes, and current health, delivered on your schedule."))
            .child(field("Label", div().flex().child(input_box(&self.tabs.digest_label, false)).into_any_element()))
            .child(deliver)
            .child(schedule)
            .child(covers)
            .child(preview);
        self.modal("as-digest-dialog", 576., title, body, footer, cx)
    }

    // ── audits ──────────────────────────────────────────────────────────

    pub fn render_audits(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().gap(px(10.));
        let ent = r::entitlement();
        for (kind, title, ic, desc, display) in r::AUDIT_SKILLS {
            let gate = r::can_run_audit(kind, ent.as_ref());
            let action = match &gate {
                Ok(()) => div()
                    .flex_none()
                    .child(primary_button(eid(format!("as-audit-{kind}")), "Run audit", true).on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(AssistantEvent::Ask(r::audit_command(kind), Some(display.to_string())));
                    })))
                    .into_any_element(),
                Err(_) => pro_pill().into_any_element(),
            };
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .p(px(16.))
                    .rounded(px(8.))
                    .bg(t::elevated())
                    .border_1()
                    .border_color(t::border())
                    .when(gate.is_err(), |d| d.opacity(0.6))
                    .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(12.))
                            .child(div().mt(px(2.)).child(icon(ic, 18., t::accent())))
                            .child(div().flex().flex_col().min_w(px(0.)).gap(px(2.)).child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(title)).child(sans(12.).text_color(t::fg3()).child(desc))),
                    )
                    .child(action),
                    )
                    .when_some(gate.err(), |d, reason| d.child(sans(12.).mt(px(12.)).pt(px(12.)).border_t_1().border_color(t::border()).text_color(t::fg3()).child(reason))),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Audit skills"))
                    .child(sans(12.).text_color(t::fg3()).child("Focused, deterministic audits of your cluster. Run one and Rigel walks the findings with you in chat, with a one-click fix for each.")),
            )
            .child(list)
            .into_any_element()
    }
}
