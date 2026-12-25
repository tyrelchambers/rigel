//! The one modal shell every dialog uses, and the blocks that go in it.
//!
//! Modals come in three kinds, and only the kind changes how one looks:
//!
//! - [`Kind::Run`]: anything that isn't destructive. A plain modal: title,
//!   one line on what happens, the command, and a primary button to run it.
//! - [`Kind::Caution`]: still not destructive, but it reaches past the
//!   cluster (sudo, the kubeconfig) or applies a whole manifest. Same modal,
//!   with an amber icon and tag beside the title.
//! - [`Kind::Destructive`]: deletes or can't be undone. Red icon and tag, a
//!   red edge on the card, and a red button.
//!
//! The command to run sits in a [`command_block`]: a well one step lighter
//! than the modal (a white overlay, so it lifts off any surface), with the program
//! and subcommand in semibold and flags in grey. Manifests and values go in a [`yaml_block`].

use std::ops::Range;

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, HighlightStyle, Hsla, Rgba, SharedString, Stateful, StyledText, div, px};

use crate::theme::{self as t, syntax};
use crate::ui::{self, icon, mono, sans};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Run,
    Caution,
    Destructive,
}

impl Kind {
    /// The kind's colour: none for a plain run (it stays graphite and Rigel blue).
    pub fn tone(self) -> Option<Rgba> {
        match self {
            Kind::Run => None,
            Kind::Caution => Some(t::warn()),
            Kind::Destructive => Some(t::bad()),
        }
    }
    fn tag_color(self) -> Rgba {
        match self {
            Kind::Run => t::fg2(),
            Kind::Caution => t::warn_soft(),
            Kind::Destructive => t::bad_soft(),
        }
    }
}

/// Widths: small confirmations, command sheets, and editors.
pub const NARROW: f32 = 480.;
pub const WIDE: f32 = 620.;
pub const EDITOR: f32 = 720.;

/// The scrim. Callers add `on_mouse_down` (close) and the card as a child.
pub fn backdrop(id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    div().id(id).absolute().inset_0().occlude().bg(t::scrim()).flex().justify_center().items_start()
}

/// The card: elevated surface, one radius, one shadow, a red edge only when
/// destructive. Children: [`header`], a body, [`footer`].
pub fn card(id: impl Into<gpui::ElementId>, width: f32, kind: Kind) -> Stateful<Div> {
    div()
        .id(id)
        .mt(px(96.))
        .w(px(width))
        .max_w(gpui::relative(0.94))
        .rounded(px(10.))
        .bg(t::elevated())
        .border_1()
        .border_color(if kind == Kind::Destructive { t::bad_a(0x66) } else { t::border_strong() })
        .shadow(t::popover_shadow())
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Title row: icon, title, and for caution / destructive a short tag
/// ("Needs sudo", "Can't be undone") in the kind's colour. Then an optional
/// one-line description.
pub fn header(icon_name: &'static str, title: impl Into<SharedString>, tag: Option<&str>, description: Option<SharedString>, kind: Kind) -> Div {
    let ic = kind.tone().unwrap_or(t::fg2());
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .px(px(20.))
        .pt(px(18.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(icon(icon_name, 16., ic))
                .child(sans(15.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).flex_1().min_w_0().line_clamp(2).child(title.into()))
                .children(tag.map(|tg| {
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(div().size(px(6.)).rounded_full().bg(kind.tone().unwrap_or(t::fg2())))
                        .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(kind.tag_color()).child(tg.to_string()))
                })),
        )
        .children(description.map(|d| sans(12.5).line_height(px(18.)).text_color(t::fg2()).child(d)))
}

/// The body column under the header.
pub fn body() -> Div {
    div().flex().flex_col().gap(px(12.)).px(px(20.)).pt(px(14.)).pb(px(18.))
}

/// Footer: `esc` hint on the left, buttons (Cancel, then the action) on the right.
pub fn footer(done: bool) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(20.))
        .py(px(12.))
        .border_t_1()
        .border_color(t::border())
        .child(ui::kbd("esc"))
        .child(sans(11.).text_color(t::fg2()).child(if done { "close" } else { "cancel" }))
        .child(div().flex_1())
}

