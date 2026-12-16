//! The one YAML sheet every drawer and page opens: a port of
//! ResourceYamlViewer.tsx + store/yamlViewer.ts. "View YAML" shows
//! `kubectl get <kind> <name> -o yaml`; "Edit YAML…" fetches the cleaned
//! manifest (managed fields hidden, top-level status dropped, as
//! /api/resource?clean=1 does), edits it, and Apply… hands the exact text to
//! the confirm sheet as an applyManifest action. Also home to the YAML helpers
//! the drawers share: the status strip, the Raw spec lines and the syntax
//! colours (the Monaco theme in components/monaco/setup.ts), which the
//! multi-line TextInput uses through `set_highlighter`.

use std::ops::Range;
use std::time::Duration;

use gpui::{
    AnyElement, ClipboardItem, Context, Entity, EventEmitter, Focusable, FontWeight, HighlightStyle, Rgba, SharedString, StyledText, Subscription,
    UniformListScrollHandle, div, prelude::*, px, relative, rgb, uniform_list,
};
use serde_json::Value;

use crate::actions::Action;
use crate::input::{InputEvent, TextInput};
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

// ── colours (HELMSMAN_THEME) ────────────────────────────────────────────────

pub fn fg() -> Rgba {
    rgb(0xe6e7eb)
}
pub fn bg() -> Rgba {
    rgb(0x0b0c0e)
}
fn gutter() -> Rgba {
    rgb(0x3a3b42)
}
fn key_color() -> Rgba {
    rgb(0x7dd3fc)
}
fn string_color() -> Rgba {
    rgb(0xbee7a5)
}
fn number_color() -> Rgba {
    rgb(0xf0a479)
}
fn keyword_color() -> Rgba {
    rgb(0xc792ea)
}
fn delimiter_color() -> Rgba {
    rgb(0x6b6b73)
}
fn comment_color() -> Rgba {
    rgb(0x5c5f6a)
}

// ── text helpers ────────────────────────────────────────────────────────────

/// Drop a top-level `status:` block from single-document `kubectl get -o yaml`
/// output (manifestClean.ts stripStatusBlock). An indented `status:` stays.
pub fn strip_status_block(yaml: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in yaml.split('\n') {
        if skipping {
            if line.is_empty() || line.starts_with(char::is_whitespace) {
                continue;
            }
            skipping = false;
        }
        if line == "status:" || line.starts_with("status: ") || line.starts_with("status:\t") {
            skipping = true;
            continue;
        }
        out.push(line);
    }
    let result = out.join("\n");
    if yaml.ends_with('\n') && !result.ends_with('\n') { result + "\n" } else { result }
}

/// A watched object as `kubectl get -o yaml` prints it, without managedFields.
pub fn object_yaml(v: &Value) -> String {
    let mut v = v.clone();
    if let Some(m) = v.get_mut("metadata").and_then(|m| m.as_object_mut()) {
        m.remove("managedFields");
    }
    ui::to_yaml(&v)
}

/// The `spec:` block of a manifest, dedented one level (manifestSpec.ts).
pub fn spec_lines(yaml: &str) -> Vec<String> {
    let lines: Vec<&str> = yaml.split('\n').collect();
    let Some(start) = lines.iter().position(|l| *l == "spec:") else { return Vec::new() };
    let rest = &lines[start + 1..];
    let end = rest.iter().position(|l| !l.is_empty() && !l.starts_with(' ')).unwrap_or(rest.len());
    let mut body: Vec<&str> = rest[..end].to_vec();
    while body.last() == Some(&"") {
        body.pop();
    }
    body.into_iter().map(|l| l.strip_prefix("  ").unwrap_or(l).to_string()).collect()
}

// ── syntax colours ──────────────────────────────────────────────────────────

