//! The code editor every YAML surface shares (Apply YAML, Edit YAML, Helm
//! values, GitOps files, Compose, Ingress YAML): gpui-component's Editor, with
//! tree-sitter YAML highlighting, line numbers, folding, find and undo. Themed
//! like the Electron app's Monaco editor ("rigel-dark" in
//! components/monaco/setup.ts).
//!
//! Escape is not handled here: the editor lets it through, so the app's key
//! handler closes whatever sheet or dialog the editor sits in.
//!
//! Every editor is schema-aware like Electron's monaco-yaml setup: key and
//! enum completion, hover docs and validation markers from the live
//! cluster's schema (yaml_schema.rs), for documents that name an apiVersion
//! and kind. Ctrl+Space asks for completions explicitly.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use gpui::{AnyWindowHandle, App, AppContext as _, Context, Entity, Hsla, KeyBinding, SharedString, Subscription, Task, Window, px, rgb, rgba};
use gpui_component::highlighter::HighlightTheme;
use gpui_component::input::{CompletionProvider, Editor, EditorState, GutterStyle, HoverProvider, InputEvent, Rope, ShowCompletions, highlight_contains};
use lsp_types::{CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit, CompletionTriggerKind, Documentation, Hover, HoverContents, MarkupContent, MarkupKind, Position, Range, TextEdit};

use crate::yaml_schema::{self, Status};
use gpui_component::{Theme, ThemeMode};
use serde_json::json;

// ── rigel-dark (setup.ts) ───────────────────────────────────────────────────

const BACKGROUND: &str = "#0b0c0e";
const FOREGROUND: u32 = 0xe6e7eb;
const LINE_NUMBER: u32 = 0x3a3b42;
const ACTIVE_LINE: &str = "#15161a";
const SELECTION: u32 = 0x38bdf833;
const INDENT_GUIDE: &str = "#1e1f24";
/// Monaco's fontSize in YamlEditor.tsx.
const FONT_SIZE: f32 = 13.;

/// Token colours: (tree-sitter capture, colour). Keys, scalars, numbers,
/// true/false/null, delimiters; comments are italic (below).
const SYNTAX: &[(&str, &str)] = &[
    ("property", "#7dd3fc"),
    ("string", "#bee7a5"),
    ("number", "#f0a479"),
    ("boolean", "#c792ea"),
    ("constant", "#c792ea"),
    ("keyword", "#c792ea"),
    ("punctuation", "#6b6b73"),
    ("punctuation.delimiter", "#6b6b73"),
    ("punctuation.bracket", "#6b6b73"),
    ("punctuation.special", "#6b6b73"),
    // Beyond YAML (JSON, TOML, nginx, shell, …).
    ("function", "#82aaff"),
    ("type", "#ffcb6b"),
    ("tag", "#7dd3fc"),
    ("attribute", "#c792ea"),
    ("operator", "#89ddff"),
    ("preproc", "#c792ea"),
    ("string.escape", "#f0a479"),
    ("string.regex", "#f0a479"),
    ("variable.special", "#f0a479"),
];
const COMMENT: &str = "#5c5f6a";

/// gpui-component's setup, in dark mode with Rigel's editor colours and font.
pub fn init(cx: &mut App) {
    gpui_component::init(cx);
    Theme::change(ThemeMode::Dark, None, cx);
    let highlight = rigel_highlight(&Theme::global(cx).highlight_theme);
    Theme::update(cx, |t| {
        t.mono_font_family = crate::theme::MONO.into();
        t.mono_font_size = px(FONT_SIZE);
        t.foreground = rgb(FOREGROUND).into();
        t.muted_foreground = rgb(LINE_NUMBER).into();
        t.selection = rgba(SELECTION).into();
        t.caret = crate::theme::accent().into();
        t.highlight_theme = highlight;
    });
    // Monaco's "trigger suggest".
    cx.bind_keys([KeyBinding::new("ctrl-space", ShowCompletions, Some("Input"))]);
}

