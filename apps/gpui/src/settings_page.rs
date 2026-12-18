//! Settings page: port of SettingsPanel's tabs. Overview (version and the
//! latest release), AI agents (agent cards and setup, SSH hosts), App defaults
//! (self-host defaults the catalog wizard fills in) and Keyboard.

use std::{collections::HashMap, path::PathBuf};

use gpui::{AnyElement, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, Rgba, Subscription, div, prelude::*, px};
use serde_json::Value;

use crate::{
    actions::ssh,
    assistant::agents::{self, AgentStatus, Connection},
    input::{InputEvent, TextInput},
    shortcuts::{self as sc, Cmd},
    theme as t,
    ui::{self, icon, mono, sans},
};

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Overview,
    Agents,
    Channels,
    Defaults,
    Keyboard,
}

const TABS: [(Tab, &str, &str); 5] = [
    (Tab::Overview, "layout-dashboard", "Overview"),
    (Tab::Agents, "rigel", "AI agents"),
    (Tab::Channels, "radio", "Channels"),
    (Tab::Defaults, "sliders-horizontal", "App defaults"),
    (Tab::Keyboard, "terminal", "Keyboard"),
];

// ── self-host defaults (useSettings.ts) ─────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelfHostDefaults {
    pub ingress_domain: String,
    pub image_pull_secret: String,
    pub redirect_middleware: String,
    pub edge_ip: String,
}

pub fn rigel_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RIGEL_USER_DATA_DIR") {
        return PathBuf::from(d);
    }
    let electron = crate::platform::electron_user_data_dir();
    if electron.is_dir() {
        return electron;
    }
    crate::platform::home_dir().join(".rigel")
}

fn defaults_file() -> PathBuf {
    rigel_dir().join("self-host-defaults.json")
}

/// Per kubectl context, like Electron's per-context localStorage key.
pub fn load_defaults(context: &str) -> SelfHostDefaults {
    let v: Value = std::fs::read_to_string(defaults_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let e = &v[if context.is_empty() { "default" } else { context }];
    let s = |k: &str| e[k].as_str().unwrap_or_default().trim().to_string();
    SelfHostDefaults { ingress_domain: s("ingressDomain"), image_pull_secret: s("imagePullSecret"), redirect_middleware: s("redirectMiddleware"), edge_ip: s("edgeIP") }
}

fn save_defaults(context: &str, d: &SelfHostDefaults) -> Result<(), String> {
    let f = defaults_file();
    let mut v: Value = std::fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    v[if context.is_empty() { "default" } else { context }] = serde_json::json!({
        "ingressDomain": d.ingress_domain.trim(),
        "imagePullSecret": d.image_pull_secret.trim(),
        "redirectMiddleware": d.redirect_middleware.trim(),
        "edgeIP": d.edge_ip.trim(),
    });
    if let Some(p) = f.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    std::fs::write(&f, serde_json::to_string_pretty(&v).unwrap_or_default()).map_err(|e| e.to_string())
}

// ── ssh hosts (server/ssh.ts listSshHosts / setEnabledSshHosts) ─────────────

#[derive(Clone, Debug)]
pub struct SshHost {
    alias: String,
    user: String,
    host: String,
    port: String,
    enabled: bool,
}

fn list_ssh_hosts() -> Vec<SshHost> {
    let enabled = ssh::enabled_hosts();
    ssh::aliases()
        .into_iter()
        .map(|alias| {
            let out = std::process::Command::new(crate::actions::find_program("ssh")).args(["-G", "--", &alias]).output().ok();
            let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
            let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(&format!("{k} ")).map(str::to_string)).unwrap_or_default();
            SshHost { user: get("user"), host: get("hostname"), port: get("port"), enabled: enabled.contains(&alias), alias }
        })
        .collect()
}

fn set_enabled_ssh_hosts(enabled: &[String]) -> Result<(), String> {
    // Write where Electron reads it: the first existing file, else the first candidate.
    let files = ssh::enabled_file();
    let f = files.iter().find(|f| f.exists()).cloned().unwrap_or_else(|| rigel_dir().join("ssh-hosts.json"));
    if let Some(p) = f.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    std::fs::write(&f, serde_json::to_string_pretty(&serde_json::json!({ "enabled": enabled })).unwrap_or_default()).map_err(|e| e.to_string())
}

// ── agents (agentConfig.ts setAgentAuth) ───────────────────────────────────

#[derive(Clone)]
struct AgentRow {
    id: &'static str,
    label: &'static str,
    vendor: &'static str,
    methods: &'static [&'static str],
    install_url: &'static str,
    install_label: &'static str,
    connection: Connection,
    method: String,
}

