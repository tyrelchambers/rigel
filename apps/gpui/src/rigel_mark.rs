//! The Rigel constellation mark (`RigelMark.tsx`): the assistant's identity.
//! `rigel_mark` is the static logo; `rigel_loader` plays Electron's "Comet
//! Draw" loop (the `Loader`), used while the assistant is working.

use std::sync::OnceLock;
use std::time::Instant;

use gpui::{Bounds, Hsla, IntoElement, PathBuilder, Pixels, Point, Rgba, Styled, Svg, Window, canvas, point, px};

/// Static logo, tinted `color`.
pub fn rigel_mark(size: f32, color: Rgba) -> Svg {
    crate::ui::icon("rigel", size, color)
}

// Geometry from the brand SVG (viewBox 0 0 132 132; drawn over 20..112).
const S1: (f32, f32) = (30., 46.); // top-left
const S2: (f32, f32) = (98., 30.); // top-right: convergence / flare
const S3: (f32, f32) = (102., 96.); // bottom-right
const S4: (f32, f32) = (42., 102.); // bottom-left: pulse origin
const ROUTES: [&[(f32, f32)]; 3] = [&[S4, S1, S2], &[S4, S2], &[S4, S3, S2]];

const CHARGE: f32 = 240.;
const TRAVEL: f32 = 700.;
const BLOOM: f32 = 380.;
const HOLD: f32 = 420.;
const GAP: f32 = 260.;
const LOOP: f32 = CHARGE + TRAVEL + BLOOM + HOLD + GAP;
const TRAIL_DOTS: usize = 9;
const TRAIL_SPACING: f32 = 4.;
const HEAD_R: f32 = 3.6;
const STAR_R: f32 = 7.;
const LINE_W: f32 = 4.5;

fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}
fn ease_in_out_cubic(t: f32) -> f32 {
    if t < 0.5 { 4. * t * t * t } else { 1. - (-2. * t + 2.).powi(3) / 2. }
}
fn ease_out_back(t: f32) -> f32 {
    let (c1, c3) = (1.70158, 2.70158);
    1. + c3 * (t - 1.).powi(3) + c1 * (t - 1.).powi(2)
}

fn route_len(r: &[(f32, f32)]) -> f32 {
    r.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum()
}

fn point_on_route(r: &[(f32, f32)], d: f32) -> (f32, f32) {
    let mut left = d.max(0.);
    for w in r.windows(2) {
        let len = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        if left <= len {
            let t = left / len;
            return (w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t);
        }
        left -= len;
    }
    *r.last().unwrap()
}

/// One frame of the loop: what to draw, in brand-SVG units.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Frame {
    /// (from, to, opacity) for each drawn part of a line.
    pub lines: Vec<((f32, f32), (f32, f32), f32)>,
    /// (centre, radius, opacity).
    pub dots: Vec<((f32, f32), f32, f32)>,
    /// (centre, radius, stroke opacity): the shockwave ring.
    pub ring: Option<((f32, f32), f32, f32)>,
}

