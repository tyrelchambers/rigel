//! The Assistant page's forms: the install wizard (InstallView.tsx) and the
//! Agents tab (AssistantConfigSection, RolePicker, CredentialsManager,
//! CredentialSourceDialog, LimitsForm). State lives on `AssistantPage`.

use std::rc::Rc;

use gpui::{AnyElement, Context, Entity, Focusable, FontWeight, MouseButton, div, prelude::*, px};

use crate::actions::Action;
use crate::assistant_model::{self as m, Role};
use crate::assistant_page::{AssistantEvent, AssistantPage, Derived, Menu, Slot, SourceDialog, card, command, eid, primary_button};
use crate::input::TextInput;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

pub const PROVIDERS: [&str; 4] = ["claude", "codex", "gemini", "opencode"];

/// Every credential id a provider can authenticate with (primary first).
fn keys_for(id: &str) -> &'static [&'static str] {
    match id {
        "claude" => &["claudeToken", "anthropicApiKey"],
        "codex" => &["codexApiKey", "codexAuthContent"],
        "gemini" => &["geminiApiKey"],
        _ => &["opencodeApiKey", "opencodeAuthContent"],
    }
}

/// One way to authenticate a provider (providerMeta.ts PROVIDER_AUTH).
pub struct Method {
    pub subscription: bool,
    pub title: &'static str,
    pub key: &'static str,
    pub placeholder: &'static str,
    pub multiline: bool,
    pub recommended: bool,
    pub steps: &'static [&'static str],
    pub command: Option<&'static str>,
    pub link: Option<(&'static str, &'static str)>,
    pub note: Option<&'static str>,
}

const PASTE: &str = "Paste it into the field here, then Save.";

pub fn methods(id: &str) -> &'static [Method] {
    const CLAUDE: [Method; 2] = [
        Method {
            subscription: true,
            title: "Use your subscription",
            key: "claudeToken",
            placeholder: "Paste your setup token…",
            multiline: false,
            recommended: true,
            steps: &["On your computer, run this in a terminal:", "Copy the token it prints, paste it into the field here, then Save."],
            command: Some("claude setup-token"),
            link: None,
            note: Some("The token lasts about a year. Re-run the command when it expires."),
        },
        Method {
            subscription: false,
            title: "Use an API key",
            key: "anthropicApiKey",
            placeholder: "sk-ant-…",
            multiline: false,
            recommended: false,
            steps: &["Open the Anthropic Console and create an API key.", PASTE],
            command: None,
            link: Some(("console.anthropic.com", "https://console.anthropic.com/settings/keys")),
            note: None,
        },
    ];
    const CODEX: [Method; 2] = [
        Method {
            subscription: true,
            title: "Use your subscription",
            key: "codexAuthContent",
            placeholder: "Paste your ~/.codex/auth.json contents…",
            multiline: true,
            recommended: true,
            steps: &[
                "On your computer, sign in (use `codex login` if you have a browser, or the command above on a headless box):",
                "Copy the contents of ~/.codex/auth.json, paste them into the field here, then Save.",
            ],
            command: Some("codex login --device-auth"),
            link: None,
            note: Some("Reuses your ChatGPT plan instead of per-token API billing. Re-paste if the token ever goes stale."),
        },
        Method {
            subscription: false,
            title: "Use an API key",
            key: "codexApiKey",
            placeholder: "sk-…",
            multiline: false,
            recommended: false,
            steps: &["Open the OpenAI Platform and create an API key.", PASTE],
            command: None,
            link: Some(("platform.openai.com", "https://platform.openai.com/api-keys")),
            note: Some("Billed per token at API rates, separate from your ChatGPT plan."),
        },
    ];
    const GEMINI: [Method; 1] = [Method {
        subscription: false,
        title: "Use an API key",
        key: "geminiApiKey",
        placeholder: "AIza…",
        multiline: false,
        recommended: false,
        steps: &["Open Google AI Studio and create an API key.", PASTE],
        command: None,
        link: Some(("aistudio.google.com", "https://aistudio.google.com/apikey")),
        note: Some("Gemini's consumer subscription can't run headless, so the in-cluster assistant uses an API key."),
    }];
    const OPENCODE: [Method; 2] = [
        Method {
            subscription: true,
            title: "Use your subscription",
            key: "opencodeAuthContent",
            placeholder: "Paste your auth file contents…",
            multiline: true,
            recommended: true,
            steps: &["On your computer, run this and sign in to your provider:", "Paste the contents of your OpenCode auth file into the field here, then Save."],
            command: Some("opencode auth login"),
            link: None,
            note: Some("Reuses the subscription you already pay for."),
        },
        Method {
            subscription: false,
            title: "Use an API key",
            key: "opencodeApiKey",
            placeholder: "API key",
            multiline: false,
            recommended: false,
            steps: &["Create an API key with your OpenCode provider.", PASTE],
            command: None,
            link: Some(("opencode.ai/docs", "https://opencode.ai/docs/")),
            note: None,
        },
    ];
    match id {
        "claude" => &CLAUDE,
        "codex" => &CODEX,
        "gemini" => &GEMINI,
        _ => &OPENCODE,
    }
}

fn auth_summary(id: &str) -> &'static str {
    let ms = methods(id);
    match (ms.iter().any(|m| m.subscription), ms.iter().any(|m| !m.subscription)) {
        (true, true) => "Subscription or API key",
        (true, false) => "Subscription",
        _ => "API key",
    }
}

fn provider_label(id: &str) -> &'static str {
    crate::assistant::agents::get_agent(id).map_or("", |a| a.label)
}