fn load_agents(context: &str) -> (Vec<AgentRow>, String) {
    let user = agents::read_user_config((!context.is_empty()).then_some(context));
    let cfg = user.agents();
    let rows = agents::list_agents()
        .iter()
        .map(|d| AgentRow {
            id: d.id,
            label: d.label,
            vendor: d.vendor,
            methods: d.auth_methods,
            install_url: d.install_url,
            install_label: d.install_label,
            connection: if d.status == AgentStatus::Available { agents::agent_connection(d.id, &user) } else { Connection::ComingSoon },
            method: cfg.agents.get(d.id).and_then(|e| e.auth_method.clone()).unwrap_or_else(|| d.auth_methods.first().unwrap_or(&"subscription").to_string()),
        })
        .collect();
    (rows, cfg.active_agent_id)
}

/// Merge `keys` into the `rigel-user-config` Secret (writeUserConfig).
fn write_user_config(context: &str, edit: impl FnOnce(&HashMap<String, String>) -> Vec<(&'static str, String)>) -> Result<(), String> {
    use k8s_openapi::{ByteString, api::core::v1::Secret};
    use kube::api::{Patch, PatchParams};
    let ns = std::env::var("HELMSMAN_NAMESPACE").unwrap_or_else(|_| "default".into());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let opts = kube::config::KubeConfigOptions { context: (!context.is_empty()).then(|| context.to_string()), ..Default::default() };
        let config = kube::Config::from_kubeconfig(&opts).await.map_err(|e| format!("no cluster to save to: {e}"))?;
        let client = kube::Client::try_from(config).map_err(|e| e.to_string())?;
        let api = kube::Api::<Secret>::namespaced(client, &ns);
        let current = api.get_opt("rigel-user-config").await.map_err(|e| format!("no cluster to save to: {e}"))?;
        let data: HashMap<String, String> = current
            .as_ref()
            .and_then(|s| s.data.clone())
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| (k, String::from_utf8_lossy(&v.0).into_owned()))
            .collect();
        let mut patch = serde_json::Map::new();
        for (k, v) in edit(&data) {
            patch.insert(k.to_string(), serde_json::to_value(ByteString(v.into_bytes())).unwrap_or_default());
        }
        let body = serde_json::json!({ "data": patch });
        if current.is_some() {
            api.patch("rigel-user-config", &PatchParams::default(), &Patch::Merge(&body)).await.map_err(|e| e.to_string())?;
        } else {
            let mut secret: Secret = serde_json::from_value(serde_json::json!({
                "metadata": { "name": "rigel-user-config", "namespace": ns, "labels": { "app.kubernetes.io/managed-by": "rigel" } },
                "type": "Opaque"
            }))
            .map_err(|e| e.to_string())?;
            secret.data = serde_json::from_value(body["data"].clone()).ok();
            api.create(&Default::default(), &secret).await.map_err(|e| e.to_string())?;
        }
        Ok(())
    })
}

/// setAgentAuth: record the method (and key); Claude's subscription token goes
/// in its own key, after the method is saved.
fn set_agent_auth(context: &str, id: &str, method: &str, secret: &str) -> Result<(), String> {
    let secret = secret.trim().to_string();
    let claude_sub = id == "claude" && method != "apiKey";
    let (id_s, method_s, key) = (id.to_string(), method.to_string(), secret.clone());
    write_user_config(context, move |data| {
        let mut cfg: Value = serde_json::from_str(data.get("agents.json").map(String::as_str).filter(|s| !s.is_empty()).unwrap_or("{}")).unwrap_or_else(|_| serde_json::json!({}));
        if cfg["activeAgentId"].is_null() {
            cfg["activeAgentId"] = "claude".into();
        }
        if !cfg["agents"].is_object() {
            cfg["agents"] = serde_json::json!({});
        }
        cfg["agents"][&id_s] = if claude_sub {
            serde_json::json!({ "authMethod": "subscription" })
        } else if method_s == "apiKey" && !key.is_empty() {
            serde_json::json!({ "authMethod": method_s, "apiKey": key })
        } else {
            serde_json::json!({ "authMethod": method_s })
        };
        vec![("agents.json", cfg.to_string())]
    })?;
    if claude_sub && !secret.is_empty() {
        write_user_config(context, move |_| vec![("claude-oauth-token", secret)])?;
    }
    Ok(())
}

// ── the view ───────────────────────────────────────────────────────────────

