//! First-run setup (OnboardingWizard.tsx + shell/onboarding/*): connect a
//! cluster, connect an AI agent, leave an email. No step is required: Next
//! moves on without doing the step and Done always finishes. It opens on its
//! own while the kubeconfig has no contexts, and from Settings → Setup guide.
//!
//! Not ported here: the Email step's sign-in link, which needs Rigel accounts
//! the native app doesn't have yet.

use super::*;
use crate::assistant_tabs::close_x;

pub(crate) struct Onboarding {
    pub step: usize,
    /// A Cluster-step sub-flow has taken over the body (SubflowHead).
    pub subflow: Option<Subflow>,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Subflow {
    Import,
    /// ConnectClusterBody: the provider grid, then a provider's wizard.
    Connect,
    /// CreateClusterBody, its action in the footer.
    Create,
}

/// ClusterStep's create head names the one thing standing in the way.
fn create_description(tools: Option<&crate::cloud_connect::ClusterTools>) -> &'static str {
    match tools {
        Some(t) if t.ready() => "Rigel runs the create for you and adds the new context to your kubeconfig. Takes about a minute.",
        Some(t) if !t.docker_running && (t.kind || t.k3d) => "This runs a real Kubernetes cluster on your machine inside Docker. A cluster tool is ready, but Docker itself is not running.",
        _ => "This runs a real Kubernetes cluster on your machine inside Docker, using kind or k3d. You need one of them installed, plus Docker running.",
    }
}

/// A one-line hover label.
pub(crate) struct TextTip(pub SharedString);

impl Render for TextTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px(px(8.)).py(px(4.)).rounded(px(6.)).bg(t::elevated()).border_1().border_color(t::border_strong()).shadow_md().child(sans(11.).child(self.0.clone()))
    }
}

const STEPS: [(&str, &str, &str); 3] = [
    ("Cluster", "Connect a cluster", "Rigel works with any Kubernetes cluster. Pick how you want to connect, and you can add more later from the cluster rail."),
    ("AI agent", "Connect your AI agent", "Pick which provider Rigel uses and connect it with an existing subscription or an API key. Your credentials never leave your machine."),
    ("Email", "Sign in to Rigel", "Enter your email and we'll send you a sign-in link. Open it whenever you like and Rigel signs itself in, even if you're already busy in the app."),
];

fn ghost_btn(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    sans(12.)
        .id(id)
        .flex()
        .items_center()
        .px(px(12.))
        .py(px(5.))
        .rounded(px(7.))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border_strong())
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x0d)))
        .child(label)
}

fn primary_btn(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    sans(12.)
        .id(id)
        .flex()
        .items_center()
        .px(px(16.))
        .py(px(7.))
        .rounded(px(8.))
        .bg(t::accent())
        .text_color(t::inverse())
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .child(label)
}

/// A green "✓ label" pill (StatusPill, ClusterStep's Connected pill).
fn ok_pill(label: String) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .px(px(11.))
        .py(px(4.))
        .rounded_full()
        .bg(rgba_a(t::ok(), 0x1a))
        .border_1()
        .border_color(rgba_a(t::ok(), 0x40))
        .child(icon("check", 13., t::ok()))
        .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::ok()).child(label))
}

/// The progress rail: "Installed" is banked, the real steps follow.
fn stepper(current: usize) -> gpui::Div {
    let labels = ["Installed", STEPS[0].0, STEPS[1].0, STEPS[2].0];
    let mut rail = div().flex().items_center().gap(px(16.)).w_full().px(px(26.)).py(px(20.)).bg(t::sunken()).border_t_1().border_b_1().border_color(t::border());
    for (i, label) in labels.iter().enumerate() {
        let (done, cur) = (i < current, i == current);
        let circle = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(30.))
            .rounded_full()
            .when(done, |d| d.bg(t::ok()).child(icon("check", 14., t::inverse())))
            .when(cur, |d| {
                d.bg(t::accent())
                    .shadow(vec![gpui::BoxShadow { color: t::accent().alpha(0.4).into(), offset: gpui::point(px(0.), px(0.)), blur_radius: px(14.), spread_radius: px(0.), inset: false }])
                    .child(sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::inverse()).child((i + 1).to_string()))
            })
            .when(!done && !cur, |d| d.border(px(1.5)).border_color(t::border_strong()).child(sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child((i + 1).to_string())));
        let (status, color) = if done { ("Complete", t::ok()) } else if cur { ("In progress", t::accent()) } else { ("Up next", t::fg3()) };
        rail = rail.child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(11.))
                .child(circle)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(sans(14.).font_weight(if !done && !cur { FontWeight::MEDIUM } else { FontWeight::SEMIBOLD }).text_color(if !done && !cur { t::fg3() } else { t::fg() }).child(*label))
                        .child(sans(11.).font_weight(FontWeight::MEDIUM).text_color(color).child(status)),
                ),
        );
        if i < labels.len() - 1 {
            rail = rail.child(div().flex_1().h(px(2.)).rounded(px(2.)).bg(if i < current { t::ok() } else { t::white_a(0x14) }));
        }
    }
    rail
}

