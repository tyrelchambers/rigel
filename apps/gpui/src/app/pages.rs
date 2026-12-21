//! The full pages (each its own Entity) and everything the app does with
//! them: create and subscribe, route `Panel` to a page, Escape for a page's
//! overlay, and overlays drawn over the confirm sheets.
//!
//! To add a page: write it in its own file, emit [`PageEvent`] (or alias its
//! event enum to it), then add a field and an init line to [`Pages`] and an arm
//! to [`RigelApp::render_page`]. A page with an overlay adds one line to
//! [`RigelApp::page_keys`] too.

use gpui::{EventEmitter, Subscription};

use super::*;
use crate::accounts_page::Accounts;
use crate::apply_page::ApplyYaml;
use crate::assistant_page::AssistantPage;
use crate::catalog_page::Catalog;
use crate::compose_page::ComposeMigrate;
use crate::config_editors::ConfigEditors;
use crate::gitops_page::GitOps;
use crate::helm_page::HelmTools;
use crate::issues_page::IssuesPage;
use crate::plugins_page::Plugins;
use crate::rbac_page::RbacPage;
use crate::rightsizing_page::RightSizing;
use crate::settings_page::Settings;
use crate::yaml_sheet::{YamlSheet, YamlTarget};

/// What a page asks of the app. Pages emit this (most alias their own
/// `XxxEvent` to it); the app handles every variant in one place.
#[derive(Clone)]
pub enum PageEvent {
    /// Open the confirm sheet for this action.
    Confirm(Action),
    /// Several plain kubectl commands, reviewed together.
    Batch(Vec<Action>),
    /// Hand a prompt to the assistant, in a new thread.
    AskRigel(String),
    /// Like `AskRigel`, with the text to show for the prompt in the thread.
    Ask(String, Option<String>),
    /// Open the shared YAML sheet (viewYaml / editYaml).
    Yaml(YamlTarget),
    /// Open a row on another page.
    Open(Panel, RowId),
    /// Open a page, optionally scoped to a namespace and selecting a row.
    OpenIn(Panel, Option<String>, Option<RowId>),
    /// A run finished: (summary command, ok, output) for the activity record.
    Finished(String, bool, String),
    /// Bind the assistant's ServiceAccount (in this namespace) to a role.
    GrantRole(String),
    /// The assistant's own ClusterRole: edit it on Assistant → Permissions.
    ManageAssistant,
    /// Open the GitOps sync sheet for the deployment this slug names.
    SyncSource(String),
    /// Compare an object with a version the change timeline recorded (label, object).
    CompareVersion(RowId, String, serde_json::Value),
}

pub(crate) struct Pages {
    pub(crate) logs_page: Entity<LogsPage>,
    pub(crate) helm_tools: Entity<HelmTools>,
    pub(crate) catalog: Entity<Catalog>,
    pub(crate) plugins: Entity<Plugins>,
    pub(crate) settings: Entity<Settings>,
    pub(crate) assistant: Entity<AssistantPage>,
    pub(crate) rightsizing: Entity<RightSizing>,
    pub(crate) timeline: Entity<crate::timeline_page::TimelinePage>,
    pub(crate) gitops: Entity<GitOps>,
    /// The shared View YAML / Edit YAML sheet.
    pub(crate) yaml: Entity<YamlSheet>,
    /// The Compare sheet (row and drawer menus' "Compare with…").
    pub(crate) compare: Entity<crate::compare::CompareSheet>,
    pub(crate) rbac: Entity<RbacPage>,
    pub(crate) config_editors: Entity<ConfigEditors>,
    pub(crate) issues_page: Entity<IssuesPage>,
    pub(crate) apply: Entity<ApplyYaml>,
    pub(crate) compose: Entity<ComposeMigrate>,
    pub(crate) accounts: Entity<Accounts>,
    /// The Deployments page's Scale, Edit config and Move to namespace dialogs.
    pub(crate) deployments: Entity<crate::deployment_dialogs::DeploymentDialogs>,
    /// Overview's purge picker, Pending PRs and metrics-server install.
    pub(crate) overview: Entity<crate::overview_tools::OverviewTools>,
}

