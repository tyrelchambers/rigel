//! Accounts page: port of AccountsPanel.tsx (registry pull credentials) with
//! its Source control card (GitHubConnectionCard.tsx).
//!
//! The list is derived live from the secrets watch (`crate::accounts`). Only
//! the default marker is local state, kept per context. Creating an account
//! and connecting GitHub go through the confirm sheet as applyManifest, with
//! the credential masked on the sheet; disconnecting is a confirmed
//! `kubectl delete secret`. "Remove" only drops the default marker, as in
//! Electron: the Secret stays in the cluster.

use std::collections::HashMap;

use gpui::{AnyElement, Context, Entity, FontWeight, MouseButton, SharedString, Subscription, div, prelude::*, px};

use crate::accounts::{self as logic, AccountForm, AddMode, RegistryAccount};
use crate::actions::{self, Action};
use crate::input::{InputEvent, TextInput};
use crate::store::Store;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

/// The app handles every page's events in one place (`app/pages.rs`).
pub type AccountsEvent = crate::app::PageEvent;

struct AddSheet {
    mode: AddMode,
    registry: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    secret_name: Entity<TextInput>,
    namespace: Entity<TextInput>,
    make_default: bool,
    submitted: bool,
    busy: bool,
    server_error: Option<String>,
    show_preview: bool,
    preview: crate::code_editor::CodeEditor,
    _subs: Vec<Subscription>,
}

impl AddSheet {
    fn form(&self, cx: &gpui::App) -> AccountForm {
        let v = |e: &Entity<TextInput>| e.read(cx).text().to_string();
        AccountForm {
            mode: self.mode,
            registry: v(&self.registry),
            username: v(&self.username),
            password: v(&self.password),
            secret_name: v(&self.secret_name),
            namespace: v(&self.namespace),
            make_default: self.make_default,
        }
    }
}

/// An add that went to the confirm sheet: resolved when the Secret shows up.
struct PendingAdd {
    context: String,
    id: String,
    make_default: bool,
    existing: usize,
}

pub struct Accounts {
    /// context -> default account id (local display state).
    defaults: HashMap<String, String>,
    add: Option<AddSheet>,
    pending_delete: Option<RegistryAccount>,
    pending_add: Option<PendingAdd>,
    gh_token: Entity<TextInput>,
    gh_busy: bool,
    gh_error: Option<String>,
    // From the last render, for handlers.
    context: String,
    demo: bool,
    ns: Option<String>,
    count: usize,
    _subs: Vec<Subscription>,
}

impl gpui::EventEmitter<AccountsEvent> for Accounts {}

fn state_namespace() -> String {
    std::env::var("HELMSMAN_NAMESPACE").unwrap_or_else(|_| "default".into())
}

fn kubectl_argv(context: &str, args: Vec<String>) -> Vec<String> {
    let mut v = vec!["kubectl".to_string()];
    if !context.is_empty() {
        v.extend(["--context".to_string(), context.to_string()]);
    }
    v.extend(args);
    v
}