/// The dark highlight theme with rigel-dark's editor and token colours.
fn rigel_highlight(base: &HighlightTheme) -> Arc<HighlightTheme> {
    let mut v = serde_json::to_value(base).expect("highlight theme serializes");
    let style = &mut v["style"];
    for (k, c) in [
        ("editor.background", BACKGROUND),
        ("editor.gutter.background", BACKGROUND),
        ("editor.foreground", "#e6e7eb"),
        ("editor.active_line.background", ACTIVE_LINE),
        ("editor.line_number", "#3a3b42"),
        ("editor.active_line_number", "#38bdf8"),
        ("editor.invisible", INDENT_GUIDE),
    ] {
        style[k] = json!(c);
    }
    // The syntect build's theme struct names these fields with underscores.
    for (k, c) in [
        ("editor_background", BACKGROUND),
        ("editor_foreground", "#e6e7eb"),
        ("editor_active_line", ACTIVE_LINE),
        ("editor_line_number", "#3a3b42"),
        ("editor_active_line_number", "#38bdf8"),
        ("editor_invisible", INDENT_GUIDE),
    ] {
        style[k] = json!(c);
    }
    if !style["syntax"].is_object() {
        style["syntax"] = json!({});
    }
    let syntax = &mut style["syntax"];
    for (k, c) in SYNTAX {
        syntax[*k] = json!({ "color": c });
    }
    syntax["comment"] = json!({ "color": COMMENT, "font_style": "italic" });
    Arc::new(serde_json::from_value::<HighlightTheme>(v).expect("rigel highlight theme"))
}

/// A YAML editor: its state, and the window it lives in (setting text needs it).
#[derive(Clone)]
pub struct CodeEditor {
    state: Entity<EditorState>,
    window: AnyWindowHandle,
}

impl CodeEditor {
    pub fn yaml(text: &str, window: &mut Window, cx: &mut App) -> Self {
        let text = SharedString::from(text.to_string());
        let state = cx.new(|cx| EditorState::new(window, cx).language("yaml").default_value(text));
        let lsp = Rc::new(SchemaLsp);
        state.update(cx, |s, _| {
            let l = s.lsp_mut();
            l.completion_provider = Some(lsp.clone());
            l.hover_provider = Some(lsp);
            // Matches can be mid-word ("re" → minReadySeconds).
            l.set_completion_highlighter(Rc::new(highlight_contains));
        });
        let generation = Rc::new(Cell::new(0u64));
        let g = generation.clone();
        cx.subscribe(&state, move |state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                schedule_validation(state, g.clone(), cx);
            }
        })
        .detach();
        schedule_validation(state.clone(), generation, cx);
        CodeEditor { state, window: window.window_handle() }
    }

    /// A general code editor in any language the highlighter knows, by name or
    /// file extension (`json`, `toml`, `nginx`, `sh`, `ini`, `xml`, `Dockerfile`,
    /// …; `text` for none). Kubernetes schema checks are only for manifests
    /// (`yaml`); this has none.
    pub fn code(text: &str, language: &str, window: &mut Window, cx: &mut App) -> Self {
        let text = SharedString::from(text.to_string());
        let language = SharedString::from(language.to_string());
        // No empty rows past the end, so a short value sized to fit doesn't
        // swallow the wheel that should scroll the dialog around it.
        let state = cx.new(|cx| EditorState::new(window, cx).language(language).scroll_beyond_last_line(Some(0)).default_value(text));
        CodeEditor { state, window: window.window_handle() }
    }

    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).value().to_string()
    }

    /// Replace the text, as a load or a reset does. It lands once the current
    /// update finishes (the editor needs its window) and then emits a change,
    /// like an edit.
    pub fn set_text(&self, text: impl Into<SharedString>, cx: &mut App) {
        let (state, window, text) = (self.state.clone(), self.window, text.into());
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                state.update(cx, |s, cx| {
                    s.set_value(text, window, cx);
                    cx.emit(InputEvent::Change);
                })
            });
        });
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.state.update(cx, |s, cx| s.focus(window, cx));
    }

    /// Call `f` on every edit (and every `set_text`).
    pub fn on_change<T: 'static>(&self, cx: &mut Context<T>, f: impl Fn(&mut T, &mut Context<T>) + 'static) -> Subscription {
        cx.subscribe(&self.state, move |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                f(this, cx)
            }
        })
    }

    /// Show `text`, replacing it only when it changed (for live previews).
    pub fn show(&self, text: &str, cx: &mut App) {
        if self.text(cx) != text {
            self.set_text(text.to_string(), cx);
        }
    }

    /// A read-only view (Electron's `<YamlEditor readOnly>`): selectable and
    /// copyable, but not editable.
    pub fn preview(&self) -> Editor {
        self.view().readonly(true)
    }

    /// The editor element; size it with `.h(…)` or `.h_full()`.
    pub fn view(&self) -> Editor {
        let accent: Hsla = crate::theme::accent().into();
        Editor::new(&self.state)
            .bordered(false)
            .gutter_style(GutterStyle::default().with_line_number_color(rgb(LINE_NUMBER).into()).with_active_line_number_color(accent))
    }
}

