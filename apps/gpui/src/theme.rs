//! Rigel design tokens (midnight palette), copied from apps/web/src/index.css,
//! plus the two bundled typefaces the web app uses.

use gpui::{Rgba, rgb, rgba};

pub fn surface() -> Rgba { rgb(0x121315) }
pub fn elevated() -> Rgba { rgb(0x1b1c1f) }
pub fn sunken() -> Rgba { rgb(0x0c0d0f) }
pub fn fg() -> Rgba { rgb(0xffffff) }
pub fn fg2() -> Rgba { rgb(0xa1a1aa) }
pub fn fg3() -> Rgba { rgb(0x6b6b73) }
pub fn fg_dim() -> Rgba { rgb(0x8c8c95) }
pub fn inverse() -> Rgba { rgb(0x0a0a0a) }
pub fn border() -> Rgba { rgb(0x26272b) }
pub fn border_strong() -> Rgba { rgb(0x34353a) }
pub fn accent() -> Rgba { rgb(0x38bdf8) }
pub fn accent_dim() -> Rgba { rgba(0x38bdf826) }
pub fn accent_faint() -> Rgba { rgba(0x38bdf81f) }
pub fn accent_line() -> Rgba { rgba(0x38bdf84d) }
pub fn ok() -> Rgba { rgb(0x10b981) }
pub fn warn() -> Rgba { rgb(0xf59e0b) }
pub fn bad() -> Rgba { rgb(0xef4444) }
pub fn sudo() -> Rgba { rgb(0xe879f9) }
pub fn white_a(a: u8) -> Rgba { rgba(0xffffff00 | a as u32) }
pub fn hover() -> Rgba { rgba(0xffffff0a) }
pub fn transparent() -> Rgba { rgba(0x00000000) }

/// Manrope: UI text. Geist: names, values, numbers (the web app's `font-mono`).
pub const SANS: &str = "Manrope";
pub const MONO: &str = "Geist";

pub const FONTS: [&[u8]; 9] = [
    include_bytes!("../assets/fonts/Manrope-Regular.ttf"),
    include_bytes!("../assets/fonts/Manrope-Medium.ttf"),
    include_bytes!("../assets/fonts/Manrope-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Manrope-Bold.ttf"),
    include_bytes!("../assets/fonts/Manrope-ExtraBold.ttf"),
    include_bytes!("../assets/fonts/Geist-Regular.ttf"),
    include_bytes!("../assets/fonts/Geist-Medium.ttf"),
    include_bytes!("../assets/fonts/Geist-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Geist-Bold.ttf"),
];

// Tints and one-off shades that used to be inlined across the app.
pub fn accent_a(a: u8) -> Rgba { rgba(0x38bdf800 | a as u32) }
pub fn ok_a(a: u8) -> Rgba { rgba(0x10b98100 | a as u32) }
pub fn warn_a(a: u8) -> Rgba { rgba(0xf59e0b00 | a as u32) }
pub fn bad_a(a: u8) -> Rgba { rgba(0xef444400 | a as u32) }
pub fn black_a(a: u8) -> Rgba { rgba(a as u32) }
/// A text field's fill: whatever it sits on, darkened a little, so fields read
/// as recessed without the near-black of `sunken`.
pub fn input_bg() -> Rgba { black_a(0x38) }
/// red-400 / amber-400: error and warning text on dark tinted fills.
pub fn bad_soft() -> Rgba { rgb(0xf87171) }
pub fn warn_soft() -> Rgba { rgb(0xfbbf24) }
/// Below sunken: terminal and log backgrounds.
pub fn deep() -> Rgba { rgb(0x08080a) }
/// zinc-900: menus and tooltips raised over the surface.
pub fn raised() -> Rgba { rgb(0x18181b) }
pub fn violet() -> Rgba { rgb(0xa855f7) }
/// zinc-500: quiet link text.
pub fn fg_muted() -> Rgba { rgb(0x71717a) }

/// The drop shadow under everything that floats over the app (popovers,
/// menus, dialogs, toasts): a wide soft shadow plus a tight one that lifts
/// the edge, dark enough to read on the midnight surfaces.
pub fn popover_shadow() -> Vec<gpui::BoxShadow> {
    let s = |y: f32, blur: f32, a: u8| gpui::BoxShadow {
        color: black_a(a).into(),
        offset: gpui::point(gpui::px(0.), gpui::px(y)),
        blur_radius: gpui::px(blur),
        spread_radius: gpui::px(0.),
        inset: false,
    };
    vec![s(16., 40., 0xb3), s(2., 6., 0x66)]
}
