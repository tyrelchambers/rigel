//! Drawers and editors for ConfigMaps, Secrets and Ingresses: ports of
//! apps/web/src/panels/{configmaps,secrets,ingresses} (ConfigMapDrawer,
//! ConfigMapEditor, SecretDrawer, SecretEditor, IngressDrawer, IngressEditor).
//! The list rows live in panels.rs; the frame (header, labels, annotations,
//! raw spec) is the app's generic drawer. Every save goes through the confirm
//! sheet with the exact manifest; nothing here runs kubectl.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use chrono::Utc;
use gpui::{AnyElement, ClipboardItem, Context, Entity, EventEmitter, FontWeight, Rgba, SharedString, Subscription, Window, div, prelude::*, px};
use serde_json::Value;

use crate::actions::Action;
use crate::app::{kv, kv_list, kv_text, section, section_aside};
use crate::catalog_page::{modal, primary, wiz_footer};
use crate::ui::input_box;
use crate::code_editor::CodeEditor;
use crate::config_logic::{self as cl, DockerCreds, KvRow, ValueKind};
use crate::config_usage::{self as cu, Consumer, Tone};
use crate::input::{InputEvent, TextInput};
use crate::model::Key;
use crate::panels::{Panel, RowId, created, human_bytes, js};
use crate::store::Store;
use crate::theme as t;
use crate::ui::{self, ago_words, dot, icon, mono, sans};

/// Row kinds this module draws drawers for.
pub const KINDS: [&str; 5] = ["configmaps", "configmaps-missing", "secrets", "secrets-missing", "ingresses"];

const MASK: &str = "••••••••••••";

/// A Secret value field starts as a one-line input and grows with its text up
/// to this many lines, then scrolls: any more would run past the visible form.
const SECRET_LINES: (usize, usize) = (1, 12);

/// The app handles every page's events in one place (`app/pages.rs`).
pub type ConfigEvent = crate::app::PageEvent;

/// What the app's drawer frame needs from a drawer.
pub struct DrawerParts {
    pub color: Rgba,
    /// "Missing", "Rejected", "Expired"…: the summary's status, beside the name.
    pub chip: Option<gpui::Div>,
    pub sub: String,
    pub buttons: gpui::Div,
    pub body: gpui::Div,
}

struct KvEdit {
    key: Entity<TextInput>,
    value: Entity<TextInput>,
    binary: Option<usize>,
    /// ConfigMap values: a code editor in the detected language, which then
    /// holds the value (`value` keeps only the initial text).
    code: Option<(CodeEditor, &'static str)>,
}

impl KvEdit {
    fn value_text(&self, cx: &gpui::App) -> String {
        match &self.code {
            Some((c, _)) => c.text(cx),
            None => self.value.read(cx).text().to_string(),
        }
    }
}

struct CmEditor {
    edit: Option<Value>,
    name: Entity<TextInput>,
    namespace: Entity<TextInput>,
    rows: Vec<KvEdit>,
}

struct SecretEditor {
    edit: Option<Value>,
    name: Entity<TextInput>,
    namespace: Entity<TextInput>,
    ty: &'static str,
    rows: Vec<KvEdit>,
    /// server, username, password, email
    docker: [Entity<TextInput>; 4],
}

struct PathEdit {
    path: Entity<TextInput>,
    path_type: usize,
    service: Entity<TextInput>,
    port: Entity<TextInput>,
}

struct RuleEdit {
    host: Entity<TextInput>,
    paths: Vec<PathEdit>,
}

struct TlsEdit {
    hosts: Entity<TextInput>,
    secret: Entity<TextInput>,
}

struct IngEditor {
    name: String,
    namespace: String,
    labels: Vec<(String, String)>,
    class: Entity<TextInput>,
    rules: Vec<RuleEdit>,
    tls: Vec<TlsEdit>,
    annotations: Vec<KvEdit>,
}

enum Form {
    ConfigMap(CmEditor),
    Secret(SecretEditor),
    Ingress(IngEditor),
}

struct Editor {
    form: Form,
    yaml_mode: bool,
}

pub struct ConfigEditors {
    /// The drawer these toggles belong to; they reset when it changes.
    drawer_for: Option<RowId>,
    /// Secrets drawer: values shown.
    shown: bool,
    /// ConfigMaps drawer: keys whose value is expanded.
    open_keys: HashSet<String>,
    /// The copy pill that just copied, for its "Copied" state.
    copied: Option<String>,
    editor: Option<Editor>,
    /// YAML mode's manifest: the Ingress YAML to edit, or the ConfigMap /
    /// Secret preview (read-only). Rebuilt from the form on entering YAML mode.
    yaml: CodeEditor,
    /// Set while the editor's manifest waits in the confirm sheet.
    pending: bool,
    subs: Vec<Subscription>,
    _yaml_sub: Subscription,
}

impl EventEmitter<ConfigEvent> for ConfigEditors {}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn panel_for(kind: &str) -> Panel {
    match kind {
        "deployments" => Panel::Deployments,
        "pods" => Panel::Pods,
        "ingresses" => Panel::Ingresses,
        _ => Panel::Workloads,
    }
}

fn rgba_alpha(c: Rgba, a: f32) -> Rgba {
    Rgba { a, ..c }
}

impl ConfigEditors {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let yaml = CodeEditor::yaml("", window, cx);
        // Save is enabled by the text. Escape passes through the editor to
        // the app, which closes the editor.
        let _yaml_sub = yaml.on_change(cx, |_, cx| cx.notify());
        ConfigEditors { drawer_for: None, shown: false, open_keys: HashSet::new(), copied: None, editor: None, yaml, pending: false, subs: Vec::new(), _yaml_sub }
    }

    pub fn has_overlay(&self) -> bool {
        self.editor.is_some()
    }

    pub fn escape(&mut self, cx: &mut Context<Self>) {
        self.close_editor(cx);
    }

    fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        self.pending = false;
        self.subs.clear();
        cx.notify();
    }

    /// A confirm sheet run finished: the editor that sent it closes on success.
    pub fn finished(&mut self, ok: bool, cx: &mut Context<Self>) {
        if self.pending && ok {
            self.close_editor(cx);
        }
    }

    fn copy(&mut self, id: String, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let _ = this.update(cx, |this, cx| {
                if this.copied.as_deref() == Some(id.as_str()) {
                    this.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn copy_pill(&self, id: String, text: String, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let done = self.copied.as_deref() == Some(id.as_str());
        pill(SharedString::from(format!("copy-{id}")), if done { "check" } else { "copy" }, if done { "Copied" } else { "Copy" })
            .on_click(cx.listener(move |this, _, _, cx| this.copy(id.clone(), text.clone(), cx)))
    }

    // ── inputs ─────────────────────────────────────────────────────────────

    fn input(&mut self, placeholder: &str, text: &str, multiline: Option<(usize, usize)>, masked: bool, cx: &mut Context<Self>) -> Entity<TextInput> {
        let e = cx.new(|cx| {
            let mut i = TextInput::new(placeholder.to_string(), cx);
            if let Some((min, max)) = multiline {
                i.set_multiline(min, max);
                i.set_enter_newline(true);
            }
            i.set_masked(masked);
            i.set_text(text.to_string(), cx);
            i
        });
        self.subs.push(cx.subscribe(&e, |this: &mut Self, _, ev: &InputEvent, cx| match ev {
            InputEvent::Cancel => this.close_editor(cx),
            _ => cx.notify(),
        }));
        e
    }

    fn kv_edit(&mut self, r: &KvRow, multiline: Option<(usize, usize)>, masked: bool, key_placeholder: &str, cx: &mut Context<Self>) -> KvEdit {
        KvEdit {
            key: self.input(key_placeholder, &r.key, None, false, cx),
            value: self.input("value", &r.value, if masked { None } else { multiline }, masked, cx),
            binary: r.binary,
            code: None,
        }
    }

    /// Before a frame: give each ConfigMap value a code editor in its detected
    /// language, and swap it when the key or text changes what that is.
    pub fn prepare(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(Editor { form: Form::ConfigMap(e), .. }) = self.editor.as_mut() else { return };
        let mut subs = Vec::new();
        for r in e.rows.iter_mut().filter(|r| r.binary.is_none()) {
            let key = r.key.read(cx).text().to_string();
            let value = r.value_text(cx);
            let lang = crate::code_editor::detect_language(&key, &value);
            if r.code.as_ref().is_some_and(|(_, l)| *l == lang) {
                continue;
            }
            let ed = CodeEditor::code(&value, lang, window, cx);
            subs.push(ed.on_change(cx, |_: &mut Self, cx| cx.notify()));
            r.code = Some((ed, lang));
        }
        self.subs.extend(subs);
    }

    fn open(&mut self, form: Form, cx: &mut Context<Self>) {
        self.editor = Some(Editor { form, yaml_mode: false });
        self.pending = false;
        cx.notify();
    }

    /// New (or, for a missing one, seeded) ConfigMap.
    pub fn edit_configmap(&mut self, live: Option<Value>, seed: Option<Key>, ns_filter: Option<String>, cx: &mut Context<Self>) {
        self.subs.clear();
        let (name, ns) = match (&live, &seed) {
            (Some(v), _) => (js(v, &["metadata", "name"]).to_string(), js(v, &["metadata", "namespace"]).to_string()),
            (None, Some(k)) => (k.1.clone(), k.0.clone()),
            (None, None) => (String::new(), ns_filter.unwrap_or_else(|| "default".into())),
        };
        let rows = live.as_ref().map_or_else(|| vec![KvRow::default()], cl::seed_configmap_rows);
        let rows = rows.iter().map(|r| self.kv_edit(r, Some((4, 14)), false, "key", cx)).collect();
        let form = CmEditor { name: self.input("my-config", &name, None, false, cx), namespace: self.input("default", &ns, None, false, cx), edit: live, rows };
        self.open(Form::ConfigMap(form), cx);
    }

    pub fn edit_secret(&mut self, live: Option<Value>, seed: Option<Key>, cx: &mut Context<Self>) {
        self.subs.clear();
        let (name, ns) = match (&live, &seed) {
            (Some(v), _) => (js(v, &["metadata", "name"]).to_string(), js(v, &["metadata", "namespace"]).to_string()),
            (None, Some(k)) => (k.1.clone(), k.0.clone()),
            (None, None) => (String::new(), "default".into()),
        };
        let ty = live.as_ref().map_or(cl::OPAQUE, |v| cl::secret_type_id(js(v, &["type"])));
        let docker = live
            .as_ref()
            .filter(|_| ty == cl::DOCKER_TYPE)
            .and_then(|v| cl::secret_decoded(v, cl::DOCKER_KEY))
            .and_then(|p| cl::parse_docker_creds(&p))
            .unwrap_or_default();
        let rows = live.as_ref().map_or_else(|| vec![KvRow::default()], cl::seed_secret_rows);
        let masked = ty == "kubernetes.io/basic-auth";
        let rows = rows.iter().map(|r| self.kv_edit(r, Some(SECRET_LINES), masked, "key", cx)).collect();
        let docker = [
            self.input("ghcr.io", &docker.server, None, false, cx),
            self.input("user", &docker.username, None, false, cx),
            self.input("••••••••", &docker.password, None, true, cx),
            self.input("user@example.com", &docker.email, None, false, cx),
        ];
        let form = SecretEditor { name: self.input("my-secret", &name, None, false, cx), namespace: self.input("default", &ns, None, false, cx), edit: live, ty, rows, docker };
        self.open(Form::Secret(form), cx);
    }

    pub fn edit_ingress(&mut self, live: &Value, cx: &mut Context<Self>) {
        self.subs.clear();
        let i = cl::ingress_to_input(live);
        let rules = if i.rules.is_empty() { vec![cl::RuleInput::default()] } else { i.rules.clone() };
        let rules = rules.iter().map(|r| self.rule_edit(r, cx)).collect();
        let tls = i.tls.iter().map(|t| self.tls_edit(t, cx)).collect();
        let ann: Vec<KvRow> = if i.annotations.is_empty() { vec![KvRow::default()] } else { i.annotations.iter().map(|(k, v)| KvRow::new(k, v)).collect() };
        let annotations = ann.iter().map(|r| self.kv_edit(r, Some((1, 4)), false, "key (e.g. cert-manager.io/cluster-issuer)", cx)).collect();
        let form = IngEditor {
            class: self.input("nginx", &i.class, None, false, cx),
            name: i.name,
            namespace: i.namespace,
            labels: i.labels,
            rules,
            tls,
            annotations,
        };
        self.open(Form::Ingress(form), cx);
    }

    fn path_edit(&mut self, p: &cl::PathInput, cx: &mut Context<Self>) -> PathEdit {
        PathEdit {
            path: self.input("/", &p.path, None, false, cx),
            path_type: cl::PATH_TYPES.iter().position(|t| *t == p.path_type).unwrap_or(0),
            service: self.input("service", &p.service, None, false, cx),
            port: self.input("80", &p.port, None, false, cx),
        }
    }

    fn rule_edit(&mut self, r: &cl::RuleInput, cx: &mut Context<Self>) -> RuleEdit {
        RuleEdit { host: self.input("all hosts", &r.host, None, false, cx), paths: r.paths.iter().map(|p| self.path_edit(p, cx)).collect() }
    }

    fn tls_edit(&mut self, t: &cl::TlsInput, cx: &mut Context<Self>) -> TlsEdit {
        TlsEdit { hosts: self.input("hosts (comma-separated)", &t.hosts, None, false, cx), secret: self.input("tls-secret", &t.secret, None, false, cx) }
    }

    // ── form state ─────────────────────────────────────────────────────────

    fn rows_of(rows: &[KvEdit], cx: &gpui::App) -> Vec<KvRow> {
        rows.iter().map(|r| KvRow { key: r.key.read(cx).text().to_string(), value: r.value_text(cx), binary: r.binary }).collect()
    }

    fn ingress_input(e: &IngEditor, cx: &gpui::App) -> cl::IngressInput {
        let txt = |i: &Entity<TextInput>| i.read(cx).text().to_string();
        cl::IngressInput {
            name: e.name.clone(),
            namespace: e.namespace.clone(),
            class: txt(&e.class),
            annotations: cl::rows_to_data(&Self::rows_of(&e.annotations, cx)).into_iter().collect(),
            labels: e.labels.clone(),
            rules: e
                .rules
                .iter()
                .map(|r| cl::RuleInput {
                    host: txt(&r.host),
                    paths: r.paths.iter().map(|p| cl::PathInput { path: txt(&p.path), path_type: cl::PATH_TYPES[p.path_type].into(), service: txt(&p.service), port: txt(&p.port) }).collect(),
                })
                .collect(),
            tls: e.tls.iter().map(|t| cl::TlsInput { hosts: txt(&t.hosts), secret: txt(&t.secret) }).collect(),
        }
    }

    /// (manifest, can submit, confirm label) for the open editor.
    fn manifest(&self, cx: &gpui::App) -> Option<(String, bool, String)> {
        let ed = self.editor.as_ref()?;
        let txt = |i: &Entity<TextInput>| i.read(cx).text().to_string();
        Some(match &ed.form {
            Form::ConfigMap(e) => {
                let (name, ns) = (txt(&e.name), txt(&e.namespace));
                let rows = Self::rows_of(&e.rows, cx);
                let binary: BTreeMap<String, String> = e.edit.as_ref().map(|v| v["binaryData"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect()).unwrap_or_default()).unwrap_or_default();
                let yaml = cl::build_configmap_yaml(name.trim(), ns.trim(), &cl::rows_to_data(&rows), &binary, &BTreeMap::new());
                let verb = if e.edit.is_some() { "Update" } else { "Create" };
                (yaml, cl::can_submit_configmap(&name, &ns, &rows), format!("{verb} ConfigMap {}", name.trim()))
            }
            Form::Secret(e) => {
                let (name, ns) = (txt(&e.name), txt(&e.namespace));
                let rows = Self::rows_of(&e.rows, cx);
                let docker = DockerCreds { server: txt(&e.docker[0]), username: txt(&e.docker[1]), password: txt(&e.docker[2]), email: txt(&e.docker[3]) };
                let yaml = cl::secret_manifest(&name, &ns, e.ty, &rows, &docker, e.edit.as_ref());
                let verb = if e.edit.is_some() { "Update" } else { "Create" };
                (yaml, cl::can_submit_secret(&name, &ns, e.ty, &rows, &docker), format!("{verb} Secret {}", name.trim()))
            }
            Form::Ingress(e) => {
                let label = format!("Update ingress {}", e.name);
                if ed.yaml_mode {
                    let y = self.yaml.text(cx);
                    let ok = !y.trim().is_empty();
                    (y, ok, label)
                } else {
                    let i = Self::ingress_input(e, cx);
                    (cl::build_ingress_yaml(&i), cl::can_submit_ingress(&i), label)
                }
            }
        })
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some((yaml, ok, label)) = self.manifest(cx) else { return };
        if !ok {
            return;
        }
        self.pending = true;
        cx.emit(ConfigEvent::Confirm(Action { label: Some(label), manifest: Some(yaml), ..Action::new("applyManifest") }));
    }

    fn set_mode(&mut self, yaml: bool, cx: &mut Context<Self>) {
        let built = self.manifest(cx).map(|m| m.0);
        let Some(ed) = self.editor.as_mut() else { return };
        if let (true, false, Some(y)) = (yaml, ed.yaml_mode, built) {
            self.yaml.set_text(y, cx);
        }
        ed.yaml_mode = yaml;
        cx.notify();
    }

    fn set_secret_type(&mut self, ty: &'static str, cx: &mut Context<Self>) {
        let same = matches!(self.editor.as_ref().map(|e| &e.form), Some(Form::Secret(s)) if s.ty == ty);
        if same {
            return;
        }
        let masked = ty == "kubernetes.io/basic-auth";
        let rows: Vec<KvEdit> = cl::rows_for_type(ty).iter().map(|r| self.kv_edit(r, Some(SECRET_LINES), masked, "key", cx)).collect();
        if let Some(Editor { form: Form::Secret(s), .. }) = self.editor.as_mut() {
            s.ty = ty;
            s.rows = rows;
        }
        cx.notify();
    }

    fn with_form(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Self, &mut Form, &mut Context<Self>)) {
        if let Some(mut ed) = self.editor.take() {
            f(self, &mut ed.form, cx);
            self.editor = Some(ed);
            cx.notify();
        }
    }

    // ── drawers ────────────────────────────────────────────────────────────

    /// The drawer for a ConfigMap, Secret or Ingress row (or a missing one).
    pub fn drawer(&mut self, store: &Store, id: &RowId, ns_filter: Option<String>, cx: &mut Context<Self>) -> Option<DrawerParts> {
        if self.drawer_for.as_ref() != Some(id) {
            self.drawer_for = Some(id.clone());
            self.shown = false;
            self.open_keys.clear();
        }
        let (kind, key) = id;
        let now = Utc::now();
        match *kind {
            "configmaps-missing" | "secrets-missing" => Some(self.missing_drawer(store, id, ns_filter, cx)),
            "configmaps" => {
                let v = store.of("configmaps").get(key)?.clone();
                Some(self.configmap_drawer(store, key, &v, cx))
            }
            "secrets" => {
                let v = store.of("secrets").get(key)?.clone();
                Some(self.secret_drawer(store, key, &v, now, cx))
            }
            "ingresses" => {
                let v = store.of("ingresses").get(key)?.clone();
                Some(self.ingress_drawer(store, key, &v, now, cx))
            }
            _ => None,
        }
    }

    fn ask_button(&self, id: &'static str, prompt: String, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        ui::button(id, Some("rigel"), "Ask Rigel").on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfigEvent::AskRigel(prompt.clone()))))
    }

    fn delete_button(&self, store: &Store, kind: &str, key: &Key, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let a = crate::row_menu::delete_action(store, kind, key);
        ui::danger_button(SharedString::from(format!("cfg-delete-{kind}")), Some("trash-2"), "Delete").on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfigEvent::Confirm(a.clone()))))
    }

    fn problem(&self, sm: &cu::Summary, action: Option<gpui::Stateful<gpui::Div>>) -> Option<gpui::Div> {
        let (head, detail) = sm.problem.clone()?;
        let c = sm.tone.color();
        Some(
            div()
                .m(px(18.))
                .mb(px(2.))
                .p(px(12.))
                .rounded(px(8.4))
                .bg(rgba_alpha(c, 0.08))
                .border_1()
                .border_color(rgba_alpha(c, 0.3))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(c).child(head))
                .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child(detail))
                .children(action.map(|a| div().flex().pt(px(4.)).child(a))),
        )
    }

    fn consumers_section(&self, title: &'static str, ns: &str, consumers: &[Consumer], tone: Tone, cx: &mut Context<Self>) -> gpui::Div {
        if consumers.is_empty() {
            return section(title, sans(12.).text_color(t::fg2()).child("No app mounts or reads it."));
        }
        let mut list = list_box();
        for (i, c) in consumers.iter().enumerate() {
            let target: RowId = (c.kind, (ns.to_string(), c.name.clone()));
            let panel = panel_for(c.kind);
            list = list.child(
                list_row(SharedString::from(format!("cons-{i}")), i)
                    .cursor_pointer()
                    .hover(|d| d.bg(t::white_a(0x0f)))
                    .child(dot(tone.color(), false).size(px(6.)))
                    .child(mono(12.).font_weight(FontWeight::SEMIBOLD).min_w(px(0.)).truncate().child(c.name.clone()))
                    .child(sans(12.).flex_1().min_w(px(0.)).text_color(t::fg2()).flex().justify_end().truncate().child(cu::consumer_how(c)))
                    .child(icon("arrow-right", 12., t::fg3()))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfigEvent::Open(panel, target.clone())))),
            );
        }
        section(title, list)
    }

    fn missing_drawer(&mut self, store: &Store, id: &RowId, ns_filter: Option<String>, cx: &mut Context<Self>) -> DrawerParts {
        let (kind, key) = id.clone();
        let is_cm = kind == "configmaps-missing";
        let sm = if is_cm { cu::configmap_summary(store, kind, &key) } else { cu::secret_summary(store, kind, &key, Utc::now()) };
        let consumers = cu::consumers_for(store, kind, &key);
        let k2 = key.clone();
        let create = move |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            let k = k2.clone();
            let nsf = ns_filter.clone();
            ui::button(id, Some("plus"), label).on_click(cx.listener(move |this, _, _, cx| {
                if is_cm {
                    this.edit_configmap(None, Some(k.clone()), nsf.clone(), cx)
                } else {
                    this.edit_secret(None, Some(k.clone()), cx)
                }
            }))
        };
        let what = if is_cm { "configmap" } else { "secret" };
        let buttons = div().flex().flex_wrap().gap(px(8.)).child(self.ask_button("cfg-ask", cu::ask_prompt(what, &key.1, &key.0, true), cx)).child(create("cfg-create", "Create it", cx));
        let body = div()
            .flex()
            .flex_col()
            .children(self.problem(&sm, Some(create("cfg-create-problem", "Create it", cx))))
            .child(self.consumers_section("Needed by", &key.0, &consumers, Tone::Failing, cx));
        DrawerParts { color: t::bad(), chip: status_chip(&sm), sub: format!("Needed by {}", plural(consumers.len(), "app")), buttons, body }
    }

    fn configmap_drawer(&mut self, store: &Store, key: &Key, v: &Value, cx: &mut Context<Self>) -> DrawerParts {
        let sm = cu::configmap_summary(store, "configmaps", key);
        let consumers = cu::consumers_for(store, "configmaps", key);
        let keys = cl::configmap_keys(v);
        let mut sub = vec![plural(cl::configmap_key_count(v), "key"), human_bytes(cl::configmap_total_bytes(v))];
        if let Some(c) = created(v) {
            sub.push(format!("created {}", ago_words(c, Utc::now())));
        }
        let live = v.clone();
        let yaml = crate::yaml_sheet::object_yaml(v);
        let (yaml2, name) = (yaml.clone(), key.1.clone());
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(self.ask_button("cfg-ask", cu::ask_prompt("configmap", &key.1, &key.0, false), cx))
            .child(ui::button("cfg-edit", Some("pencil"), "Edit").on_click(cx.listener(move |this, _, _, cx| this.edit_configmap(Some(live.clone()), None, None, cx))))
            .child(
                ui::button("cfg-copy-yaml", Some(if self.copied.as_deref() == Some("yaml") { "check" } else { "copy" }), if self.copied.as_deref() == Some("yaml") { "Copied" } else { "Copy as YAML" })
                    .on_click(cx.listener(move |this, _, _, cx| this.copy("yaml".into(), yaml.clone(), cx))),
            )
            .child(ui::button("cfg-download", Some("download"), "Download").on_click(cx.listener(move |_, _, _, cx| {
                let dir = crate::platform::downloads_dir();
                let rx = cx.prompt_for_new_path(&dir, Some(&format!("{name}.yaml")));
                let text = yaml2.clone();
                cx.spawn(async move |_, _| {
                    if let Ok(Ok(Some(path))) = rx.await {
                        let _ = std::fs::write(path, text);
                    }
                })
                .detach();
            })))
            .child(self.delete_button(store, "configmaps", key, cx));

        let mut list = list_box();
        for (i, k) in keys.iter().enumerate() {
            list = list.child(self.cm_key_row(v, k, i, cx));
        }
        let keys_body = if keys.is_empty() { sans(12.).text_color(t::fg2()).child("No keys") } else { list };
        let mut body = div()
            .flex()
            .flex_col()
            .children(self.problem(&sm, None))
            .child(section_aside("Keys", Some(plural(keys.len(), "key")), keys_body))
            .child(self.consumers_section("Used by", &key.0, &consumers, Tone::Ok, cx));
        if !consumers.is_empty() {
            let env: Vec<&str> = consumers.iter().filter(|c| c.via.contains(&cu::Via::Env)).map(|c| c.name.as_str()).collect();
            let files: Vec<&str> = consumers.iter().filter(|c| !c.via.contains(&cu::Via::Env)).map(|c| c.name.as_str()).collect();
            let mut text = String::new();
            if !env.is_empty() {
                text.push_str(&format!(
                    "Pods only read environment variables when they start. Restart {} after saving so {} up the change. ",
                    env.join(", "),
                    if env.len() == 1 { "it picks" } else { "they pick" }
                ));
            }
            if !files.is_empty() {
                text.push_str(&format!("Mounted files update on their own within a minute or two, but {} may need a restart to reread them.", files.join(", ")));
            }
            body = body.child(section("After you edit", sans(12.).text_color(t::fg2()).line_height(px(18.)).child(text.trim_end().to_string())));
        }
        DrawerParts { color: if sm.tone == Tone::Inactive { t::fg3() } else { sm.tone.color() }, chip: status_chip(&sm), sub: sub.join(", "), buttons, body }
    }

    fn cm_key_row(&self, cm: &Value, k: &str, i: usize, cx: &mut Context<Self>) -> gpui::Div {
        let binary = cm["binaryData"].get(k).is_some();
        let value = cm["data"][k].as_str().unwrap_or_default().to_string();
        let lines = cl::value_lines(&value).len();
        let short = !binary && lines == 1 && value.chars().count() <= 60;
        let open = self.open_keys.contains(k);
        let preview = if binary {
            format!("Binary, {}", human_bytes(cl::decoded_byte_length(cm["binaryData"][k].as_str().unwrap_or_default())))
        } else if short {
            if value.is_empty() { "(empty)".into() } else { value.clone() }
        } else {
            plural(lines, "line")
        };
        let key_name = k.to_string();
        let mut row = div()
            .flex()
            .flex_col()
            .px(px(12.))
            .py(px(8.))
            .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_h(px(28.))
                    .child(mono(11.).font_weight(FontWeight::SEMIBOLD).w(px(144.)).flex_none().truncate().child(key_name.clone()))
                    .child(mono(11.).flex_1().min_w(px(0.)).truncate().text_color(t::fg2()).child(preview))
                    .when(short, |d| d.child(self.copy_pill(format!("cm-{k}"), value.clone(), cx)))
                    .when(!short && !binary, |d| {
                        d.child(pill(SharedString::from(format!("view-{i}")), if open { "eye-off" } else { "eye" }, if open { "Hide" } else { "View" }).on_click(cx.listener(move |this, _, _, cx| {
                            if !this.open_keys.remove(&key_name) {
                                this.open_keys.insert(key_name.clone());
                            }
                            cx.notify();
                        })))
                    }),
            );
        if open {
            row = row.child(value_block(SharedString::from(format!("cm-val-{i}")), &value, 320.)).child(div().flex().justify_end().pt(px(6.)).child(self.copy_pill(format!("cm-open-{k}"), value.clone(), cx)));
        }
        row
    }

    fn secret_drawer(&mut self, store: &Store, key: &Key, v: &Value, now: chrono::DateTime<Utc>, cx: &mut Context<Self>) -> DrawerParts {
        let sm = cu::secret_summary(store, "secrets", key, now);
        let consumers = cu::consumers_for(store, "secrets", key);
        let mut keys: Vec<String> = v["data"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
        keys.sort();
        let cert = cl::secret_cert(v);
        let registries = cl::registry_hosts(v);
        let raw_type = if js(v, &["type"]).is_empty() { "Opaque" } else { js(v, &["type"]) };
        let type_name = cl::secret_type_name(js(v, &["type"]));
        let mut sub = vec![plural(keys.len(), "key")];
        if let Some(c) = created(v) {
            sub.push(format!("created {}", ago_words(c, now)));
        }
        let live = v.clone();
        let live2 = v.clone();
        let shown = self.shown;
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(self.ask_button("cfg-ask", cu::ask_prompt("secret", &key.1, &key.0, sm.group == 0), cx))
            .child(ui::button("cfg-edit", Some("pencil"), "Edit").on_click(cx.listener(move |this, _, _, cx| this.edit_secret(Some(live.clone()), None, cx))))
            .child(ui::button("cfg-show", Some(if shown { "eye-off" } else { "eye" }), if shown { "Hide values" } else { "Show values" }).on_click(cx.listener(|this, _, _, cx| {
                this.shown = !this.shown;
                cx.notify();
            })))
            .child(self.delete_button(store, "secrets", key, cx));
        let update = (sm.status.as_deref() == Some("Rejected"))
            .then(|| ui::button("cfg-update-login", Some("pencil"), "Update login").on_click(cx.listener(move |this, _, _, cx| this.edit_secret(Some(live2.clone()), None, cx))));

        let mut list = list_box();
        for (i, k) in keys.iter().enumerate() {
            let value = cl::secret_decoded(v, k);
            let multiline = value.as_ref().is_some_and(|x| x.contains('\n') || x.chars().count() > 60);
            let preview = match &value {
                None => format!("Binary, {} bytes", cl::secret_raw_bytes(v, k)),
                Some(_) if !shown => MASK.into(),
                Some(x) if multiline => plural(x.split('\n').count(), "line"),
                Some(x) if x.is_empty() => "(empty)".into(),
                Some(x) => x.clone(),
            };
            let mut row = div()
                .flex()
                .flex_col()
                .px(px(12.))
                .py(px(8.))
                .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .min_h(px(28.))
                        .child(mono(11.).font_weight(FontWeight::SEMIBOLD).w(px(144.)).flex_none().truncate().child(k.clone()))
                        .child(mono(11.).flex_1().min_w(px(0.)).truncate().text_color(t::fg2()).child(preview))
                        .children(value.clone().map(|x| self.copy_pill(format!("sec-{k}"), x, cx))),
                );
            if let Some(x) = value.filter(|_| shown && multiline) {
                row = row.child(value_block(SharedString::from(format!("sec-val-{i}")), &x, 240.));
            }
            list = list.child(row);
        }
        let keys_body = if keys.is_empty() { sans(12.).text_color(t::fg2()).child("No keys") } else { list };
        let mut body = div()
            .flex()
            .flex_col()
            .children(self.problem(&sm, update))
            .child(section_aside("Keys", Some(if shown { plural(keys.len(), "key") } else { "Hidden until you show them".into() }), keys_body));
        if let Some(c) = &cert {
            let covers = if !c.dns_names.is_empty() { c.dns_names.join(", ") } else { c.common_name.clone().unwrap_or_else(|| "—".into()) };
            let mut facts = kv_list().child(kv_text("Covers", &covers));
            if let Some(iss) = &c.issuer {
                facts = facts.child(kv("Issued by", sans(12.).flex_1().child(iss.clone()).into_any_element()));
            }
            let exp = format!("{}, {}", c.not_after.with_timezone(&chrono::Local).format("%b %-d, %Y"), ago_words(c.not_after, now));
            facts = facts.child(kv("Expires", sans(12.).flex_1().child(exp).into_any_element()));
            body = body.child(section("Certificate", facts));
        }
        body = body.child(self.consumers_section("Used by", &key.0, &consumers, Tone::Ok, cx));
        let mut details = kv_list().child(kv("Type", sans(12.).flex_1().child(if type_name == raw_type { raw_type.to_string() } else { format!("{type_name} ({raw_type})") }).into_any_element()));
        if !registries.is_empty() {
            details = details.child(kv_text("Registries", &registries.join(", ")));
        }
        if let Some((label, cert_name)) = managed_by(v) {
            let el: AnyElement = match cert_name {
                Some(n) => {
                    let target: RowId = ("certificates", (key.0.clone(), n));
                    pill("cfg-managed", "lock", label)
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfigEvent::Open(Panel::Certificates, target.clone()))))
                        .into_any_element()
                }
                None => sans(12.).flex_1().child(label).into_any_element(),
            };
            details = details.child(kv("Managed by", el));
        }
        if let Some(c) = created(v) {
            details = details.child(kv("Created", sans(12.).flex_1().child(ago_words(c, now)).into_any_element()));
        }
        body = body.child(section("Details", details));
        DrawerParts { color: if sm.tone == Tone::Inactive { t::fg3() } else { sm.tone.color() }, chip: status_chip(&sm), sub: sub.join(", "), buttons, body }
    }

    fn ingress_drawer(&mut self, store: &Store, key: &Key, v: &Value, now: chrono::DateTime<Utc>, cx: &mut Context<Self>) -> DrawerParts {
        let sm = cu::ingress_summary(store, key, v, now);
        let hosts = cu::ingress_hosts(v);
        let host_text = match hosts.as_slice() {
            [] => "Any host".to_string(),
            [one] => one.clone(),
            [first, rest @ ..] => format!("{first} and {} more", rest.len()),
        };
        let mut sub = vec![host_text];
        if let Some(c) = created(v) {
            sub.push(format!("created {}", ago_words(c, now)));
        }
        let live = v.clone();
        let mut buttons = div().flex().flex_wrap().gap(px(8.)).child(self.ask_button("cfg-ask", cu::ask_prompt("ingress", &key.1, &key.0, sm.base.group == 0), cx));
        if let Some(url) = cu::site_url(v) {
            buttons = buttons.child(ui::button("cfg-open-site", Some("external-link"), "Open site").on_click(move |_, _, cx| cx.open_url(&url)));
        }
        buttons = buttons
            .child(ui::button("cfg-edit", Some("pencil"), "Edit").on_click(cx.listener(move |this, _, _, cx| this.edit_ingress(&live, cx))))
            .child(self.delete_button(store, "ingresses", key, cx));

        // Routes, one box per host.
        let mut route_hosts: Vec<&str> = Vec::new();
        for r in &sm.routes {
            if !route_hosts.contains(&r.host.as_str()) {
                route_hosts.push(&r.host);
            }
        }
        let mut routes = div().flex().flex_col().gap(px(10.));
        if route_hosts.is_empty() {
            routes = routes.child(sans(12.).text_color(t::fg2()).child("No routes yet"));
        }
        for (hi, host) in route_hosts.iter().enumerate() {
            let label = if *host == "*" { "Any host".to_string() } else { host.to_string() };
            let url = cu::host_url(v, host);
            let header = div()
                .id(SharedString::from(format!("ing-host-{hi}")))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .bg(t::white_a(0x08))
                .child(icon("globe", 12., t::fg2()))
                .child(mono(11.).font_weight(FontWeight::SEMIBOLD).flex_1().min_w(px(0.)).truncate().child(label))
                .when_some(url, |d, url| d.cursor_pointer().hover(|d| d.bg(t::white_a(0x14))).child(icon("external-link", 12., t::fg2())).on_click(move |_, _, cx| cx.open_url(&url)));
            let mut boxed = list_box().child(header);
            for (ri, r) in sm.routes.iter().filter(|r| r.host == *host).enumerate() {
                let target_text = if r.port.is_empty() { r.service.clone() } else { format!("{}:{}", r.service, r.port) };
                let target: RowId = ("services", (key.0.clone(), r.service.clone()));
                let exists = r.service_exists;
                boxed = boxed.child(
                    div()
                        .id(SharedString::from(format!("ing-route-{hi}-{ri}")))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(9.))
                        .border_t_1()
                        .border_color(t::border_strong())
                        .when(exists, |d| d.cursor_pointer().hover(|d| d.bg(t::white_a(0x0f))))
                        .child(dot(r.tone.color(), false).size(px(6.)))
                        .child(mono(11.).font_weight(FontWeight::MEDIUM).w(px(96.)).flex_none().truncate().child(r.path.clone()))
                        .child(mono(11.).font_weight(FontWeight::MEDIUM).flex_1().min_w(px(0.)).truncate().child(target_text))
                        .children(r.state.clone().map(|s| sans(11.).flex_none().text_color(if r.tone == Tone::Ok { t::fg2() } else { r.tone.color() }).child(s)))
                        .child(div().when(!exists, |d| d.invisible()).child(icon("arrow-right", 12., t::fg3())))
                        .when(exists, |d| d.on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfigEvent::Open(Panel::Services, target.clone()))))),
                );
            }
            routes = routes.child(boxed);
        }

        // HTTPS facts per TLS block.
        let mut https = div().flex().flex_col().gap(px(16.));
        if sm.certificates.is_empty() {
            https = https.child(sans(12.).text_color(t::fg2()).child("Not set up here"));
        }
        let many = sm.certificates.len() > 1;
        for (ci, c) in sm.certificates.iter().enumerate() {
            let mut facts = kv_list();
            if many && !c.hosts.is_empty() {
                facts = facts.child(kv_text("Covers", &c.hosts.join(", ")));
            }
            if let Some(n) = &c.certificate {
                let target: RowId = ("certificates", (key.0.clone(), n.clone()));
                facts = facts.child(kv(
                    "Certificate",
                    pill(SharedString::from(format!("ing-cert-{ci}")), "lock", n.clone())
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfigEvent::Open(Panel::Certificates, target.clone()))))
                        .into_any_element(),
                ));
            } else if let Some(s) = &c.secret {
                let el = if c.label == "Missing" {
                    mono(12.).flex_1().text_color(t::bad()).child(format!("{s} doesn't exist")).into_any_element()
                } else {
                    let target: RowId = ("secrets", (key.0.clone(), s.clone()));
                    pill(SharedString::from(format!("ing-secret-{ci}")), "key-round", s.clone())
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfigEvent::Open(Panel::Secrets, target.clone()))))
                        .into_any_element()
                };
                facts = facts.child(kv("Secret", el));
            }
            if c.certificate.is_some() && c.tone == Tone::Progressing {
                facts = facts.child(kv("Status", sans(12.).flex_1().child("Being issued").into_any_element()));
            }
            if c.certificate.is_some() && c.label == "Not ready" {
                facts = facts.child(kv("Status", sans(12.).flex_1().text_color(t::bad()).child("Not ready").into_any_element()));
            }
            if let Some(na) = c.not_after {
                let days = (na - now).num_days();
                let text = if days >= 0 { format!("in {}", plural(days as usize, "day")) } else { format!("{} ago", plural((-days) as usize, "day")) };
                facts = facts.child(kv("Expires", sans(12.).flex_1().font_weight(FontWeight::MEDIUM).text_color(if c.tone == Tone::Failing { t::bad() } else { t::fg() }).child(text).into_any_element()));
            }
            if let Some(iss) = &c.issuer {
                facts = facts.child(kv_text("Issued by", iss));
            }
            https = https.child(facts);
        }
        let class = js(v, &["spec", "ingressClassName"]);
        let details = kv_list()
            .child(kv_text("Class", if class.is_empty() { "Cluster default" } else { class }))
            .child(kv_text("Address", &cu::external_address(v).unwrap_or_else(|| "Not assigned".into())));
        let body = div()
            .flex()
            .flex_col()
            .children(self.problem(&sm.base, None))
            .child(section("Routes", routes))
            .child(section("HTTPS", https))
            .child(section("Details", details));
        DrawerParts { color: sm.base.tone.color(), chip: status_chip(&sm.base), sub: sub.join(", "), buttons, body }
    }

    // ── editor overlay ─────────────────────────────────────────────────────

    pub fn render_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ed = self.editor.as_ref()?;
        let yaml_mode = ed.yaml_mode;
        let (_, valid, _) = self.manifest(cx)?;
        let (width, header, description, submit) = match &ed.form {
            Form::ConfigMap(e) => {
                let name = e.name.read(cx).text().to_string();
                let header = editor_header(if e.edit.is_some() { "square-pen" } else { "file-plus" }, if e.edit.is_some() { "Edit".into() } else { "New ConfigMap".into() }, e.edit.as_ref().map(|_| name), None);
                let d = if e.edit.is_some() {
                    "Modify plaintext data. Name, namespace, and binary data are preserved."
                } else {
                    "Create a ConfigMap with plaintext key/value data. Multi-line values are supported."
                };
                (760., header, d, if e.edit.is_some() { "Apply changes" } else { "Create" })
            }
            Form::Secret(e) => {
                let name = e.name.read(cx).text().to_string();
                let header = editor_header("key-round", if e.edit.is_some() { format!("Edit {name}") } else { "New Secret".into() }, None, None);
                let d = if e.edit.is_some() {
                    "Modify the secret data. Name, namespace, and type are fixed; binary values are read-only."
                } else {
                    "Create a Secret. Plaintext values are base64-encoded into the manifest on apply."
                };
                (760., header, d, if e.edit.is_some() { "Apply changes" } else { "Create" })
            }
            Form::Ingress(e) => {
                let class = e.class.read(cx).text().to_string();
                let sub = format!("Namespace {} · class {} · {}", e.namespace, if class.is_empty() { "none" } else { &class }, plural(e.rules.len(), "rule"));
                (680., editor_header("network", "Edit Ingress".into(), None, Some((e.name.clone(), sub))), "", "Save changes")
            }
        };
        let is_ingress = matches!(ed.form, Form::Ingress(_));
        let toggle = div()
            .flex()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(seg("cfg-mode-form", "Form", !yaml_mode).on_click(cx.listener(|this, _, _, cx| this.set_mode(false, cx))))
            .child(seg("cfg-mode-yaml", "YAML", yaml_mode).on_click(cx.listener(|this, _, _, cx| this.set_mode(true, cx))));
        let content: AnyElement = if yaml_mode {
            match &ed.form {
                Form::Ingress(_) => div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(sans(12.).text_color(t::fg3()).child("Edit the manifest directly. Switching back to Form rebuilds this from the fields (raw edits are discarded)."))
                    .child(yaml_frame(&self.yaml, false))
                    .into_any_element(),
                _ => div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(sans(12.).text_color(t::fg3()).child(if matches!(ed.form, Form::Secret(_)) {
                        "Live preview of the manifest applied with kubectl apply -f -. Plaintext values are base64-encoded."
                    } else {
                        "Live preview of the manifest applied with kubectl apply -f -."
                    }))
                    .child(yaml_frame(&self.yaml, true))
                    .into_any_element(),
            }
        } else {
            match &ed.form {
                Form::ConfigMap(_) => self.cm_form(cx),
                Form::Secret(_) => self.secret_form(cx),
                Form::Ingress(_) => self.ingress_form(cx),
            }
        };
        let body = div()
            .id("cfg-editor-body")
            .max_h(px(560.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(18.))
            .p(px(20.))
            .when(!is_ingress, |d| d.child(sans(12.).text_color(t::fg3()).child(description)))
            .child(div().flex().child(toggle))
            .child(content);
        let footer = wiz_footer()
            .child(div().flex_1())
            .child(ui::button("cfg-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| this.close_editor(cx))))
            .child(primary("cfg-submit", submit.into(), valid).on_click(cx.listener(|this, _, _, cx| this.submit(cx))));
        Some(modal("cfg-editor", width, cx, div().flex().flex_col().child(header).child(body).child(footer), |this, cx| this.close_editor(cx)))
    }

    fn identity(&self, label: &'static str, locked: bool, input: &Entity<TextInput>, cx: &gpui::App) -> gpui::Div {
        let head = div()
            .flex()
            .items_center()
            .gap(px(7.))
            .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(label))
            .when(locked, |d| {
                d.child(div().flex().items_center().gap(px(4.)).px(px(7.)).rounded_full().bg(t::white_a(0x0a)).child(icon("lock", 10., t::fg3())).child(mono(10.).text_color(t::fg3()).child("Preserved")))
            });
        let value = if locked { locked_value(input.read(cx).text().to_string()) } else { input_box(input, true, cx) };
        div().flex().flex_col().gap(px(7.)).flex_1().min_w(px(0.)).child(head).child(value)
    }

    fn cm_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(Editor { form: Form::ConfigMap(e), .. }) = &self.editor else { return div().into_any_element() };
        let locked = e.edit.is_some();
        let n = e.rows.len();
        let mut data = div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .child(div().flex().items_center().justify_between().child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child("Data")).child(mono(11.).text_color(t::fg3()).child(format!("{} · plaintext", plural(n, "key")))));
        for (i, r) in e.rows.iter().enumerate() {
            let key = r.key.read(cx).text().to_string();
            let value = r.value_text(cx);
            let kind = cl::value_kind(&key, &value);
            let lang = r.code.as_ref().map_or("text", |(_, l)| *l);
            let bytes = human_bytes(value.len());
            let detected = match kind {
                ValueKind::Certificate => "Detected certificate",
                ValueKind::Json => "Detected JSON",
                ValueKind::Yaml => "Detected YAML",
                ValueKind::Text => "Plain text",
            };
            let detected_lang = format!("Detected {}", crate::code_editor::language_label(lang));
            let detected: SharedString = if matches!(kind, ValueKind::Certificate) || lang == "text" { detected.into() } else { detected_lang.into() };
            // Electron's editorHeight: the value's lines, 4 to 14 of them.
            let editor_h = (value.lines().count().clamp(4, 14) as f32) * 20. + 16.;
            let done = self.copied.as_deref() == Some(format!("edit-{i}").as_str());
            let v2 = value.clone();
            data = data.child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::border())
                    .bg(t::surface())
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .px(px(12.))
                            .py(px(9.))
                            .bg(t::elevated())
                            .border_b_1()
                            .border_color(t::border())
                            .child(icon("grip-vertical", 14., t::fg3()))
                            .child(div().w(px(180.)).flex_none().child(input_box(&r.key, true, cx)))
                            .child(if matches!(kind, ValueKind::Text) && lang != "text" { lang_badge(lang) } else { kind_badge(Some(kind)) })
                            .child(mono(11.).px(px(7.)).py(px(2.)).rounded(px(3.6)).bg(t::white_a(0x0d)).text_color(t::fg3()).child(bytes.clone()))
                            .child(div().flex_1())
                            .child(ui::icon_button(SharedString::from(format!("cm-copy-{i}")), if done { "check" } else { "copy" }, 24., if done { t::ok() } else { t::fg3() }).on_click(cx.listener(move |this, _, _, cx| this.copy(format!("edit-{i}"), v2.clone(), cx))))
                            .when(n > 1, |d| {
                                d.child(ui::icon_button(SharedString::from(format!("cm-del-{i}")), "trash-2", 24., t::fg3()).on_click(cx.listener(move |this, _, _, cx| {
                                    this.with_form(cx, |_, f, _| {
                                        if let Form::ConfigMap(e) = f {
                                            e.rows.remove(i);
                                        }
                                    })
                                })))
                            }),
                    )
                    .child(match &r.code {
                        Some((c, _)) => div().h(px(editor_h)).bg(t::sunken()).child(c.view().h_full()),
                        None => div().p(px(8.)).bg(t::sunken()).child(input_box(&r.value, true, cx)),
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(12.))
                            .py(px(7.))
                            .bg(t::elevated())
                            .border_t_1()
                            .border_color(t::border())
                            .child(div().flex().items_center().gap(px(7.)).child(icon("info", 12., t::fg3())).child(sans(12.).text_color(t::fg3()).child(detected)))
                            .child(mono(11.).text_color(t::fg3()).child(bytes)),
                    ),
            );
        }
        data = data.child(add_wide("cm-add", "Add key").on_click(cx.listener(|this, _, _, cx| {
            this.with_form(cx, |this, f, cx| {
                if let Form::ConfigMap(e) = f {
                    let r = this.kv_edit(&KvRow::default(), Some((4, 14)), false, "key", cx);
                    e.rows.push(r);
                }
            })
        })));
        let binary = e.edit.as_ref().and_then(|v| v["binaryData"].as_object()).map_or(0, |m| m.len());
        if locked && binary > 0 {
            data = data.child(mono(11.).text_color(t::fg3()).child(format!("{binary} binary key{} preserved unchanged.", if binary == 1 { "" } else { "s" })));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(div().flex().gap(px(16.)).child(self.identity("Name", locked, &e.name, cx)).child(self.identity("Namespace", locked, &e.namespace, cx)))
            .child(data)
            .into_any_element()
    }

    fn kv_rows(&self, id: &'static str, rows: &[KvEdit], pinned: &[&str], fixed: bool, cx: &mut Context<Self>, remove: fn(&mut Form, usize), add: fn(&mut Self, &mut Form, &mut Context<Self>)) -> gpui::Div {
        let mut out = div().flex().flex_col().gap(px(8.));
        let n = rows.len();
        if n > 0 {
            let head = |w: Option<f32>, s: &'static str| {
                let d = sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child(s);
                match w {
                    Some(w) => d.w(px(w)).flex_none(),
                    None => d.flex_1(),
                }
            };
            out = out.child(div().flex().gap(px(8.)).child(head(Some(200.), "Key")).child(div().w(px(9.)).flex_none()).child(head(None, "Value")).child(div().w(px(26.)).flex_none()));
        }
        for (i, r) in rows.iter().enumerate() {
            let key = r.key.read(cx).text().to_string();
            let key_locked = pinned.contains(&key.as_str());
            let can_remove = !fixed && !key_locked && n > 1;
            let key_el = if key_locked { locked_value(key.clone()) } else { input_box(&r.key, true, cx) };
            let value_el = match r.binary {
                Some(bytes) => div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_dashed()
                    .border_color(t::border_strong())
                    .child(icon("lock", 13., t::fg3()))
                    .child(mono(11.).text_color(t::fg3()).child(format!("<binary, {bytes} bytes>")))
                    .child(div().flex_1())
                    .child(sans(10.).text_color(t::fg3()).child("READ-ONLY")),
                None => input_box(&r.value, true, cx),
            };
            // One line per pair: key = value, then remove.
            // Top-aligned, so a multi-line value grows down beside its key.
            out = out.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(div().w(px(200.)).flex_none().child(key_el))
                    .child(mono(13.).flex_none().mt(px(7.)).text_color(t::fg3()).child("="))
                    .child(div().flex_1().min_w(px(0.)).child(value_el))
                    .child(div().w(px(26.)).flex_none().when(can_remove, |d| {
                        d.child(ui::icon_button(SharedString::from(format!("{id}-del-{i}")), "x", 26., t::fg3()).on_click(cx.listener(move |this, _, _, cx| this.with_form(cx, |_, f, _| remove(f, i)))))
                    })),
            );
        }
        if !fixed {
            out = out.child(div().flex().child(ui::button(SharedString::from(format!("{id}-add")), Some("plus"), "Add key").on_click(cx.listener(move |this, _, _, cx| this.with_form(cx, |this, f, cx| add(this, f, cx))))));
        }
        out
    }

    fn secret_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(Editor { form: Form::Secret(e), .. }) = &self.editor else { return div().into_any_element() };
        let locked = e.edit.is_some();
        let label = |s: &'static str| sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(s);
        let ident = |l: &'static str, i: &Entity<TextInput>| div().flex().flex_col().gap(px(5.)).flex_1().min_w(px(0.)).child(label(l)).child(if locked { locked_value(i.read(cx).text().to_string()) } else { input_box(i, true, cx) });
        let identity = div().flex().gap(px(12.)).child(ident("Name", &e.name)).child(ident("Namespace", &e.namespace));
        let mut ty = div().flex().flex_col().gap(px(6.)).child(label("Type"));
        if locked {
            ty = ty.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).px(px(8.)).py(px(2.)).rounded_full().bg(t::accent_dim()).child(cl::secret_type_display(e.ty)))
                    .child(sans(12.).text_color(t::fg3()).child("(type can't be changed after creation)")),
            );
        } else {
            let mut chips = div().flex().flex_wrap().gap(px(6.));
            for st in cl::CREATABLE_SECRET_TYPES.iter() {
                let on = st.id == e.ty;
                let id = st.id;
                chips = chips.child(
                    sans(12.)
                        .id(SharedString::from(format!("sec-type-{id}")))
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .map(|d| if on { d.bg(t::accent()).border_color(t::transparent()).text_color(t::inverse()) } else { d.border_color(t::border_strong()).text_color(t::fg2()).hover(|d| d.text_color(t::fg())) })
                        .child(st.display)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_secret_type(id, cx))),
                );
            }
            ty = ty.child(chips);
        }
        let data: gpui::Div = if e.ty == cl::DOCKER_TYPE {
            let f = |l: &'static str, i: &Entity<TextInput>, opt: bool| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(div().flex().gap(px(4.)).child(label(l)).when(opt, |d| d.child(sans(12.).text_color(t::fg3()).child("(optional)"))))
                    .child(input_box(i, true, cx))
            };
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(f("Registry server", &e.docker[0], false))
                .child(f("Username", &e.docker[1], false))
                .child(f("Password / token", &e.docker[2], false))
                .child(f("Email", &e.docker[3], true))
        } else {
            let pinned = cl::canonical_keys(e.ty);
            self.kv_rows(
                "sec",
                &e.rows,
                pinned,
                !pinned.is_empty(),
                cx,
                |f, i| {
                    if let Form::Secret(s) = f {
                        s.rows.remove(i);
                    }
                },
                |this, f, cx| {
                    if let Form::Secret(s) = f {
                        let masked = s.ty == "kubernetes.io/basic-auth";
                        let r = this.kv_edit(&KvRow::default(), Some(SECRET_LINES), masked, "key", cx);
                        s.rows.push(r);
                    }
                },
            )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(identity)
            .child(ty)
            .child(div().flex().flex_col().gap(px(8.)).child(label(cl::data_block_title(e.ty))).child(data).children(cl::type_hint(e.ty).map(|h| sans(12.).text_color(t::fg3()).child(h))))
            .into_any_element()
    }

    fn ingress_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(Editor { form: Form::Ingress(e), .. }) = &self.editor else { return div().into_any_element() };
        let field_label = |s: &'static str| sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(s);
        let identity = div()
            .flex()
            .gap(px(14.))
            .child(div().flex().flex_col().gap(px(7.)).flex_1().min_w(px(0.)).child(field_label("Name")).child(locked_value(e.name.clone())))
            .child(div().flex().flex_col().gap(px(7.)).flex_1().min_w(px(0.)).child(field_label("Namespace")).child(locked_value(e.namespace.clone())))
            .child(div().flex().flex_col().gap(px(7.)).flex_1().min_w(px(0.)).child(field_label("Ingress class")).child(input_box(&e.class, true, cx)));

        let n_rules = e.rules.len();
        let mut rules = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().flex().flex_col().gap(px(4.)).child(cap("Rules", Some(plural(n_rules, "rule")))).child(sans(12.).text_color(t::fg3()).child("Each rule routes a host and its HTTP paths to a backend service.")));
        for (ri, r) in e.rules.iter().enumerate() {
            let host_row = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w(px(0.))
                        .items_center()
                        .gap(px(10.))
                        .child(mono(10.).text_color(t::fg3()).px(px(7.)).py(px(2.)).rounded(px(3.6)).bg(t::white_a(0x0a)).child("HOST"))
                        .child(div().flex_1().min_w(px(0.)).child(input_box(&r.host, true, cx))),
                )
                .when(n_rules > 1, |d| {
                    d.child(danger_button(SharedString::from(format!("ing-rule-del-{ri}")), Some("Remove")).on_click(cx.listener(move |this, _, _, cx| {
                        this.with_form(cx, |_, f, _| {
                            if let Form::Ingress(e) = f {
                                e.rules.remove(ri);
                            }
                        })
                    })))
                });
            let np = r.paths.len();
            let mut paths = div().flex().flex_col().gap(px(8.)).pl(px(14.)).border_l_2().border_color(t::accent_line()).child(cap("Paths", Some(plural(np, "path"))));
            for (pi, p) in r.paths.iter().enumerate() {
                paths = paths.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .p(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t::border())
                        .bg(t::elevated())
                        .child(div().w(px(92.)).child(input_box(&p.path, true, cx)))
                        .child(ui::dropdown(
                            format!("ing-pt-{ri}-{pi}"),
                            cl::PATH_TYPES[p.path_type],
                            (160., 32.),
                            cl::PATH_TYPES.iter().copied(),
                            Some(p.path_type),
                            cx.listener(move |this, i: &usize, _, cx| {
                                this.with_form(cx, |_, f, _| {
                                    if let Form::Ingress(e) = f {
                                        e.rules[ri].paths[pi].path_type = *i;
                                    }
                                })
                            }),
                        ))
                        .child(mono(13.).text_color(t::fg3()).child("→"))
                        .child(div().flex().flex_1().min_w(px(120.)).items_center().gap(px(6.)).child(icon("server", 13., t::fg3())).child(div().flex_1().min_w(px(0.)).child(input_box(&p.service, true, cx))))
                        .child(mono(13.).text_color(t::fg3()).child(":"))
                        .child(div().w(px(64.)).child(input_box(&p.port, true, cx)))
                        .when(np > 1, |d| {
                            d.child(danger_button(SharedString::from(format!("ing-path-del-{ri}-{pi}")), None).on_click(cx.listener(move |this, _, _, cx| {
                                this.with_form(cx, |_, f, _| {
                                    if let Form::Ingress(e) = f {
                                        e.rules[ri].paths.remove(pi);
                                    }
                                })
                            })))
                        }),
                );
            }
            paths = paths.child(div().flex().child(add_button(SharedString::from(format!("ing-path-add-{ri}")), "Add path").on_click(cx.listener(move |this, _, _, cx| {
                this.with_form(cx, |this, f, cx| {
                    if let Form::Ingress(e) = f {
                        let p = this.path_edit(&cl::PathInput::default(), cx);
                        e.rules[ri].paths.push(p);
                    }
                })
            }))));
            rules = rules.child(div().flex().flex_col().gap(px(12.)).p(px(14.)).rounded(px(8.4)).border_1().border_color(t::border()).bg(t::sunken()).child(host_row).child(paths));
        }
        rules = rules.child(add_wide("ing-rule-add", "Add rule").on_click(cx.listener(|this, _, _, cx| {
            this.with_form(cx, |this, f, cx| {
                if let Form::Ingress(e) = f {
                    let r = this.rule_edit(&cl::RuleInput::default(), cx);
                    e.rules.push(r);
                }
            })
        })));

        let mut tls = div().flex().flex_col().gap(px(10.)).child(cap("TLS", None));
        if e.tls.is_empty() {
            tls = tls.child(sans(12.).text_color(t::fg3()).child("No TLS configured."));
        }
        for (ti, x) in e.tls.iter().enumerate() {
            tls = tls.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .p(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::border())
                    .bg(t::sunken())
                    .child(div().flex_1().min_w(px(140.)).child(input_box(&x.hosts, true, cx)))
                    .child(mono(13.).text_color(t::fg3()).child("→"))
                    .child(div().w(px(180.)).child(input_box(&x.secret, true, cx)))
                    .child(danger_button(SharedString::from(format!("ing-tls-del-{ti}")), None).on_click(cx.listener(move |this, _, _, cx| {
                        this.with_form(cx, |_, f, _| {
                            if let Form::Ingress(e) = f {
                                e.tls.remove(ti);
                            }
                        })
                    }))),
            );
        }
        tls = tls.child(div().flex().child(add_button("ing-tls-add".into(), "Add TLS").on_click(cx.listener(|this, _, _, cx| {
            this.with_form(cx, |this, f, cx| {
                if let Form::Ingress(e) = f {
                    let x = this.tls_edit(&cl::TlsInput::default(), cx);
                    e.tls.push(x);
                }
            })
        }))));

        let annotations = div().flex().flex_col().gap(px(10.)).child(cap("Annotations", None)).child(self.kv_rows(
            "ing-ann",
            &e.annotations,
            &[],
            false,
            cx,
            |f, i| {
                if let Form::Ingress(e) = f {
                    e.annotations.remove(i);
                }
            },
            |this, f, cx| {
                if let Form::Ingress(e) = f {
                    let r = this.kv_edit(&KvRow::default(), Some((1, 4)), false, "key (e.g. cert-manager.io/cluster-issuer)", cx);
                    e.annotations.push(r);
                }
            },
        ));
        let divider = || div().h(px(1.)).w_full().bg(t::border());
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(div().flex().flex_col().gap(px(10.)).child(cap("Ingress", None)).child(identity))
            .child(divider())
            .child(rules)
            .child(divider())
            .child(tls)
            .child(divider())
            .child(annotations)
            .when(!e.labels.is_empty(), |d| d.child(mono(12.).text_color(t::fg3()).child(format!("{} label(s) preserved unchanged.", e.labels.len()))))
            .into_any_element()
    }
}