// ── Schema features ─────────────────────────────────────────────────────────

/// Documents past this size get a plain editor.
const MAX_SCHEMA_TEXT: usize = 512 * 1024;

/// Completion and hover from the cluster schema.
struct SchemaLsp;

fn pos(line: usize, ch: usize) -> Position {
    Position::new(line as u32, ch as u32)
}

impl CompletionProvider for SchemaLsp {
    fn completions(&self, text: &Rope, offset: usize, trigger: CompletionContext, _: &mut Window, cx: &mut App) -> Task<Result<CompletionResponse>> {
        let Status::Ready(schema) = yaml_schema::active() else { return Task::ready(Ok(CompletionResponse::Array(vec![]))) };
        if text.len() > MAX_SCHEMA_TEXT {
            return Task::ready(Ok(CompletionResponse::Array(vec![])));
        }
        let text = text.to_string();
        let invoked = trigger.trigger_kind == CompletionTriggerKind::INVOKED;
        cx.background_spawn(async move {
            let items = yaml_schema::complete(&schema, &text, offset, invoked)
                .into_iter()
                .map(|c| {
                    let (line, a, b) = c.range;
                    CompletionItem {
                        label: c.label,
                        kind: Some(match c.kind {
                            yaml_schema::CompletionKind::Property => CompletionItemKind::PROPERTY,
                            yaml_schema::CompletionKind::Value => CompletionItemKind::ENUM_MEMBER,
                        }),
                        detail: c.detail,
                        documentation: c.documentation.map(Documentation::String),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit { range: Range { start: pos(line, a), end: pos(line, b) }, new_text: c.insert })),
                        ..Default::default()
                    }
                })
                .collect();
            Ok(CompletionResponse::Array(items))
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        let mut chars = new_text.chars();
        matches!((chars.next(), chars.next()), (Some(c), None) if c.is_alphanumeric() || matches!(c, ' ' | '_' | '.' | '/' | '"'))
    }
}

impl HoverProvider for SchemaLsp {
    fn hover(&self, text: &Rope, offset: usize, _: &mut Window, cx: &mut App) -> Task<Result<Option<Hover>>> {
        let Status::Ready(schema) = yaml_schema::active() else { return Task::ready(Ok(None)) };
        if text.len() > MAX_SCHEMA_TEXT {
            return Task::ready(Ok(None));
        }
        let text = text.to_string();
        cx.background_spawn(async move {
            Ok(yaml_schema::hover(&schema, &text, offset).map(|(md, (line, a, b))| Hover {
                contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: md }),
                range: Some(Range { start: pos(line, a), end: pos(line, b) }),
            }))
        })
    }
}

