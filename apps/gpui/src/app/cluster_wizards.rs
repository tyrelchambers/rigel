//! The two ways in that create a context rather than paste one, ported from
//! ConnectWizard.tsx (cloud providers: check the CLI, sign-in, pick params,
//! list, connect) and CreateClusterBody.tsx (kind / k3d on Docker). Both live
//! in the rail's add-cluster dialog and inline in onboarding's Cluster step.
//!
//! The reads (is the CLI there, who is signed in, which clusters exist) run
//! as the wizard needs them. The two writes, connecting a cloud cluster and
//! creating a local one, open the confirm sheet with the exact commands first
//! (crate::actions, `ui:clusterConnect` / `ui:clusterCreate`); only its
//! Execute runs them, against the kubeconfig, backed up first.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::cloud_connect::{self as cc, CloudCluster, ClusterTools, Descriptor, Os, Params, PROVIDERS, Tool, WizardStep};
use crate::clusters as cl;

/// Where a wizard was opened: the rail's dialog, or onboarding's Cluster step
/// (where it hands its one action to the footer and ends by going back).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Host {
    Dialog,
    Onboarding,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Phase {
    Checking,
    NeedsCli,
    NeedsExtra,
    NeedsLogin,
    NeedsParams,
    Listing,
    Pick,
    Connecting,
    Error,
}

pub(crate) struct ParamField {
    pub key: &'static str,
    pub label: &'static str,
    pub options: Vec<String>,
    pub value: String,
    pub from_default: bool,
}

/// ConnectWizard's state for one provider.
pub(crate) struct ConnectFlow {
    pub provider: usize,
    pub phase: Phase,
    pub clusters: Vec<CloudCluster>,
    pub error: Option<String>,
    pub account: Option<String>,
    pub fields: Vec<ParamField>,
    pub params: Params,
    /// The param dropdown that's open.
    pub open_field: Option<usize>,
    pub show_details: bool,
    /// Bumped on every re-check so a stale probe's answer is dropped.
    pub generation: u64,
    /// The cluster whose connect is in the confirm sheet or running.
    pub pending: Option<String>,
}

impl ConnectFlow {
    fn descriptor(&self) -> &'static Descriptor {
        &PROVIDERS[self.provider]
    }
}

/// CreateClusterBody's state.
pub(crate) struct CreateFlow {
    pub tools: Option<ClusterTools>,
    pub checking: bool,
    pub tool: Tool,
    pub version: &'static str,
    pub version_open: bool,
    pub name: Entity<TextInput>,
    pub creating: bool,
    pub lines: Vec<String>,
    pub error: Option<String>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub scroll: gpui::ScrollHandle,
}

impl CreateFlow {
    pub(crate) fn new(cx: &mut Context<RigelApp>) -> Self {
        CreateFlow {
            tools: None,
            checking: false,
            tool: Tool::Kind,
            version: "default",
            version_open: false,
            name: cx.new(|cx| TextInput::new("dev", cx)),
            creating: false,
            lines: Vec::new(),
            error: None,
            cancel: None,
            scroll: gpui::ScrollHandle::new(),
        }
    }
}

fn pid(prefix: &str, n: usize) -> gpui::ElementId {
    gpui::ElementId::Name(format!("{prefix}-{n}").into())
}

/// A text link with a trailing external-link glyph (opens the browser).
fn ext_link(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, url: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(4.))
        .cursor_pointer()
        .child(sans(12.).text_color(t::accent()).child(label.into()))
        .child(icon("external-link", 11., t::accent()))
        .on_click(move |_, _, cx| cx.open_url(url))
}

/// Primary (accent) button, as the rail's dialogs draw it.
fn primary(id: impl Into<gpui::ElementId>, ic: Option<&'static str>, label: impl Into<SharedString>, enabled: bool) -> gpui::Stateful<gpui::Div> {
    let fg = if enabled { t::inverse() } else { t::fg3() };
    sans(12.8)
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(32.))
        .px(px(12.))
        .rounded(px(6.))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(if enabled { t::accent() } else { t::white_a(0x0d) })
        .text_color(fg)
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.opacity(0.9)))
        .children(ic.map(|i| icon(i, 14., fg)))
        .child(label.into())
}

impl RigelApp {
    // ── shared ──────────────────────────────────────────────────────────────

