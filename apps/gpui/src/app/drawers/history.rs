//! The drawer's History section: what the change recorder (crate::timeline)
//! saw happen to this object, newest first. A row expands to the diff against
//! the version before it, and any recorded version can be restored through
//! the confirm sheet (an applyManifest the ledger can undo).

use chrono::Utc;

use super::*;
use crate::timeline::{self, DiffLine};
use crate::timeline_store::{Op, Row};

/// An expanded row's diff and the manifest to restore it.
pub struct HistoryDiff {
    pub lines: Vec<DiffLine>,
    /// None when the version can't be restored (a Secret, or no object kept).
    pub restore: Option<String>,
    /// Why there's no diff ("No earlier version was recorded").
    pub note: Option<&'static str>,
}

const MAX_ROWS: usize = 50;

fn work_out(ctx: &str, row: &Row) -> HistoryDiff {
    let entry = timeline::entry(ctx, row);
    let obj = entry.as_ref().and_then(|e| e.obj.clone());
    let restore = obj.as_ref().filter(|_| row.kind != "secrets").map(ui::to_yaml);
    let after = if row.op.is_delete() { None } else { obj.as_ref().map(ui::to_yaml) };
    let before = timeline::previous(ctx, row).map(|v| ui::to_yaml(&v));
    match (before, after) {
        (Some(b), Some(a)) => HistoryDiff { lines: timeline::line_diff(&b, &a), restore, note: None },
        (None, Some(a)) => HistoryDiff {
            lines: a.lines().map(|l| DiffLine::Added(l.to_string())).collect(),
            restore,
            note: Some(if row.op == Op::ChangedWhileClosed { "Changed while Rigel was closed, so there's no diff. This is the version found at launch." } else { "No earlier version was recorded. This is the version after the change." }),
        },
        _ => HistoryDiff { lines: Vec::new(), restore, note: Some("The object was deleted.") },
    }
}

fn who(row: &Row) -> Option<String> {
    match (&row.by, &row.action) {
        (Some(_), Some(a)) => Some(format!("{a}, from Rigel")),
        (Some(b), None) => Some(format!("by {b}")),
        _ => None,
    }
}

pub(super) fn diff_view(lines: &[DiffLine]) -> gpui::Div {
    let mut d = div().flex().flex_col().py(px(6.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border()).overflow_hidden();
    for l in lines {
        let (mark, text, fg, bg) = match l {
            DiffLine::Same(s) => (" ", s.clone(), t::fg2(), None),
            DiffLine::Added(s) => ("+", s.clone(), t::ok(), Some(gpui::rgba(0x10b98122))),
            DiffLine::Removed(s) => ("-", s.clone(), t::bad(), Some(gpui::rgba(0xef444422))),
            DiffLine::Skipped(n) => ("", format!("… {n} unchanged line{}", if *n == 1 { "" } else { "s" }), t::fg3(), None),
        };
        d = d.child(
            div()
                .flex()
                .px(px(8.))
                .when_some(bg, |d, bg| d.bg(bg))
                .child(mono(11.).w(px(14.)).flex_none().text_color(fg).child(mark))
                .child(mono(11.).min_w(px(0.)).text_color(fg).whitespace_nowrap().child(text)),
        );
    }
    d
}

impl RigelApp {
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
            if !diff.lines.is_empty() {
                d = d.child(div().id(SharedString::from(format!("hist-diff-{}", row.offset))).max_h(px(320.)).overflow_scroll().child(diff_view(&diff.lines)));
            }
            let mut buttons = div().flex().gap(px(8.));
            if let Some(yaml) = diff.restore.clone() {
                let label = format!("Restore {} to the version from {}", row.name, when.with_timezone(&chrono::Local).format("%b %-d, %H:%M"));
                buttons = buttons.child(ui::button(SharedString::from(format!("hist-restore-{}", row.offset)), Some("rotate-ccw"), "Restore this version").on_click(cx.listener(
                    move |this, _, window, cx| {
                        let a = Action { kind: "applyManifest".into(), label: Some(label.clone()), manifest: Some(yaml.clone()), apply_source: Some("timeline-restore".into()), ..Default::default() };
                        actions::open_confirm(this, a, window, cx);
                    },
                )));
            } else if row.kind == "secrets" {
                d = d.child(sans(11.).text_color(t::fg3()).child("Secret values are never stored, so a Secret can't be restored from History."));
            }
            d = d.child(buttons);
        }
        d.into_any_element()
    }
}