pub struct Settings {
    pub tab: Tab,
    context: String,
    update: Entity<crate::app_update::AppUpdate>,
    agents: Option<(Vec<AgentRow>, String)>,
    agents_loading: bool,
    agent_open: Option<&'static str>,
    method: String,
    secret: Entity<TextInput>,
    agent_msg: Option<(bool, String)>,
    saving: bool,
    ssh: Option<Vec<SshHost>>,
    ssh_err: Option<String>,
    fields: [Entity<TextInput>; 4],
    saved: bool,
    /// The custom debug container image (pod_shell.rs), and whether it was just saved.
    debug_image: Entity<TextInput>,
    debug_saved: bool,
    pub channels: Entity<crate::channels_page::ChannelsPage>,
    /// Keyboard tab: the command being recorded and the last capture problem.
    recording: Option<Cmd>,
    problem: Option<(Cmd, String)>,
    rec_focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl Settings {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let field = |cx: &mut Context<Self>, ph: &str| cx.new(|cx| TextInput::new(ph.to_string(), cx));
        let fields = [field(cx, "apps.example.com"), field(cx, "(none)"), field(cx, "(none)"), field(cx, "(optional)")];
        let secret = cx.new(|cx| {
            let mut i = TextInput::new("Paste a key", cx);
            i.set_masked(true);
            i
        });
        let subs = fields
            .iter()
            .map(|f| {
                cx.subscribe(f, |this: &mut Self, _, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Changed) {
                        this.saved = false;
                        cx.notify();
                    }
                })
            })
            .collect();
        let channels = cx.new(crate::channels_page::ChannelsPage::new);
        let mut subs: Vec<Subscription> = subs;
        let debug_image = cx.new(|cx| {
            let mut i = TextInput::new(format!("{} (default)", crate::pod_shell::DEFAULT_IMAGE), cx);
            i.set_text(&crate::pod_shell::custom_image().unwrap_or_default(), cx);
            i
        });
        subs.push(cx.subscribe(&debug_image, |this: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                this.debug_saved = false;
                cx.notify();
            }
        }));
        subs.push(cx.observe(&channels, |_, _, cx| cx.notify()));
        let update = crate::app_update::entity(cx);
        subs.push(cx.observe(&update, |_, _, cx| cx.notify()));
        Self {
            channels,
            tab: Tab::Overview,
            context: "\u{0}".into(),
            update,
            agents: None,
            agents_loading: false,
            agent_open: None,
            method: String::new(),
            secret,
            agent_msg: None,
            saving: false,
            ssh: None,
            ssh_err: None,
            fields,
            saved: false,
            debug_image,
            debug_saved: false,
            recording: None,
            problem: None,
            rec_focus: cx.focus_handle(),
            _subs: subs,
        }
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    /// The active agent is connected (onboarding's "Provider connected").
    pub(crate) fn agent_connected(&self) -> bool {
        self.agents.as_ref().is_some_and(|(rows, active)| rows.iter().any(|a| a.id == active.as_str() && a.connection == Connection::Connected))
    }

    /// Called each render: reload what depends on the context when it changes.
    fn sync(&mut self, context: &str, cx: &mut Context<Self>) {
        if self.context == context {
            return;
        }
        self.context = context.to_string();
        let d = load_defaults(context);
        for (f, v) in self.fields.iter().zip([d.ingress_domain, d.image_pull_secret, d.redirect_middleware, d.edge_ip]) {
            f.update(cx, |i, cx| i.set_text(v, cx));
        }
        self.saved = false;
        self.agents = None;
    }

    fn load_agents(&mut self, cx: &mut Context<Self>) {
        if self.agents_loading {
            return;
        }
        self.agents_loading = true;
        let ctx = self.context.clone();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let a = load_agents(&ctx);
                    let s = list_ssh_hosts();
                    (a, s)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.agents_loading = false;
                this.agents = Some(r.0);
                this.ssh = Some(r.1);
                cx.notify();
            });
        })
        .detach();
    }

    fn defaults_now(&self, cx: &gpui::App) -> SelfHostDefaults {
        let g = |i: usize| self.fields[i].read(cx).text().trim().to_string();
        SelfHostDefaults { ingress_domain: g(0), image_pull_secret: g(1), redirect_middleware: g(2), edge_ip: g(3) }
    }

    fn toggle_ssh(&mut self, alias: String, cx: &mut Context<Self>) {
        let Some(hosts) = self.ssh.as_mut() else { return };
        if let Some(h) = hosts.iter_mut().find(|h| h.alias == alias) {
            h.enabled = !h.enabled;
        }
        let enabled: Vec<String> = hosts.iter().filter(|h| h.enabled).map(|h| h.alias.clone()).collect();
        self.ssh_err = set_enabled_ssh_hosts(&enabled).err();
        cx.notify();
    }

    fn open_agent(&mut self, a: &AgentRow, cx: &mut Context<Self>) {
        self.agent_open = Some(a.id);
        self.method = a.method.clone();
        self.agent_msg = None;
        self.secret.update(cx, |i, cx| i.set_text("", cx));
        cx.notify();
    }

    fn save_agent(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let (ctx, method, secret) = (self.context.clone(), self.method.clone(), self.secret.read(cx).text().to_string());
        if method == "apiKey" && secret.trim().is_empty() {
            return;
        }
        self.saving = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { set_agent_auth(&ctx, id, &method, &secret).map(|_| load_agents(&ctx)) }).await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match r {
                    Ok(a) => {
                        this.agents = Some(a);
                        this.agent_msg = Some((true, "Saved".into()));
                        this.secret.update(cx, |i, cx| i.set_text("", cx));
                    }
                    Err(e) => this.agent_msg = Some((false, e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn use_agent(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let ctx = self.context.clone();
        self.saving = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    agents::set_active_agent((!ctx.is_empty()).then_some(ctx.as_str()), id)?;
                    Ok::<_, String>(load_agents(&ctx))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match r {
                    Ok(a) => {
                        this.agents = Some(a);
                        this.agent_msg = Some((true, "Now the active agent".into()));
                    }
                    Err(e) => this.agent_msg = Some((false, e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── rendering ──────────────────────────────────────────────────────────

    pub fn render_page(&mut self, context: &str, header: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        self.sync(context, cx);
        let mut tabs = div().flex().p(px(3.)).gap(px(2.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for (tab, ic, label) in TABS {
            let on = self.tab == tab;
            tabs = tabs.child(
                div()
                    .id(gpui::ElementId::Name(format!("set-tab-{label}").into()))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded(px(4.8))
                    .cursor_pointer()
                    .bg(if on { t::white_a(0x14) } else { t::transparent() })
                    .child(icon(ic, 13., if on { t::fg() } else { t::fg3() }))
                    .child(sans(13.).font_weight(FontWeight::MEDIUM).text_color(if on { t::fg() } else { t::fg2() }).child(label))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_tab(tab, cx))),
            );
        }
        let mut modal = None;
        let body = match self.tab {
            Tab::Overview => self.render_overview(cx),
            Tab::Agents => self.render_agents(context, cx),
            Tab::Channels => {
                let ctx = self.context.clone();
                let (body, m) = self.channels.update(cx, |c, cx| c.render_tab(&ctx, cx));
                modal = m;
                body
            }
            Tab::Defaults => self.render_defaults(cx),
            Tab::Keyboard => self.render_keyboard(cx),
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header.child(tabs).border_b_1().border_color(t::border()))
            .child(div().id("settings-scroll").flex_1().min_h(px(0.)).overflow_y_scroll().child(div().max_w(px(860.)).p(px(24.)).child(body)))
            .relative()
            .children(modal)
            .into_any_element()
    }

    fn render_overview(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let identity = div()
            .flex()
            .items_center()
            .gap(px(18.))
            .child(div().size(px(72.)).rounded(px(18.)).flex().items_center().justify_center().bg(t::elevated()).border_1().border_color(t::border()).child(icon("rigel", 40., t::fg())))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(sans(24.).font_weight(FontWeight::BOLD).child("Rigel"))
                            .child(mono(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).px(px(8.)).py(px(2.)).rounded(px(4.8)).bg(t::white_a(0x0d)).border_1().border_color(t::border()).child(format!("v{}", env!("CARGO_PKG_VERSION")))),
                    )
                    .child(sans(12.).text_color(t::fg3()).child("Native build (GPUI preview)")),
            );
        let card = crate::app_update::settings_card(&self.update, cx);
        let history = self.render_history_card(cx);
        div().flex().flex_col().gap(px(32.)).child(identity).child(card).child(history).into_any_element()
    }

    /// Change history: recording on or off, how long to keep it, and clearing it.
    fn render_history_card(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let p = crate::timeline::prefs();
        let mut retention = div().flex().p(px(3.)).gap(px(2.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for days in crate::timeline::RETENTION_CHOICES {
            let on = p.retention_days == days;
            let label = if days == 1 { "1 day".to_string() } else { format!("{days} days") };
            retention = retention.child(
                div()
                    .id(gpui::ElementId::Name(format!("tl-keep-{days}").into()))
                    .h(px(24.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(4.8))
                    .cursor_pointer()
                    .bg(if on { t::white_a(0x14) } else { t::transparent() })
                    .child(sans(12.).text_color(if on { t::fg() } else { t::fg2() }).child(label))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        crate::timeline::set_prefs(crate::timeline::Prefs { retention_days: days, ..crate::timeline::prefs() });
                        cx.notify();
                    })),
            );
        }
        let ctx = self.context.clone();
        let row = |label: &'static str, hint: &'static str| {
            div().flex().flex_col().gap(px(2.)).child(sans(13.).font_weight(FontWeight::MEDIUM).child(label)).child(sans(11.).text_color(t::fg3()).child(hint))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(18.))
            .rounded(px(13.2))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .child(sans(16.).font_weight(FontWeight::SEMIBOLD).child("Change history"))
            .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child(
                "Rigel keeps every spec change it sees to workloads, config, services and nodes on this machine, so drawers can show History and roll back. Secret values are never stored, only which keys changed.",
            ))
            .child(
                div().flex().items_center().gap(px(12.)).child(row("Record changes", "Watches the recorded kinds from launch. Takes effect on the next connect.")).child(div().flex_1()).child(switch("tl-enabled".into(), p.enabled).on_click(cx.listener(|_, _, _, cx| {
                    let p = crate::timeline::prefs();
                    crate::timeline::set_prefs(crate::timeline::Prefs { enabled: !p.enabled, ..p });
                    cx.notify();
                }))),
            )
            .child(div().flex().items_center().gap(px(12.)).child(row("Keep history for", "Older days are deleted at launch.")).child(div().flex_1()).child(retention))
            .children((!p.hidden.is_empty()).then(|| {
                let mut list = div().flex().flex_col().gap(px(6.));
                for (i, key) in p.hidden.iter().enumerate() {
                    let k = key.clone();
                    let label = match crate::timeline_store::parse_state_key(key) {
                        Some((kind, ns, name)) => {
                            let kind = crate::kinds::KINDS.iter().find(|x| x.name == kind).map_or(kind, |x| x.kind);
                            if ns.is_empty() { format!("{kind} {name}") } else { format!("{kind} {ns}/{name}") }
                        }
                        None => key.clone(),
                    };
                    list = list.child(
                        div().flex().items_center().gap(px(10.)).child(mono(12.).text_color(t::fg2()).flex_1().min_w(px(0.)).truncate().child(label)).child(
                            ui::button(gpui::ElementId::NamedInteger("tl-unhide".into(), i as u64), Some("eye"), "Show again").on_click(cx.listener(move |_, _, _, cx| {
                                let mut p = crate::timeline::prefs();
                                p.hidden.retain(|h| *h != k);
                                crate::timeline::set_prefs(p);
                                cx.notify();
                            })),
                        ),
                    );
                }
                div().flex().flex_col().gap(px(8.)).child(row("Hidden objects", "Their changes aren't recorded or shown.")).child(list)
            }))
            .child(
                div().flex().items_center().gap(px(12.)).child(row("Clear history", "Deletes this cluster's recorded changes.")).child(div().flex_1()).child(ui::button("tl-clear", Some("trash-2"), "Clear history").on_click(cx.listener(move |_, _, _, cx| {
                    crate::timeline::clear(&ctx);
                    cx.notify();
                }))),
            )
    }

    /// The AI agents tab; onboarding's AI agent step shows it too.
    pub(crate) fn render_agents(&mut self, context: &str, cx: &mut Context<Self>) -> AnyElement {
        self.sync(context, cx);
        if self.agents.is_none() {
            self.load_agents(cx);
        }
        let Some((rows, active)) = self.agents.clone() else {
            return sans(13.).text_color(t::fg3()).child("Checking which agents are installed…").into_any_element();
        };
        let mut page = div().flex().flex_col().gap(px(28.));
        if let Some(id) = self.agent_open
            && let Some(a) = rows.iter().find(|a| a.id == id)
        {
            page = page.child(self.render_agent_setup(a, a.id == active, cx));
        } else {
            let mut grid = div().grid().grid_cols(4).gap(px(12.));
            for a in &rows {
                let is_active = a.id == active;
                let (dot, label) = connection_look(a.connection);
                let row = a.clone();
                grid = grid.child(
                    div()
                        .id(gpui::ElementId::Name(format!("agent-{}", a.id).into()))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .gap(px(16.))
                        .min_h(px(112.))
                        .p(px(16.))
                        .rounded(px(10.8))
                        .bg(t::elevated())
                        .border_1()
                        .border_color(if is_active { t::accent() } else { t::border() })
                        .cursor_pointer()
                        .hover(|s| s.border_color(t::border_strong()))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_agent(&row, cx)))
                        .child(div().flex().flex_col().gap(px(12.)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg3()).child(a.vendor)).child(sans(16.).font_weight(FontWeight::BOLD).child(a.label)))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(div().flex().items_center().gap(px(7.)).child(div().size(px(7.)).rounded_full().bg(dot)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(if a.connection == Connection::Connected { t::ok() } else { t::fg() }).child(label)))
                                .child(icon("arrow-right", 15., t::fg3())),
                        ),
                );
            }
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(sans(16.).font_weight(FontWeight::SEMIBOLD).child("Connect an agent"))
                    .child(sans(12.).text_color(t::fg2()).child("Pick which AI CLI powers Ask Rigel. The one outlined in blue is active."))
                    .child(grid),
            );
        }
        page = page.child(self.render_ssh(cx));
        page.into_any_element()
    }

    fn render_agent_setup(&mut self, a: &AgentRow, is_active: bool, cx: &mut Context<Self>) -> AnyElement {
        let (dot, label) = connection_look(a.connection);
        let id = a.id;
        let mut methods = div().flex().flex_col().gap(px(8.));
        for m in a.methods {
            let on = self.method == *m;
            let (title, sub) = if *m == "apiKey" { ("API key", format!("Paste your {} API key instead.", a.vendor)) } else { ("Your existing CLI login", format!("Use your current {} subscription session.", a.vendor)) };
            let m2 = m.to_string();
            methods = methods.child(
                div()
                    .id(gpui::ElementId::Name(format!("method-{m}").into()))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .p(px(14.))
                    .rounded(px(8.4))
                    .cursor_pointer()
                    .border_1()
                    .border_color(if on { t::accent() } else { t::border() })
                    .bg(if on { t::accent_faint() } else { t::sunken() })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.method = m2.clone();
                        cx.notify();
                    }))
                    .child(div().size(px(14.)).rounded_full().border_1().border_color(if on { t::accent() } else { t::fg3() }).flex().items_center().justify_center().when(on, |d| d.child(div().size(px(7.)).rounded_full().bg(t::accent()))))
                    .child(div().flex().flex_col().gap(px(2.)).child(sans(13.).font_weight(FontWeight::SEMIBOLD).child(title)).child(sans(12.).text_color(t::fg3()).child(sub))),
            );
        }
        let needs_secret = self.method == "apiKey" || (id == "claude" && self.method == "subscription");
        let secret_label = if self.method == "apiKey" { "API key" } else { "OAuth token (optional; from `claude setup-token`)" };
        let install = a.install_url;
        let installed = a.connection != Connection::NotInstalled;
        let steps = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(step_row(1, if installed { format!("{} is installed", a.label) } else { format!("Install {}", a.label) }, installed))
            .child(step_row(2, if a.connection == Connection::Connected { "Signed in".into() } else { format!("Sign in with `{}`, or choose an API key below", a.id) }, a.connection == Connection::Connected));
        let can_save = !self.saving && !(self.method == "apiKey" && self.secret.read(cx).text().trim().is_empty());
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(self.agent_msg.clone().map(|(ok, m)| sans(12.).text_color(if ok { t::ok() } else { t::bad() }).child(m)))
            .child(div().flex_1())
            .when(!installed, |d| d.child(ui::button("agent-install", Some("external-link"), a.install_label).on_click(move |_, _, cx| cx.open_url(install))))
            .when(!is_active && a.connection == Connection::Connected, |d| d.child(ui::button("agent-use", Some("check"), "Use this agent").on_click(cx.listener(move |this, _, _, cx| this.use_agent(id, cx)))))
            .child(
                div()
                    .id("agent-save")
                    .flex()
                    .items_center()
                    .h(px(30.))
                    .px(px(14.))
                    .rounded(px(4.8))
                    .bg(if can_save { t::accent() } else { t::white_a(0x0d) })
                    .text_color(if can_save { t::inverse() } else { t::fg3() })
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.8))
                    .when(can_save, |d| d.cursor_pointer())
                    .child(if self.saving { "Saving…" } else { "Save" })
                    .on_click(cx.listener(move |this, _, _, cx| this.save_agent(id, cx))),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .p(px(20.))
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(if is_active { t::accent() } else { t::border() })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(ui::icon_button("agent-back", "arrow-left", 15., t::fg2()).on_click(cx.listener(|this, _, _, cx| {
                        this.agent_open = None;
                        cx.notify();
                    })))
                    .child(div().flex().flex_col().gap(px(2.)).child(sans(18.).font_weight(FontWeight::BOLD).child(a.label)).child(sans(12.).text_color(t::fg3()).child(a.vendor)))
                    .child(div().flex_1())
                    .when(is_active, |d| d.child(sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("Active")))
                    .child(div().flex().items_center().gap(px(7.)).child(div().size(px(7.)).rounded_full().bg(dot)).child(sans(12.).child(label))),
            )
            .child(steps)
            .child(div().flex().flex_col().gap(px(8.)).child(ui::section_title("How it signs in")).child(methods))
            .when(needs_secret, |d| {
                d.child(div().flex().flex_col().gap(px(6.)).child(sans(11.).text_color(t::fg2()).child(secret_label)).child(
                    div().flex().items_center().min_h(px(32.)).px(px(10.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border_strong()).font_family(t::MONO).text_size(px(12.5)).child(div().flex_1().min_w(px(0.)).overflow_hidden().child(self.secret.clone())),
                ).child(sans(11.).text_color(t::fg3()).child("Stored in the cluster's rigel-user-config Secret, like the desktop app. A saved key is never shown again.")))
            })
            .child(footer)
            .into_any_element()
    }

    fn render_ssh(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let hosts = self.ssh.clone().unwrap_or_default();
        let enabled = hosts.iter().filter(|h| h.enabled).count();
        let mut list = div().flex().flex_col();
        if hosts.is_empty() {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(16.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border())
                    .child(sans(12.).text_color(t::fg2()).child("No hosts found in ~/.ssh/config."))
                    .child(sans(11.).text_color(t::fg3()).child("Add a Host entry to your SSH config and it shows up here.")),
            );
        }
        for h in hosts {
            let alias = h.alias.clone();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(div().flex().flex_col().gap(px(2.)).child(sans(12.).font_weight(FontWeight::SEMIBOLD).child(h.alias.clone())).child(mono(11.).text_color(t::fg3()).child(format!("{}@{}:{}", h.user, h.host, h.port))))
                    .child(div().flex_1())
                    .child(switch(gpui::ElementId::Name(format!("ssh-{}", h.alias).into()), h.enabled).on_click(cx.listener(move |this, _, _, cx| this.toggle_ssh(alias.clone(), cx)))),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(sans(12.).text_color(t::fg2()).child("Hosts from your ~/.ssh/config that the chat may run commands on. Reads run on their own; anything that changes a host asks you first."))
            .child(div().flex().items_center().child(ui::section_title("SSH hosts")).child(div().flex_1()).child(sans(11.).text_color(t::fg3()).child(format!("{enabled} of {} enabled", self.ssh.as_ref().map_or(0, Vec::len)))))
            .child(list)
            .children(self.ssh_err.clone().map(|e| sans(12.).text_color(t::bad()).child(e)))
            .into_any_element()
    }

    fn render_defaults(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let labels = ["Ingress domain", "Image pull secret", "Redirect middleware", "Edge IP"];
        let field = |i: usize, f: &Entity<TextInput>| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(sans(12.).text_color(t::fg2()).child(labels[i]))
                .child(div().flex().items_center().min_h(px(34.)).px(px(12.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border()).text_size(px(13.)).child(div().flex_1().min_w(px(0.)).overflow_hidden().child(f.clone())))
        };
        let mut grid = div().grid().grid_cols(2).gap(px(14.));
        for (i, f) in self.fields.iter().enumerate() {
            grid = grid.child(field(i, f));
        }
        let ctx = if self.context.is_empty() { "default".to_string() } else { self.context.clone() };
        let dirty = self.defaults_now(cx) != load_defaults(&self.context);
        let defaults = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .p(px(18.))
            .rounded(px(13.2))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .child(div().flex().items_center().justify_between().child(sans(16.).font_weight(FontWeight::SEMIBOLD).child("Self-hosted app defaults")).child(mono(11.).text_color(t::fg3()).px(px(8.)).py(px(4.)).rounded(px(4.8)).bg(t::sunken()).border_1().border_color(t::border()).child(format!("context: {ctx}"))))
            .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child("Defaults the catalog install wizard fills in for new self-hosted apps. Stored on this machine per cluster context; nothing is written to the cluster."))
            .child(grid)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(sans(12.).text_color(t::fg3()).child("Saved on this machine only."))
                    .child(div().flex_1())
                    .when(self.saved, |d| d.child(div().flex().items_center().gap(px(4.)).child(icon("check", 14., t::ok())).child(sans(12.).text_color(t::ok()).child("Saved"))))
                    .child(ui::button("defaults-cancel", None, "Cancel").when(!dirty, |d| d.opacity(0.5)).on_click(cx.listener(|this, _, _, cx| {
                        this.context = "\u{0}".into();
                        cx.notify();
                    })))
                    .child(ui::button("defaults-save", None, "Save defaults").on_click(cx.listener(|this, _, _, cx| {
                        let d = this.defaults_now(cx);
                        this.saved = save_defaults(&this.context, &d).is_ok();
                        cx.notify();
                    }))),
            );
        div().flex().flex_col().gap(px(16.)).child(defaults).child(self.render_debug_image(cx)).into_any_element()
    }

    /// The debug container sheet's custom image, beside busybox and netshoot.
    fn render_debug_image(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let text = self.debug_image.read(cx).text().trim().to_string();
        let valid = crate::pod_shell::valid_image(&text);
        let dirty = text != crate::pod_shell::custom_image().unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(18.))
            .rounded(px(13.2))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .child(sans(16.).font_weight(FontWeight::SEMIBOLD).child("Debug container image"))
            .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child(format!(
                "A pod's Debug button offers busybox and netshoot. Add your own image here (for example one with your usual tools) and it shows as a third choice. Leave it empty for {}.",
                crate::pod_shell::DEFAULT_IMAGE
            )))
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_h(px(34.))
                    .px(px(12.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(if valid { t::border() } else { t::bad() })
                    .text_size(px(13.))
                    .font_family(t::MONO)
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(self.debug_image.clone())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(!valid, |d| d.child(sans(12.).text_color(t::bad()).child("That isn't an image reference.")))
                    .child(div().flex_1())
                    .when(self.debug_saved, |d| d.child(div().flex().items_center().gap(px(4.)).child(icon("check", 14., t::ok())).child(sans(12.).text_color(t::ok()).child("Saved"))))
                    .child(ui::button("debug-image-save", None, "Save image").when(!dirty || !valid, |d| d.opacity(0.5)).on_click(cx.listener(|this, _, _, cx| {
                        let text = this.debug_image.read(cx).text().to_string();
                        if crate::pod_shell::valid_image(&text) {
                            crate::pod_shell::save_custom_image(&text);
                            this.debug_saved = true;
                        }
                        cx.notify();
                    }))),
            )
            .into_any_element()
    }

    /// KeyboardTab.capture: record, refuse a clash, warn about inert bindings.
    fn capture(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(id) = self.recording else { return };
        cx.stop_propagation();
        if ev.keystroke.key == "escape" {
            self.recording = None;
            cx.notify();
            return;
        }
        let Some(spec) = sc::spec_from_keystroke(&ev.keystroke) else { return };
        self.recording = None;
        if let Some(clash) = sc::find_conflict(&spec, id, &sc::overrides()) {
            self.problem = Some((id, format!("{} is already {}.", sc::format(&spec), sc::def(clash).label)));
            cx.notify();
            return;
        }
        let inert = !spec.has_modifier();
        sc::set_override(id, Some(spec));
        self.problem = inert.then(|| (id, "This binding will not fire while you are typing in a text field.".to_string()));
        cx.notify();
    }

    fn render_keyboard(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let ov = sc::overrides();
        let ghost = |id: String, label: &'static str, enabled: bool| {
            sans(12.8)
                .id(gpui::SharedString::from(id))
                .flex()
                .items_center()
                .h(px(30.))
                .px(px(10.))
                .rounded(px(4.8))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t::fg())
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(t::white_a(0x0d))))
                .when(!enabled, |d| d.opacity(0.5))
                .child(label)
        };
        let mut page = div()
            .id("keyboard-tab")
            .track_focus(&self.rec_focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.capture(ev, cx)))
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(sans(13.).flex_1().text_color(t::fg2()).line_height(px(20.)).child("Rebind any shortcut. Recording replaces the current binding once you press a combination no other command uses."))
                    .child(ui::button("shortcuts-reset-all", None, "Reset all").flex_none().on_click(cx.listener(|this, _, _, cx| {
                        sc::reset_all();
                        this.problem = None;
                        this.recording = None;
                        cx.notify();
                    }))),
            );
        for group in sc::GROUPS {
            let mut g = div().flex().flex_col().gap(px(2.)).child(div().pb(px(6.)).child(mono(10.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child(group.to_uppercase())));
            for c in sc::COMMANDS.iter().filter(|c| c.group == group) {
                let id = c.id;
                let spec = sc::resolve_spec(id, &ov);
                let overridden = ov.contains_key(c.key);
                let recording = self.recording == Some(id);
                let binding = if recording {
                    sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("Press a key combination, Escape to cancel").into_any_element()
                } else if let Some(spec) = &spec {
                    mono(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).px(px(6.)).py(px(4.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border()).child(sc::format(spec)).into_any_element()
                } else {
                    sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child("Not bound").into_any_element()
                };
                let problem = self.problem.as_ref().filter(|p| p.0 == id).map(|p| p.1.clone());
                g = g.child(
                    div()
                        .flex()
                        .flex_col()
                        .border_b_1()
                        .border_color(t::border())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .py(px(10.))
                                .child(sans(13.).child(c.label))
                                .child(div().flex_1())
                                .child(binding)
                                .child(ui::button(gpui::SharedString::from(format!("record-{}", c.key)), None, "Record").on_click(cx.listener(move |this, _, window, cx| {
                                    this.problem = None;
                                    this.recording = Some(id);
                                    window.focus(&this.rec_focus, cx);
                                    cx.notify();
                                })))
                                .child(ghost(format!("reset-{}", c.key), "Reset", overridden).when(overridden, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        this.problem = None;
                                        sc::reset(id);
                                        cx.notify();
                                    }))
                                })),
                        )
                        .children(problem.map(|p| div().pb(px(10.)).child(sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::warn()).child(p)))),
                );
            }
            page = page.child(g);
        }
        page.into_any_element()
    }
}

