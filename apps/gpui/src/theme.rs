//! Rigel design tokens: the graphite palette (design/rigel.pen, "Graphite ·
//! Colour legend"), plus the two bundled typefaces.
//!
//! The UI is graphite: three backgrounds, two borders, three text greys.
//! One hue, Rigel blue (the star's colour, #CAD8FF), marks the primary action,
//! focus, links and selection; status colours appear only where they carry
//! meaning. Third-party brand colours and syntax palettes are exempt.

use gpui::{Rgba, rgb, rgba};

/// Wells, tracks, code, logs and the terminal.
pub fn sunken() -> Rgba { rgb(0x0e0f11) }
/// Page background.
pub fn surface() -> Rgba { rgb(0x131416) }
/// Cards, sidebar, drawers, menus and popovers.
pub fn elevated() -> Rgba { rgb(0x1a1b1e) }
/// Headings, names, values.
pub fn fg() -> Rgba { rgb(0xf4f4f5) }
/// Everything secondary: body copy, cells, labels, timestamps, icons.
pub fn fg2() -> Rgba { rgb(0xa1a1aa) }
/// Legacy tier, now the same grey as [`fg2`]: hierarchy comes from size and weight.
pub fn fg3() -> Rgba { fg2() }
pub fn fg_dim() -> Rgba { fg2() }
/// Placeholders and disabled controls only, never content.
pub fn faint() -> Rgba { rgb(0x5a5a63) }
/// Text and icons on a primary fill.
pub fn inverse() -> Rgba { rgb(0x0b0c0e) }
pub fn border() -> Rgba { rgb(0x2a2b30) }
/// Inputs and emphasised edges.
pub fn border_strong() -> Rgba { rgb(0x3f3f46) }
/// Primary: Rigel blue. The one filled button per view, focus, links, selection.
pub fn accent() -> Rgba { rgb(0xcad8ff) }
pub fn primary() -> Rgba { accent() }
/// A web link in text. A plain link blue: the accent is too pale to read as one.
pub fn link() -> Rgba { rgb(0x60a5fa) }
pub fn primary_hover() -> Rgba { rgb(0xdce5ff) }
pub fn accent_dim() -> Rgba { accent_a(0x1a) }
pub fn accent_faint() -> Rgba { accent_a(0x14) }
pub fn accent_line() -> Rgba { accent_a(0x59) }
pub fn ok() -> Rgba { rgb(0x22c55e) }
pub fn warn() -> Rgba { rgb(0xf59e0b) }
pub fn bad() -> Rgba { rgb(0xef4444) }
/// White overlays come in three steps: hover 4%, selected 8%, pressed 12%.
/// Any alpha is snapped to the nearest step.
pub fn white_a(a: u8) -> Rgba {
    let step = match a { 0..=0x0b => 0x0a, 0x0c..=0x16 => 0x14, _ => 0x1f };
    rgba(0xffffff00 | step)
}
pub fn hover() -> Rgba { rgba(0xffffff0a) }
pub fn selected() -> Rgba { rgba(0xffffff14) }
pub fn pressed() -> Rgba { rgba(0xffffff1f) }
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

// Tints of the primary and status colours.
pub fn accent_a(a: u8) -> Rgba { rgba(0xcad8ff00 | a as u32) }
pub fn ok_a(a: u8) -> Rgba { rgba(0x22c55e00 | a as u32) }
pub fn warn_a(a: u8) -> Rgba { rgba(0xf59e0b00 | a as u32) }
pub fn bad_a(a: u8) -> Rgba { rgba(0xef444400 | a as u32) }
pub fn black_a(a: u8) -> Rgba { rgba(a as u32) }
/// Dialog and sheet scrim.
pub fn scrim() -> Rgba { black_a(0x8f) }
/// A text field's fill: whatever it sits on, darkened a little, so fields read
/// as recessed without the near-black of `sunken`.
pub fn input_bg() -> Rgba { black_a(0x38) }
/// Status text on dark fills.
pub fn ok_soft() -> Rgba { rgb(0x4ade80) }
pub fn bad_soft() -> Rgba { rgb(0xf87171) }
pub fn warn_soft() -> Rgba { rgb(0xfbbf24) }
/// Terminal and log backgrounds (same as sunken).
pub fn deep() -> Rgba { sunken() }
/// Menus and tooltips (same as elevated; they lift with a border and shadow).
pub fn raised() -> Rgba { elevated() }
/// No purple in the palette: what used to be violet is secondary text.
pub fn violet() -> Rgba { fg2() }
/// A merged pull request: GitHub's own purple, the one exception.
pub fn merged() -> Rgba { rgb(0xab7df8) }
pub fn fg_muted() -> Rgba { fg2() }
/// Chart series and log-stream colours. Never for state, buttons or text.
pub const SERIES: [u32; 6] = [0x7aa2f7, 0x5fc9a8, 0xe0a458, 0xc792ea, 0xe37f9b, 0x9ab86a];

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

/// Code and command styling (modal command blocks, manifests). Graphite
/// only: weight and the text greys carry the structure, no hues.
pub mod syntax {
    use gpui::{Rgba, rgb};
    /// Unstyled words: resource names, values, arguments.
    pub fn plain() -> Rgba { super::fg() }
    /// The program (kubectl, helm, ssh) and its subcommand, drawn semibold.
    pub fn command() -> Rgba { super::fg() }
    pub fn verb() -> Rgba { super::fg() }
    pub fn flag() -> Rgba { super::fg2() }
    pub fn string() -> Rgba { super::fg() }
    pub fn number() -> Rgba { super::fg() }
    /// YAML keys.
    pub fn key() -> Rgba { super::fg2() }
    pub fn punct() -> Rgba { rgb(0x71717a) }
    pub fn comment() -> Rgba { rgb(0x71717a) }
}