fn effort_name(e: &str) -> String {
    match e {
        "xhigh" => "Extra high".into(),
        "max" => "Max".into(),
        e => {
            let mut c = e.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// Small letter tile in place of the web app's agent glyphs.
fn glyph(id: &str, size: f32) -> gpui::Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded(px(4.8))
        .bg(t::white_a(0x14))
        .flex()
        .items_center()
        .justify_center()
        .child(sans(size * 0.6).font_weight(FontWeight::BOLD).text_color(t::fg2()).child(id[..1].to_uppercase()))
}

pub(crate) fn input_box(e: &Entity<TextInput>, mono_font: bool, cx: &gpui::App) -> gpui::Div {
    div()
        // The box takes the field's focus, so it can show it: an accent border
        // while you're typing in it.
        .track_focus(&gpui::Focusable::focus_handle(e.read(cx), cx))
        .in_focus(|s| s.border_color(t::accent()))
        .flex()
        .flex_1()
        .min_w(px(0.))
        .items_center()
        .min_h(px(32.))
        .px(px(8.))
        .py(px(4.))
        .rounded(px(6.))
        .bg(t::input_bg())
        .border_1()
        .border_color(t::border_strong())
        .font_family(if mono_font { t::MONO } else { t::SANS })
        .text_size(px(13.))
        .line_height(px(18.))
        .cursor_text()
        .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(e.clone()))
}

fn field(label: &'static str, label_w: f32, body: impl IntoElement) -> gpui::Div {
    div().flex().items_center().gap(px(8.)).child(sans(13.).w(px(label_w)).flex_none().text_color(t::fg3()).child(label)).child(body)
}

pub(crate) fn trigger(id: gpui::ElementId, text: String, mono_font: bool, enabled: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_1()
        .min_w(px(0.))
        .items_center()
        .justify_between()
        .gap(px(8.))
        .h(px(32.))
        .px(px(8.))
        .rounded(px(6.))
        .bg(t::sunken())
        .border_1()
        .border_color(t::border_strong())
        .when(enabled, |d| d.cursor_pointer())
        .child((if mono_font { mono(13.) } else { sans(13.) }).min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(if enabled { t::fg() } else { t::fg3() }).child(text))
        .child(icon("chevron-down", 16., t::accent()))
}

pub(crate) fn menu_item(id: gpui::ElementId, label: String, checked: Option<bool>, mono_font: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(12.))
        .py(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x0d)))
        .children(checked.map(|c| icon("check", 14., if c { t::accent() } else { t::transparent() })))
        .child((if mono_font { mono(13.) } else { sans(13.) }).when(checked == Some(true), |d| d.font_weight(FontWeight::SEMIBOLD)).child(label))
}