impl RigelApp {
    pub(crate) fn open_onboarding(&mut self, cx: &mut Context<Self>) {
        self.clusters.onboarding = Some(Onboarding { step: 0, subflow: None });
        self.clusters.import = super::cluster_rail::Import::Edit;
        cx.notify();
    }

    /// Enter: the next step, never past the last and never out of a sub-flow.
    pub(super) fn onboarding_next(&mut self, cx: &mut Context<Self>) {
        if let Some(o) = self.clusters.onboarding.as_mut()
            && o.subflow.is_none()
            && o.step + 1 < STEPS.len()
        {
            o.step += 1;
            cx.notify();
        }
    }

    /// Done or the X: either way it won't open on its own again this session.
    fn close_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clusters.onboarding = None;
        self.clusters.onboarding_handled = true;
        self.clusters.connect = None;
        self.clusters.import = super::cluster_rail::Import::Edit;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Leave the wizard for a page that does the work (the optional installs).
    fn leave_onboarding_to(&mut self, p: Panel, window: &mut Window, cx: &mut Context<Self>) {
        self.close_onboarding(window, cx);
        self.navigate(p);
    }

    pub(super) fn render_onboarding(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(o) = self.clusters.onboarding.as_ref() else { return div().into_any_element() };
        let (step, subflow) = (o.step, o.subflow);
        let is_last = step == STEPS.len() - 1;
        let agent_ok = self.pages.settings.read(cx).agent_connected();

        let (body, hoisted) = match step {
            0 => self.render_cluster_step(subflow, cx),
            1 => (self.render_agent_step(cx), None),
            _ => (self.render_email_step(), None),
        };
        let head = subflow.is_none().then(|| {
            let (_, title, desc) = STEPS[step];
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .px(px(26.))
                .pt(px(18.))
                .pb(px(4.))
                .child(div().flex().items_center().justify_between().gap(px(12.)).child(sans(17.).font_weight(FontWeight::BOLD).child(title)).when(step == 1 && agent_ok, |d| d.child(ok_pill("Provider connected".into()))))
                .child(sans(14.).text_color(t::fg2()).line_height(px(20.)).child(desc))
        });
        let right: AnyElement = if let Some(a) = hoisted {
            div().flex().gap(px(8.)).child(a).into_any_element()
        } else if is_last {
            ghost_btn("ob-done", "Done").on_click(cx.listener(|this, _, window, cx| this.close_onboarding(window, cx))).into_any_element()
        } else {
            primary_btn("ob-next", "Next →").on_click(cx.listener(|this, _, _, cx| this.onboarding_next(cx))).into_any_element()
        };
        let footer = div()
            .flex()
            .justify_between()
            .items_center()
            .px(px(26.))
            .pt(px(16.))
            .pb(px(20.))
            .child(div().when(step > 0, |d| {
                d.child(ghost_btn("ob-back", "Back").on_click(cx.listener(|this, _, _, cx| {
                    if let Some(o) = this.clusters.onboarding.as_mut() {
                        o.step = o.step.saturating_sub(1);
                        o.subflow = None;
                    }
                    cx.notify();
                })))
            }))
            .child(right);
        let card = div()
            .id("onboarding-card")
            .w(px(720.))
            .max_h(px(780.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .rounded(px(16.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .px(px(26.))
                    .pt(px(22.))
                    .pb(px(18.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .flex_1()
                            .child(sans(20.).font_weight(FontWeight::BOLD).child("Welcome to Rigel"))
                            .child(sans(14.).text_color(t::fg3()).line_height(px(20.)).child("A minute of optional setup. Nothing here is required. Everything can be changed later in Settings.")),
                    )
                    .child(close_x("ob-close").on_click(cx.listener(|this, _, window, cx| this.close_onboarding(window, cx)))),
            )
            .child(stepper(step + 1))
            .children(head)
            .child(body.px(px(26.)).py(px(16.)))
            .child(div().flex_none().h(px(1.)).w_full().bg(t::border()))
            .child(footer);
        // No click-outside-to-close: a stray click must not dismiss first-run setup.
        div()
            .id("onboarding")
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x00000099))
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(card)
            .into_any_element()
    }

    /// ClusterStep: the connected pill and the three ways in, or the chosen
    /// flow inline with its own head and the footer's action.
    fn render_cluster_step(&mut self, subflow: Option<Subflow>, cx: &mut Context<Self>) -> (gpui::Div, Option<AnyElement>) {
        if let Some(sub) = subflow {
            let (title, desc, (body, action)) = match sub {
                Subflow::Import => ("Import a kubeconfig", "Paste a kubeconfig a teammate already shared with you.", self.render_import(cx)),
                Subflow::Connect => ("Connect a cloud cluster", "Pick your provider and sign in, and Rigel adds the cluster to your kubeconfig.", (self.render_connect_body(cx), None)),
                Subflow::Create => {
                    let (body, action) = self.render_create(super::cluster_wizards::Host::Onboarding, cx);
                    // The create flow owns the footer's action slot, even while it's empty.
                    let action = Some(action.unwrap_or_else(|| div().into_any_element()));
                    ("Create a local cluster", create_description(self.clusters.create.tools.as_ref()), (body, action))
                }
            };
            let head = div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .id("ob-sub-back")
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .child(icon("arrow-left", 12., t::accent()))
                        .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("All connection options"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(o) = this.clusters.onboarding.as_mut() {
                                o.subflow = None;
                            }
                            this.clusters.connect = None;
                            if !matches!(this.clusters.import, super::cluster_rail::Import::Checking | super::cluster_rail::Import::Writing(_)) {
                                this.clusters.import = super::cluster_rail::Import::Edit;
                            }
                            cx.notify();
                        })),
                )
                .child(div().flex().flex_col().gap(px(6.)).child(sans(17.).font_weight(FontWeight::BOLD).child(title)).child(sans(14.).text_color(t::fg2()).line_height(px(22.)).child(desc)));
            return (div().flex().flex_col().gap(px(20.)).child(head).child(body), action);
        }
        let connected = self.clusters.list.iter().find(|c| c.active).or_else(|| self.clusters.list.first()).map(|c| c.name.clone());
        let mut col = div().flex().flex_col().gap(px(12.));
        if let Some(name) = connected {
            col = col.child(div().flex().child(ok_pill(format!("Connected: {name}"))));
        }
        if let super::cluster_rail::Import::Done { added, backup } = &self.clusters.import {
            let mut line = format!("Imported {added} context{}", if *added == 1 { "" } else { "s" });
            if let Some(b) = backup {
                line.push_str(&format!(" · kubeconfig backed up to {}", b.display()));
            }
            col = col.child(sans(12.).text_color(t::fg3()).child(line));
        }
        let card = |id: &'static str, ic: &'static str, title: &'static str, desc: &'static str, hero: bool, enabled: bool| {
            div()
                .id(id)
                .flex()
                .w_full()
                .items_center()
                .gap(px(16.))
                .p(px(16.))
                .rounded(px(12.))
                .border_1()
                .border_color(if hero { t::accent().alpha(0.35) } else { t::border() })
                .bg(if hero { t::accent_dim() } else { t::elevated() })
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(t::white_a(0x0a))))
                .when(!enabled, |d| d.opacity(0.55))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(44.))
                        .rounded(px(8.))
                        .bg(if hero { t::accent_dim() } else { t::white_a(0x0f) })
                        .child(icon(ic, 20., if hero { t::accent() } else { t::fg2() })),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .gap(px(2.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(title))
                                .when(!enabled, |d| d.child(mono(10.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).px(px(8.)).py(px(2.)).rounded_full().border_1().border_color(t::border_strong()).child("COMING SOON"))),
                        )
                        .child(sans(12.).text_color(t::fg2()).child(desc)),
                )
                .child(icon("chevron-right", 16., t::fg3()))
        };
        col = col
            .child(card("ob-create", "box", "Create a local cluster", "Spin up a kind or k3d cluster on your machine in about a minute. Perfect for trying Rigel, and it just needs Docker.", true, true).on_click(cx.listener(|this, _, _, cx| {
                if let Some(o) = this.clusters.onboarding.as_mut() {
                    o.subflow = Some(Subflow::Create);
                }
                this.open_create(cx);
            })))
            .child(card("ob-cloud", "cloud", "Connect a cloud cluster", "Already running on EKS, GKE, AKS, or DigitalOcean? Connect it with your provider login.", false, true).on_click(cx.listener(|this, _, _, cx| {
                if let Some(o) = this.clusters.onboarding.as_mut() {
                    o.subflow = Some(Subflow::Connect);
                }
                this.clusters.connect = None;
                cx.notify();
            })))
            .child(card("ob-import", "file-text", "Import a kubeconfig", "Paste a kubeconfig a teammate already shared with you.", false, true).on_click(cx.listener(|this, _, window, cx| this.open_import(window, cx))));
        (col, None)
    }

    /// The AI agents tab plus the optional in-cluster installs. Installs run
    /// from their own pages, where the confirm sheet shows the exact command.
    fn render_agent_step(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let ctx = self.kube_context();
        let agents = self.pages.settings.update(cx, |s, cx| s.render_agents(&ctx, cx));
        let show_metrics = !self.is_demo() && !self.store.has_metrics && self.store.status.get("nodes").is_some_and(|s| s == "live");
        let row = |ic: &'static str, title: &'static str, desc: &'static str, install: gpui::Stateful<gpui::Div>| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.))
                .py(px(14.))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w(px(0.))
                        .items_center()
                        .gap(px(12.))
                        .child(div().flex().flex_none().items_center().justify_center().size(px(34.)).rounded(px(8.)).bg(t::white_a(0x0d)).child(icon(ic, 16., t::fg2())))
                        .child(div().flex().flex_col().gap(px(2.)).min_w(px(0.)).child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(title)).child(sans(12.).text_color(t::fg2()).child(desc))),
                )
                .child(install)
        };
        let mut installs = div().flex().flex_col().px(px(16.)).rounded(px(10.)).bg(t::sunken()).border_1().border_color(t::border()).child(
            row("bot", "Assistant agent", "An in-cluster agent that watches for problems and proposes remediations.", ghost_btn("ob-assistant", "Install").on_click(cx.listener(|this, _, window, cx| this.leave_onboarding_to(Panel::Assistant, window, cx)))),
        );
        if show_metrics {
            installs = installs.child(div().h(px(1.)).bg(t::border())).child(
                row("audio-waveform", "metrics-server", "Enables live node CPU and memory. On homelab clusters the install also adds --kubelet-insecure-tls.", ghost_btn("ob-metrics", "Install").on_click(cx.listener(|this, _, window, cx| this.leave_onboarding_to(Panel::Plugins, window, cx)))),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(agents)
            .child(div().flex().flex_col().gap(px(8.)).child(mono(10.).text_color(t::fg3()).child("OPTIONAL")).child(installs))
    }

    /// SignInFlow needs Rigel accounts, which the native app doesn't have yet.
    fn render_email_step(&self) -> gpui::Div {
        div().flex().flex_col().gap(px(8.)).child(
            div()
                .flex()
                .items_start()
                .gap(px(10.))
                .px(px(14.))
                .py(px(12.))
                .rounded(px(10.))
                .bg(t::sunken())
                .border_1()
                .border_color(t::border())
                .child(div().mt(px(1.)).child(icon("info", 15., t::fg3())))
                .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child("Signing in to a Rigel account isn't available in this build yet. Everything else works without it; press Done to finish.")),
        )
    }
}
