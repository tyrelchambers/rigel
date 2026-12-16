//! The header's update chip (apps/web/src/shell/AppUpdateChip.tsx) and the
//! version check behind it (apps/desktop/src/appUpdate.ts): compare this
//! build's version with the latest GitHub release of the public repo, at
//! start and every six hours.
//!
//! The native build has no self-installer yet, so the chip always takes
//! Electron's download-page path ("Update available" → opens the release
//! page); the download / "Restart to update" states aren't reachable.

use std::time::Duration;

use gpui::{AppContext, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, px};

use crate::theme as t;
use crate::ui::{icon, mono, sans};

const REPO: &str = "tyrelchambers/rigel";
const SIX_HOURS: Duration = Duration::from_secs(6 * 60 * 60);

/// releaseUrlFor: the GitHub release page of a version tag.
pub fn release_url_for(version: &str) -> String {
    format!("https://github.com/{REPO}/releases/tag/v{}", version.trim_start_matches('v'))
}

/// compareVersions: dotted numeric, leading `v` and any -pre/+build ignored.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |v: &str| -> Vec<u64> {
        let core = v.trim_start_matches('v').split(['-', '+']).next().unwrap_or("");
        core.split('.').map(|n| n.trim().parse::<u64>().unwrap_or(0)).collect()
    };
    let (pa, pb) = (parse(a), parse(b));
    for i in 0..pa.len().max(pb.len()) {
        let o = pa.get(i).unwrap_or(&0).cmp(pb.get(i).unwrap_or(&0));
        if o.is_ne() {
            return o;
        }
    }
    std::cmp::Ordering::Equal
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    compare_versions(latest, current).is_gt()
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub struct AppUpdate {
    /// (version, release page) when a newer release exists.
    available: Option<(String, String)>,
}

impl AppUpdate {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                let r = cx.background_spawn(async move { crate::settings_page::fetch_latest() }).await;
                let alive = this.update(cx, |this, cx| {
                    // Every failure reads as "no update", like checkForUpdate.
                    this.available = r.ok().filter(|(v, _, _)| !v.is_empty() && is_newer(v, current_version())).map(|(v, url, _)| {
                        let url = if url.is_empty() { release_url_for(&v) } else { url };
                        (v, url)
                    });
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(SIX_HOURS).await;
            }
        })
        .detach();
        Self { available: None }
    }
}

impl Render for AppUpdate {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let Some((version, url)) = self.available.clone() else { return div() };
        div().child(
            div()
                .id("app-update")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h(px(26.))
                .px(px(11.))
                .mr(px(10.))
                .rounded(px(20.))
                .bg(t::accent_dim())
                .border_1()
                .border_color(t::accent().alpha(0.36))
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .child(icon("download", 13., t::accent()))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(gpui::rgb(0x7dd3fc)).child("Update available"))
                .child(mono(10.).text_color(t::accent()).child(version))
                .on_click(move |_, _, cx| cx.open_url(&url)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("0.16.0", "0.0.1"));
        assert!(is_newer("v1.2.10", "1.2.9"));
        assert!(!is_newer("1.2.0", "1.2"));
        assert!(!is_newer("1.2.0-beta.1", "1.2.0"));
        assert!(!is_newer("0.9.9", "1.0.0"));
        assert_eq!(release_url_for("v0.16.0"), "https://github.com/tyrelchambers/rigel/releases/tag/v0.16.0");
    }
}