/// Who keeps a Secret up to date, when something other than a person does;
/// the cert-manager Certificate's name when that's it.
fn managed_by(s: &Value) -> Option<(String, Option<String>)> {
    let a = &s["metadata"]["annotations"];
    let l = &s["metadata"]["labels"];
    if let Some(c) = a["cert-manager.io/certificate-name"].as_str() {
        return Some((format!("cert-manager Certificate {c}"), Some(c.to_string())));
    }
    if let Some(r) = a["meta.helm.sh/release-name"].as_str() {
        return Some((format!("Helm release {r}"), None));
    }
    if a.get("sealedsecrets.bitnami.com/managed").is_some() {
        return Some(("Sealed Secrets".into(), None));
    }
    if l.get("reconcile.external-secrets.io/managed").is_some() || a.get("reconcile.external-secrets.io/data-hash").is_some() {
        return Some(("External Secrets".into(), None));
    }
    l["app.kubernetes.io/managed-by"].as_str().filter(|m| !m.is_empty()).map(|m| (m.to_string(), None))
}

// ── small pieces ───────────────────────────────────────────────────────────

fn list_box() -> gpui::Div {
    div().flex().flex_col().rounded(px(8.4)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08)).overflow_hidden()
}

fn list_row(id: SharedString, i: usize) -> gpui::Stateful<gpui::Div> {
    div().id(id).flex().items_center().gap(px(10.)).px(px(12.)).py(px(9.)).when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
}