impl Pages {
    pub(super) fn new(source: &Source, subs: &mut Vec<Subscription>, window: &mut Window, cx: &mut Context<RigelApp>) -> Self {
        let logs_page = page(cx.new(|cx| LogsPage::new(source.clone(), window, cx)), subs, window, cx);
        let settings = observe(cx.new(Settings::new), subs, cx);
        // Settings → Channels asks for the bridge-deploy confirm sheet.
        let channels = settings.read(cx).channels.clone();
        subs.push(cx.subscribe_in(&channels, window, |this, _, ev: &PageEvent, window, cx| this.on_page_event(ev, window, cx)));
        let deployments = cx.new(crate::deployment_dialogs::DeploymentDialogs::new);
        subs.push(cx.subscribe_in(&deployments, window, |this, _, ev, window, cx| this.on_deployment_event(ev, window, cx)));
        Pages {
            deployments: observe(deployments, subs, cx),
            logs_page,
            helm_tools: page(cx.new(|cx| HelmTools::new(window, cx)), subs, window, cx),
            catalog: page(cx.new(Catalog::new), subs, window, cx),
            plugins: page(cx.new(Plugins::new), subs, window, cx),
            settings,
            assistant: page(cx.new(AssistantPage::new), subs, window, cx),
            rightsizing: page(cx.new(RightSizing::new), subs, window, cx),
            timeline: page(cx.new(crate::timeline_page::TimelinePage::new), subs, window, cx),
            gitops: page(cx.new(|cx| GitOps::new(window, cx)), subs, window, cx),
            yaml: page(cx.new(|cx| YamlSheet::new(window, cx)), subs, window, cx),
            compare: page(cx.new(crate::compare::CompareSheet::new), subs, window, cx),
            rbac: page(cx.new(RbacPage::new), subs, window, cx),
            config_editors: page(cx.new(|cx| ConfigEditors::new(window, cx)), subs, window, cx),
            issues_page: page(cx.new(IssuesPage::new), subs, window, cx),
            apply: page(cx.new(|cx| ApplyYaml::new(window, cx)), subs, window, cx),
            compose: page(cx.new(|cx| ComposeMigrate::new(window, cx)), subs, window, cx),
            accounts: page(cx.new(Accounts::new), subs, window, cx),
            overview: page(cx.new(crate::overview_tools::OverviewTools::new), subs, window, cx),
        }
    }
}

/// Re-render the app whenever the page does.
fn observe<T: 'static>(e: Entity<T>, subs: &mut Vec<Subscription>, cx: &mut Context<RigelApp>) -> Entity<T> {
    subs.push(cx.observe(&e, |_, _, cx| cx.notify()));
    e
}

/// `observe`, and hand the page's events to `RigelApp::on_page_event`.
fn page<T: EventEmitter<PageEvent>>(e: Entity<T>, subs: &mut Vec<Subscription>, window: &mut Window, cx: &mut Context<RigelApp>) -> Entity<T> {
    subs.push(cx.subscribe_in(&e, window, |this, _, ev: &PageEvent, window, cx| this.on_page_event(ev, window, cx)));
    observe(e, subs, cx)
}