/// Coloured byte ranges of `text` read as YAML: keys, strings, numbers,
/// true/false/null, delimiters and comments. Uncovered bytes use `fg()`.
pub fn highlight(text: &str) -> Vec<(Range<usize>, Rgba)> {
    let mut out = Vec::new();
    let mut block: Option<usize> = None;
    let mut base = 0;
    for line in text.split('\n') {
        line_spans(line, base, &mut block, &mut out);
        base += line.len() + 1;
    }
    out
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn line_spans(line: &str, base: usize, block: &mut Option<usize>, out: &mut Vec<(Range<usize>, Rgba)>) {
    let len = line.len();
    let indent = indent_of(line);
    let mut push = |r: Range<usize>, c: Rgba| {
        if r.start < r.end {
            out.push((base + r.start..base + r.end, c));
        }
    };
    // Lines inside a `|` or `>` block are all string.
    if let Some(owner) = *block {
        if line.trim().is_empty() || indent > owner {
            push(indent..len, string_color());
            return;
        }
        *block = None;
    }
    let rest = &line[indent..];
    if rest.starts_with('#') {
        push(indent..len, comment_color());
        return;
    }
    if matches!(rest.trim_end(), "---" | "...") {
        push(indent..len, delimiter_color());
        return;
    }
    let bytes = line.as_bytes();
    let mut i = indent;
    let mut owner = indent;
    while line[i..].starts_with("- ") || &line[i..] == "-" {
        push(i..i + 1, delimiter_color());
        i += 1;
        while i < len && bytes[i] == b' ' {
            i += 1;
        }
    }
    if let Some(colon) = key_end(&line[i..]) {
        owner = i;
        push(i..i + colon, key_color());
        push(i + colon..i + colon + 1, delimiter_color());
        i += colon + 1;
        while i < len && bytes[i] == b' ' {
            i += 1;
        }
    }
    let s = &line[i..];
    if s.is_empty() {
        return;
    }
    if s.starts_with('#') {
        push(i..len, comment_color());
        return;
    }
    let comment = comment_start(s);
    let v = s[..comment.unwrap_or(s.len())].trim_end();
    let color = if (v.starts_with('|') || v.starts_with('>')) && v[1..].chars().all(|c| matches!(c, '+' | '-' | '0'..='9')) {
        *block = Some(owner);
        delimiter_color()
    } else {
        scalar_color(v)
    };
    push(i..i + v.len(), color);
    if let Some(c) = comment {
        push(i + c..len, comment_color());
    }
}

/// Where a `key:` ends (the colon's index), for plain or quoted keys.
fn key_end(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let first = *b.first()?;
    let colon_ok = |j: usize| b.get(j) == Some(&b':') && matches!(b.get(j + 1), None | Some(b' ' | b'\t'));
    if first == b'"' || first == b'\'' {
        let close = s[1..].find(first as char)? + 1;
        return colon_ok(close + 1).then_some(close + 1);
    }
    if matches!(first, b'{' | b'[' | b'|' | b'>') {
        return None;
    }
    let mut prev_space = false;
    for j in 0..b.len() {
        if b[j] == b'#' && prev_space {
            return None;
        }
        if colon_ok(j) {
            return (j > 0).then_some(j);
        }
        prev_space = b[j] == b' ';
    }
    None
}

/// Index of a ` #` comment outside quotes.
fn comment_start(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut prev = ' ';
    for (j, c) in s.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if (c == '"' || c == '\'') && prev == ' ' || (c == '"' || c == '\'') && j == 0 => quote = Some(c),
            None if c == '#' && prev == ' ' => return Some(j),
            None => {}
        }
        prev = c;
    }
    None
}

fn scalar_color(v: &str) -> Rgba {
    match v {
        "true" | "false" | "True" | "False" | "TRUE" | "FALSE" | "null" | "Null" | "NULL" | "~" => keyword_color(),
        "{}" | "[]" => delimiter_color(),
        _ if is_number(v) => number_color(),
        _ => string_color(),
    }
}

fn is_number(v: &str) -> bool {
    if let Some(h) = v.strip_prefix("0x") {
        return !h.is_empty() && h.chars().all(|c| c.is_ascii_hexdigit());
    }
    v.bytes().any(|b| b.is_ascii_digit()) && !v.bytes().any(|b| b.is_ascii_alphabetic() && b != b'e' && b != b'E') && v.parse::<f64>().is_ok()
}

/// One line of YAML with its colours, for read-only views.
pub fn styled_line(line: &str) -> StyledText {
    let spans = highlight(line);
    StyledText::new(SharedString::from(line.to_string())).with_highlights(spans.into_iter().map(|(r, c)| (r, HighlightStyle { color: Some(c.into()), ..Default::default() })))
}

// ── the sheet ───────────────────────────────────────────────────────────────