/// The small rounded action in drawer rows ("Copy", "View").
fn pill(id: impl Into<gpui::ElementId>, ic: &'static str, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    sans(11.)
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(4.8))
        .bg(t::white_a(0x0d))
        .border_1()
        .border_color(t::border_strong())
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|d| d.bg(t::white_a(0x17)))
        .child(icon(ic, 12., t::fg2()))
        .child(label.into())
}

/// A value shown as preformatted lines, scrolling past `max_h`.
/// YAML mode's editor, in a frame like Electron's.
fn yaml_frame(yaml: &CodeEditor, readonly: bool) -> gpui::Div {
    div().h(px(440.)).rounded(px(6.)).border_1().border_color(t::border()).overflow_hidden().child(yaml.view().readonly(readonly).h_full())
}

fn value_block(id: SharedString, value: &str, max_h: f32) -> gpui::Stateful<gpui::Div> {
    let mut b = div().id(id).mt(px(8.)).max_h(px(max_h)).overflow_y_scroll().p(px(10.)).rounded(px(6.)).bg(crate::theme::black_a(0x33)).flex().flex_col();
    for line in value.lines().take(2000) {
        b = b.child(mono(11.).text_color(t::fg2()).line_height(px(17.)).child(if line.is_empty() { " ".to_string() } else { line.to_string() }));
    }
    b
}

