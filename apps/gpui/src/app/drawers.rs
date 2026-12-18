//! The detail drawer: `render_drawer` picks the drawer for a row's kind; each
//! family lives in its own file under `drawers/`. A drawer fills [`Parts`] and
//! hands them to `finish_drawer`, which adds Related and the metadata sections
//! and draws the frame. To add a drawer: a file here plus one dispatch arm.

use serde_json::Value;

use super::*;

mod backups;
mod events;
mod flow;
mod helm;
mod history;
pub(super) use history::HistoryDiff;
pub(super) mod nodes;
mod pod;
mod resource;

/// What a drawer shows above the shared sections.
pub(super) struct Parts<'a> {
    pub color: Rgba,
    pub sub: String,
    /// A status chip beside the name.
    pub chip: Option<gpui::Div>,
    pub buttons: gpui::Div,
    pub body: gpui::Div,
    /// The object, for the Related and metadata sections.
    pub raw: Option<&'a Value>,
    pub selector: Option<&'a Value>,
    /// Kinds the drawer already shows above its Related section.
    pub related_skip: Option<&'static [&'static str]>,
}

impl Parts<'_> {
    pub fn new() -> Self {
        Parts {
            color: t::fg3(),
            sub: String::new(),
            chip: None,
            buttons: div().flex().gap(px(8.)),
            body: div().flex().flex_col(),
            raw: None,
            selector: None,
            related_skip: None,
        }
    }
}

impl RigelApp {
    pub(super) fn render_drawer(&self, id: RowId, cx: &mut Context<Self>) -> AnyElement {
        let (kind, key) = &id;
        if self.panel == Panel::Databases && matches!(*kind, crate::backups::CLUSTERS | "deployments" | "statefulsets") {
            return self.render_database_drawer(&id, cx);
        }
        if let Some(d) = self.render_list_drawer(&id, cx) {
            return d;
        }
        match *kind {
            panels::HELM_KIND => self.render_helm_drawer(key, cx),
            "pods" => self.pod_drawer(key, cx),
            "deployments" => self.deployment_drawer(key, cx),
            "nodes" => self.node_drawer(key, cx),
            "events" => self.events_drawer(key, cx),
            crate::connectivity::KIND => self.render_flow_drawer(key, cx),
            k if crate::config_editors::KINDS.contains(&k) => self.config_drawer(&id, cx),
            k if k == crate::backups::BACKUPS || k == crate::backups::SNAPSHOTS => self.backup_drawer(k, key, cx),
            other => self.resource_drawer(other, key, cx),
        }
    }

    /// Related and the metadata sections under the drawer's own, in its frame.
    fn finish_drawer(&self, kind: &str, key: &Key, parts: Parts, cx: &mut Context<Self>) -> AnyElement {
        let Parts { color, sub, chip, buttons, mut body, raw, selector, related_skip } = parts;
        if let Some(v) = raw {
            if let Some(skip) = related_skip {
                body = body.children(self.related_section(kind, v, skip, cx));
            }
            body = body.children(self.meta_sections(kind, key, v, selector, cx));
        }
        let content = div().id(SharedString::from(format!("drawer-scroll-{}-{}", key.0, key.1))).flex_1().overflow_y_scroll().child(body.flex_none()).into_any_element();
        self.drawer_frame(color, key, chip, sub, buttons, content, cx)
    }

    /// A chip that opens another row ("Deployment web →").
    fn nav_link(&self, i: &'static str, label: String, to: Panel, target: RowId, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id(SharedString::from(format!("link-{label}")))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(26.))
            .px(px(8.))
            .rounded(px(4.8))
            .bg(t::white_a(0x0d))
            .border_1()
            .border_color(t::border_strong())
            .cursor_pointer()
            .child(icon(i, 13., t::fg2()))
            .child(mono(12.).font_weight(FontWeight::SEMIBOLD).child(label))
            .child(icon("arrow-right", 13., t::fg2()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.navigate(to);
                this.select(Some(target.clone()));
                cx.notify();
            }))
    }

    pub(super) fn drawer_gone(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w(px(DRAWER_W))
            .flex_none()
            .p(px(20.))
            .bg(t::elevated())
            .border_l_1()
            .border_color(t::border())
            .child(sans(12.).text_color(t::fg2()).child("This object is gone."))
            .child(
                div().pt(px(10.)).child(ui::button("close-gone", Some("x"), "Close").on_click(cx.listener(|this, _, _, cx| {
                    this.select(None);
                    cx.notify();
                }))),
            )
            .into_any_element()
    }

    /// The drawer header (dot, name, namespace, optional status chip, close),
    /// subtitle and toolbar over `content`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn drawer_frame(&self, color: Rgba, key: &Key, chip: Option<gpui::Div>, sub: String, buttons: gpui::Div, content: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(DRAWER_W))
            .bg(t::elevated())
            .border_l_1()
            .border_color(t::border())
            .child(
                div()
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
                            .child(div().pt(px(6.)).child(dot(color, false)))
                            // Long names wrap (breaking mid-word if they must) rather than being cut off.
                            .child(mono(16.).font_weight(FontWeight::BOLD).min_w(px(0.)).flex_shrink(1.).child(key.1.clone()))
                            .when(!key.0.is_empty(), |d| d.child(ns_pill(key.0.clone())))
                            .children(chip)
                            .child(div().flex_1())
                            .child(icon_button("close", "x", 26., t::fg2()).on_click(cx.listener(|this, _, _, cx| {
                                this.select(None);
                                cx.notify();
                            }))),
                    )
                    .child(sans(12.).text_color(t::fg2()).child(sub))
                    .child(buttons.items_center().children(self.drawer_more(cx))),
            )
            .child(content)
            .into_any_element()
    }
}
