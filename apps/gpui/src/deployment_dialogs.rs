//! The Deployments page's dialogs: Scale (DeploymentScaleDialog.tsx), Move to
//! namespace (MoveToNamespaceDialog.tsx) and Edit config (DeploymentEditor.tsx
//! with EnvRefEditor.tsx and ImagePullSecretsField.tsx), plus the segmented
//! ReplicaBar and the row's GitOps badge. Nothing here runs kubectl: Scale
//! hands its action to the confirm sheet, Edit config its diff to the batch
//! sheet (each command shown before it runs), Move a plan to the assistant.

use gpui::{AnyElement, Context, Entity, EventEmitter, Focusable, FontWeight, MouseButton, SharedString, Subscription, Window, anchored, deferred, div, prelude::*, px};
use serde_json::Value;

use crate::actions::Action;
use crate::ui::input_box;
use crate::deployments::{self as dp, ContainerEdit, DeploymentEdit, EnvRefEdit};
use crate::input::{InputEvent, TextInput};
use crate::model::Key;
use crate::panels::RowId;
use crate::store::Store;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

/// Which of a Deployment's dialogs a row menu entry opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dialog {
    Scale,
    EditConfig,
    Move,
}

/// What the dialogs ask of the app.
pub enum DeploymentEvent {
    /// The confirm sheet for this action (Scale).
    Confirm(Action),
    /// Hand this prompt to the assistant (Move to namespace).
    Ask(String),
    /// Review these commands in the batch sheet (Edit config).
    Review(Vec<Action>),
}

struct RefForm {
    name: Entity<TextInput>,
    source: &'static str,
    resource: String,
    key: String,
}

struct ContainerForm {
    name: String,
    image: Entity<TextInput>,
    /// cpu req, cpu lim, mem req, mem lim
    resources: [Entity<TextInput>; 4],
    env: Vec<(Entity<TextInput>, Entity<TextInput>)>,
    refs: Vec<RefForm>,
    other: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Picker {
    Source(usize, usize),
    Resource(usize, usize),
    Key(usize, usize),
    PullSecret,
}

struct EditForm {
    key: Key,
    live: Value,
    replicas: Entity<TextInput>,
    containers: Vec<ContainerForm>,
    pull_secrets: Vec<String>,
    menu: Option<Picker>,
    error: Option<String>,
}

enum Open {
    Scale { key: Key, input: Entity<TextInput> },
    Move { key: Key, input: Entity<TextInput>, namespaces: Vec<String> },
    Edit(EditForm),
}

#[derive(Default)]
pub struct DeploymentDialogs {
    open: Option<Open>,
    subs: Vec<Subscription>,
}

impl EventEmitter<DeploymentEvent> for DeploymentDialogs {}

const RES_LABELS: [&str; 4] = ["CPU req", "CPU lim", "Mem req", "Mem lim"];

impl DeploymentDialogs {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self::default()
    }