/// What to show (YamlTarget in store/yamlViewer.ts).
#[derive(Clone, Debug, PartialEq)]
pub struct YamlTarget {
    /// kubectl kind, e.g. "deployment", "clusterrole".
    pub kind: String,
    pub name: String,
    /// None for cluster-scoped kinds.
    pub namespace: Option<String>,
    /// Edit → Apply… offered (editYaml rather than viewYaml).
    pub editable: bool,
}

impl YamlTarget {
    /// viewYaml(kind, name, namespace)
    pub fn view(kind: &str, name: &str, namespace: Option<&str>) -> Self {
        YamlTarget { kind: kind.into(), name: name.into(), namespace: namespace.filter(|n| !n.is_empty()).map(str::to_string), editable: false }
    }
    /// editYaml(kind, name, namespace)
    pub fn edit(kind: &str, name: &str, namespace: Option<&str>) -> Self {
        YamlTarget { editable: true, ..Self::view(kind, name, namespace) }
    }
    /// A watched object by store kind ("deployments", "clusters.postgresql.cnpg.io") and key.
    pub fn of(store_kind: &str, key: &crate::model::Key, editable: bool) -> Self {
        YamlTarget { editable, ..Self::view(&kubectl_kind(store_kind), &key.1, Some(&key.0)) }
    }
    pub fn title(&self) -> String {
        format!("{}/{}", self.kind, self.name)
    }
    /// `kubectl get` args (verb onward). Editable targets fetch the cleaned manifest.
    pub fn get_args(&self) -> Vec<String> {
        let mut a = vec!["get".to_string(), self.kind.clone(), self.name.clone(), "-o".into(), "yaml".into()];
        if self.editable {
            a.push("--show-managed-fields=false".into());
        }
        if let Some(n) = &self.namespace {
            a.extend(["-n".into(), n.clone()]);
        }
        a
    }
}

/// The kubectl resource for a store kind: "deployment", "certificate", or
/// kind.group for the dotted CRD kinds ("cluster.postgresql.cnpg.io").
pub fn kubectl_kind(store_kind: &str) -> String {
    match crate::kinds::spec(store_kind) {
        Some(k) if store_kind.contains('.') => format!("{}.{}", k.kind.to_lowercase(), k.group),
        Some(k) => k.kind.to_lowercase(),
        None => store_kind.trim_end_matches('s').to_string(),
    }
}

/// `kubectl get … -o yaml` for a target; editable targets lose their status block.
pub fn fetch(context: &str, target: &YamlTarget) -> Result<String, String> {
    let args = target.get_args();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = crate::rightsizing::kubectl(context, &a);
    if !r.ok {
        return Err(if r.output.trim().is_empty() { "kubectl get failed".into() } else { r.output });
    }
    Ok(if target.editable { strip_status_block(&r.output) } else { r.output })
}

enum State {
    Loading,
    Failed(String),
    Ready(String),
}

/// The app handles every page's events in one place (`app/pages.rs`).
pub type YamlEvent = crate::app::PageEvent;