/// CERTIFICATE / JSON / YAML / TEXT / BINARY (None).
/// A highlighted config language's badge (NGINX, TOML, …), styled like JSON's.
fn lang_badge(lang: &str) -> gpui::Div {
    mono(10.)
        .flex()
        .flex_none()
        .items_center()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(3.6))
        .bg(rgba_alpha(t::accent(), 0.12))
        .text_color(t::accent())
        .child(crate::code_editor::language_label(lang).to_uppercase())
}

fn kind_badge(kind: Option<ValueKind>) -> gpui::Div {
    let (fg, bg) = match kind {
        Some(ValueKind::Certificate) => (t::ok(), rgba_alpha(t::ok(), 0.12)),
        Some(ValueKind::Json | ValueKind::Yaml) => (t::accent(), rgba_alpha(t::accent(), 0.12)),
        _ => (t::fg3(), t::white_a(0x0d)),
    };
    mono(10.)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .px(px(8.))
        .py(px(2.))
        .rounded(px(3.6))
        .bg(bg)
        .text_color(fg)
        .when(kind == Some(ValueKind::Certificate), |d| d.child(icon("shield-check", 11., fg)))
        .child(kind.map_or("BINARY", cl::kind_label))
}

fn locked_value(text: String) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(32.))
        .px(px(10.))
        .rounded(px(6.))
        .bg(t::input_bg())
        .border_1()
        .border_color(t::border())
        .child(mono(13.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).flex_1().min_w(px(0.)).truncate().child(text))
        .child(icon("lock", 13., t::fg3()))
}

