//! Apply YAML page: port of ApplyYamlPanel. A manifest editor with Upload,
//! Validate (`kubectl apply --dry-run=server`) and "Apply…", which opens the
//! confirm sheet with an applyManifest action so the exact command shows first.

use gpui::{AnyElement, Context, Entity, ExternalPaths, FontWeight, PathPromptOptions, Subscription, div, prelude::*, px};

use crate::{
    actions::{self, Action, RunResult},
    input::{InputEvent, TextInput},
    theme as t,
    ui::{self, icon, mono, sans},
};

pub const DEFAULT_MANIFEST: &str = "# Edit this manifest, paste your own, or upload a file.
# Multi-document YAML (separated by ---) is supported.
apiVersion: v1
kind: ConfigMap
metadata:
  name: example
  namespace: default
data:
  hello: world
";

/// The app handles every page's events in one place (`app/pages.rs`).
pub type ApplyEvent = crate::app::PageEvent;

#[derive(Default)]
enum Validation {
    #[default]
    None,
    Pending,
    Done(RunResult),
    Error(String),
}

pub struct ApplyYaml {
    pub editor: Entity<TextInput>,
    validation: Validation,
    file_name: Option<String>,
    _subs: Vec<Subscription>,
}

impl gpui::EventEmitter<ApplyEvent> for ApplyYaml {}

/// One resource in a manifest (listResources in @rigel/catalog).
#[derive(Debug, PartialEq)]
pub struct Resource {
    pub kind: String,
    pub name: String,
    pub namespace: String,
}

/// Top-level `kind` plus `metadata.name` / `metadata.namespace` of every
/// document. Comment-only and empty documents are skipped.
pub fn list_resources(yaml: &str) -> Vec<Resource> {
    let mut out = Vec::new();
    for doc in yaml.split('\n').collect::<Vec<_>>().split(|l| l.trim_end() == "---") {
        let (mut kind, mut name, mut ns) = (String::new(), String::new(), String::new());
        let mut in_meta = false;
        for line in doc {
            if line.trim_start().starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let indent = line.len() - line.trim_start().len();
            if indent == 0 {
                in_meta = line.trim_end() == "metadata:";
                if let Some(v) = line.strip_prefix("kind:") {
                    kind = unquote(v);
                }
            } else if in_meta && indent == 2 {
                let l = line.trim();
                if let Some(v) = l.strip_prefix("name:") {
                    name = unquote(v);
                } else if let Some(v) = l.strip_prefix("namespace:") {
                    ns = unquote(v);
                }
            }
        }
        if !kind.is_empty() {
            out.push(Resource { kind, name, namespace: ns });
        }
    }
    out
}

fn unquote(v: &str) -> String {
    let v = v.split(" #").next().unwrap_or("").trim();
    v.trim_matches(|c| c == '"' || c == '\'').to_string()
}

pub fn dry_run_argv(context: &str) -> Vec<String> {
    let mut v = crate::catalog_page::apply_argv(context);
    v.push("--dry-run=server".into());
    v
}

pub fn apply_action(yaml: &str) -> Action {
    Action { kind: "applyManifest".into(), label: Some("Apply YAML".into()), manifest: Some(yaml.to_string()), ..Default::default() }
}