    pub fn has_overlay(&self) -> bool {
        self.open.is_some()
    }

    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if let Some(Open::Edit(f)) = &mut self.open {
            if f.menu.take().is_some() {
                cx.notify();
                return;
            }
        }
        self.close(cx);
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        self.subs.clear();
        cx.notify();
    }

    /// The editor's batch finished: close on success, else show what failed.
    pub fn batch_done(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        match error {
            None => {
                if matches!(self.open, Some(Open::Edit(_))) {
                    self.close(cx);
                }
            }
            Some(e) => {
                if let Some(Open::Edit(f)) = &mut self.open {
                    f.error = Some(e);
                }
                cx.notify();
            }
        }
    }

    fn input(&mut self, placeholder: &str, text: &str, submit: bool, cx: &mut Context<Self>) -> Entity<TextInput> {
        let e = cx.new(|cx| {
            let mut i = TextInput::new(placeholder.to_string(), cx);
            i.set_text(text.to_string(), cx);
            i
        });
        self.subs.push(cx.subscribe(&e, move |this: &mut Self, _, ev: &InputEvent, cx| match ev {
            InputEvent::Cancel => this.close(cx),
            InputEvent::Submit if submit => this.submit(cx),
            _ => cx.notify(),
        }));
        e
    }

    fn area(&mut self, placeholder: &str, text: &str, cx: &mut Context<Self>) -> Entity<TextInput> {
        let lines = text.lines().count().clamp(2, 8);
        let e = cx.new(|cx| {
            let mut i = TextInput::new(placeholder.to_string(), cx);
            i.set_multiline(lines, 8);
            i.set_enter_newline(true);
            i.set_text(text.to_string(), cx);
            i
        });
        self.subs.push(cx.subscribe(&e, |this: &mut Self, _, ev: &InputEvent, cx| match ev {
            InputEvent::Cancel => this.close(cx),
            _ => cx.notify(),
        }));
        e
    }

    pub fn open_scale(&mut self, key: Key, desired: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.subs.clear();
        let input = self.input("replicas", &desired.to_string(), true, cx);
        window.focus(&input.focus_handle(cx), cx);
        self.open = Some(Open::Scale { key, input });
        cx.notify();
    }

    pub fn open_move(&mut self, key: Key, namespaces: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.subs.clear();
        let input = self.input("e.g. staging", "", true, cx);
        window.focus(&input.focus_handle(cx), cx);
        self.open = Some(Open::Move { key, input, namespaces });
        cx.notify();
    }

    pub fn open_edit(&mut self, key: Key, live: Value, window: &mut Window, cx: &mut Context<Self>) {
        self.subs.clear();
        let m = dp::edit_model(&live);
        let replicas = self.input("replicas", &m.replicas.to_string(), false, cx);
        let mut containers = Vec::new();
        for c in &m.containers {
            let image = self.input("image", &c.image, false, cx);
            let resources = [
                self.input("e.g. 250m", &c.cpu_req, false, cx),
                self.input("e.g. 250m", &c.cpu_lim, false, cx),
                self.input("e.g. 256Mi", &c.mem_req, false, cx),
                self.input("e.g. 256Mi", &c.mem_lim, false, cx),
            ];
            let env = c.env.iter().map(|(k, v)| (self.input("ENV_NAME", k, false, cx), self.area("value", v, cx))).collect();
            let refs = c
                .env_refs
                .iter()
                .map(|r| RefForm {
                    name: self.input("ENV_NAME", &r.name, false, cx),
                    source: if r.source == "configMap" { "configMap" } else { "secret" },
                    resource: r.resource_name.clone(),
                    key: r.key.clone(),
                })
                .collect();
            containers.push(ContainerForm { name: c.name.clone(), image, resources, env, refs, other: c.other_ref_keys.clone() });
        }
        window.focus(&replicas.focus_handle(cx), cx);
        self.open = Some(Open::Edit(EditForm { key, live, replicas, containers, pull_secrets: m.image_pull_secrets, menu: None, error: None }));
        cx.notify();
    }

    fn edit_model(f: &EditForm, cx: &gpui::App) -> DeploymentEdit {
        let text = |e: &Entity<TextInput>| e.read(cx).text().to_string();
        DeploymentEdit {
            replicas: dp::clamp_replicas(&text(&f.replicas)),
            image_pull_secrets: f.pull_secrets.clone(),
            containers: f
                .containers
                .iter()
                .map(|c| ContainerEdit {
                    name: c.name.clone(),
                    image: text(&c.image),
                    cpu_req: text(&c.resources[0]).trim().to_string(),
                    cpu_lim: text(&c.resources[1]).trim().to_string(),
                    mem_req: text(&c.resources[2]).trim().to_string(),
                    mem_lim: text(&c.resources[3]).trim().to_string(),
                    env: c.env.iter().map(|(k, v)| (text(k), text(v))).collect(),
                    env_refs: c.refs.iter().map(|r| EnvRefEdit { name: text(&r.name), source: r.source.into(), resource_name: r.resource.clone(), key: r.key.clone() }).collect(),
                    other_ref_keys: c.other.clone(),
                })
                .collect(),
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        match open {
            Open::Scale { key, input } => {
                let n = dp::clamp_replicas(input.read(cx).text());
                let action = Action { replicas: Some(n), label: Some(format!("Scale {} to {n} replicas", key.1)), ..Action::named("scale", &key.0, &key.1) };
                self.close(cx);
                cx.emit(DeploymentEvent::Confirm(action));
            }
            Open::Move { key, input, .. } => {
                let target = input.read(cx).text().trim().to_string();
                if target.is_empty() || target == key.0 {
                    return;
                }
                let prompt = dp::move_prompt(&key.1, &key.0, &target);
                self.close(cx);
                cx.emit(DeploymentEvent::Ask(prompt));
            }
            Open::Edit(f) => {
                let actions = dp::diff(&f.live, &Self::edit_model(f, cx));
                if actions.is_empty() {
                    self.close(cx);
                } else {
                    if let Some(Open::Edit(f)) = &mut self.open {
                        f.error = None;
                        f.menu = None;
                    }
                    cx.emit(DeploymentEvent::Review(actions));
                }
            }
        }
        cx.notify();
    }

    fn with_edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Self, &mut EditForm, &mut Context<Self>)) {
        if let Some(Open::Edit(mut form)) = self.open.take() {
            f(self, &mut form, cx);
            self.open = Some(Open::Edit(form));
        }
        cx.notify();
    }

    // ── rendering ──────────────────────────────────────────────────────────

    /// The open dialog, drawn over the page. `store` feeds the Secret and
    /// ConfigMap pickers of Edit config.
    pub fn render_overlay(&mut self, store: &Store, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.open.as_ref()?;
        Some(match open {
            Open::Scale { key, input } => {
                let n = dp::clamp_replicas(input.read(cx).text());
                let body = div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(description("Enter replica count (0–50)."))
                    .child(input_box(input, false, cx));
                let footer = footer(cx, format!("Scale to {n}"), true);
                frame("dep-scale", 448., format!("Scale {}", key.1), body.into_any_element(), footer, cx)
            }
            Open::Move { key, input, namespaces } => {
                let typed = input.read(cx).text().trim().to_string();
                let same = typed == key.0;
                let valid = !typed.is_empty() && !same;
                let suggestions: Vec<&String> = namespaces.iter().filter(|n| **n != key.0 && (typed.is_empty() || (n.contains(&typed) && **n != typed))).take(8).collect();
                let mut field = div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child("Target namespace"))
                    .child(div().font_family(t::MONO).child(input_box(input, true, cx)));
                if !suggestions.is_empty() {
                    let mut row = div().flex().flex_wrap().gap(px(6.)).pt(px(4.));
                    for (i, n) in suggestions.into_iter().enumerate() {
                        let (n, inp) = (n.clone(), input.clone());
                        row = row.child(
                            mono(11.)
                                .id(("dep-move-ns", i))
                                .px(px(8.))
                                .py(px(3.))
                                .rounded(px(4.8))
                                .border_1()
                                .border_color(t::border_strong())
                                .bg(t::white_a(0x0a))
                                .text_color(t::fg2())
                                .cursor_pointer()
                                .hover(|s| s.bg(t::white_a(0x17)).text_color(t::fg()))
                                .child(n.clone())
                                .on_click(cx.listener(move |_, _, _, cx| inp.update(cx, |i, cx| i.set_text(n.clone(), cx)))),
                        );
                    }
                    field = field.child(row);
                }
                if same {
                    field = field.child(sans(12.).text_color(t::bad()).child("Pick a namespace different from the source."));
                }
                let desc = description_owned(format!(
                    "From {}. There's no native move — Rigel will recreate it (and related resources) in the target namespace, then delete the originals, with each step confirmed in chat.",
                    key.0
                ));
                let body = div().flex().flex_col().gap(px(12.)).child(desc).child(field);
                let footer = footer(cx, "Plan move in chat".into(), valid);
                frame("dep-move", 448., format!("Move {} to another namespace", key.1), body.into_any_element(), footer, cx)
            }
            Open::Edit(f) => {
                let title = format!("Edit {}", f.key.1);
                let body = self.edit_body(f, store, cx);
                let footer = footer(cx, "Review changes".into(), true);
                frame("dep-edit", 768., title, body, footer, cx)
            }
        })
    }

    fn edit_body(&self, f: &EditForm, store: &Store, cx: &mut Context<Self>) -> AnyElement {
        let ns = f.key.0.clone();
        let in_ns = |kind: &'static str| -> Vec<(&String, &Value)> { store.of(kind).iter().filter(|(k, _)| k.0 == ns).map(|(k, v)| (&k.1, v)).collect() };
        let secrets = in_ns("secrets");
        let config_maps = in_ns("configmaps");
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(description("Changes are applied as kubectl commands you review and confirm next. A cleared resource field is left unchanged."))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(sans(13.).w(px(96.)).text_color(t::fg2()).child("Replicas"))
                    .child(div().w(px(96.)).child(input_box(&f.replicas, false, cx))),
            );
        for (ci, c) in f.containers.iter().enumerate() {
            let mut card = div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(6.))
                .border_1()
                .border_color(t::border_strong())
                .child(mono(12.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child(c.name.clone()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(sans(12.).w(px(80.)).flex_none().text_color(t::fg2()).child("Image"))
                        .child(div().flex_1().min_w(px(0.)).child(input_box(&c.image, true, cx))),
                );
            let mut grid = div().flex().flex_wrap().gap(px(8.));
            for (ri, label) in RES_LABELS.iter().enumerate() {
                grid = grid.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .w(gpui::relative(0.49))
                        .child(sans(12.).w(px(64.)).flex_none().text_color(t::fg2()).child(*label))
                        .child(div().flex_1().min_w(px(0.)).child(input_box(&c.resources[ri], true, cx))),
                );
            }
            card = card.child(grid);
            // Environment: plain values (KeyValueEditor).
            let mut env = div().flex().flex_col().gap(px(6.)).child(cap("Environment"));
            let n = c.env.len();
            for (ei, (k, v)) in c.env.iter().enumerate() {
                let mut key_row = div().flex().items_center().gap(px(8.)).child(div().flex_1().min_w(px(0.)).child(input_box(k, true, cx)));
                if n > 1 {
                    key_row = key_row.child(ui::icon_button(SharedString::from(format!("dep-env-del-{ci}-{ei}")), "minus", 28., t::bad()).on_click(cx.listener(move |this, _, _, cx| {
                        this.with_edit(cx, |_, f, _| {
                            f.containers[ci].env.remove(ei);
                        })
                    })));
                }
                env = env.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t::border())
                        .bg(t::white_a(0x05))
                        .child(key_row)
                        .child(input_box(v, true, cx)),
                );
            }
            env = env.child(div().flex().child(outline_button(SharedString::from(format!("dep-env-add-{ci}")), "plus", "Add key").on_click(cx.listener(move |this, _, _, cx| {
                this.with_edit(cx, |this, f, cx| {
                    let row = (this.input("ENV_NAME", "", false, cx), this.area("value", "", cx));
                    f.containers[ci].env.push(row);
                })
            }))));
            // From Secret / ConfigMap (EnvRefEditor).
            env = env.child(div().pt(px(4.)).child(cap("From Secret / ConfigMap")));
            for (ri, r) in c.refs.iter().enumerate() {
                let resources = if r.source == "configMap" { &config_maps } else { &secrets };
                let keys = resources.iter().find(|(n, _)| **n == r.resource).map(|(_, v)| dp::data_keys(v)).unwrap_or_default();
                let source_label = if r.source == "configMap" { "ConfigMap" } else { "Secret" };
                let res_label = if r.resource.is_empty() { "— select —".to_string() } else { r.resource.clone() };
                let key_label = if r.key.is_empty() { "— key —".to_string() } else { r.key.clone() };
                let source_choices = vec![("Secret".to_string(), "secret".to_string()), ("ConfigMap".to_string(), "configMap".to_string())];
                let mut res_choices = vec![("— select —".to_string(), String::new())];
                res_choices.extend(resources.iter().map(|(n, _)| ((*n).clone(), (*n).clone())));
                let mut key_choices = vec![("— key —".to_string(), String::new())];
                key_choices.extend(keys.into_iter().map(|k| (k.clone(), k)));
                env = env.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .p(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t::border())
                        .bg(t::white_a(0x05))
                        .child(div().flex_1().min_w(px(120.)).child(input_box(&r.name, true, cx)))
                        .child(self.picker(f, Picker::Source(ci, ri), source_label.into(), source_choices, true, cx))
                        .child(self.picker(f, Picker::Resource(ci, ri), res_label, res_choices, true, cx))
                        .child(self.picker(f, Picker::Key(ci, ri), key_label, key_choices, !r.resource.is_empty(), cx))
                        .child(ui::icon_button(SharedString::from(format!("dep-ref-del-{ci}-{ri}")), "minus", 28., t::bad()).on_click(cx.listener(move |this, _, _, cx| {
                            this.with_edit(cx, |_, f, _| {
                                f.containers[ci].refs.remove(ri);
                                f.menu = None;
                            })
                        }))),
                );
            }
            env = env.child(div().flex().child(outline_button(SharedString::from(format!("dep-ref-add-{ci}")), "plus", "Add reference").on_click(cx.listener(move |this, _, _, cx| {
                this.with_edit(cx, |this, f, cx| {
                    let name = this.input("ENV_NAME", "", false, cx);
                    f.containers[ci].refs.push(RefForm { name, source: "secret", resource: String::new(), key: String::new() });
                })
            }))));
            for (oi, k) in c.other.iter().enumerate() {
                env = env.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(4.8))
                        .border_1()
                        .border_dashed()
                        .border_color(t::border_strong())
                        .child(mono(11.).text_color(t::fg2()).child(k.clone()))
                        .child(sans(10.).ml(px(4.)).text_color(t::fg3()).child("FROM REF · READ-ONLY"))
                        .child(div().flex_1())
                        .child(sans(11.).id(SharedString::from(format!("dep-other-del-{ci}-{oi}"))).text_color(t::bad()).cursor_pointer().hover(|s| s.underline()).child("remove").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.with_edit(cx, |_, f, _| {
                                    f.containers[ci].other.remove(oi);
                                })
                            },
                        ))),
                );
            }
            card = card.child(env);
            body = body.child(card);
        }
        // ImagePullSecretsField.
        let available: Vec<String> = secrets.iter().filter(|(n, v)| dp::is_registry_secret(v) && !f.pull_secrets.contains(n)).map(|(n, _)| (*n).clone()).collect();
        let mut chips = div().flex().flex_wrap().items_center().gap(px(8.));
        if f.pull_secrets.is_empty() {
            chips = chips.child(sans(12.).text_color(t::fg2()).child("None"));
        }
        for (i, n) in f.pull_secrets.iter().enumerate() {
            chips = chips.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(8.))
                    .py(px(2.))
                    .rounded_full()
                    .border_1()
                    .border_color(t::border_strong())
                    .bg(t::sunken())
                    .child(mono(12.).child(n.clone()))
                    .child(ui::icon_button(SharedString::from(format!("dep-ips-del-{i}")), "x", 16., t::bad()).on_click(cx.listener(move |this, _, _, cx| {
                        this.with_edit(cx, |_, f, _| {
                            f.pull_secrets.remove(i);
                        })
                    }))),
            );
        }
        let add_label = if available.is_empty() { "No registry secrets available" } else { "+ Add registry secret…" };
        let mut choices = vec![(add_label.to_string(), String::new())];
        choices.extend(available.iter().map(|n| (n.clone(), n.clone())));
        let ips = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border_strong())
            .child(cap("Image pull secrets"))
            .child(sans(11.).text_color(t::fg2()).child("Authenticate to private registries (e.g. GHCR) when pulling images."))
            .child(chips)
            .child(div().flex().child(self.picker(f, Picker::PullSecret, add_label.into(), choices, !available.is_empty(), cx)));
        body = body.child(ips);
        if let Some(e) = &f.error {
            body = body.child(mono(11.).p(px(10.)).rounded(px(6.)).bg(t::bad().alpha(0.1)).text_color(t::bad()).child(e.clone()));
        }
        div().id("dep-edit-body").max_h(px(560.)).overflow_y_scroll().child(body).into_any_element()
    }

    /// A native-select look-alike whose menu floats over the dialog.
    fn picker(&self, f: &EditForm, which: Picker, label: String, choices: Vec<(String, String)>, enabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = match which {
            Picker::Source(c, r) => format!("dep-pk-src-{c}-{r}"),
            Picker::Resource(c, r) => format!("dep-pk-res-{c}-{r}"),
            Picker::Key(c, r) => format!("dep-pk-key-{c}-{r}"),
            Picker::PullSecret => "dep-pk-ips".into(),
        };
        let open = f.menu == Some(which);
        let trigger = sans(12.)
            .id(SharedString::from(id.clone()))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(30.))
            .px(px(8.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border_strong())
            .text_color(if enabled { t::fg() } else { t::fg3() })
            .when(enabled, |d| d.cursor_pointer().hover(|s| s.border_color(t::fg3())))
            .child(label)
            .child(icon("chevron-down", 12., t::fg2()))
            .when(enabled, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    if crate::ui::popover_just_closed("deploy-select") {
                        return;
                    }
                    this.with_edit(cx, |_, f, _| f.menu = if f.menu == Some(which) { None } else { Some(which) });
                }))
            });
        let mut wrap = div().relative().flex_none().child(trigger);
        if open {
            let mut menu = ui::menu_box(SharedString::from(format!("{id}-menu")), 160.).on_mouse_down_out(cx.listener(|this, _, _, cx| {
                crate::ui::popover_closed("deploy-select");
                this.with_edit(cx, |_, f, _| f.menu = None);
            }));
            for (i, (text, value)) in choices.into_iter().enumerate() {
                menu = menu.child(ui::menu_item(SharedString::from(format!("{id}-{i}")), None, text, false, false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let value = value.clone();
                        this.with_edit(cx, move |_, f, _| {
                            f.menu = None;
                            match which {
                                Picker::Source(c, r) => {
                                    let rf = &mut f.containers[c].refs[r];
                                    rf.source = if value == "configMap" { "configMap" } else { "secret" };
                                    rf.resource.clear();
                                    rf.key.clear();
                                }
                                Picker::Resource(c, r) => {
                                    let rf = &mut f.containers[c].refs[r];
                                    rf.resource = value;
                                    rf.key.clear();
                                }
                                Picker::Key(c, r) => f.containers[c].refs[r].key = value,
                                Picker::PullSecret => {
                                    if !value.is_empty() && !f.pull_secrets.contains(&value) {
                                        f.pull_secrets.push(value);
                                    }
                                }
                            }
                        });
                    }),
                ));
            }
            wrap = wrap.child(div().absolute().top(gpui::relative(1.)).left_0().child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(div().pt(px(4.)).child(menu))).with_priority(3)));
        }
        wrap.into_any_element()
    }
}