/// The segmented rail (components/ui/Tabs).
pub(crate) fn segmented(id: &str, items: Vec<(String, bool)>) -> (gpui::Div, Vec<gpui::Stateful<gpui::Div>>) {
    let rail = div().flex().flex_none().p(px(3.)).gap(px(2.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
    let tabs = items
        .into_iter()
        .enumerate()
        .map(|(i, (label, on))| {
            div()
                .id(eid(format!("{id}-{i}")))
                .flex()
                .items_center()
                .h(px(26.))
                .px(px(10.))
                .rounded(px(4.8))
                .cursor_pointer()
                .bg(if on { t::white_a(0x14) } else { t::transparent() })
                .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(if on { t::fg() } else { t::fg2() }).child(label))
        })
        .collect();
    (rail, tabs)
}

fn now_iso() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

impl AssistantPage {
    fn role(&self, slot: Slot, d: &Derived) -> Role {
        match slot {
            Slot::InstallWorker => self.install_worker.clone(),
            Slot::InstallSupervisor => self.install_supervisor.clone(),
            Slot::Worker => self.worker.clone().unwrap_or_else(|| m::roles(&d.config).0),
            Slot::Supervisor => self.supervisor.clone().unwrap_or_else(|| m::roles(&d.config).1),
        }
    }

    fn set_role(&mut self, slot: Slot, r: Role, cx: &mut Context<Self>) {
        match slot {
            Slot::InstallWorker => self.install_worker = r,
            Slot::InstallSupervisor => self.install_supervisor = r,
            Slot::Worker => self.worker = Some(r),
            Slot::Supervisor => self.supervisor = Some(r),
        }
        cx.notify();
    }

    /// RolePicker.tsx: provider, model and (when the provider has them) effort.
    fn role_picker(&mut self, slot: Slot, label: &'static str, description: &'static str, d: &Derived, cx: &mut Context<Self>) -> AnyElement {
        let mut r = self.role(slot, d);
        self.ensure_models(&r.provider, cx);
        let (models, efforts) = self.models.get(&r.provider).cloned().unwrap_or_default();
        // A provider switch resets the model to the new provider's first one.
        if r.model.is_empty()
            && let Some(first) = models.first()
        {
            r.model = first.clone();
            self.set_role(slot, r.clone(), cx);
        }
        let pmenu = Menu::Provider(slot);
        let mmenu = Menu::Model(slot);
        let provider = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .child(
                div()
                    .id(eid(format!("as-prov-{slot:?}")))
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(32.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border_strong())
                    .cursor_pointer()
                    .child(div().flex().items_center().gap(px(8.)).child(glyph(&r.provider, 16.)).child(sans(13.).child(provider_label(&r.provider))))
                    .child(icon("chevron-down", 16., t::accent()))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_menu(pmenu, cx))),
            )
            .when(self.menu == Some(pmenu), |el| {
                let cur_provider = r.provider.clone();
                let items = PROVIDERS
                    .iter()
                    .map(|id| {
                        let id = *id;
                        let cur_provider = cur_provider.clone();
                        div()
                            .id(eid(format!("as-prov-{slot:?}-{id}")))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(12.))
                            .py(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t::white_a(0x0d)))
                            .child(glyph(id, 16.))
                            .child(sans(13.).child(provider_label(id)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu = None;
                                if cur_provider != id {
                                    this.set_role(slot, Role { provider: id.into(), model: String::new(), effort: None }, cx);
                                }
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect();
                el.child(self.menu_list(pmenu, 240., items, cx))
            });
        let model_enabled = !models.is_empty();
        let model = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .child(trigger(eid(format!("as-model-{slot:?}")), if r.model.is_empty() { "Select a model".into() } else { r.model.clone() }, true, model_enabled).on_click(cx.listener(move |this, _, _, cx| {
                if model_enabled {
                    this.toggle_menu(mmenu, cx)
                }
            })))
            .when(self.menu == Some(mmenu), |el| {
                let cur = r.clone();
                let items = models
                    .iter()
                    .map(|mdl| {
                        let (mdl2, cur) = (mdl.clone(), cur.clone());
                        menu_item(eid(format!("as-model-{slot:?}-{mdl}")), mdl.clone(), None, true)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu = None;
                                this.set_role(slot, Role { model: mdl2.clone(), ..cur.clone() }, cx);
                            }))
                            .into_any_element()
                    })
                    .collect();
                el.child(self.menu_list(mmenu, 280., items, cx))
            });
        let mut c = card()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .gap(px(10.))
            .child(div().flex().flex_col().child(sans(13.).font_weight(FontWeight::SEMIBOLD).child(label)).child(sans(12.).text_color(t::fg3()).child(description)))
            .child(field("Provider", 80., provider))
            .child(field("Model", 80., model));
        if !efforts.is_empty() {
            let cur = r.effort.clone().unwrap_or_else(|| "high".into());
            let (rail, tabs) = segmented(&format!("as-eff-{slot:?}"), efforts.iter().map(|e| (effort_name(e), *e == cur)).collect());
            let mut rail = rail;
            for (tab, e) in tabs.into_iter().zip(efforts.iter().cloned()) {
                let base = r.clone();
                rail = rail.child(tab.on_click(cx.listener(move |this, _, _, cx| this.set_role(slot, Role { effort: Some(e.clone()), ..base.clone() }, cx))));
            }
            c = c.child(field("Reasoning", 80., rail));
        }
        c.into_any_element()
    }

    /// CredentialsManager.tsx. `install` stages values locally.
    fn credentials(&mut self, d: &Derived, install: bool, cx: &mut Context<Self>) -> AnyElement {
        let conflicts: Vec<String> = if install { Vec::new() } else { d.resolution.conflicts.clone() };
        let mut head = div().flex().items_start().gap(px(8.)).child(
            div().flex().flex_col().min_w(px(0.)).child(sans(13.).font_weight(FontWeight::SEMIBOLD).child("Credentials")).child(sans(12.).text_color(t::fg3()).child("Stored as a Kubernetes Secret in the cluster. Only providers a role uses need a key.")),
        );
        if !install && d.needs_reconcile {
            let ns = d.ns();
            let secrets = d.managed_secrets.clone();
            head = head.child(div().flex_1()).child(ui::button("as-reconcile", Some("wrench"), "Repair credential labels").on_click(cx.listener(move |_, _, _, cx| {
                let refs: Vec<&serde_json::Value> = secrets.iter().collect();
                let batch: Vec<Action> = m::reconcile_commands(&refs, &ns).into_iter().map(command).collect();
                cx.emit(AssistantEvent::Batch(batch));
            })));
        }
        let mut c = card().flex().flex_col().gap(px(8.)).child(head);
        for id in PROVIDERS {
            let ready = keys_for(id).iter().any(|k| if install { self.staged.get(*k).is_some_and(|v| !v.trim().is_empty()) } else { d.cred_ready(k) });
            let conflict = keys_for(id).iter().any(|k| conflicts.iter().any(|c| c == k));
            c = c.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .p(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::border())
                    .child(glyph(id, 18.))
                    .child(div().flex().flex_col().min_w(px(0.)).child(sans(13.).font_weight(FontWeight::MEDIUM).child(provider_label(id))).child(sans(12.).text_color(t::fg3()).child(auth_summary(id))))
                    .child(div().flex_1())
                    .child(ui::icon_button(eid(format!("as-help-{id}")), "info", 22., t::fg3()).on_click(cx.listener(move |this, _, _, cx| {
                        this.help = Some(id);
                        cx.notify();
                    })))
                    .when(conflict, |el| el.child(icon("triangle-alert", 16., t::warn())))
                    .child(mono(10.).font_weight(FontWeight::MEDIUM).px(px(6.)).py(px(2.)).rounded(px(3.6)).bg(if ready { t::ok().alpha(0.15) } else { t::white_a(0x0d) }).text_color(if ready { t::ok() } else { t::fg3() }).child(if ready { "Key ready" } else { "Not set" }))
                    .child(ui::button(eid(format!("as-src-{id}")), None, "Source").on_click(cx.listener(move |this, _, window, cx| {
                        this.source = Some(SourceDialog { provider: id, install, existing: false, method: 0, secret: String::new(), key: String::new() });
                        this.cred_value.update(cx, |i, cx| i.set_text("", cx));
                        this.cred_blob.update(cx, |i, cx| i.set_text("", cx));
                        let multi = methods(id)[0].multiline;
                        let fh = if multi { this.cred_blob.read(cx).focus_handle(cx) } else { this.cred_value.read(cx).focus_handle(cx) };
                        window.focus(&fh, cx);
                        cx.notify();
                    }))),
            );
        }
        c.into_any_element()
    }

    // ── install ─────────────────────────────────────────────────────────

    fn load_saved_token(&mut self, cx: &mut Context<Self>) {
        if self.demo || self.saved_token.as_ref().is_some_and(|(c, _)| *c == self.context) {
            return;
        }
        let ctx = self.context.clone();
        self.saved_token = Some((ctx.clone(), None));
        let task = cx.background_spawn({
            let ctx = ctx.clone();
            async move {
                let env = std::env::var("CLAUDE_CODE_OAUTH_TOKEN").ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
                env.or_else(|| {
                    let user = crate::assistant::agents::read_user_config((!ctx.is_empty()).then_some(ctx.as_str()));
                    user.data.get(crate::assistant::agents::CLAUDE_TOKEN_KEY).map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
                })
            }
        });
        cx.spawn(async move |this, cx| {
            let tok = task.await;
            let _ = this.update(cx, |p, cx| {
                if p.context == ctx {
                    p.saved_token = Some((ctx, tok));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn install_config(&self, d: &Derived, cx: &gpui::App) -> m::InstallConfig {
        let ns = self.install_ns.read(cx).text().trim().to_string();
        let mut c = m::InstallConfig {
            image: self.install_image.read(cx).text().trim().to_string(),
            install_namespace: ns,
            namespaces: self.monitored.join(","),
            worker_model: self.install_worker.model.clone(),
            supervisor_model: self.install_supervisor.model.clone(),
            worker: Some(self.install_worker.clone()),
            supervisor: Some(self.install_supervisor.clone()),
            ..Default::default()
        };
        // Reinstall keeps the operator's stored RBAC policy.
        if let Some(p) = d.config.get("rbacPolicy") {
            c.rbac_policy = Some(crate::rbac_policy::parse_policy(Some(p)));
        }
        c
    }

    fn install(&mut self, d: &Derived, cx: &mut Context<Self>) {
        let token = self.install_token.read(cx).text().trim().to_string();
        let saved = self.saved_token.as_ref().and_then(|(_, t)| t.clone());
        if token.is_empty() && saved.is_none() {
            return;
        }
        let config = self.install_config(d, cx);
        let mut creds = self.staged.clone();
        if let Some(t) = Some(token).filter(|t| !t.is_empty()).or(saved) {
            creds.insert("claudeToken".into(), t);
        }
        let has_any = creds.values().any(|v| !v.trim().is_empty());
        if let Err(e) = m::validate_install(&config.install_namespace, has_any, &config.image) {
            self.error = Some(e);
            cx.notify();
            return;
        }
        if d.foreign_deployment {
            self.error = Some(format!(
                "A Deployment named \"{}\" already exists in {} and isn't managed by Rigel. Remove it or install into a different namespace.",
                m::DEPLOYMENT_NAME,
                config.install_namespace
            ));
            cx.notify();
            return;
        }
        self.error = None;
        let issued = now_iso();
        let ns = config.install_namespace.clone();
        let mut notice = String::new();
        if !d.namespaces.contains(&ns) {
            notice.push_str(&format!("Namespace \"{ns}\" doesn't exist. It will be created and the assistant installed there.\n\n"));
        }
        notice.push_str("Secret values are hidden below; the real values go to kubectl on stdin only.");
        let a = Action {
            kind: "applyManifest".into(),
            label: Some("Install the assistant".into()),
            manifest: Some(m::install_stream(&config, &creds, &issued, false)),
            manifest_preview: Some(m::install_stream(&config, &creds, &issued, true)),
            notice: Some(notice),
            ..Default::default()
        };
        self.emit_confirm(a, cx);
    }

    pub fn render_install(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        self.load_saved_token(cx);
        let has_saved = self.saved_token.as_ref().is_some_and(|(_, t)| t.is_some());
        self.install_token.update(cx, |i, _| i.set_placeholder(if has_saved { "Paste a new token to replace (optional)" } else { "CLAUDE_CODE_OAUTH_TOKEN" }));
        let ns_text = self.install_ns.read(cx).text().trim().to_string();
        let ns_missing = !ns_text.is_empty() && !d.namespaces.contains(&ns_text);
        let title = |s: &'static str| sans(13.).font_weight(FontWeight::SEMIBOLD).child(s);
        let muted = |s: String| sans(13.).text_color(t::fg3()).child(s);

        let intro = card().child(title("Install the in-cluster assistant")).child(muted(
            "A pod that watches the cluster and auto-fixes safe issues while you're away. It is caged by RBAC: it can read everything except secrets, and only restart/scale/rollback workloads, delete crashlooping pods, and cordon nodes. It can never delete namespaces, PVCs, secrets, or change RBAC — those only ever appear here as suggestions for you to run.".into(),
        ).mt(px(4.)));

        let mut token = card().flex().flex_col().child(title("1. Subscription token"));
        token = if has_saved {
            token.child(muted("✓ Using the token you already saved. Paste a new one below only to replace it.".into()).mt(px(4.)))
        } else {
            token
                .child(muted("On a machine logged into your Claude plan, run:".into()).mt(px(4.)))
                .child(mono(13.).text_color(t::accent()).child("claude setup-token"))
                .child(muted("Paste the token below.".into()).mt(px(4.)))
        };
        token = token
            .child(div().flex().mt(px(8.)).child(input_box(&self.install_token, true, cx)))
            .child(sans(12.).mt(px(8.)).text_color(t::fg3()).child(format!("Stored as Secret {} in namespace {} — never shown again.", m::SECRET_NAME, if ns_text.is_empty() { "default" } else { &ns_text })));

        // 2. Configuration
        let ns_menu_open = self.menu == Some(Menu::InstallNs);
        let ns_field = div()
            .flex()
            .flex_1()
            .min_w(px(0.))
            .items_center()
            .gap(px(4.))
            .child(input_box(&self.install_ns, true, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(ui::icon_button("as-ns-pick", "chevron-down", 30., t::accent()).on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::InstallNs, cx))))
                    .when(ns_menu_open, |el| {
                        let items = d
                            .namespaces
                            .iter()
                            .map(|n| {
                                let n2 = n.clone();
                                menu_item(eid(format!("as-ns-{n}")), n.clone(), None, false)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.menu = None;
                                        this.install_ns.update(cx, |i, cx| i.set_text(n2.clone(), cx));
                                        cx.notify();
                                    }))
                                    .into_any_element()
                            })
                            .collect();
                        el.child(self.menu_list(Menu::InstallNs, 220., items, cx))
                    }),
            );
        let monitor_label = if self.monitored.is_empty() { "All namespaces".to_string() } else { self.monitored.join(", ") };
        let monitor = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .child(trigger("as-monitor".into(), monitor_label, false, true).on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Monitor, cx))))
            .when(self.menu == Some(Menu::Monitor), |el| {
                let mut items = vec![
                    menu_item("as-mon-all".into(), "All namespaces".into(), Some(self.monitored.is_empty()), false)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.monitored.clear();
                            this.menu = None;
                            cx.notify();
                        }))
                        .into_any_element(),
                    div().h(px(1.)).my(px(4.)).bg(t::border()).into_any_element(),
                ];
                for n in &d.namespaces {
                    let n2 = n.clone();
                    items.push(
                        menu_item(eid(format!("as-mon-{n}")), n.clone(), Some(self.monitored.contains(n)), false)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(i) = this.monitored.iter().position(|x| *x == n2) {
                                    this.monitored.remove(i);
                                } else {
                                    this.monitored.push(n2.clone());
                                    this.monitored.sort();
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
                el.child(self.menu_list(Menu::Monitor, 320., items, cx))
            });
        let mut config = card()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(title("2. Configuration"))
            .child(field("Image", 160., input_box(&self.install_image, true, cx)))
            .child(field("Install namespace", 160., ns_field));
        if ns_missing {
            config = config.child(sans(13.).text_color(t::warn()).child(format!("Namespace \"{ns_text}\" doesn't exist — you'll be asked to create it on Install.")));
        }
        config = config.child(field("Monitor namespaces", 160., monitor));

        let agents = card()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(title("2b. Agents & providers"))
            .child(sans(12.).text_color(t::fg3()).child("Pick which AI runs each role. Defaults to Claude. Add a key for any non-Claude provider you choose."))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(self.role_picker(Slot::InstallWorker, "Worker", "Investigates incidents, proposes fixes", d, cx))
                    .child(self.role_picker(Slot::InstallSupervisor, "Supervisor", "Adversarially reviews risky actions", d, cx)),
            )
            .child(self.credentials(d, true, cx));

        let show = self.show_manifest;
        let mut review = card()
            .flex()
            .flex_col()
            .child(
                div().flex().items_center().justify_between().child(title("3. Review manifests")).child(ui::button("as-show-manifest", None, if show { "Hide" } else { "Show" }).on_click(cx.listener(|this, _, _, cx| {
                    this.show_manifest = !this.show_manifest;
                    cx.notify();
                }))),
            )
            .child(muted("Exactly what will be applied — including the RBAC cage. Nothing is applied until you click Install. The token Secret is not shown here.".into()).mt(px(4.)));
        if show {
            review = review.child(
                div()
                    .id("as-manifest")
                    .mt(px(8.))
                    .max_h(px(224.))
                    .overflow_y_scroll()
                    .p(px(8.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .child(mono(11.).text_color(t::fg2()).child(m::manifest_yaml(&self.install_config(d, cx)))),
            );
        }

        let token_text = self.install_token.read(cx).text().trim().to_string();
        let can = !token_text.is_empty() || has_saved;
        let dd = d.clone();
        let install_btn = primary_button("as-install", "Install", can).w_full().h(px(36.)).on_click(cx.listener(move |this, _, _, cx| {
            if can {
                this.install(&dd, cx);
            }
        }));

        div().flex().flex_col().gap(px(12.)).child(intro).child(token).child(config).child(agents).child(review).child(install_btn).into_any_element()
    }

    // ── agents tab ──────────────────────────────────────────────────────

    pub fn render_agents(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        // Re-seed from live config when it changes (AssistantConfigSection's effects).
        let live_roles = m::roles(&d.config);
        if self.roles_seed.as_ref() != Some(&live_roles) {
            self.worker = None;
            self.supervisor = None;
            self.roles_seed = Some(live_roles.clone());
        }
        let live_limits = m::limits(&d.config);
        if self.limits_seed.as_ref() != Some(&live_limits) {
            for (i, (k, _)) in m::LIMIT_FIELDS.iter().enumerate() {
                let v = live_limits.get(k).to_string();
                self.limit_inputs[i].update(cx, |inp, cx| inp.set_text(v, cx));
            }
            self.limits_ns = None;
            self.limits_seed = Some(live_limits.clone());
        }
        let current = self.current_limits(&live_limits, cx);
        let (w, s) = (self.role(Slot::Worker, d), self.role(Slot::Supervisor, d));
        let dirty = w != live_roles.0 || s != live_roles.1 || current != live_limits;

        let mut grid = div().grid().grid_cols(2).gap(px(12.));
        for (i, (_, label)) in m::LIMIT_FIELDS.iter().enumerate() {
            grid = grid.child(div().flex().flex_col().gap(px(4.)).child(sans(12.).text_color(t::fg3()).child(*label)).child(div().flex().child(input_box(&self.limit_inputs[i], true, cx))));
        }
        let ns_sel = current.namespaces.clone();
        let ns_picker = div()
            .flex()
            .flex_col()
            .col_span(2)
            .gap(px(4.))
            .child(sans(12.).text_color(t::fg3()).child("Monitor namespaces (blank = all)"))
            .child(
                div()
                    .id("as-limits-ns")
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .min_h(px(32.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border_strong())
                    .cursor_pointer()
                    .child(if ns_sel.is_empty() {
                        sans(13.).text_color(t::fg3()).child("All namespaces")
                    } else {
                        let mut chips = div().flex().flex_wrap().flex_1().gap(px(6.));
                        for n in &ns_sel {
                            let n2 = n.clone();
                            chips = chips.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded(px(4.8))
                                    .bg(t::white_a(0x0d))
                                    .border_1()
                                    .border_color(t::border())
                                    .child(mono(12.).child(n.clone()))
                                    .child(
                                        div()
                                            .id(eid(format!("as-ns-x-{n}")))
                                            .cursor_pointer()
                                            .child(icon("x", 12., t::fg3()))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let mut v = this.limits_ns.clone().unwrap_or_else(|| this.limits_seed.clone().map(|l| l.namespaces).unwrap_or_default());
                                                v.retain(|x| *x != n2);
                                                this.limits_ns = Some(v);
                                                cx.notify();
                                            })),
                                    ),
                            );
                        }
                        chips
                    })
                    .child(icon("chevron-down", 16., t::fg3()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_menu(Menu::LimitsNs, cx);
                        if this.menu == Some(Menu::LimitsNs) {
                            let e = this.tabs.ns_filter.clone();
                            e.update(cx, |i, cx| i.set_text("", cx));
                            window.focus(&e.read(cx).focus_handle(cx), cx);
                        }
                    })),
            )
            .when(self.menu == Some(Menu::LimitsNs), |el| {
                let mut options: Vec<String> = d.namespaces.clone();
                for n in &ns_sel {
                    if !options.contains(n) {
                        options.push(n.clone());
                    }
                }
                options.sort();
                let q = self.tabs.ns_filter.read(cx).text().to_lowercase();
                options.retain(|n| q.is_empty() || n.to_lowercase().contains(&q));
                let filter = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(icon("search", 14., t::fg3()))
                    .child(div().flex_1().min_w(px(0.)).text_size(px(13.)).child(self.tabs.ns_filter.clone()));
                let mut items = vec![
                    filter.into_any_element(),
                    menu_item("as-lns-all".into(), "All namespaces".into(), Some(ns_sel.is_empty()), false)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.limits_ns = Some(Vec::new());
                            cx.notify();
                        }))
                        .into_any_element(),
                ];
                if options.is_empty() {
                    items.push(sans(12.).italic().px(px(12.)).py(px(8.)).text_color(t::fg3()).child("No matches").into_any_element());
                }
                for n in options {
                    let n2 = n.clone();
                    items.push(
                        menu_item(eid(format!("as-lns-{n}")), n.clone(), Some(ns_sel.contains(&n)), true)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut v = this.limits_ns.clone().unwrap_or_else(|| this.limits_seed.clone().map(|l| l.namespaces).unwrap_or_default());
                                if let Some(i) = v.iter().position(|x| *x == n2) {
                                    v.remove(i);
                                } else {
                                    v.push(n2.clone());
                                }
                                this.limits_ns = Some(v);
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
                el.child(self.menu_list(Menu::LimitsNs, 360., items, cx))
            });
        grid = grid.child(ns_picker);

        let ns = d.ns();
        let footer = div()
            .flex()
            .items_center()
            .justify_between()
            .pt(px(12.))
            .border_t_1()
            .border_color(t::border())
            .child(sans(12.).text_color(t::fg3()).child("Model and limit changes are live (next poll). Credential changes restart the agent."))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        ui::button("as-agents-cancel", None, "Cancel")
                            .when(!dirty, |d| d.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if dirty {
                                    this.worker = None;
                                    this.supervisor = None;
                                    this.limits_seed = None;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(primary_button("as-agents-save", "Save changes", true).on_click(cx.listener(move |this, _, _, cx| {
                        let mut u = m::role_updates(&w, &s);
                        u.extend(current.updates());
                        this.patch_config(&ns, "Save agent settings", u, None, cx);
                    }))),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().flex().flex_col().child(sans(13.).font_weight(FontWeight::SEMIBOLD).child("Agents & providers")).child(sans(12.).text_color(t::fg3()).child("Pick which AI runs each role of the Assistant. Model changes apply on the next poll; adding a credential restarts the agent.")))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(self.role_picker(Slot::Worker, "Worker", "Investigates incidents, proposes fixes", d, cx))
                    .child(self.role_picker(Slot::Supervisor, "Supervisor", "Adversarially reviews risky actions", d, cx)),
            )
            .child(self.credentials(d, false, cx))
            .child(div().flex().flex_col().gap(px(8.)).child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child("Operational limits")).child(card().child(grid)))
            .child(footer)
            .into_any_element()
    }

    fn current_limits(&self, live: &m::Limits, cx: &gpui::App) -> m::Limits {
        let mut l = live.clone();
        for (i, (k, _)) in m::LIMIT_FIELDS.iter().enumerate() {
            l.set(k, self.limit_inputs[i].read(cx).text().trim().to_string());
        }
        if let Some(ns) = &self.limits_ns {
            l.namespaces = ns.clone();
        }
        l
    }

    // ── dialogs ─────────────────────────────────────────────────────────

    pub fn render_dialogs(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(id) = self.help {
            return Some(self.help_dialog(id, cx));
        }
        if self.source.is_some() {
            return Some(self.source_dialog(d, cx));
        }
        self.render_tab_dialogs(d, cx)
    }

    pub(crate) fn modal(&self, id: &'static str, width: f32, title: gpui::Div, body: gpui::Div, footer: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(id)
            .absolute()
            .inset_0()
            .occlude()
            .bg(crate::theme::black_a(0x99))
            .flex()
            .justify_center()
            .items_start()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.help = None;
                this.source = None;
                this.close_tab_dialogs();
                this.menu = None;
                cx.notify();
            }))
            .child(
                div()
                    .id("as-modal")
                    .mt(px(80.))
                    .w(px(width))
                    .max_h(px(640.))
                    .overflow_y_scroll()
                    .rounded(px(10.8))
                    .bg(t::elevated())
                    .border_1()
                    .border_color(t::border_strong())
                    .shadow(crate::theme::popover_shadow())
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(title.px(px(20.)).pt(px(18.)).pb(px(8.)))
                    .child(body.px(px(20.)).pb(px(16.)))
                    .child(footer.flex().justify_end().gap(px(8.)).px(px(18.)).py(px(12.)).border_t_1().border_color(t::border())),
            )
            .into_any_element()
    }

    fn help_dialog(&mut self, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let label = provider_label(id);
        let mut body = div().flex().flex_col().gap(px(12.)).child(sans(13.).text_color(t::fg2()).child(format!(
            "Choose how the assistant signs in as {label}. Your credential is stored as a Kubernetes Secret in the cluster and is never shown again after saving."
        )));
        for mt in methods(id) {
            let mut c = div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(6.))
                .bg(t::white_a(0x06))
                .border_1()
                .border_color(t::border())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child(mt.title))
                        .when(mt.recommended, |d| d.child(sans(10.).font_weight(FontWeight::SEMIBOLD).px(px(8.)).py(px(2.)).rounded_full().bg(t::accent().alpha(0.15)).text_color(t::accent()).child("Recommended"))),
                );
            for (i, step) in mt.steps.iter().enumerate() {
                c = c.child(sans(13.).text_color(t::fg3()).child(format!("{}. {step}", i + 1)));
                if i == 0
                    && let Some(cmd) = mt.command
                {
                    c = c.child(mono(12.).px(px(10.)).py(px(6.)).rounded(px(4.8)).bg(t::sunken()).border_1().border_color(t::border()).child(cmd));
                }
            }
            if let Some((l, url)) = mt.link {
                c = c.child(
                    div()
                        .id(eid(format!("as-link-{l}")))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .child(sans(13.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child(l))
                        .child(icon("external-link", 14., t::accent()))
                        .on_click(move |_, _, cx| cx.open_url(url)),
                );
            }
            if let Some(n) = mt.note {
                c = c.child(sans(12.).text_color(t::fg3()).child(n));
            }
            body = body.child(c);
        }
        let title = div().flex().items_center().gap(px(10.)).child(glyph(id, 20.)).child(sans(15.).font_weight(FontWeight::SEMIBOLD).child(format!("Connect {label}")));
        let footer = div().child(primary_button("as-help-ok", "Got it", true).on_click(cx.listener(|this, _, _, cx| {
            this.help = None;
            cx.notify();
        })));
        self.modal("as-help", 520., title, body, footer, cx)
    }

    fn source_dialog(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let Some(sd) = self.source.as_ref() else { return div().into_any_element() };
        let (id, install, existing, method_i) = (sd.provider, sd.install, sd.existing, sd.method);
        let (secret, key) = (sd.secret.clone(), sd.key.clone());
        let ms = methods(id);
        let method = &ms[method_i.min(ms.len() - 1)];
        let label = provider_label(id);
        let mut body = div().flex().flex_col().gap(px(12.)).child(sans(13.).text_color(t::fg2()).child("Choose where the assistant reads this provider's credential. Saving updates the agent Deployment and restarts it."));
        if !install {
            let (rail, tabs) = segmented("as-src-mode", vec![("Managed by Rigel".into(), !existing), ("Use an existing Secret".into(), existing)]);
            let mut rail = rail;
            for (i, tab) in tabs.into_iter().enumerate() {
                rail = rail.child(tab.on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(s) = this.source.as_mut() {
                        s.existing = i == 1;
                    }
                    cx.notify();
                })));
            }
            body = body.child(div().flex().child(rail));
        }
        if ms.len() > 1 {
            let (rail, tabs) = segmented("as-src-method", ms.iter().enumerate().map(|(i, m)| ((if m.subscription { "Subscription" } else { "API key" }).to_string(), i == method_i)).collect());
            let mut rail = rail;
            for (i, tab) in tabs.into_iter().enumerate() {
                rail = rail.child(tab.on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(s) = this.source.as_mut() {
                        s.method = i;
                    }
                    cx.notify();
                })));
            }
            body = body.child(div().flex().child(rail));
        }
        let input = if method.multiline { self.cred_blob.clone() } else { self.cred_value.clone() };
        input.update(cx, |i, _| i.set_placeholder(method.placeholder));
        let value = input.read(cx).text().trim().to_string();
        if !existing {
            body = body
                .child(div().flex().child(input_box(&input, true, cx)))
                .child(sans(12.).text_color(t::fg3()).child("Stored as a Kubernetes Secret managed by Rigel. The value is never shown again after saving."));
        } else {
            let chosen = d.ns_secrets.iter().find(|(n, ..)| *n == secret).cloned();
            let secret_picker = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .child(trigger("as-src-secret".into(), if secret.is_empty() { "Choose a Secret".into() } else { secret.clone() }, false, true).on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::SourceSecret, cx))))
                .when(self.menu == Some(Menu::SourceSecret), |el| {
                    let items = d
                        .ns_secrets
                        .iter()
                        .map(|(n, ..)| {
                            let n2 = n.clone();
                            menu_item(eid(format!("as-src-s-{n}")), n.clone(), None, false)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.menu = None;
                                    if let Some(s) = this.source.as_mut() {
                                        s.secret = n2.clone();
                                        s.key.clear();
                                    }
                                    cx.notify();
                                }))
                                .into_any_element()
                        })
                        .collect();
                    el.child(self.menu_list(Menu::SourceSecret, 360., items, cx))
                });
            let keys = chosen.as_ref().map(|(_, _, k)| k.clone()).unwrap_or_default();
            let has_secret = chosen.is_some();
            let key_picker = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .child(trigger("as-src-key".into(), if key.is_empty() { "Choose a key".into() } else { key.clone() }, true, has_secret).on_click(cx.listener(move |this, _, _, cx| {
                    if has_secret {
                        this.toggle_menu(Menu::SourceKey, cx)
                    }
                })))
                .when(self.menu == Some(Menu::SourceKey), |el| {
                    let items = keys
                        .iter()
                        .map(|k| {
                            let k2 = k.clone();
                            menu_item(eid(format!("as-src-k-{k}")), k.clone(), None, true)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.menu = None;
                                    if let Some(s) = this.source.as_mut() {
                                        s.key = k2.clone();
                                    }
                                    cx.notify();
                                }))
                                .into_any_element()
                        })
                        .collect();
                    el.child(self.menu_list(Menu::SourceKey, 360., items, cx))
                });
            body = body.child(field("Secret", 64., secret_picker)).child(field("Key", 64., key_picker));
            if !secret.is_empty() && !key.is_empty() {
                body = body.child(sans(12.).text_color(t::fg3()).child(format!("The assistant will read {} from {secret} · {key}. Values never leave the cluster.", m::env_for(method.key))));
            }
        }
        if !install && let Some(cur) = d.resolution.sources.get(method.key).map(|s| s.secret_name.clone()) {
            let mkey = method.key;
            let ns = d.ns();
            let secrets = d.managed_secrets.clone();
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.))
                    .child(sans(11.).text_color(t::fg3()).child("Currently backed by"))
                    .child(mono(11.).child(cur))
                    .child(sans(11.).text_color(t::fg3()).child("."))
                    .child(
                        div()
                            .id("as-src-managed")
                            .cursor_pointer()
                            .child(sans(11.).text_color(t::accent()).child("Use Rigel-managed"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.source = None;
                                let refs: Vec<&serde_json::Value> = secrets.iter().collect();
                                let mut batch: Vec<Action> = m::clear_source_commands(mkey, &refs, &ns).into_iter().map(command).collect();
                                let (s, k) = m::default_source(mkey);
                                batch.push(command(patch_deployment(&ns, mkey, s, k)));
                                cx.emit(AssistantEvent::Batch(batch));
                                cx.notify();
                            })),
                    ),
            );
        }
        let can_save = if existing { !secret.is_empty() && !key.is_empty() } else { !value.is_empty() };
        let title = div().flex().items_center().gap(px(10.)).child(glyph(id, 20.)).child(sans(15.).font_weight(FontWeight::SEMIBOLD).child(format!("{label} credential source")));
        let ns = d.ns();
        let secrets = d.managed_secrets.clone();
        let mkey = method.key;
        let footer = div()
            .child(ui::button("as-src-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.source = None;
                this.menu = None;
                cx.notify();
            })))
            .child(primary_button("as-src-save", "Save & restart", can_save).on_click(cx.listener(move |this, _, _, cx| {
                if !can_save {
                    return;
                }
                this.source = None;
                this.menu = None;
                if install {
                    this.staged.insert(mkey.into(), value.clone());
                } else if existing {
                    let refs: Vec<&serde_json::Value> = secrets.iter().collect();
                    let mut batch: Vec<Action> = m::source_commands(mkey, &secret, &key, &refs, &ns).into_iter().map(command).collect();
                    batch.push(command(patch_deployment(&ns, mkey, &secret, &key)));
                    cx.emit(AssistantEvent::Batch(batch));
                } else {
                    let mut creds = m::Creds::new();
                    creds.insert(mkey.into(), value.clone());
                    let issued = now_iso();
                    let mut restart = Action::named("restart", &ns, m::DEPLOYMENT_NAME);
                    restart.label = Some("Restart the agent".into());
                    let a = Action {
                        kind: "applyManifest".into(),
                        label: Some("Save credential and restart the agent?".into()),
                        manifest: Some(m::credentials_stream(&creds, &ns, &issued, false)),
                        manifest_preview: Some(m::credentials_stream(&creds, &ns, &issued, true)),
                        notice: Some("Saving this key updates the cluster Secret and rolls the agent pod so it picks up the new credential. In-flight work is interrupted.".into()),
                        then: Some(Box::new(restart)),
                        ..Default::default()
                    };
                    this.emit_confirm(a, cx);
                }
                cx.notify();
            })));
        self.modal("as-source", 520., title, body, footer, cx)
    }
}

/// `patchCredentialEnv`: strategic-merge one credential's env var.
fn patch_deployment(ns: &str, id: &str, secret: &str, key: &str) -> Vec<String> {
    ["patch", "deployment", m::DEPLOYMENT_NAME, "-n", ns, "--type=strategic", "-p", &m::credential_env_patch(id, secret, key)].iter().map(|s| s.to_string()).collect()
}
