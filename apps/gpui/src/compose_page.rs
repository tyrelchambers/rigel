//! Migrate from Compose page: port of ComposeMigratePanel. Paste or upload a
//! docker-compose.yml, see the Kubernetes manifests it becomes (editable),
//! toggle the auto-fixes, dry-run them, and apply through the confirm sheet.
//! Apply always dry-runs first and leaves out resources that already exist,
//! so a migration never overwrites anything. Conversion lives in compose.rs.

use gpui::{
    Anchor, AnyElement, Context, Entity, ExternalPaths, FontWeight, PathPromptOptions, Subscription, anchored, deferred, div,
    prelude::*, px,
};

use crate::{
    actions::{self, Action, RunResult},
    compose::{
        self, ConversionResult, ConvertFixes, Expose, FixOption, ResourceRef, Severity, Warning, combine_manifests, explain_conversion,
        explain_label,
    },
    input::{InputEvent, TextInput},
    theme as t,
    ui::{self, icon, mono, sans},
};

pub const PLACEHOLDER: &str = "# Paste your docker-compose.yml here, or upload a file.
services:
  web:
    image: nginx:1.27
    ports: [\"8080:80\"]
";

/// The app handles every page's events in one place (`app/pages.rs`).
pub type ComposeEvent = crate::app::PageEvent;

#[derive(Default)]
enum DryRun {
    #[default]
    None,
    Pending,
    Done(RunResult),
    Error(String),
}

pub struct ComposeMigrate {
    compose: Entity<TextInput>,
    manifest: Entity<TextInput>,
    namespace: Entity<TextInput>,
    host: Entity<TextInput>,
    fixes: ConvertFixes,
    result: Option<ConversionResult>,
    convert_error: Option<String>,
    file_error: Option<String>,
    /// The YAML the last conversion produced; the editor is reset to it when it changes.
    generated: String,
    /// The manifest editor's text when we last looked, to notice edits.
    seen: String,
    explainer_collapsed: bool,
    dry_run: DryRun,
    apply_pending: bool,
    apply_note: Option<String>,
    skipped: Vec<ResourceRef>,
    /// Index of the warning whose "Fix ⌄" menu is open.
    expose_menu: Option<usize>,
    _subs: Vec<Subscription>,
}

impl gpui::EventEmitter<ComposeEvent> for ComposeMigrate {}

/// The action Apply opens the confirm sheet with (label as in Electron).
pub fn apply_action(manifest: &str, skipped: usize) -> Action {
    Action {
        kind: "applyManifest".into(),
        label: Some(if skipped > 0 { format!("Apply new resources (skip {skipped} existing)") } else { "Apply migrated manifests".into() }),
        manifest: Some(manifest.to_string()),
        ..Default::default()
    }
}

/// readYamlFile's check: only .yaml / .yml files go into the editor.
pub fn is_yaml_filename(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    n.ends_with(".yaml") || n.ends_with(".yml")
}

impl ComposeMigrate {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let editor = |cx: &mut Context<Self>, text: &str| {
            cx.new(|cx| {
                let mut i = TextInput::new("", cx);
                i.set_multiline(24, 100_000);
                i.set_enter_newline(true);
                i.set_highlighter(crate::yaml_sheet::highlight);
                i.set_text(text.to_string(), cx);
                i
            })
        };
        let compose = editor(cx, PLACEHOLDER);
        let manifest = editor(cx, "");
        let namespace = cx.new(|cx| {
            let mut i = TextInput::new("default", cx);
            i.set_text("default", cx);
            i
        });
        let host = cx.new(|cx| {
            let mut i = TextInput::new("app.example.com", cx);
            i.set_text("example.com", cx);
            i
        });
        let changed = |ev: &InputEvent| matches!(ev, InputEvent::Changed);
        let subs = vec![
            cx.subscribe(&compose, move |this: &mut Self, _, ev: &InputEvent, cx| {
                if changed(ev) {
                    this.file_error = None;
                    this.recompute(cx);
                }
            }),
            cx.subscribe(&namespace, move |this: &mut Self, _, ev: &InputEvent, cx| {
                if changed(ev) {
                    this.recompute(cx);
                }
            }),
            cx.subscribe(&host, move |this: &mut Self, _, ev: &InputEvent, cx| {
                if changed(ev) {
                    this.recompute(cx);
                }
            }),
            cx.subscribe(&manifest, move |this: &mut Self, _, ev: &InputEvent, cx| {
                if changed(ev) {
                    this.manifest_changed(cx);
                }
            }),
        ];
        let mut page = ComposeMigrate {
            compose,
            manifest,
            namespace,
            host,
            fixes: ConvertFixes { emit_secrets: true, bind_mounts_to_pvc: true, add_wait_init: true, expose: Expose::Ingress, ingress_host: "example.com".into() },
            result: None,
            convert_error: None,
            file_error: None,
            generated: String::new(),
            seen: String::new(),
            explainer_collapsed: false,
            dry_run: DryRun::None,
            apply_pending: false,
            apply_note: None,
            skipped: Vec::new(),
            expose_menu: None,
            _subs: subs,
        };
        page.recompute(cx);
        page
    }

    fn effective_manifest(&self, cx: &Context<Self>) -> String {
        self.manifest.read(cx).text().to_string()
    }

    /// Re-run the conversion; when its YAML changes, the editor's edits are
    /// replaced by the new output.
    fn recompute(&mut self, cx: &mut Context<Self>) {
        let text = self.compose.read(cx).text().to_string();
        let ns = self.namespace.read(cx).text().to_string();
        self.fixes.ingress_host = self.host.read(cx).text().to_string();
        (self.result, self.convert_error) = if text.trim().is_empty() {
            (None, None)
        } else {
            match compose::convert(&text, &ns, &self.fixes) {
                Ok(r) => (Some(r), None),
                Err(e) => (None, Some(e)),
            }
        };
        let generated = self.result.as_ref().map(|r| combine_manifests(&r.manifests)).unwrap_or_default();
        if generated != self.generated {
            self.generated = generated.clone();
            self.manifest.update(cx, |m, cx| m.set_text(generated, cx));
        }
        cx.notify();
    }

    /// The manifest to apply changed: the last dry run and skip list no longer hold.
    fn manifest_changed(&mut self, cx: &mut Context<Self>) {
        let now = self.effective_manifest(cx);
        if now == self.seen {
            return;
        }
        self.seen = now;
        if !matches!(self.dry_run, DryRun::Pending) {
            self.dry_run = DryRun::None;
        }
        self.skipped.clear();
        self.apply_note = None;
        cx.notify();
    }

    fn set_fixes(&mut self, f: impl FnOnce(&mut ConvertFixes), cx: &mut Context<Self>) {
        f(&mut self.fixes);
        self.recompute(cx);
    }

    fn apply_fix(&mut self, w: &Warning, cx: &mut Context<Self>) {
        let Some(fix) = &w.fix else { return };
        match fix.option {
            FixOption::EmitSecrets => self.set_fixes(|f| f.emit_secrets = true, cx),
            FixOption::BindMountsToPvc => self.set_fixes(|f| f.bind_mounts_to_pvc = true, cx),
            FixOption::AddWaitInit => self.set_fixes(|f| f.add_wait_init = true, cx),
            FixOption::Expose => {}
        }
    }

    fn dry_run(&mut self, context: String, demo: bool, cx: &mut Context<Self>) {
        let yaml = self.effective_manifest(cx);
        if yaml.trim().is_empty() || matches!(self.dry_run, DryRun::Pending) {
            return;
        }
        if demo {
            self.dry_run = DryRun::Error("Validation needs a real cluster (this is the demo).".into());
            cx.notify();
            return;
        }
        self.dry_run = DryRun::Pending;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let argv = crate::apply_page::dry_run_argv(&context);
            let r = cx.background_spawn(async move { actions::execute(&argv, Some(&yaml)) }).await;
            let _ = this.update(cx, |this, cx| {
                this.dry_run = DryRun::Done(r);
                cx.notify();
            });
        })
        .detach();
    }

    /// Apply always dry-runs first: validate, and never overwrite a resource
    /// that already exists. Conflicting resources are dropped and only the
    /// new ones go to the confirm sheet.
    fn apply(&mut self, context: String, demo: bool, cx: &mut Context<Self>) {
        let yaml = self.effective_manifest(cx);
        if yaml.trim().is_empty() || self.apply_pending || matches!(self.dry_run, DryRun::Pending) {
            return;
        }
        self.skipped.clear();
        self.apply_note = None;
        if demo {
            self.dry_run = DryRun::Error("Validation needs a real cluster (this is the demo).".into());
            cx.notify();
            return;
        }
        self.apply_pending = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let argv = crate::apply_page::dry_run_argv(&context);
            let input = yaml.clone();
            let r = cx.background_spawn(async move { actions::execute(&argv, Some(&input)) }).await;
            let _ = this.update(cx, |this, cx| {
                this.apply_pending = false;
                let ok = r.ok;
                let existing = if ok { compose::parse_existing_resources(&r.output) } else { Vec::new() };
                this.dry_run = DryRun::Done(r);
                if ok {
                    let to_apply = if existing.is_empty() { yaml.clone() } else { compose::drop_manifest_docs(&yaml, &existing) };
                    let n = existing.len();
                    this.skipped = existing;
                    if to_apply.trim().is_empty() {
                        this.apply_note = Some("Every resource already exists — nothing new to apply.".into());
                    } else {
                        cx.emit(ComposeEvent::Confirm(apply_action(&to_apply, n)));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_file(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !is_yaml_filename(&name) {
            self.file_error = Some(format!("{name} is not a .yaml/.yml file"));
            cx.notify();
            return;
        }
        match std::fs::read_to_string(path) {
            Ok(text) => self.compose.update(cx, |i, cx| i.set_text(text, cx)),
            Err(e) => self.file_error = Some(format!("Couldn't read {name}: {e}")),
        }
        cx.notify();
    }

    fn upload(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Open docker-compose.yml".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(p) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| this.load_file(&p, cx));
        })
        .detach();
    }

    pub fn render_page(&mut self, context: String, demo: bool, header: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        let manifest = self.effective_manifest(cx);
        let has_manifest = !manifest.trim().is_empty();
        let dry_pending = matches!(self.dry_run, DryRun::Pending);
        let (ctx1, ctx2) = (context.clone(), context);
        let primary = |id: &'static str, icon_name: &'static str, label: &'static str, enabled: bool| {
            ui::button(id, Some(icon_name), label)
                .bg(t::accent())
                .border_color(t::accent())
                .text_color(t::inverse())
                .hover(|s| s.bg(t::accent()).opacity(0.9))
                .when(!enabled, |b| b.opacity(0.5).cursor_default())
        };
        let buttons = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(ui::button("compose-upload", Some("upload"), "Upload").on_click(cx.listener(|this, _, _, cx| this.upload(cx))))
            .child(
                ui::button("compose-dry-run", Some("flask-conical"), if dry_pending { "Validating…" } else { "Dry run" })
                    .when(!has_manifest || dry_pending, |b| b.opacity(0.5).cursor_default())
                    .on_click(cx.listener(move |this, _, _, cx| this.dry_run(ctx1.clone(), demo, cx))),
            )
            .child(
                primary(
                    "compose-apply",
                    "play",
                    if self.apply_pending { "Checking…" } else { "Apply…" },
                    has_manifest && !self.apply_pending && !dry_pending,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.apply(ctx2.clone(), demo, cx))),
            );
        let header = header
            .border_b_1()
            .border_color(t::border())
            .child(sans(12.).text_color(t::fg3()).child("Turn a docker-compose.yml into Kubernetes manifests you can review and apply"))
            .child(div().flex_1())
            .child(buttons);

        let parse_error = self.file_error.clone().or_else(|| self.convert_error.clone());
        let count = self.result.as_ref().map_or(0, |r| r.manifests.len());

        let mut page = div().flex().flex_col().size_full().bg(t::sunken()).child(header.bg(t::surface()));
        if let Some(e) = self.render_explainer(cx) {
            page = page.child(e);
        }
        page = page.child(self.render_editors(count, cx));
        match parse_error {
            Some(e) => {
                page = page.child(
                    sans(12.).flex_none().border_t_1().border_color(t::border()).bg(t::bad().alpha(0.1)).text_color(t::bad()).px(px(18.)).py(px(12.)).child(e),
                )
            }
            None => {
                page = page.child(self.render_options(cx));
                if let Some(strip) = self.render_strip(cx) {
                    page = page.child(strip);
                }
            }
        }
        if let Some(r) = self.render_dry_run(&manifest, cx) {
            page = page.child(r);
        }
        if let Some(s) = self.render_skipped() {
            page = page.child(s);
        }
        page.child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .border_t_1()
                .border_color(t::border())
                .bg(t::surface())
                .px(px(18.))
                .py(px(10.))
                .child(mono(11.).text_color(t::fg3()).child(compose::resource_tally(self.result.as_ref())))
                .child(sans(12.).text_color(t::fg3()).child("Nothing is applied until you confirm")),
        )
        .into_any_element()
    }

    fn render_explainer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let explanation = explain_conversion(self.result.as_ref()?);
        if explanation.summary.is_empty() {
            return None;
        }
        let collapsed = self.explainer_collapsed;
        let mut d = div()
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(11.))
            .px(px(20.))
            .py(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon("sparkles", 14., t::accent()))
                            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("What this will create")),
                    )
                    .child(
                        div()
                            .id("compose-explainer-toggle")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(28.))
                            .rounded(px(4.8))
                            .border_1()
                            .border_color(t::border_strong())
                            .bg(t::white_a(0x0d))
                            .cursor_pointer()
                            .hover(|s| s.bg(t::white_a(0x17)))
                            .child(icon(if collapsed { "chevron-down" } else { "chevron-up" }, 16., t::fg()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.explainer_collapsed = !this.explainer_collapsed;
                                cx.notify();
                            })),
                    ),
            );
        if !collapsed {
            d = d.child(sans(12.).line_height(px(18.)).text_color(t::fg2()).child(explanation.summary)).child(
                div().flex().flex_col().gap(px(12.)).children(explanation.resources.into_iter().map(|r| {
                    let ic = match r.kind {
                        "Service" => "share-2",
                        "PersistentVolumeClaim" => "database",
                        "Secret" => "key-round",
                        "Ingress" => "globe",
                        _ => "box",
                    };
                    div()
                        .flex()
                        .items_start()
                        .gap(px(10.))
                        .child(div().pt(px(2.)).child(icon(ic, 16., t::accent())))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(10.))
                                .child(sans(12.).line_height(px(18.)).font_weight(FontWeight::SEMIBOLD).child(explain_label(r.kind, r.count)))
                                .child(sans(12.).line_height(px(18.)).text_color(t::fg2()).child(r.text)),
                        )
                })),
            );
        }
        Some(d.into_any_element())
    }

    fn render_editors(&self, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let bar = |icon_name: &'static str, label: &'static str| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .border_b_1()
                .border_color(t::border())
                .bg(t::surface())
                .px(px(18.))
                .py(px(8.))
                .child(icon(icon_name, 14., t::fg3()))
                .child(mono(11.).text_color(t::fg3()).child(label))
        };
        let body = |id: &'static str, editor: &Entity<TextInput>| {
            div()
                .id(id)
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .px(px(14.))
                .py(px(10.))
                .font_family(t::MONO)
                .text_size(px(12.))
                .child(editor.clone())
        };
        div()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .border_r_1()
                    .border_color(t::border())
                    .child(bar("file-code", "docker-compose.yml"))
                    .child(
                        body("compose-source", &self.compose)
                            .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(t::accent_faint()))
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                                if let Some(p) = paths.paths().first() {
                                    this.load_file(&p.clone(), cx);
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        bar("layers", "Generated manifests").justify_between().child(
                            mono(11.)
                                .ml_auto()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(t::border())
                                .bg(t::white_a(0x0d))
                                .px(px(9.))
                                .py(px(2.))
                                .text_color(t::fg2())
                                .child(format!("{count} resource{}", if count == 1 { "" } else { "s" })),
                        ),
                    )
                    .child(body("compose-manifest", &self.manifest)),
            )
            .into_any_element()
    }

    fn has_ingress(&self) -> bool {
        self.result.as_ref().is_some_and(|r| r.manifests.iter().any(|m| m.kind == "Ingress"))
    }

    fn render_options(&self, _cx: &mut Context<Self>) -> AnyElement {
        let input = |e: &Entity<TextInput>, w: f32| {
            div()
                .w(px(w))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(t::border())
                .bg(t::sunken())
                .font_family(t::SANS)
                .text_size(px(12.))
                .cursor_text()
                .child(div().overflow_hidden().child(e.clone()))
        };
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_x(px(20.))
            .gap_y(px(8.))
            .border_t_1()
            .border_color(t::border())
            .bg(t::surface())
            .px(px(18.))
            .py(px(10.))
            .child(div().flex().items_center().gap(px(8.)).child(sans(11.).text_color(t::fg3()).child("Namespace")).child(input(&self.namespace, 160.)))
            .when(self.fixes.expose == Expose::Ingress && self.has_ingress(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(sans(11.).text_color(t::fg3()).child("Ingress host"))
                        .child(input(&self.host, 224.))
                        .child(sans(11.).text_color(t::fg3()).child("Set your real domain")),
                )
            })
            .into_any_element()
    }

    fn render_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let result = self.result.as_ref();
        let hints = result.map(|r| r.catalog_hints.clone()).unwrap_or_default();
        let warnings = result.map(|r| r.warnings.clone()).unwrap_or_default();

        // Active auto-fixes, each with an undo.
        let mut chips: Vec<(&'static str, String, fn(&mut ConvertFixes))> = Vec::new();
        if self.fixes.emit_secrets {
            chips.push(("secrets", "Secrets".into(), |f| f.emit_secrets = false));
        }
        if self.fixes.bind_mounts_to_pvc {
            chips.push(("pvc", "Bind mounts → PVC".into(), |f| f.bind_mounts_to_pvc = false));
        }
        if self.fixes.expose == Expose::LoadBalancer || (self.fixes.expose == Expose::Ingress && self.has_ingress()) {
            let what = if self.fixes.expose == Expose::LoadBalancer { "LoadBalancer" } else { "Ingress" };
            chips.push(("expose", format!("Expose: {what}"), |f| f.expose = Expose::None));
        }
        if self.fixes.add_wait_init {
            chips.push(("wait", "Wait-for init".into(), |f| f.add_wait_init = false));
        }

        let has_notes = !hints.is_empty() || !warnings.is_empty();
        if !has_notes && chips.is_empty() {
            return None;
        }
        let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
        let fix_btn = |id: gpui::ElementId| {
            sans(11.)
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .rounded(px(3.))
                .border_1()
                .border_color(t::border_strong())
                .px(px(6.))
                .py(px(2.))
                .text_color(t::fg2())
                .cursor_pointer()
                .hover(|s| s.bg(t::white_a(0x0a)))
        };

        let mut strip = div()
            .id("compose-notes")
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(10.))
            .max_h(px(200.))
            .overflow_y_scroll()
            .border_t_1()
            .border_color(t::border())
            .bg(t::surface())
            .px(px(18.))
            .py(px(14.));
        if has_notes {
            strip = strip.child(mono(11.).text_color(t::fg3()).child(format!("{} · {}", plural(warnings.len(), "warning"), plural(hints.len(), "hint"))));
        }
        if !chips.is_empty() {
            strip = strip.child(
                div().flex().flex_col().gap(px(6.)).child(mono(11.).text_color(t::fg3()).child("Auto-fixed for you")).child(
                    div().flex().flex_wrap().items_center().gap(px(6.)).children(chips.into_iter().enumerate().map(|(ci, (_key, label, clear))| {
                        sans(11.)
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .rounded_full()
                            .border_1()
                            .border_color(t::border())
                            .bg(t::white_a(0x08))
                            .py(px(2.))
                            .pl(px(8.))
                            .pr(px(4.))
                            .text_color(t::fg2())
                            .child(label)
                            .child(
                                div()
                                    .id(("compose-chip-undo", ci))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(14.))
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t::white_a(0x0f)))
                                    .child(icon("x", 10., t::fg3()))
                                    .on_click(cx.listener(move |this, _, _, cx| this.set_fixes(clear, cx))),
                            )
                    })),
                ),
            );
        }

        let mut notes = div().flex().flex_col().gap(px(10.));
        for h in &hints {
            notes = notes.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(div().pt(px(1.)).child(icon("info", 14., t::accent())))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(t::fg2())
                            .child(mono(12.).child(h.service.clone()))
                            .child(sans(12.).child(format!("\u{a0}looks like {}. The catalog has a hardened version.", h.app_name))),
                    ),
            );
        }
        for (i, w) in warnings.iter().enumerate() {
            let color = if w.severity == Severity::Warning { t::warn() } else { t::fg3() };
            let mut row = div()
                .flex()
                .items_start()
                .gap(px(10.))
                .child(div().pt(px(1.)).child(icon("triangle-alert", 14., color)))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(t::fg2())
                        .font_family(t::SANS)
                        .child(match &w.service {
                            Some(s) => gpui::StyledText::new(format!("{s} {}", w.message))
                                .with_highlights([(0..s.len() + 1, gpui::HighlightStyle { font_weight: Some(FontWeight::MEDIUM), ..Default::default() })])
                                .into_any_element(),
                            None => w.message.clone().into_any_element(),
                        }),
                );
            if let Some(fix) = &w.fix {
                if fix.option == FixOption::Expose {
                    let open = self.expose_menu == Some(i);
                    let mut wrap = div().relative().flex_none().child(
                        fix_btn(("compose-fix", i).into()).child("Fix").child(icon("chevron-down", 12., t::fg2())).on_click(cx.listener(move |this, _, _, cx| {
                            this.expose_menu = if this.expose_menu == Some(i) { None } else { Some(i) };
                            cx.notify();
                        })),
                    );
                    if open {
                        wrap = wrap.child(div().absolute().right_0().top(px(24.)).child(deferred(anchored().anchor(Anchor::TopRight).child(self.render_expose_menu(cx)))));
                    }
                    row = row.child(wrap);
                } else {
                    let w2 = w.clone();
                    row = row.child(fix_btn(("compose-fix", i).into()).child("Fix").on_click(cx.listener(move |this, _, _, cx| this.apply_fix(&w2, cx))));
                }
            }
            notes = notes.child(row);
        }
        Some(strip.child(notes).into_any_element())
    }

    fn render_expose_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let item = |id: &'static str, label: &'static str| {
            sans(12.).id(id).px(px(8.)).py(px(6.)).rounded(px(4.)).text_color(t::fg()).cursor_pointer().hover(|s| s.bg(t::hover())).child(label)
        };
        div()
            .id("compose-expose-menu")
            .occlude()
            .w(px(200.))
            .p(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border_strong())
            .bg(t::elevated())
            .shadow_lg()
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.expose_menu = None;
                cx.notify();
            }))
            .child(item("compose-expose-lb", "Expose via LoadBalancer").on_click(cx.listener(|this, _, _, cx| {
                this.expose_menu = None;
                this.set_fixes(|f| f.expose = Expose::LoadBalancer, cx);
            })))
            .child(item("compose-expose-ingress", "Add Ingress…").on_click(cx.listener(|this, _, _, cx| {
                this.expose_menu = None;
                this.fixes.expose = Expose::Ingress;
                if self_host_empty(&this.host, cx) {
                    // The host field's Changed event re-runs the conversion.
                    this.host.update(cx, |h, cx| h.set_text("example.com", cx));
                }
                this.recompute(cx);
            })))
            .into_any_element()
    }

    fn render_dry_run(&self, yaml: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let fail = match &self.dry_run {
            DryRun::None | DryRun::Pending => return None,
            DryRun::Error(e) => Some(e.clone()),
            DryRun::Done(r) if !r.ok => Some(if r.output.trim().is_empty() { "Validation failed.".into() } else { r.output.trim().to_string() }),
            DryRun::Done(_) => None,
        };
        let dismiss = ui::icon_button("compose-dismiss", "x", 20., t::fg3()).on_click(cx.listener(|this, _, _, cx| {
            this.dry_run = DryRun::None;
            cx.notify();
        }));
        let body = match fail {
            Some(msg) => div()
                .id("compose-dry-fail")
                .flex_1()
                .min_w(px(0.))
                .max_h(px(160.))
                .overflow_y_scroll()
                .rounded(px(8.))
                .bg(t::bad().alpha(0.1))
                .px(px(12.))
                .py(px(10.))
                .child(mono(12.).text_color(t::bad()).child(msg))
                .into_any_element(),
            None => {
                let res = crate::apply_page::list_resources(yaml);
                let n = res.len();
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
                                .id("compose-dry-list")
                                .max_h(px(128.))
                                .overflow_y_scroll()
                                .rounded(px(8.))
                                .border_1()
                                .border_color(t::border())
                                .bg(t::sunken())
                                .p(px(6.))
                                .flex()
                                .flex_col()
                                .children(res.into_iter().map(|r| {
                                    mono(12.)
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .px(px(8.))
                                        .py(px(4.))
                                        .child(icon("layers", 12., t::accent()))
                                        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child(r.kind))
                                        .child(div().truncate().text_color(t::fg()).child(if r.name.is_empty() { "—".to_string() } else { r.name }))
                                        .when(!r.namespace.is_empty(), |d| d.child(div().ml_auto().text_size(px(10.)).text_color(t::fg3()).child(r.namespace)))
                                })),
                        )
                    })
                    .into_any_element()
            }
        };
        Some(
            div()
                .flex()
                .flex_none()
                .items_start()
                .gap(px(8.))
                .border_t_1()
                .border_color(t::border())
                .bg(t::surface())
                .px(px(18.))
                .py(px(10.))
                .child(body)
                .child(dismiss)
                .into_any_element(),
        )
    }

    fn render_skipped(&self) -> Option<AnyElement> {
        if self.skipped.is_empty() && self.apply_note.is_none() {
            return None;
        }
        let n = self.skipped.len();
        let mut d = div().flex().flex_none().flex_col().gap(px(6.)).border_t_1().border_color(t::border()).bg(t::surface()).px(px(18.)).py(px(10.));
        if n > 0 {
            d = d
                .child(
                    div().flex().items_center().gap(px(6.)).child(icon("triangle-alert", 14., t::warn())).child(sans(12.).text_color(t::warn()).child(format!(
                        "{n} resource{} already exist and won't be modified{}",
                        if n == 1 { "" } else { "s" },
                        if self.apply_note.is_some() { "." } else { " — only new resources are applied." }
                    ))),
                )
                .child(
                    div()
                        .id("compose-skipped")
                        .max_h(px(96.))
                        .overflow_y_scroll()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(t::border())
                        .bg(t::sunken())
                        .p(px(6.))
                        .children(self.skipped.iter().map(|r| mono(11.).px(px(8.)).py(px(2.)).text_color(t::fg3()).child(format!("{}/{}", r.kind, r.name)))),
                );
        }
        if let Some(note) = &self.apply_note {
            d = d.child(sans(12.).text_color(t::fg2()).child(note.clone()));
        }
        Some(d.into_any_element())
    }
}

fn self_host_empty(host: &Entity<TextInput>, cx: &Context<ComposeMigrate>) -> bool {
    host.read(cx).text().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_action_labels() {
        let a = apply_action("kind: X\n", 0);
        assert_eq!(a.kind, "applyManifest");
        assert_eq!(a.label.as_deref(), Some("Apply migrated manifests"));
        assert_eq!(a.manifest.as_deref(), Some("kind: X\n"));
        assert_eq!(apply_action("kind: X\n", 2).label.as_deref(), Some("Apply new resources (skip 2 existing)"));
    }

    #[test]
    fn yaml_filenames() {
        assert!(is_yaml_filename("docker-compose.yml"));
        assert!(is_yaml_filename("Stack.YAML "));
        assert!(!is_yaml_filename("compose.json"));
    }
}