/// Validate the editor's text a moment after its last edit (waiting for the
/// schema if it's still loading) and show the problems as diagnostics.
fn schedule_validation(state: Entity<EditorState>, generation: Rc<Cell<u64>>, cx: &mut App) {
    let mine = generation.get() + 1;
    generation.set(mine);
    let state = state.downgrade();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(200)).await;
        let mut waited = Duration::ZERO;
        let schema = loop {
            if generation.get() != mine {
                return;
            }
            match yaml_schema::active() {
                Status::Ready(s) => break s,
                Status::Loading if waited < Duration::from_secs(90) => {
                    cx.background_executor().timer(Duration::from_millis(300)).await;
                    waited += Duration::from_millis(300);
                }
                _ => return,
            }
        };
        let Ok(text) = state.read_with(cx, |s, _| s.value().to_string()) else { return };
        if text.len() > MAX_SCHEMA_TEXT {
            return;
        }
        let t = text.clone();
        let problems = cx.background_spawn(async move { yaml_schema::validate(&schema, &t) }).await;
        let _ = state.update(cx, |s, cx| {
            if generation.get() != mine || s.value().as_ref() != text.as_str() {
                return;
            }
            if let Some(set) = s.diagnostics_mut() {
                set.clear();
                set.extend(problems.into_iter().map(|p| {
                    let severity = match p.severity {
                        yaml_schema::Severity::Error => lsp_types::DiagnosticSeverity::ERROR,
                        yaml_schema::Severity::Warning => lsp_types::DiagnosticSeverity::WARNING,
                    };
                    lsp_types::Diagnostic {
                        range: Range { start: pos(p.line, p.start), end: pos(p.line, p.end) },
                        severity: Some(severity),
                        source: Some("kubernetes".into()),
                        message: p.message,
                        ..Default::default()
                    }
                }));
            }
            cx.notify();
        });
    })
    .detach();
}

/// The language of a config file's text, for highlighting: by the key's file
/// extension first, then by what the text looks like. Returns a highlighter
/// token (see `CodeEditor::code`) or "text".
pub fn detect_language(key: &str, value: &str) -> &'static str {
    let lower = key.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    let by_ext = match ext {
        "yaml" | "yml" => Some("yaml"),
        "json" => Some("json"),
        "toml" => Some("toml"),
        "ini" | "cfg" | "cnf" => Some("ini"),
        "properties" => Some("properties"),
        "conf" if name.contains("nginx") || looks_nginx(value) => Some("nginx"),
        "conf" => Some("ini"),
        "sh" | "bash" => Some("sh"),
        "py" => Some("py"),
        "js" | "mjs" | "cjs" => Some("js"),
        "ts" => Some("ts"),
        "xml" => Some("xml"),
        "html" | "htm" => Some("html"),
        "css" => Some("css"),
        "sql" => Some("sql"),
        "lua" => Some("lua"),
        "md" => Some("md"),
        "env" => Some("sh"),
        "rb" => Some("rb"),
        "go" => Some("go"),
        "tf" | "hcl" => Some("hcl"),
        _ => None,
    };
    if let Some(l) = by_ext {
        return l;
    }
    match name {
        "dockerfile" => return "Dockerfile",
        "nginx" | "nginx.conf" | "default.conf" => return "nginx",
        ".env" => return "sh",
        "makefile" => return "Makefile",
        _ => {}
    }
    let t = value.trim_start();
    if (t.starts_with('{') || t.starts_with('[')) && serde_json::from_str::<serde_json::Value>(value).is_ok() {
        return "json";
    }
    if t.starts_with("#!") {
        return "sh";
    }
    if t.starts_with("<?xml") || t.starts_with('<') && t.trim_end().ends_with('>') {
        return "xml";
    }
    if looks_nginx(value) {
        return "nginx";
    }
    let lines: Vec<&str> = value.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with(';')).collect();
    if lines.is_empty() {
        return "text";
    }
    let section = |l: &&str| l.starts_with('[') && l.ends_with(']');
    let assign = |l: &&str| l.split_once('=').is_some_and(|(k, _)| !k.trim().is_empty() && !k.contains(' ') || k.trim().split_whitespace().count() == 1);
    if lines.iter().any(section) && lines.iter().all(|l| section(l) || assign(l)) {
        return if lines.iter().any(|l| l.contains(" = \"") || l.contains("= [")) { "toml" } else { "ini" };
    }
    if lines.iter().all(assign) {
        return "sh"; // KEY=value files (.env)
    }
    if lines.len() > 1 && lines.iter().all(|l| l.starts_with("- ") || l.split_once(':').is_some_and(|(k, _)| !k.contains(' ') || k.starts_with("- "))) {
        return "yaml";
    }
    "text"
}