/// The modal's action: Rigel blue for a run or caution, red when destructive.
pub fn action_button(id: impl Into<gpui::ElementId>, icon_name: Option<&'static str>, label: impl Into<SharedString>, kind: Kind, enabled: bool) -> Stateful<Div> {
    let (bg, fg) = match (enabled, kind) {
        (false, _) => (t::white_a(0x0d), t::faint()),
        (true, Kind::Destructive) => (t::bad(), t::fg()),
        (true, _) => (t::primary(), t::inverse()),
    };
    sans(12.8)
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(14.))
        .rounded(px(6.))
        .bg(bg)
        .text_color(fg)
        .font_weight(FontWeight::SEMIBOLD)
        .when(enabled, |d| {
            d.cursor_pointer().hover(move |s| if kind == Kind::Destructive { s.opacity(0.9) } else { s.bg(t::primary_hover()) })
        })
        .children(icon_name.map(|n| icon(n, 13., fg)))
        .child(label.into())
}

/// The well behind commands, manifests and output: one step lighter than
/// whatever it sits on.
pub fn well() -> Div {
    div().rounded(px(8.)).bg(t::hover()).border_1().border_color(t::border())
}

/// The command (or commands, one per line) that will run, highlighted, with
/// a `$` prompt per line. `copy` is the Copy button, absolutely placed in the
/// top-right corner, when the caller wants one.
pub fn command_block(id: impl Into<gpui::ElementId>, cmd: &str, kind: Kind, max_h: f32, copy: Option<AnyElement>) -> Stateful<Div> {
    let prompt = match kind {
        Kind::Destructive => t::bad_soft(),
        Kind::Caution => t::warn_soft(),
        Kind::Run => t::faint(),
    };
    let mut lines = div().flex().flex_col().gap(px(4.)).flex_1().min_w(px(0.));
    for line in cmd.lines().filter(|l| !l.trim().is_empty()) {
        lines = lines.child(
            div()
                .flex()
                .gap(px(8.))
                .child(mono(12.5).line_height(px(19.)).text_color(prompt).flex_none().child("$"))
                .child(mono(12.5).line_height(px(19.)).text_color(syntax::plain()).flex_1().min_w(px(0.)).child(shell_text(line))),
        );
    }
    let has_copy = copy.is_some();
    well()
        .id(id)
        .relative()
        .child(div().id("cmd-scroll").flex().px(px(14.)).py(px(12.)).when(has_copy, |d| d.pr(px(76.))).max_h(px(max_h)).overflow_y_scroll().child(lines))
        .children(copy.map(|c| div().absolute().top(px(7.)).right(px(7.)).child(c)))
}

/// A manifest or values file, highlighted.
pub fn yaml_block(id: impl Into<gpui::ElementId>, yaml: &str, max_h: f32) -> Stateful<Div> {
    let text = if yaml.trim().is_empty() { "# empty".to_string() } else { yaml.trim_end().to_string() };
    well()
        .id(id)
        .px(px(14.))
        .py(px(10.))
        .max_h(px(max_h))
        .overflow_y_scroll()
        .child(mono(11.5).line_height(px(17.)).text_color(syntax::plain()).child(yaml_text(&text)))
}

/// What a run printed. Red text when it failed.
pub fn output_block(id: impl Into<gpui::ElementId>, out: impl Into<SharedString>, ok: bool, max_h: f32) -> Stateful<Div> {
    well()
        .id(id)
        .px(px(14.))
        .py(px(10.))
        .max_h(px(max_h))
        .overflow_y_scroll()
        .child(mono(11.5).line_height(px(17.)).text_color(if ok { t::fg2() } else { t::bad_soft() }).child(out.into()))
}

/// The Copy button for a [`command_block`].
pub fn copy_button(id: impl Into<gpui::ElementId>, copied: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(4.))
        .px(px(8.))
        .py(px(4.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|d| d.bg(t::hover()))
        .child(icon(if copied { "check" } else { "copy" }, 12., if copied { t::ok() } else { t::fg2() }))
        .child(sans(11.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(if copied { "Copied" } else { "Copy" }))
}

/// Something to know before running: amber text on an amber tint.
pub fn notice(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(12.))
        .py(px(8.))
        .rounded(px(8.))
        .bg(t::warn_a(0x1a))
        .border_1()
        .border_color(t::warn_a(0x55))
        .child(sans(12.).line_height(px(18.)).text_color(t::warn_soft()).child(text.into()))
}