fn editor_header(ic: &'static str, title: String, mono_name: Option<String>, chip: Option<(String, String)>) -> gpui::Div {
    let mut titles = div().flex().items_center().gap(px(8.)).min_w(px(0.)).child(sans(16.).font_weight(FontWeight::SEMIBOLD).child(title));
    if let Some(n) = mono_name {
        titles = titles.child(mono(15.).font_weight(FontWeight::SEMIBOLD).truncate().child(n));
    }
    let mut col = div().flex().flex_col().gap(px(3.)).min_w(px(0.));
    if let Some((name, _)) = &chip {
        titles = titles.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(2.))
                .rounded(px(4.8))
                .bg(t::accent_dim())
                .min_w(px(0.))
                .child(icon("globe", 12., t::accent()))
                .child(mono(12.).text_color(t::accent()).truncate().child(name.clone())),
        );
    }
    col = col.child(titles);
    if let Some((_, sub)) = chip {
        col = col.child(sans(12.).text_color(t::fg3()).truncate().child(sub));
    }
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(20.))
        .pt(px(18.))
        .pb(px(14.))
        .border_b_1()
        .border_color(t::border())
        .child(div().size(px(36.)).rounded(px(8.4)).flex().flex_none().items_center().justify_center().bg(t::accent_dim()).child(icon(ic, 17., t::accent())))
        .child(col)
}