fn connection_look(c: Connection) -> (Rgba, &'static str) {
    match c {
        Connection::Connected => (t::ok(), "Connected"),
        Connection::NotInstalled => (t::warn(), "Not installed"),
        Connection::NotSignedIn => (t::warn(), "Not signed in"),
        Connection::ComingSoon => (t::fg3(), "Coming soon"),
    }
}

fn step_row(n: usize, text: String, done: bool) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .size(px(20.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(if done { t::ok() } else { t::white_a(0x14) })
                .child(if done { icon("check", 12., t::inverse()).into_any_element() } else { mono(10.).text_color(t::fg2()).child(n.to_string()).into_any_element() }),
        )
        .child(sans(13.).text_color(if done { t::fg() } else { t::fg2() }).child(text))
}

fn switch(id: gpui::ElementId, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(34.))
        .h(px(20.))
        .p(px(2.))
        .rounded_full()
        .cursor_pointer()
        .flex()
        .when(on, |d| d.justify_end())
        .bg(if on { t::accent() } else { t::white_a(0x1f) })
        .child(div().size(px(16.)).rounded_full().bg(t::fg()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip() {
        let dir = std::env::temp_dir().join(format!("rigel-set-{}", std::process::id()));
        // SAFETY: tests in this module run single-threaded over this variable.
        unsafe { std::env::set_var("RIGEL_USER_DATA_DIR", &dir) };
        let d = SelfHostDefaults { ingress_domain: " apps.home ".into(), image_pull_secret: "regcred".into(), ..Default::default() };
        save_defaults("ctx-a", &d).unwrap();
        let got = load_defaults("ctx-a");
        assert_eq!(got.ingress_domain, "apps.home");
        assert_eq!(got.image_pull_secret, "regcred");
        assert_eq!(load_defaults("ctx-b"), SelfHostDefaults::default());
        let _ = std::fs::remove_dir_all(&dir);
        unsafe { std::env::remove_var("RIGEL_USER_DATA_DIR") };
    }
}