impl RigelApp {
    pub(crate) fn on_page_event(&mut self, ev: &PageEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            PageEvent::Confirm(action) => actions::open_confirm(self, action.clone(), window, cx),
            PageEvent::Batch(list) => actions::open_batch_confirm(self, list.clone(), window, cx, |_, _, _, _| {}),
            PageEvent::AskRigel(prompt) => self.ask_rigel(prompt.clone(), cx),
            PageEvent::Ask(prompt, display) => {
                self.chat_open = true;
                self.chat.update(cx, |c, cx| c.submit(prompt.clone(), display.clone(), true, false, cx));
                cx.notify();
            }
            PageEvent::Yaml(target) => self.open_yaml(target.clone(), cx),
            PageEvent::Open(p, id) => {
                self.navigate(*p);
                self.select(Some(id.clone()));
                cx.notify();
            }
            PageEvent::OpenIn(p, ns, row) => {
                if ns.is_some() {
                    self.ns = ns.clone();
                }
                self.navigate(*p);
                if row.is_some() {
                    self.select(row.clone());
                }
                cx.notify();
            }
            PageEvent::Finished(cmd, ok, out) => {
                self.action_finished(cmd, *ok, out, cx);
                // An install may have written to the apply ledger.
                self.recent.update(cx, |r, cx| r.mark_stale(cx));
            }
            PageEvent::CompareVersion(id, label, v) => self.open_compare_version(id.clone(), label.clone(), v.clone(), window, cx),
            PageEvent::GrantRole(ns) => self.pages.rbac.update(cx, |r, cx| r.open_grant(ns, cx)),
            PageEvent::ManageAssistant => {
                self.navigate(Panel::Assistant);
                self.pages.assistant.update(cx, |a, cx| a.open_permissions(cx));
            }
            PageEvent::SyncSource(source) => {
                let sources = crate::gitops::sources(&self.store).unwrap_or_default();
                if let Some((repo, dep)) = crate::gitops::find_by_deployment(&sources, source) {
                    let (repo, dep, ctx, demo) = (repo.clone(), dep.clone(), self.kube_context(), self.is_demo());
                    self.navigate(Panel::GitOps);
                    self.pages.gitops.update(cx, |g, cx| g.sync_now(repo, dep, ctx, demo, cx));
                }
            }
        }
    }

    /// The page for `self.panel`.
    pub(super) fn render_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.panel == Panel::Databases {
            self.databases_poll(cx);
        }
        crate::yaml_schema::set_active((!self.is_demo()).then(|| self.kube_context()));
        let pages = &self.pages;
        match self.panel {
            Panel::Overview => self.render_overview(cx),
            Panel::Logs => {
                let store = &self.store;
                let ns = &self.ns;
                pages.logs_page.update(cx, |p, cx| {
                    p.sync(store, ns, cx);
                    p.take_pending(store);
                    p.render_page(cx)
                })
            }
            Panel::Helm if pages.helm_tools.read(cx).tab != crate::helm_page::Tab::Releases => {
                let (ctx, demo) = (self.kube_context(), self.is_demo());
                let tabs = self.helm_tabs(cx);
                let install = pages.helm_tools.read(cx).tab == crate::helm_page::Tab::Install;
                let cluster = install.then(|| crate::helm_page::ClusterInfo {
                    namespaces: self.store.of("namespaces").keys().map(|k| k.1.clone()).collect(),
                    releases: crate::helm::releases(&self.store)
                        .into_iter()
                        .map(|r| (r.namespace, r.name, r.current, format!("{}-{}", r.chart_name, r.chart_version)))
                        .collect(),
                });
                let body = pages.helm_tools.update(cx, |h, cx| {
                    if let Some(c) = cluster {
                        h.cluster = c;
                    }
                    h.render_tab(ctx, demo, cx)
                });
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .child(self.page_header("Helm", None).child(tabs).border_b_1().border_color(t::border()))
                    .child(body)
                    .into_any_element()
            }
            Panel::Apps => {
                let header = self.page_header("Apps", None);
                let store = &self.store;
                pages.catalog.update(cx, |c, cx| c.render_page(store, header, cx))
            }
            Panel::Plugins => {
                let header = self.page_header("Plugins", None);
                let (ctx, demo) = (self.kube_context(), self.is_demo());
                let store = &self.store;
                pages.plugins.update(cx, |p, cx| p.render_page(store, ctx, demo, header, cx))
            }
            Panel::RightSizing => {
                let header = self.page_title("Right-sizing", None);
                let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
                let store = &self.store;
                pages.rightsizing.update(cx, |r, cx| r.render_page(store, ns, ctx, demo, header, cx))
            }
            Panel::Timeline => {
                let header = self.page_title("Timeline", None);
                let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
                let store = &self.store;
                pages.timeline.update(cx, |p, cx| p.render_page(store, ns, ctx, demo, header, cx))
            }
            Panel::GitOps => {
                let header = self.page_title("GitOps", None);
                let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
                let store = &self.store;
                pages.gitops.update(cx, |g, cx| g.render_page(store, ns, ctx, demo, header, cx))
            }
            Panel::Access => {
                let header = self.page_title("Access", None);
                let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
                let store = &self.store;
                pages.rbac.update(cx, |r, cx| r.render_page(store, ns, ctx, demo, header, window, cx))
            }
            Panel::Issues => {
                let header = self.page_title("Issues", None);
                let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
                let store = &self.store;
                pages.issues_page.update(cx, |p, cx| p.render_page(store, ns, ctx, demo, header, cx))
            }
            Panel::Apply => {
                let header = self.page_header("Apply YAML", None);
                let (ctx, demo) = (self.kube_context(), self.is_demo());
                pages.apply.update(cx, |a, cx| a.render_page(ctx, demo, header, cx))
            }
            Panel::Assistant => {
                let header = self.page_header("Assistant", None);
                let (ctx, demo) = (self.kube_context(), self.is_demo());
                let store = &self.store;
                let page = pages.assistant.update(cx, |a, cx| a.render_page(store, ctx, demo, header, cx));
                // "Grant a role" opens the Access page's binding editor over this page.
                let ctx = self.kube_context();
                match pages.rbac.update(cx, |r, cx| r.render_binding_overlay(store, ctx, window, cx)) {
                    Some(o) => div().relative().size_full().child(page).child(o).into_any_element(),
                    None => page,
                }
            }
            Panel::Compose => {
                let header = self.page_title("Migrate from Compose", None);
                let (ctx, demo) = (self.kube_context(), self.is_demo());
                pages.compose.update(cx, |c, cx| c.render_page(ctx, demo, header, cx))
            }
            Panel::Accounts => {
                let header = self.page_title("Accounts", None);
                let (ctx, demo, ns) = (self.kube_context(), self.is_demo(), self.ns.clone());
                let store = &self.store;
                pages.accounts.update(cx, |a, cx| a.render_page(store, ns, ctx, demo, header, window, cx))
            }
            Panel::Settings => {
                let header = self.page_header("Settings", None).child(
                    ui::button("settings-setup", Some("book-open"), "Setup guide").mr(px(4.)).on_click(cx.listener(|this, _, _, cx| this.open_onboarding(cx))),
                );
                let ctx = self.kube_context();
                pages.settings.update(cx, |s, cx| s.render_page(&ctx, header, cx))
            }
            p if p.is_list() => self.render_list_page(cx),
            _ => self.render_placeholder(),
        }
    }

    /// Close a page's drawers, menus and dialogs once it's no longer shown.
    /// A running install or sync keeps its dialog (escape leaves those open).
    pub(super) fn close_page_panels(&mut self, left: Panel, cx: &mut Context<Self>) {
        let p = &self.pages;
        for _ in 0..4 {
            let open = match left {
                Panel::RightSizing => p.rightsizing.read(cx).has_overlay() || p.rightsizing.read(cx).selected.is_some(),
                Panel::GitOps => p.gitops.read(cx).has_overlay() || p.gitops.read(cx).selected.is_some(),
                Panel::Access => p.rbac.read(cx).has_overlay(),
                Panel::Accounts => p.accounts.read(cx).has_overlay(),
                Panel::Apps => p.catalog.read(cx).detail.is_some(),
                Panel::Plugins => p.plugins.read(cx).has_overlay(),
                Panel::Overview => p.overview.read(cx).has_overlay(),
                Panel::Timeline => p.timeline.read(cx).has_overlay(),
                _ => false,
            };
            if !open {
                return;
            }
            match left {
                Panel::RightSizing => p.rightsizing.update(cx, |r, cx| r.escape(cx)),
                Panel::GitOps => p.gitops.update(cx, |g, cx| g.escape(cx)),
                Panel::Access => p.rbac.update(cx, |r, cx| r.escape(cx)),
                Panel::Accounts => p.accounts.update(cx, |a, cx| a.escape(cx)),
                Panel::Apps => p.catalog.update(cx, |c, cx| {
                    c.detail = None;
                    cx.notify();
                }),
                Panel::Plugins => p.plugins.update(cx, |p, cx| p.escape(cx)),
                Panel::Overview => p.overview.update(cx, |o, cx| o.escape(cx)),
                Panel::Timeline => p.timeline.update(cx, |t, cx| t.escape(cx)),
                _ => {}
            }
        }
    }

    /// A key while a page's overlay (or the YAML sheet) is up. True when
    /// the page took it; the app's own handling stops there. Order matters:
    /// the first overlay that's up wins.
    pub(super) fn page_keys(&self, key: &str, cx: &mut Context<Self>) -> bool {
        let p = &self.pages;
        let esc = key == "escape";
        let (confirm, batch, fix, purge) = (self.confirm.is_some(), self.batch.is_some(), self.fix.is_some(), self.purge.is_some());
        // Modal: these take every key while open; Escape closes them.
        let modal = if !confirm && !batch && !fix && self.files.read(cx).is_open() {
            Some(esc.then(|| self.files.update(cx, |f, cx| f.escape(cx))))
        } else if !confirm && !batch && !fix && p.yaml.read(cx).is_open() {
            Some(esc.then(|| p.yaml.update(cx, |y, cx| y.close(cx))))
        } else if !confirm && !batch && p.compare.read(cx).is_open() {
            Some(esc.then(|| p.compare.update(cx, |c, cx| c.close(cx))))
        } else if !purge && !confirm && p.catalog.read(cx).has_overlay() {
            Some(esc.then(|| p.catalog.update(cx, |c, cx| c.escape(cx))))
        } else if !purge && !confirm && p.config_editors.read(cx).has_overlay() {
            Some(esc.then(|| p.config_editors.update(cx, |e, cx| e.escape(cx))))
        } else if !purge && !confirm && !batch && p.deployments.read(cx).has_overlay() {
            Some(esc.then(|| p.deployments.update(cx, |d, cx| d.escape(cx))))
        } else if !purge && !confirm && !batch && p.plugins.read(cx).has_overlay() {
            Some(esc.then(|| p.plugins.update(cx, |p, cx| p.escape(cx))))
        } else if !purge && !confirm && !batch && self.recent.read(cx).has_overlay() {
            Some(esc.then(|| self.recent.update(cx, |r, cx| r.escape(cx))))
        } else if !purge && !confirm && p.overview.read(cx).has_overlay() {
            Some(esc.then(|| p.overview.update(cx, |o, cx| o.escape(cx))))
        } else {
            None
        };
        if modal.is_some() {
            return true;
        }
        // Escape on the current page: close its overlay, or its selection.
        if esc && !purge && !confirm {
            let took = match self.panel {
                Panel::RightSizing => {
                    let r = p.rightsizing.read(cx);
                    (r.has_overlay() || r.selected.is_some()).then(|| p.rightsizing.update(cx, |r, cx| r.escape(cx)))
                }
                Panel::GitOps if !fix => {
                    let g = p.gitops.read(cx);
                    (g.has_overlay() || g.selected.is_some()).then(|| p.gitops.update(cx, |g, cx| g.escape(cx)))
                }
                Panel::Access => p.rbac.read(cx).has_overlay().then(|| p.rbac.update(cx, |r, cx| r.escape(cx))),
                Panel::Accounts => p.accounts.read(cx).has_overlay().then(|| p.accounts.update(cx, |a, cx| a.escape(cx))),
                Panel::Timeline => p.timeline.read(cx).has_overlay().then(|| p.timeline.update(cx, |t, cx| t.escape(cx))),
                _ => None,
            };
            if took.is_some() {
                return true;
            }
        }
        false
    }

    /// Page overlays drawn over everything, the confirm sheets included.
    pub(super) fn page_overlays(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = &self.pages;
        let mut out = Vec::new();
        out.extend(p.helm_tools.update(cx, |h, cx| h.render_sheet(cx)));
        if self.purge.is_none() && self.confirm.is_none() {
            out.extend(p.config_editors.update(cx, |e, cx| {
                e.prepare(window, cx);
                e.render_overlay(cx)
            }));
            let (ctx, demo) = (self.kube_context(), self.is_demo());
            let store = &self.store;
            out.extend(p.catalog.update(cx, |c, cx| c.render_overlay(store, ctx, demo, cx)));
            if self.batch.is_none() {
                out.extend(p.deployments.update(cx, |d, cx| d.render_overlay(store, cx)));
                out.extend(self.recent.update(cx, |r, cx| r.render_overlay(cx)));
                out.extend(p.plugins.update(cx, |p, cx| p.render_overlay(cx)));
            }
            out.extend(p.overview.update(cx, |o, cx| o.render_picker(store, cx)));
        }
        out
    }
}
