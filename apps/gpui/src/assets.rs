//! Embedded Lucide icons (ISC licence, assets/icons/LICENSE-lucide.txt).

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

pub struct Assets;

fn icon(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "activity" => include_bytes!("../assets/icons/activity.svg"),
        "app-window" => include_bytes!("../assets/icons/app-window.svg"),
        "arrow-down" => include_bytes!("../assets/icons/arrow-down.svg"),
        "arrow-left" => include_bytes!("../assets/icons/arrow-left.svg"),
        "arrow-right" => include_bytes!("../assets/icons/arrow-right.svg"),
        "arrow-right-left" => include_bytes!("../assets/icons/arrow-right-left.svg"),
        "arrow-up" => include_bytes!("../assets/icons/arrow-up.svg"),
        "bell" => include_bytes!("../assets/icons/bell.svg"),
        "box" => include_bytes!("../assets/icons/box.svg"),
        "boxes" => include_bytes!("../assets/icons/boxes.svg"),
        "calendar" => include_bytes!("../assets/icons/calendar.svg"),
        "chevron-down" => include_bytes!("../assets/icons/chevron-down.svg"),
        "chevron-right" => include_bytes!("../assets/icons/chevron-right.svg"),
        "chevron-up" => include_bytes!("../assets/icons/chevron-up.svg"),
        "circle-alert" => include_bytes!("../assets/icons/circle-alert.svg"),
        "circle-check" => include_bytes!("../assets/icons/circle-check.svg"),
        "clock" => include_bytes!("../assets/icons/clock.svg"),
        "copy" => include_bytes!("../assets/icons/copy.svg"),
        "cpu" => include_bytes!("../assets/icons/cpu.svg"),
        "database" => include_bytes!("../assets/icons/database.svg"),
        "ellipsis" => include_bytes!("../assets/icons/ellipsis.svg"),
        "eye" => include_bytes!("../assets/icons/eye.svg"),
        "file-input" => include_bytes!("../assets/icons/file-input.svg"),
        "file-plus" => include_bytes!("../assets/icons/file-plus.svg"),
        "file-text" => include_bytes!("../assets/icons/file-text.svg"),
        "folder-tree" => include_bytes!("../assets/icons/folder-tree.svg"),
        "gauge" => include_bytes!("../assets/icons/gauge.svg"),
        "git-branch" => include_bytes!("../assets/icons/git-branch.svg"),
        "globe" => include_bytes!("../assets/icons/globe.svg"),
        "hard-drive" => include_bytes!("../assets/icons/hard-drive.svg"),
        "history" => include_bytes!("../assets/icons/history.svg"),
        "info" => include_bytes!("../assets/icons/info.svg"),
        "key-round" => include_bytes!("../assets/icons/key-round.svg"),
        "layers" => include_bytes!("../assets/icons/layers.svg"),
        "layout-grid" => include_bytes!("../assets/icons/layout-grid.svg"),
        "list-checks" => include_bytes!("../assets/icons/list-checks.svg"),
        "lock" => include_bytes!("../assets/icons/lock.svg"),
        "lock-open" => include_bytes!("../assets/icons/lock-open.svg"),
        "memory-stick" => include_bytes!("../assets/icons/memory-stick.svg"),
        "monitor" => include_bytes!("../assets/icons/monitor.svg"),
        "network" => include_bytes!("../assets/icons/network.svg"),
        "package" => include_bytes!("../assets/icons/package.svg"),
        "play" => include_bytes!("../assets/icons/play.svg"),
        "plus" => include_bytes!("../assets/icons/plus.svg"),
        "puzzle" => include_bytes!("../assets/icons/puzzle.svg"),
        "receipt" => include_bytes!("../assets/icons/receipt.svg"),
        "refresh-cw" => include_bytes!("../assets/icons/refresh-cw.svg"),
        "rotate-ccw" => include_bytes!("../assets/icons/rotate-ccw.svg"),
        "rotate-cw" => include_bytes!("../assets/icons/rotate-cw.svg"),
        "scroll-text" => include_bytes!("../assets/icons/scroll-text.svg"),
        "search" => include_bytes!("../assets/icons/search.svg"),
        "server" => include_bytes!("../assets/icons/server.svg"),
        "settings" => include_bytes!("../assets/icons/settings.svg"),
        "shield-check" => include_bytes!("../assets/icons/shield-check.svg"),
        "signpost" => include_bytes!("../assets/icons/signpost.svg"),
        "sliders-horizontal" => include_bytes!("../assets/icons/sliders-horizontal.svg"),
        "sparkles" => include_bytes!("../assets/icons/sparkles.svg"),
        "square-dashed" => include_bytes!("../assets/icons/square-dashed.svg"),
        "square-pen" => include_bytes!("../assets/icons/square-pen.svg"),
        "terminal" => include_bytes!("../assets/icons/terminal.svg"),
        "trash-2" => include_bytes!("../assets/icons/trash-2.svg"),
        "triangle-alert" => include_bytes!("../assets/icons/triangle-alert.svg"),
        "user-lock" => include_bytes!("../assets/icons/user-lock.svg"),
        "users" => include_bytes!("../assets/icons/users.svg"),
        "workflow" => include_bytes!("../assets/icons/workflow.svg"),
        "x" => include_bytes!("../assets/icons/x.svg"),
        _ => return None,
    })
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
