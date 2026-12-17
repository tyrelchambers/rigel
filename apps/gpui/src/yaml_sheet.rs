//! The one YAML sheet every drawer and page opens: a port of
//! ResourceYamlViewer.tsx + store/yamlViewer.ts. "View YAML" shows
//! `kubectl get <kind> <name> -o yaml`; "Edit YAML…" fetches the cleaned
//! manifest (managed fields hidden, top-level status dropped, as
//! /api/resource?clean=1 does), edits it, and Apply… hands the exact text to
//! the confirm sheet as an applyManifest action. Both show the text in the
//! shared code editor (read-only for View). Also home to the YAML helpers the
//! drawers share: the status strip and the Raw spec lines.

use std::time::Duration;

use gpui::{AnyElement, ClipboardItem, Context, EventEmitter, FontWeight, Subscription, Window, div, prelude::*, px, relative};
use serde_json::Value;

use crate::actions::Action;
use crate::code_editor::CodeEditor;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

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
    editing: bool,
    /// Read-only while viewing; Edit makes it editable.
    editor: CodeEditor,
    copied: bool,
    seq: u64,
    _subs: Vec<Subscription>,
}

impl EventEmitter<YamlEvent> for YamlSheet {}

impl YamlSheet {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = CodeEditor::yaml("", window, cx);
        // Apply… is enabled by the text. Escape passes through the editor to
        // the app, which closes the sheet.
        let subs = vec![editor.on_change(cx, |_, cx| cx.notify())];
        YamlSheet { target: None, state: State::Loading, editing: false, editor, copied: false, seq: 0, _subs: subs }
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
        self.editing = false;
        self.copied = false;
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
                        this.editor.set_text(text.clone(), cx);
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
                if !matches!(this.state, State::Ready(_)) {
                    return;
                }
                this.editing = true;
                this.editor.focus(window, cx);
                cx.notify();
            })));
        }
        if self.editing {
            let empty = self.editor.text(cx).trim().is_empty();
            let label = format!("Apply {title}");
            actions = actions.child(primary("yaml-apply", "play", "Apply…").when(empty, |d| d.opacity(0.5)).when(!empty, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    let manifest = this.editor.text(cx);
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

        let frame = || div().h(px(560.)).rounded(px(8.4)).border_1().border_color(t::border()).overflow_hidden();
        let content: AnyElement = match (&self.state, self.editing) {
            (State::Loading, _) => div().py(px(40.)).flex().justify_center().child(sans(13.).text_color(t::fg2()).child("Loading…")).into_any_element(),
            (State::Failed(e), _) => div()
                .id("yaml-error")
                .max_h(px(560.))
                .overflow_y_scroll()
                .p(px(12.))
                .rounded(px(8.4))
                .bg(t::bad().alpha(0.1))
                .child(mono(11.).text_color(t::bad()).child(e.clone()))
                .into_any_element(),
            // View is the same editor, read-only: line numbers, folding, find.
            (State::Ready(_), editing) => frame().id("yaml-editor").child(self.editor.view().readonly(!editing).h_full()).into_any_element(),
        };
        let card = div()
            .w(px(896.))
            .max_w(relative(0.94))
            .flex()
            .flex_col()
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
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
                .bg(crate::theme::black_a(0x99))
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
