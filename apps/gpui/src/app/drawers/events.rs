//! The event drawer (EventDrawer.tsx on DetailDrawer.tsx): the title, the
//! object and namespace, Ask Rigel and the object's logs, the message, who it
//! is about (links to that object and the workload a pod belongs to), who
//! reported it and when, other events for the same object, and the raw spec.
//! Read-only: nothing here changes the cluster.

use chrono::Utc;

use super::super::list_drawers::pill;
use super::*;
use crate::events as ev;

/// DrawerSection with a title made at run time.
fn titled(title: String, body: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .px(px(18.))
        .py(px(16.))
        .border_b_1()
        .border_color(t::border())
        .child(sans(10.).font_weight(FontWeight::BOLD).text_color(t::fg3()).child(title.to_uppercase()))
        .child(body)
}

fn fact(label: &'static str, value: impl IntoElement) -> gpui::Div {
    kv(label, div().flex_1().min_w(px(0.)).flex().child(value).into_any_element())
}

impl RigelApp {
    pub(super) fn events_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let Some(e) = s.events.get(key) else { return self.drawer_gone(cx) };
        let now = Utc::now();
        let tone = ev::tone(ev::group(e));
        let ns = ev::namespace(e).to_string();
        let ask = ev::ask_prompt(e);

        // Header: dot, the title (a sentence, so it wraps), namespace, Warning chip.
        let ask2 = ask.clone();
        let mut toolbar = div().flex().flex_wrap().items_center().gap(px(6.)).child(
            ui::button("ev-ask", Some("sparkles"), "Ask Rigel").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(ask2.clone(), cx))),
        );
        if let Some(kind) = ev::log_kind(&e.obj_kind).filter(|_| !e.obj_name.is_empty()) {
            let target: Key = (ns.clone(), e.obj_name.clone());
            toolbar = toolbar.child(ui::button("ev-logs", Some("scroll-text"), format!("{} logs", e.obj_kind)).on_click(cx.listener(move |this, _, _, cx| {
                let v = match kind {
                    "pods" => this.store.pods.get(&target).map(|p| (*p.raw).clone()),
                    "deployments" => this.store.deployments.get(&target).map(|d| (*d.raw).clone()),
                    k => this.store.of(k).get(&target).cloned(),
                };
                this.open_workload_logs(kind, &target, &v.unwrap_or(serde_json::Value::Null), cx);
                cx.notify();
            })));
        }
        toolbar = toolbar.child(div().flex_1()).children(self.drawer_more(cx));
        let header = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(18.))
            .border_b_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(div().flex().flex_none().h(px(22.)).items_center().child(dot(tone.color(), tone.hollow())))
                    .child(
                        // The title is a sentence: it wraps, then the namespace and status follow.
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .flex_col()
                            .gap(px(6.))
                            .child(sans(16.).line_height(px(22.)).font_weight(FontWeight::BOLD).child(ev::title(e)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(ns_pill(if ns.is_empty() { "cluster".to_string() } else { ns.clone() }))
                                    .when(e.warning, |d| d.child(ui::status_chip("Warning", tone.color(), false))),
                            ),
                    )
                    .child(icon_button("close", "x", 26., t::fg2()).on_click(cx.listener(|this, _, _, cx| {
                        this.select(None);
                        cx.notify();
                    }))),
            )
            .child(sans(12.).text_color(t::fg2()).child(ev::drawer_subtitle(e, now)))
            .child(toolbar);

        let mut body = div().flex().flex_col().flex_none();
        if !e.message.is_empty() {
            body = body.child(section("Message", sans(12.).line_height(px(18.)).text_color(t::fg2()).child(e.message.clone())));
        }

        // About: links to the object and the workload a pod belongs to.
        let mut facts = kv_list();
        if !e.obj_name.is_empty() {
            let ic = if e.obj_kind == "Node" { "server" } else { "box" };
            let link = ev::store_kind(&e.obj_kind).map(|k| (k, ev::target_key(k, &ns, &e.obj_name)));
            let p = pill("ev-object", ic, e.obj_name.clone(), link.as_ref().map(|_| "arrow-right")).max_w_full();
            facts = facts.child(fact("Object", match link {
                Some((k, target)) => p
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.go_to(k, target.clone());
                        cx.notify();
                    }))
                    .into_any_element(),
                None => p.cursor_default().into_any_element(),
            }));
        }
        if e.obj_kind == "Pod" {
            if let Some((kind, name)) = s.pods.get(&(ns.clone(), e.obj_name.clone())).and_then(ev::owner_of) {
                let link = ev::store_kind(&kind).map(|k| (k, ev::target_key(k, &ns, &name)));
                let p = pill("ev-owner", "layers", name, link.as_ref().map(|_| "arrow-right")).max_w_full();
                facts = facts.child(fact("Belongs to", match link {
                    Some((k, target)) => p
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.go_to(k, target.clone());
                            cx.notify();
                        }))
                        .into_any_element(),
                    None => p.cursor_default().into_any_element(),
                }));
            }
        }
        let text = |v: String| sans(12.).text_color(t::fg()).child(v);
        if let Some(r) = &e.reporter {
            facts = facts.child(fact("Reported by", text(r.clone())));
        }
        if let Some(first) = e.first {
            facts = facts.child(fact("First seen", text(crate::list_parity::fuzzy_rel(first, now))));
        }
        if let Some(last) = e.last.filter(|l| Some(*l) != e.first) {
            facts = facts.child(fact("Last seen", text(crate::list_parity::fuzzy_rel(last, now))));
        }
        facts = facts.child(fact("Times", text(e.count.to_string())));
        body = body.child(section("About", facts));

        // Other events for the same object, newest first.
        let related = ev::related(s, self.ns.as_deref(), key, e);
        if !related.is_empty() {
            let mut list = div().flex().flex_col().rounded(px(8.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08)).overflow_hidden();
            for (i, (k, r)) in related.into_iter().take(6).enumerate() {
                let rt = ev::tone(ev::group(r));
                let target: RowId = ("events", k.clone());
                list = list.child(
                    div()
                        .id(("ev-related", i))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(9.))
                        .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                        .cursor_pointer()
                        .hover(|d| d.bg(t::white_a(0x0f)))
                        .child(dot(rt.color(), rt.hollow()).size(px(6.)))
                        .child(mono(11.).w(px(112.)).flex_none().truncate().font_weight(FontWeight::SEMIBOLD).child(r.reason.clone()))
                        .child(sans(11.).flex_1().min_w(px(0.)).truncate().text_color(t::fg2()).child(ev::title(r)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select(Some(target.clone()));
                            cx.notify();
                        })),
                );
            }
            let what = if e.obj_kind.is_empty() { "object".to_string() } else { e.obj_kind.to_lowercase() };
            body = body.child(titled(format!("Other events for this {what}"), list));
        }

        // SpecSection: the raw event, collapsed.
        let open = self.open_sections.contains("raw");
        let spec = if open { div().flex().flex_col().child(self.spec_block("events", key, &e.raw, cx)) } else { div() };
        body = body.child(collapsible("raw", "Raw spec", None, open, spec, cx));

        let scroll = div().id(SharedString::from(format!("ev-drawer-{}-{}", key.0, key.1))).flex_1().overflow_y_scroll().child(body).into_any_element();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(DRAWER_W))
            .bg(t::elevated())
            .border_l_1()
            .border_color(t::border())
            .child(header)
            .child(scroll)
            .into_any_element()
    }
}
