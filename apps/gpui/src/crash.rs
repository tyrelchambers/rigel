//! Crash handling: a panic hook that appends to gpui-crash.log, and the
//! fallback screen a page that panicked while rendering shows instead
//! (Electron's root ErrorBoundary: "Rigel hit an unexpected error").

use std::io::Write;
use std::sync::Mutex;

use gpui::{AnyElement, FontWeight, div, prelude::*, px};

use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

pub const LOG_FILE: &str = "gpui-crash.log";

static LAST: Mutex<Option<String>> = Mutex::new(None);

/// Log every panic (message, place, thread, backtrace) to the crash log, then
/// run the default hook so it still prints to stderr.
pub fn install_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".into());
        let place = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        let text = format!("{msg}\n  at {place} (thread {thread})");
        let trace = std::backtrace::Backtrace::force_capture();
        if let Some(p) = crate::prefs::data_file(LOG_FILE) {
            if let Some(d) = p.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "[{}] {text}\n{trace}\n", chrono::Utc::now().to_rfc3339());
            }
        }
        if let Ok(mut l) = LAST.lock() {
            *l = Some(text);
        }
        default(info);
    }));
}

/// Run `f`; a panic inside it comes back as the hook's message instead of unwinding further.
pub fn catch<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .map_err(|_| LAST.lock().ok().and_then(|mut l| l.take()).unwrap_or_else(|| "Rigel panicked while rendering.".into()))
}

/// The fallback screen. `try_again` re-renders; `reload` opens a fresh window.
pub fn render(message: &str, try_again: impl IntoElement, reload: impl IntoElement) -> AnyElement {
    let log = crate::prefs::data_file(LOG_FILE).map(|p| p.display().to_string()).unwrap_or_default();
    div()
        .flex()
        .size_full()
        .items_center()
        .justify_center()
        .p(px(32.))
        .bg(t::sunken())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(16.))
                .w_full()
                .max_w(px(512.))
                .p(px(24.))
                .rounded(px(10.8))
                .border_1()
                .border_color(t::border_strong())
                .bg(t::elevated())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(icon("triangle-alert", 16., t::bad()))
                        .child(sans(14.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child("Rigel hit an unexpected error")),
                )
                .child(sans(12.).text_color(t::fg2()).child(
                    "The interface stopped rendering. Reloading usually clears it. If it keeps happening, the details below are what to report.",
                ))
                .child(
                    div()
                        .id("crash-details")
                        .max_h(px(256.))
                        .overflow_y_scroll()
                        .p(px(12.))
                        .rounded(px(8.4))
                        .border_1()
                        .border_color(t::border())
                        .bg(t::sunken())
                        .child(mono(12.).text_color(t::fg3()).child(message.to_string()))
                        .when(!log.is_empty(), |d| d.child(mono(11.).mt(px(8.)).text_color(t::fg3()).child(format!("Logged to {log}")))),
                )
                .child(div().flex().justify_end().gap(px(8.)).child(try_again).child(reload)),
        )
        .into_any_element()
}

/// The fallback's two buttons, styled like Electron's outline and primary buttons.
pub fn buttons() -> (gpui::Stateful<gpui::Div>, gpui::Stateful<gpui::Div>) {
    (ui::button("crash-try-again", None, "Try again"), crate::assistant_page::primary_button("crash-reload", "Reload", true))
}