// ── pieces ──────────────────────────────────────────────────────────────────

fn description(text: &'static str) -> gpui::Div {
    sans(13.).text_color(t::fg2()).line_height(px(19.)).child(text)
}

fn description_owned(text: String) -> gpui::Div {
    sans(13.).text_color(t::fg2()).line_height(px(19.)).child(text)
}

fn cap(text: &'static str) -> gpui::Div {
    sans(10.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child(text.to_uppercase())
}

fn outline_button(id: SharedString, ic: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    sans(12.)
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .px(px(10.))
        .rounded(px(6.))
        .border_1()
        .border_color(t::border_strong())
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x0d)))
        .child(icon(ic, 12., t::fg()))
        .child(label)
}

/// DialogFooter: Cancel (outline) then the primary action.
fn footer(cx: &mut Context<DeploymentDialogs>, label: String, enabled: bool) -> gpui::Div {
    let cancel = sans(13.)
        .id("dep-dlg-cancel")
        .flex()
        .items_center()
        .h(px(32.))
        .px(px(12.))
        .rounded(px(6.))
        .border_1()
        .border_color(t::border_strong())
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x0d)))
        .child("Cancel")
        .on_click(cx.listener(|this, _, _, cx| this.close(cx)));
    let primary = sans(13.)
        .id("dep-dlg-submit")
        .flex()
        .items_center()
        .h(px(32.))
        .px(px(12.))
        .rounded(px(6.))
        .font_weight(FontWeight::MEDIUM)
        .bg(if enabled { t::accent() } else { t::accent().alpha(0.4) })
        .text_color(t::inverse())
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.opacity(0.9)))
        .child(label)
        .when(enabled, |d| d.on_click(cx.listener(|this, _, _, cx| this.submit(cx))));
    div().flex().justify_end().gap(px(8.)).px(px(24.)).py(px(16.)).border_t_1().border_color(t::white_a(0x12)).child(cancel).child(primary)
}