impl Accounts {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let gh_token = cx.new(|cx| {
            let mut i = TextInput::new("ghp_…", cx);
            i.set_masked(true);
            i
        });
        let subs = vec![cx.subscribe(&gh_token, |this: &mut Self, _, ev: &InputEvent, cx| match ev {
            InputEvent::Submit => this.connect_github(cx),
            _ => cx.notify(),
        })];
        Accounts {
            defaults: HashMap::new(),
            add: None,
            pending_delete: None,
            pending_add: None,
            gh_token,
            gh_busy: false,
            gh_error: None,
            context: String::new(),
            demo: false,
            ns: None,
            count: 0,
            _subs: subs,
        }
    }

    pub fn has_overlay(&self) -> bool {
        self.add.is_some() || self.pending_delete.is_some()
    }

    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.pending_delete.take().is_none() && !self.add.as_ref().is_some_and(|a| a.busy) {
            self.add = None;
        }
        cx.notify();
    }

    fn default_id(&self) -> Option<&str> {
        self.defaults.get(&self.context).map(String::as_str)
    }

    fn set_default(&mut self, id: Option<String>) {
        match id {
            Some(id) => self.defaults.insert(self.context.clone(), id),
            None => self.defaults.remove(&self.context),
        };
    }

    // ── add sheet ──────────────────────────────────────────────────────────

    fn open_add(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let seed = logic::empty_form();
        // Seed the namespace from the namespace filter ("All" keeps the default).
        let ns = self.ns.clone().unwrap_or(seed.namespace.clone());
        let mut subs = Vec::new();
        let mut mk = |placeholder: &str, value: &str, masked: bool, cx: &mut Context<Self>| {
            let e = cx.new(|cx| {
                let mut i = TextInput::new(placeholder.to_string(), cx);
                i.set_masked(masked);
                i.set_text(value.to_string(), cx);
                i
            });
            subs.push(cx.subscribe(&e, |this: &mut Self, _, ev: &InputEvent, cx| match ev {
                InputEvent::Submit => this.submit(cx),
                InputEvent::Cancel => {
                    if !this.add.as_ref().is_some_and(|a| a.busy) {
                        this.add = None;
                    }
                    cx.notify();
                }
                _ => cx.notify(),
            }));
            e
        };
        let registry = mk("docker.io", &seed.registry, false, cx);
        let username = mk("", "", false, cx);
        let password = mk("••••••••", "", true, cx);
        let secret_name = mk("rigel-dockerhub", &seed.secret_name, false, cx);
        let namespace = mk("default", &ns, false, cx);
        window.focus(&gpui::Focusable::focus_handle(username.read(cx), cx), cx);
        self.add = Some(AddSheet {
            mode: AddMode::Create,
            registry,
            username,
            password,
            secret_name,
            namespace,
            make_default: false,
            submitted: false,
            busy: false,
            server_error: None,
            show_preview: false,
            preview: crate::code_editor::CodeEditor::yaml("", window, cx),
            _subs: subs,
        });
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.add.as_mut() else { return };
        if sheet.busy {
            return;
        }
        sheet.submitted = true;
        sheet.server_error = None;
        let form = sheet.form(cx);
        if !logic::is_form_valid(&form) {
            cx.notify();
            return;
        }
        let id = logic::account_id(form.secret_name.trim(), form.namespace.trim());
        match form.mode {
            AddMode::Create => {
                let action = Action {
                    label: Some(format!("Create registry account {}", form.secret_name.trim())),
                    manifest: Some(logic::apply_yaml(&form)),
                    manifest_preview: Some(logic::preview_yaml(&form)),
                    ..Action::new("applyManifest")
                };
                self.pending_add = Some(PendingAdd { context: self.context.clone(), id, make_default: form.make_default, existing: self.count });
                self.add = None;
                cx.emit(AccountsEvent::Confirm(action));
            }
            AddMode::Reference => {
                if self.demo {
                    sheet.server_error = Some("Verifying a Secret needs a real cluster (this is the demo).".into());
                    cx.notify();
                    return;
                }
                // Read-only check that the Secret exists: no confirm needed.
                sheet.busy = true;
                let argv = kubectl_argv(&self.context, logic::verify_args(&form));
                let task = cx.background_spawn(async move { actions::execute(&argv, None) });
                cx.spawn(async move |this, cx| {
                    let r = task.await;
                    let _ = this.update(cx, |this, cx| {
                        let Some(sheet) = this.add.as_mut() else { return };
                        sheet.busy = false;
                        if r.ok {
                            let next = logic::default_id_after_add(this.default_id(), &id, form.make_default, this.count);
                            this.set_default(next);
                            this.add = None;
                        } else {
                            let msg = r.output.trim();
                            sheet.server_error = Some(if msg.is_empty() {
                                format!("Secret \"{}\" not found in {}", form.secret_name.trim(), form.namespace.trim())
                            } else {
                                msg.to_string()
                            });
                        }
                        cx.notify();
                    });
                })
                .detach();
                cx.notify();
            }
        }
    }

    // ── GitHub ─────────────────────────────────────────────────────────────

    fn connect_github(&mut self, cx: &mut Context<Self>) {
        let token = self.gh_token.read(cx).text().to_string();
        if token.is_empty() || self.gh_busy {
            return;
        }
        self.gh_busy = true;
        self.gh_error = None;
        cx.notify();
        // Validate against GET /user; the token goes to curl on stdin, never argv.
        let tok = token.clone();
        let task = cx.background_spawn(async move {
            let argv: Vec<String> =
                ["curl", "-sS", "-H", "@-", "-w", "\n%{http_code}", "https://api.github.com/user"].iter().map(|s| s.to_string()).collect();
            let headers = format!(
                "Authorization: Bearer {tok}\nAccept: application/vnd.github+json\nUser-Agent: rigel\nX-GitHub-Api-Version: 2022-11-28\n"
            );
            let r = actions::execute(&argv, Some(&headers));
            if r.ok { logic::parse_github_user(&r.output) } else { Err(r.output.trim().to_string()) }
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                this.gh_busy = false;
                match res {
                    Ok(login) => {
                        let ns = state_namespace();
                        let action = Action {
                            label: Some(format!("Connect GitHub as {login}")),
                            manifest: Some(logic::github_secret_apply(&ns, &token, &login)),
                            manifest_preview: Some(logic::github_secret_preview(&ns, &login)),
                            ..Action::new("applyManifest")
                        };
                        this.gh_token.update(cx, |i, cx| i.set_text("", cx));
                        cx.emit(AccountsEvent::Confirm(action));
                    }
                    Err(e) => this.gh_error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn disconnect_action() -> Action {
        Action {
            label: Some("Disconnect GitHub".into()),
            args: Some(
                ["delete", "secret", logic::GITHUB_SECRET, "-n", &state_namespace(), "--ignore-not-found"].iter().map(|s| s.to_string()).collect(),
            ),
            destructive: Some(true),
            ..Action::new("command")
        }
    }

    // ── page ───────────────────────────────────────────────────────────────

    pub fn render_page(
        &mut self,
        store: &Store,
        ns: Option<String>,
        context: String,
        demo: bool,
        header: gpui::Div,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.context = context;
        self.demo = demo;
        self.ns = ns.clone();
        let secrets = store.of("secrets");
        let visible = secrets.values().filter(|s| ns.as_deref().is_none_or(|n| s["metadata"]["namespace"].as_str() == Some(n)));
        let mut accounts = logic::accounts_from_secrets(visible, self.default_id());
        if let Some(p) = self.pending_add.as_ref().filter(|p| p.context == self.context) {
            if accounts.iter().any(|a| a.id == p.id) {
                let next = logic::default_id_after_add(self.default_id(), &p.id, p.make_default, p.existing);
                self.pending_add = None;
                self.set_default(next);
                accounts = accounts.into_iter().map(|mut a| {
                    a.is_default = Some(a.id.as_str()) == self.default_id();
                    a
                }).collect();
            }
        }
        self.count = accounts.len();
        let status = store.status.get("secrets").map(String::as_str);
        let loading = !demo && status.is_none();
        let error = status.filter(|s| *s != "live").map(str::to_string);
        let github = logic::github_status(secrets.get(&(state_namespace(), logic::GITHUB_SECRET.to_string())));

        let header = header
            .when(loading, |d| d.child(sans(11.).text_color(t::fg3()).child("loading")))
            .child(div().flex_1())
            .child(primary("acc-add", "Add account", true).on_click(cx.listener(|this, _, window, cx| this.open_add(window, cx))));

        let mut body = div()
            .id("accounts-body")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .px(px(20.))
            .pb(px(20.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(sans(12.).text_color(t::fg2()).child("Registry pull credentials for catalog installs (Docker Hub, ghcr.io, quay.io)."))
            .child(div().flex().flex_col().gap(px(6.)).child(ui::section_title("Source control")).child(self.render_github(github, cx)));
        if let Some(e) = error {
            body = body.child(error_box(e));
        }
        if !loading && accounts.is_empty() {
            body = body.child(
                sans(13.)
                    .px(px(16.))
                    .py(px(32.))
                    .rounded(px(6.))
                    .border_1()
                    .border_dashed()
                    .border_color(t::border_strong())
                    .text_center()
                    .text_color(t::fg2())
                    .child(logic::EMPTY_STATE_MESSAGE),
            );
        } else {
            body = body.child(div().flex().flex_col().gap(px(8.)).children(accounts.into_iter().enumerate().map(|(i, a)| self.render_row(i, a, cx))));
        }

        let mut page = div().relative().flex().flex_col().size_full().child(header).child(body);
        if let Some(sheet) = self.add.as_ref() {
            let content = self.render_add(sheet, window, cx);
            page = page.child(modal("acc-add-sheet", 520., content, cx));
        }
        if let Some(a) = self.pending_delete.clone() {
            page = page.child(modal("acc-del-sheet", 520., self.render_delete(&a, cx), cx));
        }
        page.into_any_element()
    }

    fn render_github(&self, (connected, login): (bool, Option<String>), cx: &mut Context<Self>) -> AnyElement {
        let card = || div().flex().flex_col().gap(px(8.)).px(px(12.)).py(px(10.)).rounded(px(6.)).border_1().border_color(t::border()).bg(t::sunken());
        if connected {
            return card()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(icon("git-branch", 18., t::accent()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.))
                        .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child("GitHub"))
                        .child(
                            div()
                                .flex()
                                .gap(px(4.))
                                .child(sans(12.).text_color(t::fg2()).child("Connected as"))
                                .child(mono(12.).text_color(t::fg2()).truncate().child(login.unwrap_or_else(|| "—".into()))),
                        ),
                )
                .child(div().flex_1())
                .child(ui::button("gh-disconnect", None, "Disconnect").on_click(cx.listener(|_, _, _, cx| cx.emit(AccountsEvent::Confirm(Self::disconnect_action())))))
                .into_any_element();
        }
        let has_token = !self.gh_token.read(cx).text().is_empty();
        let enabled = has_token && !self.gh_busy;
        card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("git-branch", 18., t::accent()))
                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child("GitHub"))
                    .child(sans(12.).text_color(t::fg2()).child("connect to deploy from your repos (GitOps)")),
            )
            .child(
                div().flex().child(
                    sans(12.)
                        .id("gh-token-link")
                        .text_color(t::accent())
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .child("Create a personal access token (classic, “repo” scope)")
                        .on_click(|_, _, cx| cx.open_url(logic::GITHUB_TOKEN_URL)),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(input_box(&self.gh_token, true, true, cx).flex_1())
                    .child(primary("gh-connect", if self.gh_busy { "Connecting…" } else { "Connect" }, enabled).on_click(cx.listener(|this, _, _, cx| this.connect_github(cx)))),
            )
            .children(self.gh_error.clone().map(|e| sans(12.).text_color(t::bad()).child(e)))
            .into_any_element()
    }

    fn render_row(&self, i: usize, a: RegistryAccount, cx: &mut Context<Self>) -> AnyElement {
        let user = if a.username.is_empty() { "—".to_string() } else { a.username.clone() };
        let (id, is_default) = (a.id.clone(), a.is_default);
        let del = a.clone();
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border())
            .bg(t::sunken())
            .child(icon("box", 18., t::accent()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(mono(13.).font_weight(FontWeight::BOLD).child(a.registry.clone()))
                            .when(a.is_default, |d| {
                                d.child(
                                    sans(11.)
                                        .font_weight(FontWeight::MEDIUM)
                                        .px(px(8.))
                                        .py(px(1.))
                                        .rounded_full()
                                        .bg(t::accent_dim())
                                        .text_color(t::accent())
                                        .child("default"),
                                )
                            })
                            .when(!a.managed, |d| d.child(sans(11.).text_color(t::fg3()).child("referenced"))),
                    )
                    .child(mono(11.).truncate().text_color(t::fg2()).child(format!("{user} · {} · {}", a.secret_name, a.source_namespace))),
            )
            .child(div().flex_1())
            .when(!is_default, |d| {
                d.child(ui::button(("acc-default", i), Some("star"), "Set default").on_click(cx.listener(move |this, _, _, cx| {
                    let next = logic::set_default_id(this.default_id(), &id);
                    this.set_default(next);
                    cx.notify();
                })))
            })
            .child(ui::icon_button(("acc-remove", i), "trash-2", 28., t::bad()).on_click(cx.listener(move |this, _, _, cx| {
                this.pending_delete = Some(del.clone());
                cx.notify();
            })))
            .into_any_element()
    }

    fn render_add(&self, s: &AddSheet, _window: &mut gpui::Window, cx: &mut Context<Self>) -> gpui::Div {
        let form = s.form(cx);
        let errors = logic::validate_form(&form);
        let err = |e: Option<&'static str>| if s.submitted { e } else { None };
        let create = s.mode == AddMode::Create;

        let mut tabs = div().flex().items_center().gap(px(2.)).p(px(3.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for (i, (mode, label)) in [(AddMode::Create, "Create"), (AddMode::Reference, "Reference existing")].into_iter().enumerate() {
            let active = mode == s.mode;
            tabs = tabs.child(
                sans(12.)
                    .id(("acc-mode", i))
                    .flex_1()
                    .flex()
                    .justify_center()
                    .items_center()
                    .h(px(28.))
                    .rounded(px(4.8))
                    .cursor_pointer()
                    .when(active, |d| d.bg(t::elevated()))
                    .text_color(if active { t::fg() } else { t::fg2() })
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(s) = this.add.as_mut() {
                            s.mode = mode;
                        }
                        cx.notify();
                    })),
            );
        }

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(20.))
            .child(sans(12.).text_color(t::fg2()).child("Store registry pull credentials as a cluster Secret so installs pull authenticated."))
            .child(tabs)
            .child(field("Registry", false, &s.registry, false, err(errors.registry), cx))
            .child(field("Username", !create, &s.username, false, err(errors.username), cx));
        if create {
            body = body.child(field("Access token", false, &s.password, true, err(errors.password), cx));
        }
        body = body
            .child(field("Secret name", false, &s.secret_name, false, err(errors.secret_name), cx))
            .child(field("Namespace", false, &s.namespace, false, err(errors.namespace), cx))
            .child(
                div()
                    .id("acc-make-default")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .child(checkbox(s.make_default))
                    .child(sans(13.).child("Use as the default for installs"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(s) = this.add.as_mut() {
                            s.make_default = !s.make_default;
                        }
                        cx.notify();
                    })),
            );
        if create {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div().flex().child(
                            sans(12.)
                                .id("acc-preview")
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t::accent())
                                .cursor_pointer()
                                .hover(|d| d.underline())
                                .child(icon("file-code", 13., t::accent()))
                                .child(if s.show_preview { "Hide YAML" } else { "Preview YAML" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(s) = this.add.as_mut() {
                                        s.show_preview = !s.show_preview;
                                    }
                                    cx.notify();
                                })),
                        ),
                    )
                    .when(s.show_preview, |d| {
                        d.child(
                            div()
                                .h(px(240.))
                                .overflow_hidden()
                                .rounded(px(6.))
                                .bg(t::sunken())
                                .border_1()
                                .border_color(t::border())
                                .child({
                                    s.preview.show(&logic::preview_yaml(&form), cx);
                                    s.preview.preview().h_full()
                                }),
                        )
                    }),
            );
        }
        if let Some(e) = s.server_error.clone() {
            body = body.child(error_box(e));
        }
        let busy = s.busy;
        let go_label = if busy { "Applying…" } else if create { "Create & apply" } else { "Add reference" };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(20.))
                    .pt(px(18.))
                    .child(sans(16.).font_weight(FontWeight::BOLD).child("Add account")),
            )
            .child(body)
            .child(
                footer()
                    .child(ui::button("acc-cancel", None, "Cancel").when(busy, |b| b.opacity(0.5)).on_click(cx.listener(|this, _, _, cx| {
                        if !this.add.as_ref().is_some_and(|a| a.busy) {
                            this.add = None;
                        }
                        cx.notify();
                    })))
                    .child(primary("acc-submit", go_label, !busy).on_click(cx.listener(|this, _, _, cx| this.submit(cx)))),
            )
    }

    fn render_delete(&self, a: &RegistryAccount, cx: &mut Context<Self>) -> gpui::Div {
        let who = if a.username.is_empty() { a.registry.clone() } else { format!("{} · {}", a.registry, a.username) };
        let id = a.id.clone();
        div()
            .flex()
            .flex_col()
            .child(div().px(px(20.)).pt(px(18.)).child(sans(16.).font_weight(FontWeight::BOLD).child("Remove account?")))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .p(px(20.))
                    .child(mono(12.).text_color(t::fg2()).child(who))
                    .child(sans(13.).text_color(t::fg2()).child(
                        "This removes the account from Rigel's list. The Secret will remain in the cluster (use the Secrets panel to delete it if needed).",
                    )),
            )
            .child(
                footer()
                    .child(ui::button("acc-del-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                        this.pending_delete = None;
                        cx.notify();
                    })))
                    .child(
                        primary("acc-del-go", "Remove", true).bg(t::bad()).text_color(t::fg()).on_click(cx.listener(move |this, _, _, cx| {
                            // Metadata only: release the default marker; no kubectl.
                            let next = logic::default_id_after_delete(this.default_id(), &id);
                            this.set_default(next);
                            this.pending_delete = None;
                            cx.notify();
                        })),
                    ),
            )
    }
}