fn looks_nginx(value: &str) -> bool {
    let v = value.trim_start();
    ["server {", "http {", "events {", "upstream ", "location ", "server{", "http{"].iter().any(|k| v.contains(k)) && v.contains(';')
}

/// A short label for a detected language ("Detected nginx").
pub fn language_label(lang: &str) -> &'static str {
    match lang {
        "yaml" => "YAML",
        "json" => "JSON",
        "toml" => "TOML",
        "ini" => "INI",
        "properties" => "properties",
        "nginx" => "nginx",
        "sh" => "shell",
        "py" => "Python",
        "js" => "JavaScript",
        "ts" => "TypeScript",
        "xml" => "XML",
        "html" => "HTML",
        "css" => "CSS",
        "sql" => "SQL",
        "lua" => "Lua",
        "md" => "Markdown",
        "rb" => "Ruby",
        "go" => "Go",
        "hcl" => "HCL",
        "Dockerfile" => "Dockerfile",
        "Makefile" => "Makefile",
        _ => "plain text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_config_languages() {
        assert_eq!(detect_language("nginx.conf", "server { listen 80; }"), "nginx");
        assert_eq!(detect_language("default", "http {\n  server {\n    listen 80;\n  }\n}"), "nginx");
        assert_eq!(detect_language("app.json", "{}"), "json");
        assert_eq!(detect_language("settings", "{\"a\": 1}"), "json");
        assert_eq!(detect_language("config.toml", "a = 1"), "toml");
        assert_eq!(detect_language("my.cnf", "[mysqld]\nport=3306"), "ini");
        assert_eq!(detect_language("odd", "[mysqld]\nport=3306"), "ini");
        assert_eq!(detect_language("run", "#!/bin/sh\necho hi"), "sh");
        assert_eq!(detect_language("vars", "FOO=1\nBAR=two"), "sh");
        assert_eq!(detect_language("values.yaml", "a: 1"), "yaml");
        assert_eq!(detect_language("cfg", "a: 1\nb:\n  - x"), "yaml");
        assert_eq!(detect_language("motd", "Welcome to the box"), "text");
        assert_eq!(detect_language("Dockerfile", "FROM alpine"), "Dockerfile");
    }

    #[test]
    fn rigel_colours() {
        let h = rigel_highlight(&HighlightTheme::default_dark());
        let c = |name: &str| h.style.syntax.style(name).and_then(|s| s.color);
        let hex = |v: u32| Some(Hsla::from(rgb(v)));
        assert_eq!(c("property"), hex(0x7dd3fc));
        assert_eq!(c("string"), hex(0xbee7a5));
        assert_eq!(c("number"), hex(0xf0a479));
        assert_eq!(c("boolean"), hex(0xc792ea));
        // null is constant.builtin, which falls back to constant.
        assert_eq!(c("constant.builtin"), hex(0xc792ea));
        assert_eq!(c("punctuation.delimiter"), hex(0x6b6b73));
        assert_eq!(c("comment"), hex(0x5c5f6a));
        assert_eq!(h.style.syntax.style("comment").and_then(|s| s.font_style), Some(gpui::FontStyle::Italic));
        assert_eq!(h.style.editor_background, hex(0x0b0c0e));
        assert_eq!(h.style.editor_active_line, hex(0x15161a));
    }
}