/// The shadcn Dialog shell: backdrop, header with title and close, body, footer.
fn frame(id: &'static str, width: f32, title: String, body: AnyElement, footer: gpui::Div, cx: &mut Context<DeploymentDialogs>) -> AnyElement {
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .px(px(18.))
        .py(px(14.))
        .border_b_1()
        .border_color(t::white_a(0x12))
        .child(sans(16.).font_weight(FontWeight::MEDIUM).truncate().child(title))
        .child(ui::icon_button("dep-dlg-close", "x", 28., t::fg3()).on_click(cx.listener(|this, _, _, cx| this.close(cx))));
    div()
        .id(SharedString::from(format!("{id}-backdrop")))
        .absolute()
        .inset_0()
        .occlude()
        .bg(crate::theme::black_a(0x66))
        .flex()
        .justify_center()
        .items_start()
        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close(cx)))
        .child(
            div()
                .id(id)
                .mt(gpui::relative(0.08))
                .w(px(width))
                .max_w(gpui::relative(0.94))
                .rounded(px(15.6))
                .bg(t::elevated())
                .border_1()
                .border_color(t::white_a(0x1a))
                .shadow(crate::theme::popover_shadow())
                .flex()
                .flex_col()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(header)
                .child(div().px(px(24.)).pt(px(24.)).pb(px(28.)).child(body))
                .child(footer),
        )
        .into_any_element()
}

/// ReplicaBar: ready (green), failing (red) and starting (accent) segments
/// over the track. `w` None fills the width.
pub fn replica_bar(ready: i64, failing: i64, starting: i64, desired: i64, w: f32, h: f32) -> gpui::Div {
    let total = desired.max(ready + failing + starting).max(1) as f32;
    let seg = |n: i64, c| div().h_full().w(gpui::relative(n.min(total as i64).max(0) as f32 / total)).bg(c);
    let bar = div().flex().flex_none().h(px(h)).rounded_full().overflow_hidden().bg(t::border());
    let bar = if w > 0. { bar.w(px(w)) } else { bar.w_full() };
    bar.child(seg(ready, t::ok())).child(seg(failing, t::bad())).child(seg(starting, t::accent()))
}

/// The row's GitOps badge (code-branch) for a linked Deployment.
pub fn row_badge(store: &Store, id: &RowId) -> Option<AnyElement> {
    if id.0 != "deployments" {
        return None;
    }
    let d = store.deployments.get(&id.1)?;
    crate::gitops::linked_source(&d.annotations)?;
    Some(icon("git-branch", 12., t::fg2()).into_any_element())
}