// ── pieces ─────────────────────────────────────────────────────────────────

fn primary(id: &'static str, label: &'static str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    sans(12.8)
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(px(30.))
        .px(px(14.))
        .rounded(px(4.8))
        .bg(if enabled { t::accent() } else { t::white_a(0x0d) })
        .text_color(if enabled { t::inverse() } else { t::fg3() })
        .font_weight(FontWeight::SEMIBOLD)
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.opacity(0.9)))
        .child(label)
}

fn footer() -> gpui::Div {
    div().flex().justify_end().gap(px(8.)).px(px(20.)).py(px(12.)).border_t_1().border_color(t::border())
}

fn error_box(msg: String) -> gpui::Div {
    mono(12.).rounded(px(6.)).bg(t::bad().alpha(0.1)).text_color(t::bad()).px(px(12.)).py(px(8.)).child(msg)
}

fn checkbox(on: bool) -> gpui::Div {
    div()
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.6))
        .border_1()
        .border_color(if on { t::accent() } else { t::border_strong() })
        .when(on, |d| d.bg(t::accent()).child(icon("check", 11., t::inverse())))
}

fn input_box(e: &Entity<TextInput>, mono_font: bool, ok: bool, cx: &gpui::App) -> gpui::Div {
    div()
        // The box takes the field's focus, so it can show it: an accent border
        // while you're typing in it.
        .track_focus(&gpui::Focusable::focus_handle(e.read(cx), cx))
        .in_focus(|s| s.border_color(t::accent()))
        .flex()
        .items_center()
        .min_h(px(32.))
        .px(px(10.))
        .rounded(px(6.))
        .bg(t::input_bg())
        .border_1()
        .border_color(if ok { t::border_strong() } else { t::bad() })
        .font_family(if mono_font { t::MONO } else { t::SANS })
        .text_size(px(12.5))
        .line_height(px(18.))
        .cursor_text()
        .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(e.clone()))
}