/// One section of a sectioned modal: a rule above it, a title, then its content.
pub fn section(title: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(12.))
        .px(px(20.))
        .pt(px(16.))
        .pb(px(18.))
        .border_t_1()
        .border_color(t::border())
        .child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child(title.into()))
}

/// A [`card`] that holds [`sections`]: it may use most of the window's height.
pub fn tall(card: Stateful<Div>) -> Stateful<Div> {
    card.mt(px(56.)).max_h(gpui::relative(0.9))
}

/// The scrolling column of [`section`]s between a header and a footer, so the
/// buttons stay in view however long the notes are.
pub fn sections(id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    div().id(id).flex().flex_col().mt(px(16.)).min_h_0().overflow_y_scroll()
}

/// How an upgrade goes and what changes: a section each. What to do before it
/// (`Part::Before`) only goes to the agent.
pub fn upgrade_sections(n: &crate::catalog_upgrade::Notes) -> Vec<Div> {
    use crate::catalog_upgrade::Part;
    [(Part::Steps, "Upgrade steps"), (Part::Changes, "What changes")]
        .into_iter()
        .filter_map(|(part, title)| {
            let points = n.of(part);
            let path = part == Part::Steps && !n.path.is_empty();
            if points.is_empty() && !path {
                return None;
            }
            let list = points.into_iter().map(|p| {
                div()
                    .flex()
                    .gap(px(10.))
                    .child(div().flex_none().mt(px(7.5)).size(px(4.)).rounded_full().bg(t::fg2()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(sans(12.5).line_height(px(19.)).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(p.lead.clone()))
                            .when(!p.text.is_empty(), |d| d.child(sans(12.5).line_height(px(19.)).text_color(t::fg2()).child(p.text.clone()))),
                    )
            });
            Some(section(title).when(path, |d| d.child(version_path(&n.path))).child(div().flex().flex_col().gap(px(10.)).children(list)))
        })
        .collect()
}

/// "10.0.1 → 10.2 → 10.5": the versions an upgrade goes through.
fn version_path(path: &[String]) -> Div {
    let mut row = div().flex().flex_wrap().items_center().gap(px(8.));
    // "…" stands for stops only the notes below spell out.
    let path: Vec<&String> = path.iter().filter(|v| *v != "…").collect();
    for (i, v) in path.iter().enumerate() {
        if i > 0 {
            row = row.child(icon("arrow-right", 12., t::fg2()));
        }
        let last = i + 1 == path.len();
        row = row.child(
            mono(12.)
                .px(px(8.))
                .py(px(3.))
                .rounded(px(6.))
                .bg(t::hover())
                .border_1()
                .border_color(if last { t::border_strong() } else { t::border() })
                .text_color(if last { t::fg() } else { t::fg2() })
                .child(v.to_string()),
        );
    }
    row
}

/// The upgrade's links, one per line with the site each goes to.
pub fn upgrade_links(n: &crate::catalog_upgrade::Notes) -> Option<Div> {
    if n.links.is_empty() {
        return None;
    }
    let rows = n.links.iter().enumerate().map(|(i, (label, url))| {
        let host = url.split_once("://").map_or(url.as_str(), |(_, r)| r).split('/').next().unwrap_or_default().to_string();
        div().flex().items_center().gap(px(10.)).child(link(("upgrade-link", i), label.clone(), url.clone())).child(sans(12.).text_color(t::fg2()).child(host))
    });
    Some(section("Helpful links").child(div().flex().flex_col().gap(px(8.)).children(rows)))
}

/// A web link that opens in the browser.
pub fn link(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, url: String) -> Stateful<Div> {
    sans(12.5)
        .id(id)
        .flex()
        .items_center()
        .gap(px(4.))
        .text_color(t::link())
        .cursor_pointer()
        .hover(|s| s.underline())
        .child(label.into())
        .child(icon("external-link", 11., t::link()))
        .on_click(move |_, _, cx| cx.open_url(&url))
}

/// "Done" / "Failed" after a run that stays in the modal.
pub fn result_line(ok: bool, label: impl Into<SharedString>) -> Div {
    let c = if ok { t::ok_soft() } else { t::bad_soft() };
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(icon(if ok { "circle-check" } else { "circle-alert" }, 14., c))
        .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(c).child(label.into()))
}

/// "Demo mode: …", the same line in every modal that would run something.
pub fn demo_line() -> Div {
    sans(12.).text_color(t::warn_soft()).child("Demo mode: there is no cluster, so nothing will run.")
}

