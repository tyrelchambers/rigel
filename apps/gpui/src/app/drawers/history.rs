//! The drawer's History section: what the change recorder (crate::timeline)
//! saw happen to this object, newest first. A row expands to the diff against
//! the version before it, and any recorded version can be restored through
//! the confirm sheet (an applyManifest the ledger can undo).

use chrono::Utc;

use super::*;
use crate::timeline;
use crate::timeline_page::{apply_action, op_look, stamp, who, work_out};
pub use crate::timeline_page::HistoryDiff;
use crate::timeline_store::Row;

const MAX_ROWS: usize = 50;

impl RigelApp {
    /// The `'static` kind name for a recorded kind.
    fn row_kind(&self, kind: &str) -> Option<&'static str> {
        timeline::RECORDED.iter().copied().find(|k| *k == kind)
    }

    pub(in crate::app) fn history_section(&self, kind: &str, key: &Key, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !timeline::recorded(kind) || self.source.demo {
            return None;
        }
        let ctx = self.kube_context();
        let open = self.open_sections.contains("history");
        if timeline::is_hidden(kind, &key.0, &key.1) {
            let (k, ns, name) = (kind.to_string(), key.0.clone(), key.1.clone());
            let own = timeline::prefs().hidden.contains(&crate::timeline_store::state_key(kind, &key.0, &key.1));
            let body = div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(sans(12.).text_color(t::fg3()).child(if own { "This object's changes are hidden from your timeline." } else { "This is Rigel's own bookkeeping, rewritten as the assistant works, so its changes aren't recorded." }))
                .when(own, |d| {
                    d.child(div().flex().child(ui::button("hist-unhide", Some("eye"), "Show its changes again").on_click(cx.listener(move |_, _, _, cx| {
                        timeline::set_hidden(&k, &ns, &name, false);
                        cx.notify();
                    }))))
                });
            return Some(collapsible("history", "History", None, open, body, cx));
        }
        let rows = timeline::history(&ctx, kind, &key.0, &key.1);
        let mut body = div().flex().flex_col();
        if open {
            if rows.is_empty() {
                let (since, status) = {
                    let i = timeline::index(&ctx);
                    let r = i.read().unwrap();
                    (r.coverage.first().map(|(s, _)| *s), r.status.clone())
                };
                let text = match since.and_then(chrono::DateTime::from_timestamp_millis) {
                    _ if status == timeline::Status::NotInstalled => "The change timeline isn't set up in this cluster. Set it up on the Timeline page.".into(),
                    _ if status == timeline::Status::NoAccess => "You don't have access to this cluster's change timeline.".into(),
                    _ if status == timeline::Status::Checking => "Loading changes…".into(),
                    Some(t) => format!("No changes recorded since {}.", t.with_timezone(&chrono::Local).format("%b %-d, %H:%M")),
                    None => "No changes recorded yet.".into(),
                };
                body = body.child(sans(12.).text_color(t::fg3()).child(text));
            }
            let now = Utc::now();
            for (i, row) in rows.iter().take(MAX_ROWS).enumerate() {
                body = body.child(self.history_row(&ctx, i, row, now, cx));
            }
            if !rows.is_empty() {
                let (k, ns, name) = (kind.to_string(), key.0.clone(), key.1.clone());
                body = body.child(
                    div().flex().pt(px(8.)).child(ui::button("hist-hide", Some("eye-off"), "Hide this object's changes").on_click(cx.listener(move |_, _, _, cx| {
                        timeline::set_hidden(&k, &ns, &name, true);
                        cx.notify();
                    }))),
                );
            }
            if rows.len() > MAX_ROWS {
                body = body.child(sans(11.).text_color(t::fg3()).pt(px(8.)).child(format!("{} older changes not shown", rows.len() - MAX_ROWS)));
            }
        }
        Some(collapsible("history", "History", Some(rows.len()), open, body, cx))
    }

    fn history_row(&self, ctx: &str, i: usize, row: &Row, now: chrono::DateTime<Utc>, cx: &mut Context<Self>) -> AnyElement {
        let id = (row.day.clone(), row.offset);
        let open = self.history_open.as_ref() == Some(&id);
        let when = chrono::DateTime::from_timestamp_millis(row.t).unwrap_or(now);
        let (ic, color) = op_look(row.op);
        let toggle = id.clone();
        let mut d = div().flex().flex_col().gap(px(8.)).py(px(8.)).when(i > 0, |d| d.border_t_1().border_color(t::border())).child(
            div()
                .id(SharedString::from(format!("hist-{}-{}", row.day, row.offset)))
                .flex()
                .items_start()
                .gap(px(8.))
                .cursor_pointer()
                .child(div().pt(px(2.)).child(icon(ic, 13., color)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .gap(px(2.))
                        .child(sans(12.).font_weight(FontWeight::MEDIUM).child(row.summary.clone()))
                        .child(
                            sans(11.)
                                .text_color(t::fg3())
                                .child([Some(crate::list_parity::fuzzy_rel(when, now)), who(row)].into_iter().flatten().collect::<Vec<_>>().join(" · ")),
                        ),
                )
                .when(row.op.is_change(), |d| d.child(icon(if open { "chevron-down" } else { "chevron-right" }, 13., t::fg3())))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.history_open = if this.history_open.as_ref() == Some(&toggle) { None } else { Some(toggle.clone()) };
                    cx.notify();
                })),
        );
        if open && row.op.is_change() {
            let mut cache = self.history_diff.borrow_mut();
            if cache.as_ref().map(|(k, _)| k) != Some(&id) {
                *cache = Some((id.clone(), work_out(ctx, row)));
            }
            let diff = &cache.as_ref().unwrap().1;
            d = d.children(diff.note.map(|n| sans(11.).text_color(t::fg3()).child(n)));
            if !diff.text.is_empty() {
                d = d.child(ui::diff_view(SharedString::from(format!("hist-diff-{}-{}", row.day, row.offset)), &diff.text, 320.));
            }
            let mut buttons = div().flex().flex_wrap().gap(px(8.));
            let stamp = stamp(row.t);
            let newest = i == 0;
            let apply = apply_action;
            if let Some(yaml) = diff.rollback.clone() {
                let a = apply(format!("Roll back {}: {}", row.name, row.summary), yaml);
                buttons = buttons.child(ui::button(SharedString::from(format!("hist-rollback-{}", row.offset)), Some("rotate-ccw"), "Roll back this change").on_click(cx.listener(move |this, _, window, cx| {
                    actions::open_confirm(this, a.clone(), window, cx);
                })));
            }
            if let (Some(obj), false) = (diff.obj.clone().filter(|_| !newest), row.op.is_delete()) {
                let (kind, key, label) = (self.row_kind(&row.kind), (row.ns.clone(), row.name.clone()), stamp.clone());
                if let Some(kind) = kind {
                    buttons = buttons.child(ui::button(SharedString::from(format!("hist-compare-{}", row.offset)), Some("arrow-right-left"), "Compare with current").on_click(cx.listener(
                        move |this, _, window, cx| this.open_compare_version((kind, key.clone()), label.clone(), obj.clone(), window, cx),
                    )));
                }
            }
            if let Some(yaml) = diff.restore.clone().filter(|_| !newest || row.op.is_delete()) {
                let a = apply(format!("Restore {} to the version from {stamp}", row.name), yaml);
                buttons = buttons.child(ui::button(SharedString::from(format!("hist-restore-{}", row.offset)), Some("history"), "Restore this version").on_click(cx.listener(move |this, _, window, cx| {
                    actions::open_confirm(this, a.clone(), window, cx);
                })));
            }
            if row.kind == "secrets" {
                d = d.child(sans(11.).text_color(t::fg3()).child("Secret values are never stored, so a Secret can't be restored from History."));
            }
            d = d.child(buttons);
        }
        d.into_any_element()
    }
}