fn seg(id: &'static str, label: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    sans(12.)
        .id(id)
        .px(px(18.))
        .py(px(6.))
        .rounded(px(4.8))
        .cursor_pointer()
        .map(|d| if on { d.bg(t::accent()).text_color(t::inverse()).font_weight(FontWeight::SEMIBOLD) } else { d.text_color(t::fg2()).font_weight(FontWeight::MEDIUM).hover(|d| d.text_color(t::fg())) })
        .child(label)
}

/// Mono uppercase caption over an editor section, with an optional count.
fn cap(text: &'static str, aside: Option<String>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(mono(10.).text_color(t::fg3()).child(text.to_uppercase()))
        .children(aside.map(|a| mono(10.).text_color(t::fg3()).child(a)))
}

fn add_button(id: SharedString, label: &'static str) -> gpui::Stateful<gpui::Div> {
    sans(12.)
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .px(px(10.))
        .rounded(px(4.8))
        .border_1()
        .border_color(t::border_strong())
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|d| d.bg(t::white_a(0x0d)))
        .child(icon("plus", 13., t::accent()))
        .child(label)
}

fn add_wide(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    sans(12.)
        .id(id)
        .flex()
        .w_full()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .py(px(10.))
        .rounded(px(6.))
        .border_1()
        .border_color(t::border())
        .bg(t::white_a(0x05))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t::fg2())
        .cursor_pointer()
        .hover(|d| d.bg(t::white_a(0x0a)).text_color(t::fg()))
        .child(icon("plus", 15., t::fg2()))
        .child(label)
}

/// Red remove control: with a label ("Remove") or icon only.
fn danger_button(id: SharedString, label: Option<&'static str>) -> gpui::Stateful<gpui::Div> {
    let c = t::bad();
    sans(12.)
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(28.))
        .when(label.is_some(), |d| d.px(px(10.)))
        .when(label.is_none(), |d| d.w(px(28.)))
        .rounded(px(4.8))
        .bg(rgba_alpha(c, 0.12))
        .border_1()
        .border_color(rgba_alpha(c, 0.3))
        .text_color(c)
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|d| d.bg(rgba_alpha(c, 0.2)))
        .child(icon(if label.is_some() { "trash-2" } else { "x" }, 13., c))
        .children(label)
}

/// The drawer header's chip for a summary's status, if it has one.
fn status_chip(sm: &cu::Summary) -> Option<gpui::Div> {
    sm.status.as_ref().map(|s| ui::status_chip(s.clone(), sm.tone.color(), sm.tone == Tone::Inactive))
}