/// A small label over a block ("With this manifest on stdin").
pub fn label(text: impl Into<SharedString>) -> Div {
    sans(11.5).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(text.into())
}

// ── highlighting ───────────────────────────────────────────────────────────

fn style(c: Rgba) -> HighlightStyle {
    HighlightStyle { color: Some(Hsla::from(c)), ..Default::default() }
}

fn bold(c: Rgba) -> HighlightStyle {
    HighlightStyle { color: Some(Hsla::from(c)), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() }
}

pub fn shell_text(line: &str) -> StyledText {
    StyledText::new(line.to_string()).with_highlights(shell_highlights(line))
}

pub fn yaml_text(text: &str) -> StyledText {
    StyledText::new(text.to_string()).with_highlights(yaml_highlights(text))
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Tok {
    Program,
    Verb,
    Flag,
    Str,
    Num,
    Op,
    Plain,
}

/// Split a quoted shell line into words (quotes kept in the word).
fn words(line: &str) -> Vec<Range<usize>> {
    let b = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let start = i;
        let mut quote: Option<u8> = None;
        while i < b.len() {
            let c = b[i];
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if c == b'\'' || c == b'"' => quote = Some(c),
                None if c.is_ascii_whitespace() => break,
                None => {}
            }
            i += 1;
        }
        out.push(start..i);
    }
    out
}

fn is_num(w: &str) -> bool {
    !w.is_empty() && w.chars().all(|c| c.is_ascii_digit() || c == '.') && w.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// Classify each word: the program, its subcommand, flags, strings, numbers.
/// `sudo` and `VAR=value` prefixes don't count as the program.
pub fn shell_tokens(line: &str) -> Vec<(Range<usize>, Tok)> {
    let mut out = Vec::new();
    let mut want_program = true;
    let mut want_verb = false;
    for r in words(line) {
        let w = &line[r.clone()];
        let tok = if matches!(w, "|" | "||" | "&&" | ";" | "<" | ">" | ">>" | "2>&1") {
            want_program = true;
            want_verb = false;
            Tok::Op
        } else if want_program && (w == "sudo" || w == "env" || (w.contains('=') && !w.starts_with('-') && !w.starts_with('\''))) {
            Tok::Plain
        } else if want_program {
            want_program = false;
            want_verb = true;
            Tok::Program
        } else if w.starts_with('-') && w.len() > 1 && !is_num(&w[1..]) {
            Tok::Flag
        } else if w.starts_with('\'') || w.starts_with('"') {
            Tok::Str
        } else if is_num(w) {
            Tok::Num
        } else if want_verb {
            want_verb = false;
            Tok::Verb
        } else {
            Tok::Plain
        };
        out.push((r, tok));
    }
    out
}

pub fn shell_highlights(line: &str) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut out = Vec::new();
    for (r, tok) in shell_tokens(line) {
        match tok {
            Tok::Program => out.push((r, bold(syntax::command()))),
            Tok::Verb => out.push((r, bold(syntax::verb()))),
            Tok::Str => out.push((r, style(syntax::string()))),
            Tok::Num => out.push((r, style(syntax::number()))),
            Tok::Op => out.push((r, style(syntax::punct()))),
            Tok::Plain => {}
            Tok::Flag => {
                let w = &line[r.clone()];
                match w.find('=') {
                    Some(eq) => {
                        let (s, e) = (r.start, r.end);
                        out.push((s..s + eq, style(syntax::flag())));
                        out.push((s + eq..s + eq + 1, style(syntax::punct())));
                        let v = &w[eq + 1..];
                        if v.starts_with('\'') || v.starts_with('"') {
                            out.push((s + eq + 1..e, style(syntax::string())));
                        } else if is_num(v) {
                            out.push((s + eq + 1..e, style(syntax::number())));
                        }
                    }
                    None => out.push((r, style(syntax::flag()))),
                }
            }
        }
    }
    out
}

fn is_yaml_literal(v: &str) -> bool {
    is_num(v) || matches!(v, "true" | "false" | "null" | "~" | "yes" | "no")
}

