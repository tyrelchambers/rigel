//! Embedded Lucide icons (ISC licence, assets/icons/LICENSE-lucide.txt).

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

pub struct Assets;

/// Every icon in `assets/icons`: add a line here to use a new one.
macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        /// (name, asset path, SVG bytes).
        const ICONS: &[(&str, &str, &[u8])] = &[$(($name, concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*];
    };
}

icons![
    "chart-column",
    "chevron-left",
    "arrow-up-right",
    "timer",
    "radar",
    "audio-waveform",
    "scale",
    "badge-check",
    "download",
    "code",
    "zap",
    "cloud",
    "bookmark",
    "notebook-pen",
    "radio",
    "palette",
    "octagon-alert",
    "chart-line",
    "contact",
    "pen-tool",
    "id-card",
    "megaphone",
    "film",
    "images",
    "headphones",
    "music",
    "file-search",
    "files",
    "newspaper",
    "message-circle-more",
    "grid-3x3",
    "wrench",
    "bell-dot",
    "layout-dashboard",
    "book",
    "archive",
    "package-open",
    "table",
    "send",
    "clipboard-list",
    "wind",
    "inbox",
    "hammer",
    "ticket",
    "library",
    "pencil",
    "braces",
    "flag",
    "link",
    "external-link",
    "tag",
    "check",
    "activity",
    "app-window",
    "arrow-down",
    "arrow-left",
    "arrow-right",
    "arrow-right-left",
    "arrow-up",
    "bell",
    "box",
    "boxes",
    "calendar",
    "chevron-down",
    "chevron-right",
    "chevron-up",
    "circle-alert",
    "circle-check",
    "clock",
    "copy",
    "cpu",
    "database",
    "ellipsis",
    "eye",
    "eye-off",
    "moon",
    "plug",
    "grip-vertical",
    "minus",
    "file-input",
    "file-plus",
    "file-text",
    "file-code",
    "folder",
    "folder-plus",
    "folder-tree",
    "gauge",
    "git-branch",
    "git-pull-request",
    "globe",
    "hard-drive",
    "history",
    "info",
    "key-round",
    "layers",
    "layout-grid",
    "list-checks",
    "lock",
    "lock-open",
    "memory-stick",
    "monitor",
    "network",
    "package",
    "play",
    "plus",
    "puzzle",
    "receipt",
    "refresh-cw",
    "rotate-ccw",
    "rotate-cw",
    "scroll-text",
    "search",
    "server",
    "settings",
    "shield-check",
    "signpost",
    "sliders-horizontal",
    "sparkles",
    "square-dashed",
    "square-pen",
    "terminal",
    "trash-2",
    "triangle-alert",
    "user-lock",
    "users",
    "user",
    "circle-help",
    "loader-circle",
    "file-badge",
    "workflow",
    "star",
    "user-round-key",
    "pause",
    "funnel",
    "maximize-2",
    "bell-off",
    "shield-plus",
    "shield-half",
    "circle-arrow-up",
    "cloud-off",
    "flame",
    "repeat",
    "circle-x",
    "hand",
    "heart-pulse",
    "hash",
    "webhook",
    "ban",
    "bot",
    "x",
    "flask-conical",
    "share-2",
    "upload",
    "unlink",
    "log-out",
    // The code editor's search bar (gpui-component asks for these paths).
    "case-sensitive",
    "close",
    "replace",
    "whole-word",
];

fn icon(name: &str) -> Option<&'static [u8]> {
    ICONS.iter().find(|i| i.0 == name).map(|i| i.2)
}

/// The asset path `ui::icon` asks for; an unknown name shows "x".
pub fn icon_path(name: &str) -> &'static str {
    ICONS.iter().find(|i| i.0 == name).map_or("icons/x.svg", |i| i.1)
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let name = path.trim_start_matches("icons/").trim_end_matches(".svg");
        Ok(icon(name).map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