fn field(label: &'static str, optional: bool, e: &Entity<TextInput>, _masked: bool, err: Option<&'static str>, cx: &gpui::App) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(
            div()
                .flex()
                .gap(px(4.))
                .child(sans(11.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(label))
                .when(optional, |d| d.child(sans(11.).text_color(t::fg3()).child("(optional)"))),
        )
        .child(input_box(e, true, err.is_none(), cx))
        .children(err.map(|m| sans(11.).text_color(t::bad()).child(m)))
}

fn modal(id: &'static str, width: f32, content: gpui::Div, cx: &mut Context<Accounts>) -> AnyElement {
    div()
        .id(SharedString::from(format!("{id}-backdrop")))
        .absolute()
        .inset_0()
        .bg(crate::theme::black_a(0x99))
        .flex()
        .justify_center()
        .items_start()
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                if this.pending_delete.take().is_none() && !this.add.as_ref().is_some_and(|a| a.busy) {
                    this.add = None;
                }
                cx.notify();
            }),
        )
        .child(
            div()
                .id(id)
                .mt(px(60.))
                .w(px(width))
                .max_w(gpui::relative(0.94))
                .rounded(px(10.8))
                .bg(t::elevated())
                .border_1()
                .border_color(t::border_strong())
                .shadow(crate::theme::popover_shadow())
                .flex()
                .flex_col()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(content),
        )
        .into_any_element()
}
