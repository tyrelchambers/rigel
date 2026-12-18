//! The drawer's History section: what the change recorder (crate::timeline)
//! saw happen to this object, newest first. A row expands to the diff against
//! the version before it, and any recorded version can be restored through
//! the confirm sheet (an applyManifest the ledger can undo).

use chrono::Utc;

use super::*;
use crate::diff::{self, Context as DiffContext};
use crate::timeline;
use crate::timeline_store::{Op, Row};

/// An expanded row's diff and the manifest to restore it.
pub struct HistoryDiff {
    /// Unified diff text for `ui::diff_view`.
    pub text: String,
    /// The recorded object, for Compare with current.
    pub obj: Option<serde_json::Value>,
    /// None when the version can't be restored (a Secret, or no object kept).
    pub restore: Option<String>,
    /// The version before the change, to roll it back (not for Secrets).
    pub rollback: Option<String>,
    /// Why there's no diff ("No earlier version was recorded").
    pub note: Option<&'static str>,
}

const MAX_ROWS: usize = 50;

fn work_out(ctx: &str, row: &Row) -> HistoryDiff {
    let entry = timeline::entry(ctx, row);
    let obj = entry.as_ref().and_then(|e| e.obj.clone());
    let obj_for_compare = obj.clone();
    let restore = obj.as_ref().filter(|_| row.kind != "secrets").map(ui::to_yaml);
    let after = if row.op.is_delete() { None } else { obj.as_ref().map(ui::to_yaml) };
    let before = timeline::previous(ctx, row).map(|v| ui::to_yaml(&v));
    let rollback = before.clone().filter(|_| row.kind != "secrets" && !row.op.is_delete());
    let (text, note) = match (before, after) {
        (Some(b), Some(a)) => (diff::diff(&b, &a, DiffContext::Lines(3)).text, None),
        (None, Some(a)) => (
            diff::diff("", &a, DiffContext::Full).text,
            Some(if row.op == Op::ChangedWhileClosed { "Changed while Rigel was closed, and no earlier version was recorded. This is the version found at launch." } else { "No earlier version was recorded. This is the version after the change." }),
        ),
        _ => (String::new(), Some("The object was deleted. This is the last version Rigel saw.")),
    };
    HistoryDiff { text, obj: obj_for_compare, restore, rollback, note }
}

fn who(row: &Row) -> Option<String> {
    match (&row.by, &row.action) {
        (Some(_), Some(a)) => Some(format!("{a}, from Rigel")),
        (Some(b), None) => Some(format!("by {b}")),
        _ => None,
    }
}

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
        let rows = timeline::history(&ctx, kind, &key.0, &key.1);
        let open = self.open_sections.contains("history");
        let mut body = div().flex().flex_col();
        if open {
            if rows.is_empty() {
                let since = timeline::index(&ctx).read().unwrap().coverage.first().map(|(s, _)| *s);
                let text = match since.and_then(chrono::DateTime::from_timestamp_millis) {
                    Some(t) => format!("No changes recorded since {}.", t.with_timezone(&chrono::Local).format("%b %-d, %H:%M")),
                    None if !timeline::prefs().enabled => "Change recording is off. Turn it on in Settings.".into(),
                    None => "No changes recorded yet.".into(),
                };
                body = body.child(sans(12.).text_color(t::fg3()).child(text));
            }
            let now = Utc::now();
            for (i, row) in rows.iter().take(MAX_ROWS).enumerate() {
                body = body.child(self.history_row(&ctx, i, row, now, cx));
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
        let (ic, color) = match row.op {
            Op::Warning => ("triangle-alert", t::warn()),
            Op::Deleted | Op::DeletedWhileClosed => ("trash-2", t::bad()),
            Op::Created | Op::CreatedWhileClosed => ("plus", t::ok()),
            _ => ("history", t::fg2()),
        };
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
            let stamp = when.with_timezone(&chrono::Local).format("%b %-d, %H:%M").to_string();
            let newest = i == 0;
            let apply = |label: String, yaml: String| Action { kind: "applyManifest".into(), label: Some(label), manifest: Some(yaml), apply_source: Some("timeline-restore".into()), ..Default::default() };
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