    /// Copy `text` and show "Copied" on the box it came from for 1.5s.
    fn wizard_copy(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
        self.clusters.copied = Some(text.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let _ = this.update(cx, |app, cx| {
                if app.clusters.copied.as_deref() == Some(text.as_str()) {
                    app.clusters.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// ConnectWizard's CommandField: `$ command │ Copy`, and the alternative
    /// under it when the command carries a `# or: …`.
    fn command_field(&self, id: impl Into<SharedString>, command: &str, cx: &mut Context<Self>) -> gpui::Div {
        let id: SharedString = id.into();
        let (primary_cmd, alt) = cc::split_command(command);
        let copied = self.clusters.copied.as_deref() == Some(primary_cmd.as_str());
        let text = primary_cmd.clone();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .rounded(px(8.4))
                    .overflow_hidden()
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border_strong())
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .gap(px(6.))
                            .px(px(10.))
                            .py(px(7.))
                            .child(mono(12.).flex_none().text_color(t::fg3()).child("$"))
                            .child(mono(12.).min_w(px(0.)).truncate().text_color(t::fg2()).child(primary_cmd)),
                    )
                    .child(div().w(px(1.)).h(px(30.)).bg(t::border_strong()))
                    .child(
                        div()
                            .id(SharedString::from(format!("{id}-copy")))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(4.))
                            .px(px(10.))
                            .py(px(7.))
                            .cursor_pointer()
                            .child(icon(if copied { "check" } else { "copy" }, 12., if copied { t::fg2() } else { t::accent() }))
                            .child(mono(12.).text_color(if copied { t::fg2() } else { t::accent() }).child(if copied { "Copied" } else { "Copy" }))
                            .on_click(cx.listener(move |this, _, _, cx| this.wizard_copy(text.clone(), cx))),
                    ),
            )
            .children(alt.map(|a| mono(11.).mt(px(4.)).text_color(t::fg3()).child(format!("or  {a}"))))
    }

    // ── connect (ConnectWizard) ─────────────────────────────────────────────

    /// Pick a provider: the wizard starts with its check.
    pub(crate) fn open_provider(&mut self, provider: usize, cx: &mut Context<Self>) {
        self.clusters.connect = Some(ConnectFlow {
            provider,
            phase: Phase::Checking,
            clusters: Vec::new(),
            error: None,
            account: None,
            fields: Vec::new(),
            params: Params::new(),
            open_field: None,
            show_details: false,
            generation: 0,
            pending: None,
        });
        self.connect_check(cx);
    }

    fn connect_flow(&mut self, generation: u64) -> Option<&mut ConnectFlow> {
        self.clusters.connect.as_mut().filter(|f| f.generation == generation)
    }

    /// `runCheck`: CLI → extras → sign-in → params → list.
    fn connect_check(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.clusters.connect.as_mut() else { return };
        f.generation += 1;
        f.phase = Phase::Checking;
        f.error = None;
        f.open_field = None;
        let (g, d) = (f.generation, f.descriptor());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let check = cx.background_spawn(async move { cc::check(d, &|b, a| cc::run(b, a, None)) }).await;
            let step = cc::next_step(&check);
            let ok = this.update(cx, |app, cx| {
                let Some(f) = app.connect_flow(g) else { return false };
                f.account = check.account.clone();
                f.phase = match step {
                    WizardStep::NeedsCli => Phase::NeedsCli,
                    WizardStep::NeedsExtra => Phase::NeedsExtra,
                    WizardStep::NeedsLogin => Phase::NeedsLogin,
                    WizardStep::Ready => Phase::Checking,
                };
                cx.notify();
                step == WizardStep::Ready
            });
            if !ok.unwrap_or(false) {
                return;
            }
            if d.required_params.is_empty() {
                let _ = this.update(cx, |app, cx| app.connect_list(Params::new(), cx));
                return;
            }
            let fields = cx
                .background_spawn(async move {
                    d.required_params
                        .iter()
                        .map(|spec| {
                            let (options, def) = cc::param_options(d, spec, &|b, a| cc::run(b, a, None));
                            let value = def.clone().or_else(|| options.first().cloned()).unwrap_or_default();
                            ParamField { key: spec.key, label: spec.label, options, value, from_default: def.is_some() }
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(f) = app.connect_flow(g) {
                    f.fields = fields;
                    f.phase = Phase::NeedsParams;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// `listClusters`.
    fn connect_list(&mut self, params: Params, cx: &mut Context<Self>) {
        let Some(f) = self.clusters.connect.as_mut() else { return };
        f.params = params.clone();
        f.phase = Phase::Listing;
        f.open_field = None;
        let (g, d) = (f.generation, f.descriptor());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { cc::list(d, &params, &|b, a| cc::run(b, a, None)) }).await;
            let _ = this.update(cx, |app, cx| {
                if let Some(f) = app.connect_flow(g) {
                    match r {
                        Ok(cs) => {
                            f.clusters = cs;
                            f.phase = Phase::Pick;
                        }
                        Err(e) => {
                            f.show_details = cc::diagnose(d, &e).is_none();
                            f.error = Some(e);
                            f.phase = Phase::Error;
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Picking a cluster opens the confirm sheet with the exact commands.
    fn connect_confirm(&mut self, cluster: CloudCluster, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.clusters.connect.as_mut() else { return };
        let d = f.descriptor();
        let steps = cc::connect_steps(d, &cluster, &f.params);
        f.pending = Some(cluster.name.clone());
        let action = Action {
            label: Some(format!("Connect to \"{}\"", cluster.name)),
            steps: Some(steps),
            ..Action::new("ui:clusterConnect")
        };
        actions::open_confirm(self, action, window, cx);
    }

    /// The sheet's Execute for a connect or a create (crate::actions::run).
    pub(crate) fn run_cluster_write(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(steps) = action.steps.clone().filter(|s| !s.is_empty()) else { return };
        let kubeconfig = cl::kubeconfig_path();
        if action.kind == "ui:clusterCreate" {
            return self.run_create(steps[0].clone(), kubeconfig, cx);
        }
        let Some(f) = self.clusters.connect.as_mut() else { return };
        f.phase = Phase::Connecting;
        f.error = None;
        let (g, d) = (f.generation, f.descriptor());
        let name = f.pending.clone().unwrap_or_default();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { cc::connect(&steps, &kubeconfig) }).await;
            let _ = this.update(cx, |app, cx| {
                match r {
                    Ok(done) => {
                        let desc = done.backup.as_ref().map(|b| format!("Kubeconfig backed up to {}", b.display()));
                        app.toasts.update(cx, |t, cx| t.success(format!("Connected to \"{name}\""), desc, cx));
                        let prefer = app.clusters.list.is_empty().then_some(done.context).flatten();
                        app.refresh_contexts(prefer, cx);
                        app.wizard_done(cx);
                    }
                    Err((_, e)) => {
                        if let Some(f) = app.connect_flow(g) {
                            f.show_details = cc::diagnose(d, &e).is_none();
                            f.error = Some(e);
                            f.phase = Phase::Error;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `onDone`: the dialog closes; in onboarding the step goes back to its cards.
    fn wizard_done(&mut self, cx: &mut Context<Self>) {
        self.clusters.connect = None;
        if let Some(o) = self.clusters.onboarding.as_mut() {
            o.subflow = None;
        } else {
            self.clusters.dialog = None;
        }
        cx.notify();
    }

    /// The provider grid, or the picked provider's wizard.
    pub(super) fn render_connect_body(&self, cx: &mut Context<Self>) -> gpui::Div {
        match &self.clusters.connect {
            Some(f) => self.render_wizard(f, cx),
            None => self.render_provider_grid(cx),
        }
    }

    fn render_wizard(&self, f: &ConnectFlow, cx: &mut Context<Self>) -> gpui::Div {
        let d = f.descriptor();
        match f.phase {
            Phase::Checking | Phase::Listing | Phase::Connecting => {
                let msg = match f.phase {
                    Phase::Connecting => "Connecting…",
                    Phase::Listing => "Loading clusters…",
                    _ => "Checking your setup…",
                };
                div().child(sans(12.).text_color(t::fg2()).child(msg))
            }
            Phase::NeedsCli => {
                let detected = Os::current();
                let mut cards = div().flex().flex_col().gap(px(8.));
                for (i, os) in [Os::Mac, Os::Linux, Os::Windows].into_iter().enumerate() {
                    let cmd = d.install_for(os);
                    let is = os == detected;
                    let glyph = match os {
                        Os::Mac => "brand-apple",
                        Os::Linux => "brand-linux",
                        Os::Windows => "brand-windows",
                    };
                    cards = cards.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .p(px(14.))
                            .rounded(px(10.8))
                            .bg(t::elevated())
                            .border_1()
                            .border_color(if is { t::accent() } else { t::border() })
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.))
                                            .child(icon(glyph, 14., t::fg()))
                                            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(os.label()))
                                            .when(is, |d| d.child(sans(10.).px(px(6.)).py(px(1.)).rounded(px(6.)).bg(t::accent_dim()).text_color(t::accent()).font_weight(FontWeight::MEDIUM).child("Detected"))),
                                    )
                                    .child(mono(11.).text_color(t::fg3()).child(cc::pkg_label(cmd).to_string())),
                            )
                            .child(self.command_field(format!("cli-{i}"), cmd, cx)),
                    );
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(format!("Install the {} CLI", d.display_name)))
                            .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child("Pick your platform, run the command in your terminal, then re-check.")),
                    )
                    .child(cards)
                    .child(div().flex().justify_between().items_center().child(ext_link("cli-docs", "Install docs", d.install_docs)).child(Self::recheck_btn("cli-recheck", cx)))
            }
            Phase::NeedsExtra => match &d.extra_install {
                Some(x) => div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(format!("Install {}", x.binary)))
                            .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child(format!("kubectl needs {} to reach {} clusters. Install it, then re-check.", x.binary, d.display_name))),
                    )
                    .child(self.command_field("extra", x.command, cx))
                    .child(div().flex().justify_between().items_center().child(ext_link("extra-docs", "Plugin docs", x.docs_url)).child(Self::recheck_btn("extra-recheck", cx))),
                None => div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child(format!(
                        "kubectl needs an extra command-line tool to reach {0} clusters. Install it from the {0} docs, then re-check.",
                        d.display_name
                    )))
                    .child(div().flex().justify_end().child(Self::recheck_btn("extra-recheck", cx))),
            },
            Phase::NeedsLogin => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child(d.login_explanation))
                .child(self.command_field("login", d.login_command, cx))
                .child(div().flex().child(Self::recheck_btn("login-recheck", cx))),
            Phase::NeedsParams => self.render_params(f, cx),
            Phase::Error => self.render_connect_error(f, cx),
            Phase::Pick => self.render_pick(f, cx),
        }
    }

    fn recheck_btn(id: &'static str, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        primary(id, None, "Re-check", true).on_click(cx.listener(|this, _, _, cx| this.connect_check(cx)))
    }

    fn render_params(&self, f: &ConnectFlow, cx: &mut Context<Self>) -> gpui::Div {
        let d = f.descriptor();
        let mut col = div().flex().flex_col().gap(px(16.));
        for (i, field) in f.fields.iter().enumerate() {
            let open = f.open_field == Some(i);
            let mut block = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(mono(11.).text_color(t::fg3()).child(field.label.to_uppercase()))
                .child(
                    div()
                        .id(pid("param", i))
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(8.4))
                        .bg(t::sunken())
                        .border_1()
                        .border_color(if open { t::accent() } else { t::border_strong() })
                        .cursor_pointer()
                        .child(mono(12.).text_color(t::fg()).child(field.value.clone()))
                        .child(icon(if open { "chevron-up" } else { "chevron-down" }, 14., t::fg2()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(f) = this.clusters.connect.as_mut() {
                                f.open_field = if f.open_field == Some(i) { None } else { Some(i) };
                            }
                            cx.notify();
                        })),
                );
            if open {
                let mut list = div().id(pid("param-list", i)).flex().flex_col().max_h(px(220.)).overflow_y_scroll().p(px(4.)).rounded(px(8.4)).bg(t::elevated()).border_1().border_color(t::border_strong());
                for (j, o) in field.options.iter().enumerate() {
                    let v = o.clone();
                    list = list.child(
                        ui::menu_item(pid(&format!("param-{i}-opt"), j), None, o.clone(), false, *o == field.value).on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(f) = this.clusters.connect.as_mut() {
                                if let Some(fl) = f.fields.get_mut(i) {
                                    fl.value = v.clone();
                                }
                                f.open_field = None;
                            }
                            cx.notify();
                        })),
                    );
                }
                block = block.child(list);
            }
            if field.from_default {
                block = block.child(sans(11.).text_color(t::fg3()).child(format!("Pre-selected from your {} CLI config.", d.display_name)));
            }
            col = col.child(block);
        }
        let can = f.fields.iter().all(|f| !f.value.is_empty());
        col.child(
            div().flex().justify_end().child(primary("params-go", None, "Continue", can).when(can, |b| {
                b.on_click(cx.listener(|this, _, _, cx| {
                    let Some(f) = this.clusters.connect.as_ref() else { return };
                    let p: Params = f.fields.iter().map(|f| (f.key.to_string(), f.value.clone())).collect();
                    this.connect_list(p, cx);
                }))
            })),
        )
    }

    /// ConnectWizard's ErrorPanel.
    fn render_connect_error(&self, f: &ConnectFlow, cx: &mut Context<Self>) -> gpui::Div {
        let d = f.descriptor();
        let error = f.error.clone().unwrap_or_else(|| "The connection failed.".into());
        let hint = cc::diagnose(d, &error);
        let copied = self.clusters.copied.as_deref() == Some(error.as_str());
        let mut head_text = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .min_w(px(0.))
            .flex_1()
            .child(sans(16.).font_weight(FontWeight::SEMIBOLD).child(hint.map_or_else(|| format!("Couldn't reach {}", d.display_name), |h| h.title.to_string())))
            .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child(if hint.is_some() {
                "Grant the access below, then try again.".to_string()
            } else {
                format!("This is usually a permissions or configuration issue on the {} side.", d.display_name)
            }));
        if let Some(a) = &f.account {
            head_text = head_text.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .mt(px(2.))
                    .child(icon("user", 13., t::fg3()))
                    .child(sans(12.).flex_none().text_color(t::fg3()).child("Signed in as"))
                    .child(mono(12.).min_w(px(0.)).truncate().text_color(t::fg2()).child(a.clone())),
            );
        }
        let mut col = div().flex().flex_col().gap(px(16.)).child(
            div()
                .flex()
                .items_start()
                .gap(px(12.))
                .child(div().flex().flex_none().items_center().justify_center().size(px(36.)).rounded(px(8.4)).bg(t::elevated()).child(icon("shield-alert", 19., t::bad())))
                .child(head_text),
        );
        if let Some(h) = hint {
            let mut steps = div().flex().flex_col().gap(px(9.));
            for (i, s) in h.steps.iter().enumerate() {
                steps = steps.child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(9.))
                        .child(div().flex().flex_none().items_center().justify_center().size(px(18.)).rounded_full().bg(t::accent_dim()).child(mono(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child((i + 1).to_string())))
                        .child(sans(12.).flex_1().min_w(px(0.)).text_color(t::fg2()).line_height(px(18.)).child(*s)),
                );
            }
            col = col.child(div().flex().flex_col().gap(px(11.)).p(px(14.)).rounded(px(10.8)).bg(t::elevated()).border_1().border_color(t::border()).child(mono(11.).text_color(t::fg3()).child("HOW TO FIX")).child(steps));
        }
        let err2 = error.clone();
        let mut details = div().flex().flex_col().gap(px(8.)).child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .id("err-details")
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .cursor_pointer()
                        .child(icon(if f.show_details { "chevron-up" } else { "chevron-down" }, 15., t::fg2()))
                        .child(sans(12.).text_color(t::fg2()).child("Error details"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(f) = this.clusters.connect.as_mut() {
                                f.show_details = !f.show_details;
                            }
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("err-copy")
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .cursor_pointer()
                        .child(icon(if copied { "check" } else { "copy" }, 12., if copied { t::fg2() } else { t::accent() }))
                        .child(sans(12.).text_color(if copied { t::fg2() } else { t::accent() }).child(if copied { "Copied" } else { "Copy" }))
                        .on_click(cx.listener(move |this, _, _, cx| this.wizard_copy(err2.clone(), cx))),
                ),
        );
        if f.show_details {
            details = details.child(div().px(px(12.)).py(px(10.)).rounded(px(8.4)).bg(t::sunken()).border_1().border_color(t::border()).child(mono(11.).text_color(t::fg2()).line_height(px(16.)).child(error)));
        }
        col.child(details).child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .pt(px(6.))
                .child(match hint {
                    Some(h) => ext_link("err-docs", h.docs_label, h.docs_url).into_any_element(),
                    None => div().into_any_element(),
                })
                .child(primary("err-retry", Some("refresh-cw"), "Try again", true).on_click(cx.listener(|this, _, _, cx| this.connect_check(cx)))),
        )
    }

    /// The cluster list, or the empty account.
    fn render_pick(&self, f: &ConnectFlow, cx: &mut Context<Self>) -> gpui::Div {
        let d = f.descriptor();
        if f.clusters.is_empty() {
            let mut col = div().flex().flex_col().gap(px(20.));
            if let Some(a) = &f.account {
                col = col.child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .px(px(14.))
                        .py(px(11.))
                        .rounded(px(10.8))
                        .bg(t::elevated())
                        .border_1()
                        .border_color(t::border())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .min_w(px(0.))
                                .child(div().flex().flex_none().items_center().justify_center().size(px(32.)).rounded_full().bg(t::accent_dim()).border_1().border_color(t::accent()).child(icon("user", 14., t::accent())))
                                .child(div().flex().flex_col().gap(px(2.)).min_w(px(0.)).child(mono(10.).text_color(t::fg3()).child("CONNECTED ACCOUNT")).child(sans(12.).font_weight(FontWeight::MEDIUM).truncate().child(a.clone()))),
                        )
                        .child(div().flex().flex_none().items_center().gap(px(6.)).child(div().size(px(7.)).rounded_full().bg(t::ok())).child(mono(11.).text_color(t::ok()).child("Authenticated"))),
                );
            }
            let console = d.console_url;
            let login = d.login_command.to_string();
            let copied = self.clusters.copied.as_deref() == Some(d.login_command);
            return col
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.))
                        .py(px(10.))
                        .child(div().flex().items_center().justify_center().size(px(56.)).rounded_full().bg(t::elevated()).border_1().border_color(t::border()).child(icon("cloud-off", 24., t::fg2())))
                        .child(sans(18.).font_weight(FontWeight::BOLD).child("No clusters in this account"))
                        .child(
                            sans(12.)
                                .max_w(px(380.))
                                .text_center()
                                .text_color(t::fg2())
                                .line_height(px(18.))
                                .child(format!("This {} account doesn't have any Kubernetes clusters yet. Create one, then re-check.", d.display_name)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            sans(12.)
                                .id("pick-console")
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .px(px(18.))
                                .py(px(11.))
                                .rounded(px(8.4))
                                .bg(t::accent())
                                .text_color(t::inverse())
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .child(icon("external-link", 14., t::inverse()))
                                .child(format!("Open {}", d.display_name))
                                .on_click(move |_, _, cx| cx.open_url(console)),
                        )
                        .child(
                            sans(12.)
                                .id("pick-recheck")
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .px(px(18.))
                                .py(px(11.))
                                .rounded(px(8.4))
                                .bg(t::elevated())
                                .border_1()
                                .border_color(t::border())
                                .font_weight(FontWeight::MEDIUM)
                                .cursor_pointer()
                                .child(icon("refresh-cw", 14., t::fg()))
                                .child("Re-check")
                                .on_click(cx.listener(|this, _, _, cx| this.connect_check(cx))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .items_center()
                        .gap(px(8.))
                        .child(sans(12.).text_color(t::fg3()).child("Wrong account?"))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .overflow_hidden()
                                .bg(t::sunken())
                                .border_1()
                                .border_color(t::border())
                                .child(mono(12.).px(px(10.)).py(px(6.)).child(d.login_command))
                                .child(
                                    div()
                                        .id("pick-login-copy")
                                        .flex()
                                        .items_center()
                                        .px(px(8.))
                                        .py(px(6.))
                                        .border_l_1()
                                        .border_color(t::border())
                                        .cursor_pointer()
                                        .child(icon(if copied { "check" } else { "copy" }, 12., if copied { t::fg2() } else { t::accent() }))
                                        .on_click(cx.listener(move |this, _, _, cx| this.wizard_copy(login.clone(), cx))),
                                ),
                        ),
                );
        }
        let mut col = div().flex().flex_col().gap(px(6.));
        if let Some(a) = &f.account {
            col = col.child(div().flex().items_center().gap(px(5.)).mb(px(2.)).child(icon("user", 12., t::fg3())).child(sans(12.).text_color(t::fg3()).child(format!("Connected as {a}"))));
        }
        for (i, c) in f.clusters.iter().enumerate() {
            let cluster = c.clone();
            col = col.child(
                div()
                    .id(pid("pick", i))
                    .flex()
                    .justify_between()
                    .items_center()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.4))
                    .bg(t::surface())
                    .border_1()
                    .border_color(t::border_strong())
                    .cursor_pointer()
                    .hover(|s| s.bg(t::white_a(0x0a)))
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(c.name.clone()))
                    .child(sans(11.).text_color(t::fg3()).child(c.region.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| this.connect_confirm(cluster.clone(), window, cx))),
            );
        }
        col
    }

    // ── create (CreateClusterBody) ──────────────────────────────────────────

    /// Open the create flow fresh (the `active` reset) and probe the tools.
    pub(crate) fn open_create(&mut self, cx: &mut Context<Self>) {
        let c = &mut self.clusters.create;
        if !c.creating {
            c.tool = Tool::Kind;
            c.version = "default";
            c.version_open = false;
            c.lines.clear();
            c.error = None;
            c.name.update(cx, |i, cx| i.set_text("", cx));
        }
        self.clusters.copied = None;
        self.create_recheck(true, cx);
    }

    /// `useClusterTools` (re)fetch. `reset` picks k3d when it's the only tool.
    fn create_recheck(&mut self, reset: bool, cx: &mut Context<Self>) {
        if self.clusters.create.checking {
            return;
        }
        self.clusters.create.checking = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let tools = cx.background_spawn(async { cc::detect_tools(Os::current(), &|b, a| cc::run(b, a, None)) }).await;
            let _ = this.update(cx, |app, cx| {
                let c = &mut app.clusters.create;
                if reset && !c.creating && !tools.kind && tools.k3d {
                    c.tool = Tool::K3d;
                }
                c.tools = Some(tools);
                c.checking = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Create cluster → the confirm sheet with the exact command.
    fn create_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let c = &self.clusters.create;
        let name = c.name.read(cx).text().trim().to_string();
        let Ok(argv) = cc::create_argv(c.tool, &name, c.version) else { return };
        let action = Action {
            label: Some(format!("Create {} cluster \"{name}\"", c.tool.name())),
            steps: Some(vec![argv]),
            ..Action::new("ui:clusterCreate")
        };
        actions::open_confirm(self, action, window, cx);
    }

    fn run_create(&mut self, argv: Vec<String>, kubeconfig: std::path::PathBuf, cx: &mut Context<Self>) {
        let c = &mut self.clusters.create;
        if c.creating {
            return;
        }
        let context = cc::created_context(c.tool, c.name.read(cx).text().trim());
        let cancel = Arc::new(AtomicBool::new(false));
        c.creating = true;
        c.lines.clear();
        c.error = None;
        c.version_open = false;
        c.cancel = Some(cancel.clone());
        cx.notify();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<String>();
        let task = cx.background_spawn(async move {
            cc::create(&argv, &kubeconfig, cancel, |l| {
                let _ = tx.unbounded_send(l.to_string());
            })
        });
        cx.spawn(async move |this, cx| {
            while let Some(l) = rx.next().await {
                if this
                    .update(cx, |app, cx| {
                        app.clusters.create.lines.push(l);
                        app.clusters.create.scroll.scroll_to_bottom();
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |app, cx| {
                let c = &mut app.clusters.create;
                c.creating = false;
                c.cancel = None;
                match r {
                    Ok(done) => {
                        let desc = Some(match &done.backup {
                            Some(b) => format!("Kubeconfig backed up to {}", b.display()),
                            None => "Your kubeconfig couldn't be backed up.".into(),
                        });
                        app.toasts.update(cx, |t, cx| t.success(format!("Cluster \"{context}\" created"), desc, cx));
                        let prefer = app.clusters.list.is_empty().then_some(context);
                        app.refresh_contexts(prefer, cx);
                        // onDone, unless the flow was left meanwhile.
                        let in_onboarding = app.clusters.onboarding.as_ref().is_some_and(|o| o.subflow == Some(super::onboarding::Subflow::Create));
                        if in_onboarding {
                            if let Some(o) = app.clusters.onboarding.as_mut() {
                                o.subflow = None;
                            }
                        } else if app.clusters.dialog == Some(super::cluster_rail::Dialog::Create) {
                            app.clusters.dialog = None;
                        }
                    }
                    Err((_, e)) => c.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Closing the dialog mid-create stops it (`sendClusterStop`).
    pub(super) fn stop_create(&mut self) {
        if let Some(c) = &self.clusters.create.cancel {
            c.store(true, Ordering::Relaxed);
        }
    }

    /// The create body and its one action (the wizard hoists it into its footer).
    pub(super) fn render_create(&self, host: Host, cx: &mut Context<Self>) -> (gpui::Div, Option<AnyElement>) {
        let c = &self.clusters.create;
        let Some(tools) = &c.tools else {
            return (div().child(sans(14.).text_color(t::fg2()).child("Checking your environment…")), None);
        };
        let docker_ok = tools.docker_running;
        let tool_ok = tools.has(c.tool);
        let blocked = !docker_ok || !tool_ok;
        let name = c.name.read(cx).text().to_string();
        let name_err = cc::name_error(&name);
        let can_create = !blocked && name_err.is_none() && !c.creating;
        let os = tools.os;
        let prompt = if os == Os::Windows { ">" } else { "$" };

        let mut col = div().flex().flex_col().gap(px(20.));
        if host == Host::Dialog {
            col = col.child(sans(14.).text_color(t::fg2()).line_height(px(22.)).child("kind and k3d run the cluster as Docker containers on this machine. It shows up in Rigel once it's ready."));
        }
        if let Some(host) = &tools.remote_docker {
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(12.))
                    .rounded(px(8.4))
                    .bg(t::warn().alpha(0.1))
                    .border_1()
                    .border_color(t::warn().alpha(0.35))
                    .child(sans(13.).font_weight(FontWeight::MEDIUM).text_color(t::warn()).child(format!("Docker runs on {host}, not this computer")))
                    .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child(
                        "The cluster would be created on that machine, and its kubeconfig points at that machine's 127.0.0.1, so Rigel here couldn't reach it. Switch Docker to a local engine (docker context use default) to create a cluster you can use from this computer.",
                    )),
            );
        }
        // Tool: both always listed and selectable.
        let mut seg = div().flex().w_full().gap(px(4.)).p(px(4.)).rounded(px(8.4)).bg(t::sunken()).border_1().border_color(t::border());
        for tool in [Tool::Kind, Tool::K3d] {
            let sel = c.tool == tool;
            seg = seg.child(
                div()
                    .id(SharedString::from(format!("cc-tool-{}", tool.name())))
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(6.))
                    .when(sel, |d| d.bg(t::white_a(0x12)))
                    .when(!c.creating, |d| d.cursor_pointer())
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).text_color(if sel { t::fg() } else { t::fg2() }).child(tool.name()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.clusters.create.creating {
                            this.clusters.create.tool = tool;
                            cx.notify();
                        }
                    })),
            );
        }
        col = col.child(div().flex().flex_col().gap(px(6.)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child("Tool")).child(seg));

        let action: Option<AnyElement>;
        if blocked {
            if !tool_ok {
                let (cmd, manager) = cc::tool_install(c.tool, os);
                let missing = manager.filter(|m| tools.installer.is_some_and(|(id, present)| id == *m && !present));
                let mut block = div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(format!("Install {} on {}", c.tool.name(), os.label())))
                    .child(self.command_box("cc-install", cmd, prompt, cx));
                if let Some(m) = missing {
                    let (label, url) = m.help();
                    block = block.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(4.))
                            .child(sans(12.).text_color(t::warn()).child(format!("{label} isn't installed, so this command won't run yet.")))
                            .child(sans(12.).id("cc-get-manager").font_weight(FontWeight::MEDIUM).underline().text_color(t::warn()).cursor_pointer().child(format!("Install {}", m.bin())).on_click(move |_, _, cx| cx.open_url(url)))
                            .child(sans(12.).text_color(t::warn()).child("first, or use the manual steps.")),
                    );
                }
                let docs = cc::tool_docs(c.tool);
                block = block.child(div().flex().child(sans(12.).id("cc-tool-docs").text_color(t::accent()).cursor_pointer().hover(|s| s.underline()).child(format!("Other ways to install {}", c.tool.name())).on_click(move |_, _, cx| cx.open_url(docs))));
                col = col.child(block);
            }
            if !docker_ok {
                let mut block = div().flex().flex_col().gap(px(8.)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(format!("Start Docker Desktop on {}", os.label())));
                block = match cc::docker_start(os) {
                    Ok(cmd) => block.child(self.command_box("cc-docker", cmd, prompt, cx)),
                    Err(text) => block.child(sans(14.).text_color(t::fg2()).line_height(px(22.)).child(text)),
                };
                block = block.child(div().flex().child(sans(12.).id("cc-docker-docs").text_color(t::accent()).cursor_pointer().hover(|s| s.underline()).child("Get Docker Desktop").on_click(|_, _, cx| cx.open_url(cc::DOCKER_DOCS))));
                col = col.child(block);
            }
            let tn = c.tool.name();
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(10.8))
                    .overflow_hidden()
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::white_a(0x14))
                    .child(status_row(tool_ok, format!("{tn} is installed"), format!("{tn} is not installed"), "Install it with the command above, then re-check", "Not found"))
                    .child(div().h(px(1.)).bg(t::white_a(0x0a)))
                    .child(status_row(docker_ok, "Docker is running".into(), "Docker is not running".into(), "Start Docker, then re-check", "Not running")),
            );
            let checking = c.checking;
            let recheck = |host: Host| {
                let label = if checking { "Checking…" } else { "Re-check" };
                let b = if host == Host::Onboarding {
                    primary("cc-recheck", Some("refresh-cw"), label, !checking)
                } else {
                    sans(12.)
                        .id("cc-recheck")
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(28.))
                        .px(px(10.))
                        .rounded(px(6.))
                        .bg(t::white_a(0x14))
                        .font_weight(FontWeight::MEDIUM)
                        .when(!checking, |d| d.cursor_pointer().hover(|s| s.bg(t::white_a(0x1f))))
                        .when(checking, |d| d.opacity(0.5))
                        .child(icon("refresh-cw", 13., t::fg()))
                        .child(label)
                };
                b.on_click(cx.listener(|this, _, _, cx| this.create_recheck(false, cx)))
            };
            if host == Host::Onboarding {
                action = Some(recheck(host).into_any_element());
            } else {
                col = col.child(div().flex().items_center().gap(px(12.)).child(recheck(host)).child(sans(12.).text_color(t::fg2()).child("Run the steps above, then re-check.")));
                action = None;
            }
        } else {
            let field = |d: gpui::Div| d.w_full().px(px(12.)).py(px(8.)).rounded(px(6.)).border_1().border_color(t::border_strong()).text_size(px(14.));
            let mut name_block = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child("Cluster name"))
                .child(field(div()).when(c.creating, |d| d.opacity(0.5)).child(c.name.clone()));
            if let Some(e) = name_err.filter(|_| !name.is_empty()) {
                name_block = name_block.child(sans(12.).text_color(t::bad()).child(e));
            }
            col = col.child(name_block);
            let label = cc::K8S_VERSIONS.iter().find(|v| v.0 == c.version).map_or("Latest", |v| v.1);
            let mut ver = div().flex().flex_col().gap(px(6.)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child("Kubernetes version")).child(
                field(div())
                    .id("cc-version")
                    .flex()
                    .items_center()
                    .justify_between()
                    .when(!c.creating, |d| d.cursor_pointer())
                    .when(c.creating, |d| d.opacity(0.5))
                    .child(sans(14.).child(label))
                    .child(icon(if c.version_open { "chevron-up" } else { "chevron-down" }, 14., t::fg2()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let c = &mut this.clusters.create;
                        if !c.creating {
                            c.version_open = !c.version_open;
                        }
                        cx.notify();
                    })),
            );
            if c.version_open {
                let mut list = div().flex().flex_col().p(px(4.)).rounded(px(8.4)).bg(t::elevated()).border_1().border_color(t::border_strong());
                for (i, v) in cc::K8S_VERSIONS.iter().enumerate() {
                    let id = v.0;
                    list = list.child(ui::menu_item(pid("cc-ver", i), None, v.1, false, id == c.version).on_click(cx.listener(move |this, _, _, cx| {
                        this.clusters.create.version = id;
                        this.clusters.create.version_open = false;
                        cx.notify();
                    })));
                }
                ver = ver.child(list);
            }
            col = col.child(ver);
            if c.creating || !c.lines.is_empty() || c.error.is_some() {
                let mut prog = div().flex().flex_col().gap(px(8.));
                if c.creating {
                    prog = prog.child(sans(12.).text_color(t::fg2()).child("Creating the cluster inside Docker. This usually takes under a minute."));
                }
                if !c.lines.is_empty() || c.error.is_some() {
                    let mut log = div().flex().flex_col();
                    for l in &c.lines {
                        log = log.child(mono(12.).text_color(t::fg2()).line_height(px(17.)).child(l.clone()));
                    }
                    if let Some(e) = &c.error {
                        log = log.child(mono(12.).text_color(t::fg2()).line_height(px(17.)).child(format!("✗ {e}")));
                    }
                    prog = prog.child(div().id("cc-log").max_h(px(208.)).overflow_y_scroll().track_scroll(&c.scroll).p(px(12.)).rounded(px(6.)).border_1().border_color(t::border()).bg(t::white_a(0x08)).child(log));
                }
                col = col.child(prog);
            }
            let create = primary("cc-create", None, if c.creating { "Creating…" } else { "Create cluster" }, can_create).when(can_create, |b| b.on_click(cx.listener(|this, _, window, cx| this.create_confirm(window, cx))));
            if host == Host::Onboarding {
                action = Some(create.into_any_element());
            } else {
                let creating = c.creating;
                col = col.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(sans(12.).text_color(t::fg2()).child(format!("Creates a local cluster with {}.", c.tool.name())))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(ui::button("cc-cancel", None, "Cancel").when(creating, |d| d.opacity(0.5)).on_click(cx.listener(move |this, _, window, cx| {
                                    if !creating {
                                        this.close_dialogs(window, cx);
                                    }
                                })))
                                .child(create),
                        ),
                );
                action = None;
            }
        }
        (col, action)
    }

    /// CreateClusterBody's CommandBox: `$ cmd │ Copy`.
    fn command_box(&self, id: &'static str, cmd: &'static str, prompt: &'static str, cx: &mut Context<Self>) -> gpui::Div {
        let copied = self.clusters.copied.as_deref() == Some(cmd);
        div()
            .flex()
            .items_center()
            .justify_between()
            .rounded(px(10.8))
            .overflow_hidden()
            .bg(t::sunken())
            .border_1()
            .border_color(t::white_a(0x14))
            .pl(px(16.))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .items_center()
                    .gap(px(10.))
                    .py(px(14.))
                    .child(mono(12.).flex_none().text_color(t::fg3()).child(prompt))
                    .child(mono(12.).min_w(px(0.)).truncate().text_color(t::fg()).child(cmd)),
            )
            .child(
                div()
                    .id(id)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .h(px(44.))
                    .px(px(16.))
                    .border_l_1()
                    .border_color(t::white_a(0x14))
                    .cursor_pointer()
                    .hover(|s| s.bg(t::white_a(0x08)))
                    .child(icon(if copied { "check" } else { "copy" }, 14., t::accent()))
                    .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child(if copied { "Copied" } else { "Copy" }))
                    .on_click(cx.listener(move |this, _, _, cx| this.wizard_copy(cmd.to_string(), cx))),
            )
    }
}

/// CreateClusterBody's StatusRow.
fn status_row(ok: bool, ok_text: String, bad_text: String, bad_sub: &'static str, bad_status: &'static str) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(16.))
        .py(px(12.))
        .child(icon(if ok { "circle-check" } else { "circle-x" }, 17., if ok { t::ok() } else { t::bad() }))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(sans(14.).font_weight(FontWeight::MEDIUM).text_color(if ok { t::fg() } else { gpui::rgb(0xd4d4d8) }).child(if ok { ok_text } else { bad_text }))
                .when(!ok, |d| d.child(sans(12.).text_color(t::fg2()).child(bad_sub))),
        )
        .child(div().flex_1())
        .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(if ok { t::fg2() } else { t::bad() }).child(if ok { "OK" } else { bad_status }))
}
