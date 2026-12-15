//! Rigel design tokens (midnight palette), copied from apps/web/src/index.css.

use gpui::{Rgba, rgb, rgba};

pub fn surface() -> Rgba {
    rgb(0x121315)
}
pub fn elevated() -> Rgba {
    rgb(0x1b1c1f)
}
pub fn sunken() -> Rgba {
    rgb(0x0c0d0f)
}
pub fn fg() -> Rgba {
    rgb(0xffffff)
}
pub fn fg2() -> Rgba {
    rgb(0xa1a1aa)
}
pub fn fg3() -> Rgba {
    rgb(0x6b6b73)
}
pub fn border() -> Rgba {
    rgb(0x26272b)
}
pub fn border_strong() -> Rgba {
    rgb(0x34353a)
}
pub fn accent() -> Rgba {
    rgb(0x38bdf8)
}
pub fn accent_dim() -> Rgba {
    rgba(0x38bdf826)
}
pub fn ok() -> Rgba {
    rgb(0x10b981)
}
pub fn warn() -> Rgba {
    rgb(0xf59e0b)
}
pub fn bad() -> Rgba {
    rgb(0xef4444)
}
pub fn row_hover() -> Rgba {
    rgba(0xffffff0a)
}

pub const MONO: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else {
    "DejaVu Sans Mono"
};