pub fn yaml_highlights(text: &str) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut out = Vec::new();
    let mut off = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let indent = body.len() - body.trim_start().len();
        let mut s = off + indent;
        let mut rest = &body[indent..];
        if rest.starts_with('#') {
            out.push((s..off + body.len(), style(syntax::comment())));
        } else if rest == "---" || rest == "..." {
            out.push((s..off + body.len(), style(syntax::punct())));
        } else {
            while let Some(r) = rest.strip_prefix("- ") {
                out.push((s..s + 1, style(syntax::punct())));
                s += 2;
                rest = r;
            }
            if rest == "-" {
                out.push((s..s + 1, style(syntax::punct())));
                rest = "";
            }
            // `key: value` / `key:`; a colon inside quotes or a URL isn't a key.
            let key_end = if rest.starts_with('"') || rest.starts_with('\'') {
                None
            } else {
                rest.find(": ").or_else(|| rest.strip_suffix(':').map(|k| k.len())).filter(|&k| k > 0)
            };
            let value = match key_end {
                Some(k) => {
                    out.push((s..s + k, style(syntax::key())));
                    out.push((s + k..s + k + 1, style(syntax::punct())));
                    let v = &rest[k + 1..];
                    let lead = v.len() - v.trim_start().len();
                    Some((s + k + 1 + lead, v.trim()))
                }
                None if !rest.is_empty() => Some((s, rest.trim_end())),
                None => None,
            };
            if let Some((vs, v)) = value.filter(|(_, v)| !v.is_empty()) {
                let (v, comment) = match v.find(" #") {
                    Some(i) => (&v[..i], Some(i)),
                    None => (v, None),
                };
                let ve = vs + v.trim_end().len();
                // Keys carry the structure; plain scalars stay unstyled so a
                // manifest doesn't turn into a wall of colour.
                let st = if matches!(v, "|" | ">" | "|-" | ">-" | "{}" | "[]") {
                    Some(style(syntax::punct()))
                } else if is_yaml_literal(v.trim()) {
                    Some(style(syntax::number()))
                } else if v.starts_with('"') || v.starts_with('\'') {
                    Some(style(syntax::string()))
                } else {
                    None
                };
                if let Some(st) = st.filter(|_| ve > vs) {
                    out.push((vs..ve, st));
                }
                if let Some(c) = comment {
                    out.push((vs + c + 1..off + body.len(), style(syntax::comment())));
                }
            }
        }
        off += line.len();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(line: &str) -> Vec<(&str, Tok)> {
        shell_tokens(line).into_iter().map(|(r, t)| (&line[r], t)).collect()
    }

    #[test]
    fn shell_words() {
        assert_eq!(
            toks("kubectl scale deployment/web --replicas=3 -n shop"),
            vec![
                ("kubectl", Tok::Program),
                ("scale", Tok::Verb),
                ("deployment/web", Tok::Plain),
                ("--replicas=3", Tok::Flag),
                ("-n", Tok::Flag),
                ("shop", Tok::Plain),
            ]
        );
        assert_eq!(toks("sudo systemctl restart 'k3s agent'"), vec![("sudo", Tok::Plain), ("systemctl", Tok::Program), ("restart", Tok::Verb), ("'k3s agent'", Tok::Str)]);
        assert_eq!(toks("kubectl apply -f - < x"), vec![("kubectl", Tok::Program), ("apply", Tok::Verb), ("-f", Tok::Flag), ("-", Tok::Plain), ("<", Tok::Op), ("x", Tok::Program)]);
    }

    #[test]
    fn flag_value_split() {
        let l = "kubectl --context=kind 'x y'";
        let h = shell_highlights(l);
        let parts: Vec<&str> = h.iter().map(|(r, _)| &l[r.clone()]).collect();
        assert_eq!(parts, vec!["kubectl", "--context", "=", "'x y'"]);
    }

    #[test]
    fn yaml_keys_and_values() {
        let y = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: web # app\n  labels: {}\ndata:\n  - port: 80\n---\n# done";
        let h = yaml_highlights(y);
        let parts: Vec<&str> = h.iter().map(|(r, _)| &y[r.clone()]).collect();
        assert_eq!(
            parts,
            vec!["apiVersion", ":", "kind", ":", "metadata", ":", "name", ":", "# app", "labels", ":", "{}", "data", ":", "-", "port", ":", "80", "---", "# done"]
        );
    }

    #[test]
    fn ranges_stay_on_char_boundaries() {
        let y = "name: café · ünï\n- \"quoted: not a key\"";
        for (r, _) in yaml_highlights(y) {
            assert!(y.is_char_boundary(r.start) && y.is_char_boundary(r.end));
        }
    }
}