pub(crate) fn frame(t: f32) -> Frame {
    let (phase, lp) = if t < CHARGE {
        (0, t / CHARGE)
    } else if t < CHARGE + TRAVEL {
        (1, (t - CHARGE) / TRAVEL)
    } else if t < CHARGE + TRAVEL + BLOOM {
        (2, (t - CHARGE - TRAVEL) / BLOOM)
    } else if t < LOOP - GAP {
        (3, (t - CHARGE - TRAVEL - BLOOM) / HOLD)
    } else {
        (4, (t - (LOOP - GAP)) / GAP)
    };
    let g = match phase {
        0 => 0.,
        1 => ease_in_out_cubic(lp),
        _ => 1.,
    };
    let fade = if phase == 4 { 1. - ease_out_cubic(lp) } else { 1. };
    let mut f = Frame::default();

    // Lines reveal as each route's head passes.
    for r in ROUTES {
        let head = g * route_len(r);
        let mut start = 0.;
        for w in r.windows(2) {
            let len = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
            let d = (head - start).clamp(0., len);
            if d > 0. {
                let k = d / len;
                f.lines.push((w[0], (w[0].0 + (w[1].0 - w[0].0) * k, w[0].1 + (w[1].1 - w[0].1) * k), fade));
            }
            start += len;
        }
    }
    // Faint bases for the two midpoint stars.
    for s in [S1, S3] {
        f.dots.push((s, STAR_R, 0.18));
    }
    // Origin star charges first and stays lit.
    let (oe, osc) = match phase {
        0 => (ease_out_cubic(lp), 1. + 0.55 * (lp * std::f32::consts::PI).sin()),
        4 => (1. - ease_out_cubic(lp), 1.),
        1 => (1., 1. + 0.1 * (1. - g)),
        _ => (1., 1.),
    };
    f.dots.push((S4, STAR_R * osc, oe.clamp(0., 1.)));
    // Midpoint stars light as the head passes.
    for (s, ri) in [(S1, 0), (S3, 2)] {
        let r = ROUTES[ri];
        let at = (S4.0 - s.0).hypot(S4.1 - s.1);
        let e = ((g * route_len(r) - at + 5.) / 6.).clamp(0., 1.);
        f.dots.push((s, STAR_R, e * fade));
    }
    // Final star flares as the streams arrive.
    let (fe, fsc) = match phase {
        2 => (ease_out_back(lp).clamp(0., 1.), 1. + 0.7 * ease_out_back((lp * 1.25).min(1.)) * (1. - lp * 0.6)),
        3 => (1., 1. + 0.12 * (1. - lp)),
        4 => (1. - ease_out_cubic(lp), 1.),
        _ => (0., 1.),
    };
    f.dots.push((S2, STAR_R * fsc, fe.clamp(0., 1.)));
    // Comet heads and tapered trails while drawing.
    if phase == 1 && g < 1. {
        for r in ROUTES {
            let head = g * route_len(r);
            for i in 0..=TRAIL_DOTS {
                let d = head - i as f32 * TRAIL_SPACING;
                if d <= 0. {
                    continue;
                }
                let taper = 1. - i as f32 / (TRAIL_DOTS as f32 + 2.);
                let op = (1. - i as f32 / (TRAIL_DOTS as f32 + 1.)).clamp(0., 1.) * 0.95;
                f.dots.push((point_on_route(r, d), (HEAD_R * taper).max(0.5), op));
            }
        }
    }
    // Bloom + shockwave at the final star.
    if phase == 2 {
        let e = ease_out_cubic(lp);
        f.dots.push((S2, STAR_R + 16. * e, (1. - e) * 0.5));
        f.ring = Some((S2, STAR_R + 26. * e, (1. - e) * 0.6));
    }
    f
}

fn start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// The animated mark (Electron's `Loader`): loops while it is on screen.
pub fn rigel_loader(size: f32, color: Rgba) -> impl IntoElement {
    let color: Hsla = color.into();
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window: &mut Window, _| {
            let t = (start().elapsed().as_secs_f32() * 1000.) % LOOP;
            paint(&frame(t), bounds, color, window);
            window.request_animation_frame();
        },
    )
    .size(px(size))
    .flex_none()
}

fn paint(f: &Frame, bounds: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let scale = f32::from(bounds.size.width) / 92.;
    let at = |(x, y): (f32, f32)| -> Point<Pixels> { point(bounds.origin.x + px((x - 20.) * scale), bounds.origin.y + px((y - 20.) * scale)) };
    for &(a, b, op) in &f.lines {
        if op <= 0.01 {
            continue;
        }
        let mut p = PathBuilder::stroke(px(LINE_W * scale));
        p.move_to(at(a));
        p.line_to(at(b));
        if let Ok(path) = p.build() {
            window.paint_path(path, color.opacity(op));
        }
    }
    for &(c, r, op) in &f.dots {
        if op <= 0.01 {
            continue;
        }
        let o = at((c.0 - r, c.1 - r));
        let d = px(2. * r * scale);
        window.paint_quad(gpui::fill(Bounds::new(o, gpui::size(d, d)), color.opacity(op)).corner_radii(px(r * scale)));
    }
    if let Some((c, r, op)) = f.ring
        && op > 0.01
    {
        let o = at((c.0 - r, c.1 - r));
        let d = px(2. * r * scale);
        window.paint_quad(
            gpui::quad(Bounds::new(o, gpui::size(d, d)), px(r * scale), gpui::transparent_black(), px(2.2 * scale), color.opacity(op), Default::default()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charge_shows_only_the_origin() {
        let f = frame(100.);
        assert!(f.lines.is_empty());
        let lit: Vec<_> = f.dots.iter().filter(|d| d.2 > 0.5).collect();
        assert_eq!(lit.len(), 1);
        assert_eq!(lit[0].0, S4);
    }

    #[test]
    fn hold_shows_the_whole_constellation() {
        let f = frame(CHARGE + TRAVEL + BLOOM + 100.);
        assert_eq!(f.lines.len(), 5, "all five constellation lines");
        for s in [S1, S2, S3, S4] {
            assert!(f.dots.iter().any(|d| d.0 == s && d.2 > 0.9), "star {s:?} lit");
        }
    }

    #[test]
    fn travel_has_comet_heads_and_gap_fades_out() {
        assert!(frame(CHARGE + TRAVEL / 2.).dots.len() > 10);
        let end = frame(LOOP - 1.);
        assert!(end.lines.iter().all(|l| l.2 < 0.05));
    }
}