pub struct YamlSheet {
    target: Option<YamlTarget>,
    state: State,
    lines: Vec<SharedString>,
    editing: bool,
    editor: Entity<TextInput>,
    copied: bool,
    seq: u64,
    scroll: UniformListScrollHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<YamlEvent> for YamlSheet {}

impl YamlSheet {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            let mut i = TextInput::new("", cx);
            i.set_multiline(29, 29);
            i.set_enter_newline(true);
            i.set_highlighter(highlight);
            i
        });
        // The editor swallows Escape (it emits Cancel), so close the sheet from here.
        let subs = vec![cx.subscribe(&editor, |this: &mut Self, _, ev: &InputEvent, cx| match ev {
            InputEvent::Cancel => this.close(cx),
            _ => cx.notify(),
        })];
        YamlSheet {
            target: None,
            state: State::Loading,
            lines: Vec::new(),
            editing: false,
            editor,
            copied: false,
            seq: 0,
            scroll: UniformListScrollHandle::new(),
            _subs: subs,
        }
    }

    pub fn is_open(&self) -> bool {
        self.target.is_some()
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.target = None;
        self.editing = false;
        cx.notify();
    }

    /// Open the sheet for `target` and fetch its YAML against `context`.
    pub fn open(&mut self, target: YamlTarget, context: String, cx: &mut Context<Self>) {
        self.seq += 1;
        let seq = self.seq;
        self.state = State::Loading;
        self.lines.clear();
        self.editing = false;
        self.copied = false;
        self.scroll = UniformListScrollHandle::new();
        self.target = Some(target.clone());
        let task = cx.background_spawn(async move { fetch(&context, &target) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.seq != seq {
                    return;
                }
                match r {
                    Ok(text) => {
                        this.lines = text.trim_end_matches('\n').split('\n').map(|l| SharedString::from(l.to_string())).collect();
                        this.state = State::Ready(text);
                    }
                    Err(e) => this.state = State::Failed(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let State::Ready(text) = &self.state else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        self.copied = true;
        let seq = self.seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let _ = this.update(cx, |this, cx| {
                if this.seq == seq {
                    this.copied = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn render_sheet(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.target.clone()?;
        let title = target.title();
        let sub = format!(
            "{}{}",
            target.namespace.as_ref().map_or("cluster-scoped".to_string(), |n| format!("namespace: {n}")),
            if self.editing { " · editing" } else { "" }
        );
        let ready = matches!(self.state, State::Ready(_));
        let mut actions = div().flex().items_center().gap(px(8.));
        if target.editable && !self.editing && ready {
            actions = actions.child(ui::button("yaml-edit", Some("pencil"), "Edit").on_click(cx.listener(|this, _, window, cx| {
                let State::Ready(text) = &this.state else { return };
                let text = text.clone();
                this.editing = true;
                this.editor.update(cx, |i, cx| i.set_text(text, cx));
                window.focus(&this.editor.focus_handle(cx), cx);
                cx.notify();
            })));
        }
        if self.editing {
            let empty = self.editor.read(cx).text().trim().is_empty();
            let label = format!("Apply {title}");
            actions = actions.child(primary("yaml-apply", "play", "Apply…").when(empty, |d| d.opacity(0.5)).when(!empty, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    let manifest = this.editor.read(cx).text().to_string();
                    cx.emit(YamlEvent::Confirm(Action { label: Some(label.clone()), manifest: Some(manifest), ..Action::new("applyManifest") }));
                }))
            }));
        } else {
            let copied = self.copied;
            actions = actions.child(
                ui::button("yaml-copy", Some(if copied { "check" } else { "copy" }), if copied { "Copied" } else { "Copy" })
                    .when(!ready, |d| d.opacity(0.5))
                    .when(ready, |d| d.on_click(cx.listener(|this, _, _, cx| this.copy(cx)))),
            );
        }
        actions = actions.child(ui::icon_button("yaml-close", "x", 28., t::fg2()).on_click(cx.listener(|this, _, _, cx| this.close(cx))));

        let frame = || div().h(px(560.)).rounded(px(8.)).border_1().border_color(t::border()).bg(bg()).overflow_hidden();
        let content: AnyElement = match (&self.state, self.editing) {
            (State::Loading, _) => div().py(px(40.)).flex().justify_center().child(sans(13.).text_color(t::fg2()).child("Loading…")).into_any_element(),
            (State::Failed(e), _) => div()
                .id("yaml-error")
                .max_h(px(560.))
                .overflow_y_scroll()
                .p(px(12.))
                .rounded(px(8.))
                .bg(t::bad().alpha(0.1))
                .child(mono(11.).text_color(t::bad()).child(e.clone()))
                .into_any_element(),
            (State::Ready(_), true) => frame()
                .id("yaml-editor")
                .p(px(12.))
                .font_family(t::MONO)
                .text_size(px(12.))
                .text_color(fg())
                .child(self.editor.clone())
                .into_any_element(),
            (State::Ready(_), false) => {
                let n = self.lines.len();
                let digits = n.to_string().len().max(2);
                let list = uniform_list(
                    "yaml-lines",
                    n,
                    cx.processor(move |this, range: Range<usize>, _w, _cx| {
                        range
                            .filter_map(|ix| {
                                let line = this.lines.get(ix)?;
                                Some(
                                    div()
                                        .flex()
                                        .h(px(18.))
                                        .whitespace_nowrap()
                                        .child(mono(12.).flex_none().w(px(digits as f32 * 8. + 18.)).pr(px(14.)).text_right().text_color(gutter()).child((ix + 1).to_string()))
                                        .child(mono(12.).text_color(fg()).child(styled_line(line))),
                                )
                            })
                            .collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full();
                frame().py(px(8.)).child(list).into_any_element()
            }
        };
        let card = div()
            .w(px(896.))
            .max_w(relative(0.94))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(20.))
                    .py(px(14.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(icon("file-code", 18., t::accent()))
                    .child(mono(15.).flex_1().min_w(px(0.)).truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(actions),
            )
            .child(div().flex().flex_col().gap(px(12.)).p(px(20.)).child(sans(12.).text_color(t::fg3()).child(sub)).child(content));
        Some(
            div()
                .id("yaml-sheet")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgba(0x00000099))
                .occlude()
                .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                .child(div().id("yaml-card").flex().flex_col().max_h(relative(0.92)).occlude().on_click(|_, _, cx| cx.stop_propagation()).child(card))
                .into_any_element(),
        )
    }
}

fn primary(id: &'static str, ic: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    sans(12.8)
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(12.))
        .rounded(px(4.8))
        .bg(t::accent())
        .text_color(t::inverse())
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .child(icon(ic, 13., t::inverse()))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(text: &str) -> Vec<(&str, Rgba)> {
        highlight(text).into_iter().map(|(r, c)| (&text[r], c)).collect()
    }

    #[test]
    fn strips_status() {
        assert_eq!(strip_status_block("kind: Role\nstatus:\n  a: 1\n\nmetadata:\n  name: x\n"), "kind: Role\nmetadata:\n  name: x\n");
        assert_eq!(strip_status_block("kind: Role\nstatus: {}\n"), "kind: Role\n");
        assert_eq!(strip_status_block("spec:\n  status: keep\n"), "spec:\n  status: keep\n");
    }

    #[test]
    fn spec_block() {
        let y = "apiVersion: v1\nkind: Service\nspec:\n  ports:\n  - port: 80\n\n  type: ClusterIP\n\nstatus:\n  loadBalancer: {}\n";
        assert_eq!(spec_lines(y), vec!["ports:", "- port: 80", "", "type: ClusterIP"]);
        assert!(spec_lines("kind: ConfigMap\ndata:\n  a: b\n").is_empty());
    }

    #[test]
    fn object_yaml_drops_managed_fields() {
        let v = serde_json::json!({"metadata": {"name": "a", "managedFields": [{"x": 1}]}});
        assert_eq!(object_yaml(&v), "metadata:\n  name: a\n");
    }

    #[test]
    fn colours_keys_and_scalars() {
        let s = spans("replicas: 3\nname: web # the app\npaused: false\nlabels: {}\nport: \"80\"");
        assert_eq!(s[0], ("replicas", key_color()));
        assert_eq!(s[1], (":", delimiter_color()));
        assert_eq!(s[2], ("3", number_color()));
        assert_eq!(s[5], ("web", string_color()));
        assert_eq!(s[6], ("# the app", comment_color()));
        assert_eq!(s[9], ("false", keyword_color()));
        assert_eq!(s[12], ("{}", delimiter_color()));
        assert_eq!(s[15], ("\"80\"", string_color()));
    }

    #[test]
    fn lists_urls_and_blocks() {
        let s = spans("- name: web\n  image: http://x:1/y\n- --port\nscript: |\n  a: b\n  c\nnext: 1");
        assert_eq!(s[0], ("-", delimiter_color()));
        assert_eq!(s[1], ("name", key_color()));
        assert_eq!(s[6], ("http://x:1/y", string_color()));
        assert_eq!(s[7], ("-", delimiter_color()));
        assert_eq!(s[8], ("--port", string_color()));
        assert_eq!(s[11], ("|", delimiter_color()));
        assert_eq!(s[12], ("a: b", string_color()));
        assert_eq!(s[13], ("c", string_color()));
        assert_eq!(s[14], ("next", key_color()));
    }

    #[test]
    fn targets() {
        let v = YamlTarget::view("pod", "web-1", Some("prod"));
        assert_eq!(v.get_args(), ["get", "pod", "web-1", "-o", "yaml", "-n", "prod"]);
        let e = YamlTarget::edit("clusterrole", "admin", Some(""));
        assert_eq!(e.get_args(), ["get", "clusterrole", "admin", "-o", "yaml", "--show-managed-fields=false"]);
        assert_eq!(e.title(), "clusterrole/admin");
        assert_eq!(kubectl_kind("persistentvolumeclaims"), "persistentvolumeclaim");
        assert_eq!(kubectl_kind("deployments"), "deployment");
        let t = YamlTarget::of("nodes", &(String::new(), "n1".into()), false);
        assert_eq!(t.get_args(), ["get", "node", "n1", "-o", "yaml"]);
    }
}