impl ApplyYaml {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            let mut i = TextInput::new("# Paste a manifest", cx);
            i.set_multiline(18, 40);
            i.set_enter_newline(true);
            i.set_highlighter(crate::yaml_sheet::highlight);
            i.set_text(DEFAULT_MANIFEST, cx);
            i
        });
        // Editing invalidates the last result, as in Electron.
        let subs = vec![cx.subscribe(&editor, |this: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) && !matches!(this.validation, Validation::Pending) {
                this.validation = Validation::None;
                cx.notify();
            }
        })];
        ApplyYaml { editor, validation: Validation::None, file_name: None, _subs: subs }
    }

    fn yaml(&self, cx: &Context<Self>) -> String {
        self.editor.read(cx).text().to_string()
    }

    fn validate(&mut self, context: String, demo: bool, cx: &mut Context<Self>) {
        let yaml = self.yaml(cx);
        if yaml.trim().is_empty() {
            self.validation = Validation::Error("The manifest is empty.".into());
            cx.notify();
            return;
        }
        if demo {
            self.validation = Validation::Error("Validation needs a real cluster (this is the demo).".into());
            cx.notify();
            return;
        }
        self.validation = Validation::Pending;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let argv = dry_run_argv(&context);
            let r = cx.background_spawn(async move { actions::execute(&argv, Some(&yaml)) }).await;
            let _ = this.update(cx, |this, cx| {
                this.validation = Validation::Done(r);
                cx.notify();
            });
        })
        .detach();
    }

    fn load_file(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                self.editor.update(cx, |i, cx| i.set_text(text, cx));
                self.file_name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                self.validation = Validation::None;
            }
            Err(e) => self.validation = Validation::Error(format!("Couldn't read {}: {e}", path.display())),
        }
        cx.notify();
    }

    fn upload(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Open manifest".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(p) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| this.load_file(&p, cx));
        })
        .detach();
    }

    pub fn render_page(&mut self, context: String, demo: bool, header: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        let pending = matches!(self.validation, Validation::Pending);
        let ctx2 = context.clone();
        let buttons = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .ml_auto()
            .child(ui::button("apply-upload", Some("file-input"), "Upload").on_click(cx.listener(|this, _, _, cx| this.upload(cx))))
            .child(
                ui::button("apply-validate", Some("circle-check"), if pending { "Validating…" } else { "Validate" })
                    .when(pending, |b| b.opacity(0.6))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !matches!(this.validation, Validation::Pending) {
                            this.validate(ctx2.clone(), demo, cx)
                        }
                    })),
            )
            .child(
                ui::button("apply-go", Some("play"), "Apply…")
                    .bg(t::accent())
                    .border_color(t::accent())
                    .text_color(t::inverse())
                    .hover(|s| s.bg(t::accent()).opacity(0.9))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let yaml = this.yaml(cx);
                        if yaml.trim().is_empty() {
                            this.validation = Validation::Error("The manifest is empty.".into());
                            cx.notify();
                            return;
                        }
                        cx.emit(ApplyEvent::Confirm(apply_action(&yaml)));
                    })),
            );
        let yaml = self.yaml(cx);
        let result = self.render_result(&yaml, cx);
        let target = if context.is_empty() { "current context".to_string() } else { context };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header.child(buttons))
            .child(
                div()
                    .id("apply-body")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        sans(12.)
                            .text_color(t::fg2())
                            .child(format!(
                                "Paste or upload a manifest. Validate runs a server-side dry run; Apply shows the exact kubectl command for {target} before anything changes. You can also drop a .yaml file here."
                            )),
                    )
                    .children(self.file_name.clone().map(|n| {
                        div().flex().items_center().gap(px(6.)).child(icon("file-text", 13., t::fg3())).child(mono(11.5).text_color(t::fg2()).child(n))
                    }))
                    .child(
                        div()
                            .id("apply-editor")
                            .rounded(px(8.))
                            .border_1()
                            .border_color(t::border())
                            .bg(t::sunken())
                            .p(px(10.))
                            .font_family(t::MONO)
                            .drag_over::<ExternalPaths>(|s, _, _, _| s.border_color(t::accent()))
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                                if let Some(p) = paths.paths().first() {
                                    this.load_file(&p.clone(), cx);
                                }
                            }))
                            .child(self.editor.clone()),
                    )
                    .children(result),
            )
            .into_any_element()
    }

    fn render_result(&self, yaml: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dismiss = || {
            ui::icon_button("apply-dismiss", "x", 12., t::fg3()).on_click(cx.listener(|this, _, _, cx| {
                this.validation = Validation::None;
                cx.notify();
            }))
        };
        let fail = |msg: String| {
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .child(
                    mono(11.5)
                        .flex_1()
                        .min_w(px(0.))
                        .rounded(px(8.))
                        .bg(t::bad().alpha(0.1))
                        .text_color(t::bad())
                        .px(px(12.))
                        .py(px(10.))
                        .child(msg),
                )
                .child(dismiss())
                .into_any_element()
        };
        match &self.validation {
            Validation::None => None,
            Validation::Pending => Some(sans(12.).text_color(t::fg2()).child("Running a server-side dry run…").into_any_element()),
            Validation::Error(e) => Some(fail(e.clone())),
            Validation::Done(r) if !r.ok => Some(fail(if r.output.trim().is_empty() { "Validation failed.".into() } else { r.output.trim().to_string() })),
            Validation::Done(_) => {
                let res = list_resources(yaml);
                let n = res.len();
                Some(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(icon("circle-check", 14., t::ok()))
                                        .child(
                                            sans(12.)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t::ok())
                                                .child(format!("Valid — {n} resource{} (dry run, nothing applied).", if n == 1 { "" } else { "s" })),
                                        ),
                                )
                                .when(n > 0, |d| {
                                    d.child(
                                        div()
                                            .rounded(px(8.))
                                            .border_1()
                                            .border_color(t::border())
                                            .bg(t::sunken())
                                            .p(px(6.))
                                            .flex()
                                            .flex_col()
                                            .children(res.into_iter().map(|r| {
                                                mono(11.5)
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .px(px(8.))
                                                    .py(px(4.))
                                                    .child(icon("layers", 12., t::accent()))
                                                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child(r.kind))
                                                    .child(div().truncate().text_color(t::fg()).child(if r.name.is_empty() { "—".to_string() } else { r.name }))
                                                    .when(!r.namespace.is_empty(), |d| d.child(sans(10.5).ml_auto().text_color(t::fg3()).child(r.namespace)))
                                            })),
                                    )
                                }),
                        )
                        .child(dismiss())
                        .into_any_element(),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_resources_per_document() {
        let r = list_resources(DEFAULT_MANIFEST);
        assert_eq!(r, vec![Resource { kind: "ConfigMap".into(), name: "example".into(), namespace: "default".into() }]);
        let multi = "kind: Namespace\nmetadata:\n  name: a\n---\n# only a comment\n---\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: \"web\"\n  labels:\n    name: nope\nspec:\n  template:\n    metadata:\n      name: inner\n";
        let r = list_resources(multi);
        assert_eq!(r.len(), 2);
        assert_eq!(r[1].name, "web");
        assert_eq!(r[1].namespace, "");
    }

    #[test]
    fn dry_run_and_action() {
        assert_eq!(dry_run_argv("kwok-kwok").join(" "), "kubectl --context kwok-kwok apply -f - --dry-run=server");
        let a = apply_action("kind: X");
        assert_eq!(a.kind, "applyManifest");
        assert_eq!(a.manifest.as_deref(), Some("kind: X"));
    }
}
