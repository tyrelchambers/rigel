//! Assistant page, Auto Fix tab: port of tabs/AutoFixTab.tsx (opt-in,
//! daily cap, per-project scope with link status and the "Add project"
//! search) and components/LinkRepoModal.tsx. Scope and cap changes are
//! merge patches of assistant-config; linking a project writes the
//! rigel-git-sources entry, stamps the Deployment, then opts it in, each
//! step through its own confirm sheet (the POST /api/git/link writes).

use std::rc::Rc;

use gpui::{AnyElement, Context, Focusable, FontWeight, div, prelude::*, px};

use crate::assistant_forms::input_box;
use crate::assistant_page::{AssistantPage, Derived, Menu, command, eid, primary_button};
use crate::assistant_rules as r;
use crate::assistant_tabs::{close_x, dialog_title, read, set_text};
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

const SEARCH: Menu = Menu::Pick("autofix-add");

impl AssistantPage {
    pub fn render_autofix(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let af = r::parse_autofix(&d.config);
        if self.tabs.max_seed != Some(af.max_per_day) {
            set_text(&self.tabs.max_prs, af.max_per_day.to_string(), cx);
            self.tabs.max_seed = Some(af.max_per_day);
        }
        let ns = d.ns();
        let seg = |id: &'static str, label: &'static str, active: bool| {
            div()
                .id(id)
                .px(px(14.))
                .py(px(6.))
                .rounded(px(4.8))
                .cursor_pointer()
                .bg(if active { t::accent_dim() } else { t::transparent() })
                .child(sans(12.).when(active, |d| d.font_weight(FontWeight::SEMIBOLD)).text_color(if active { t::accent() } else { t::fg3() }).child(label))
        };
        let (ns_off, ns_on) = (ns.clone(), ns.clone());
        let toggle = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border_strong())
            .bg(t::sunken())
            .child(seg("as-af-off", "Off", !af.enabled).on_click(cx.listener(move |this, _, _, cx| {
                this.patch_config(&ns_off, "Turn auto-fix off", r::autofix_updates(Some(false), None, None), None, cx);
            })))
            .child(seg("as-af-on", "On", af.enabled).on_click(cx.listener(move |this, _, _, cx| {
                this.patch_config(&ns_on, "Turn auto-fix on", r::autofix_updates(Some(true), None, None), None, cx);
            })));

        let max_text = read(&self.tabs.max_prs, cx);
        let max_dirty = max_text.trim().parse::<f64>().ok().is_some_and(|n| n.is_finite() && n >= 0. && n.floor() as i64 != af.max_per_day);
        let max = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child("Max PRs per day"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(input_box(&self.tabs.max_prs, true, cx))
                    .when(max_dirty, |d| d.child(ui::button("as-af-max-save", None, "Save").on_click(cx.listener(|this, _, _, cx| this.commit_max_prs(cx))))),
            );

        let mut scope = div().flex().flex_col().rounded(px(8.4)).border_1().border_color(t::border()).bg(t::sunken());
        if af.projects.is_empty() {
            scope = scope.child(sans(11.).italic().px(px(12.)).py(px(10.)).text_color(t::fg3()).child("Nothing opted in yet. Add a project below."));
        }
        for (i, p) in af.projects.iter().enumerate() {
            let (pns, dep) = r::split_project(p);
            let link = d.tabs.deployments.get(&(pns.clone(), dep.clone())).cloned().flatten();
            let right = match &link {
                Some(l) => div().flex().items_center().gap(px(6.)).child(icon("git-branch", 13., t::fg3())).child(mono(12.).text_color(t::fg2()).child(l.repo.clone().unwrap_or_else(|| l.repo_url.clone()))).into_any_element(),
                None => {
                    let (lns, ldep) = (pns.clone(), dep.clone());
                    div()
                        .id(eid(format!("as-af-link-{p}")))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t::warn())
                        .cursor_pointer()
                        .hover(|s| s.bg(t::warn().alpha(0.1)))
                        .child(icon("link", 12., t::warn()))
                        .child(mono(11.).text_color(t::warn()).child("Link to repo"))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_link(&lns, &ldep, cx)))
                        .into_any_element()
                }
            };
            let (rm_ns, rm_id) = (ns.clone(), p.clone());
            scope = scope.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(12.))
                    .py(px(10.))
                    .when(i > 0, |d| d.border_t_1().border_color(t::border()))
                    .child(
                        div()
                            .flex()
                            .min_w(px(0.))
                            .items_center()
                            .gap(px(10.))
                            .child(icon("box", 15., t::fg3()))
                            .child(div().flex().flex_col().min_w(px(0.)).gap(px(2.)).child(sans(12.).font_weight(FontWeight::MEDIUM).overflow_hidden().text_ellipsis().whitespace_nowrap().child(dep.clone())).child(sans(11.).text_color(t::fg3()).child(if link.is_some() { "project" } else { "project · not linked" }))),
                    )
                    .child(
                        div().flex().flex_none().items_center().gap(px(10.)).child(right).child(div().id(eid(format!("as-af-rm-{p}"))).cursor_pointer().child(icon("x", 14., t::fg3())).on_click(cx.listener(move |this, _, _, cx| {
                            let next: Vec<String> = r::parse_autofix(&this.cfg()).projects.into_iter().filter(|x| *x != rm_id).collect();
                            this.patch_config(&rm_ns, &format!("Remove {} from auto-fix", r::split_project(&rm_id).1), r::autofix_updates(None, None, Some(&next)), None, cx);
                        }))),
                    ),
            );
        }
        scope = scope.child(self.add_project(d, &af.projects, cx));

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(16.))
            .rounded(px(8.4))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(div().flex().flex_col().gap(px(2.)).child(sans(16.).font_weight(FontWeight::SEMIBOLD).child("Auto-fix")).child(sans(12.).text_color(t::fg2()).child("Open a pull request when Rigel finds a fixable error")))
                    .child(toggle),
            )
            .child(sans(12.).line_height(px(18.)).text_color(t::fg2()).child("When Rigel diagnoses an error it can fix, it opens a pull request with the change and an explanation. You review and merge. Rigel only pushes a branch; it never merges or deploys."))
            .child(div().h(px(1.)).bg(t::border()))
            .child(max)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child("Applies to"))
                    .child(scope)
                    .child(sans(11.).line_height(px(16.)).text_color(t::fg3()).child("Add each project (deployment) Rigel may open fixes for. Adding an unlinked project lets you create its GitOps source on the spot; once linked, Rigel can open fixes against it.")),
            )
            .child(div().flex().items_center().gap(px(8.)).child(icon("bell", 14., t::fg3())).child(sans(11.).text_color(t::fg3()).child("Notifications use your configured channel (Matrix, Signal, or webhook).")))
            .into_any_element()
    }

    /// `commitMax`: write the cap when it changed (Enter or Save).
    pub fn commit_max_prs(&mut self, cx: &mut Context<Self>) {
        let cur = r::parse_autofix(&self.cfg()).max_per_day;
        let Some(n) = read(&self.tabs.max_prs, cx).trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.) else { return };
        if n.floor() as i64 == cur {
            return;
        }
        let ns = self.cache.as_ref().map(|(_, _, d)| d.ns()).unwrap_or_default();
        self.patch_config(&ns, "Set the auto-fix daily cap", r::autofix_updates(None, Some(n.floor() as i64), None), None, cx);
    }

    /// The "Add project" row and its deployment search.
    fn add_project(&mut self, d: &Rc<Derived>, projects: &[String], cx: &mut Context<Self>) -> AnyElement {
        let open = self.menu == Some(SEARCH);
        let mut col = div().flex().flex_col().border_t_1().border_color(t::border()).child(
            div()
                .id("as-af-add")
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .py(px(10.))
                .cursor_pointer()
                .hover(|s| s.bg(t::white_a(0x05)))
                .child(icon("search", 14., t::accent()))
                .child(sans(12.).text_color(t::accent()).child("Add project"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_menu(SEARCH, cx);
                    if this.menu == Some(SEARCH) {
                        let e = this.tabs.project_search.clone();
                        set_text(&e, "", cx);
                        window.focus(&e.read(cx).focus_handle(cx), cx);
                    }
                })),
        );
        if let Some((cns, cdep)) = self.tabs.check_error.clone() {
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(t::border())
                    .child(icon("triangle-alert", 14., t::bad()))
                    .child(sans(11.).flex_1().min_w(px(0.)).text_color(t::bad()).child(format!("Couldn't check {cdep}. The GitOps sources haven't loaded yet.")))
                    .child(ui::button("as-af-retry", None, "Retry").on_click(cx.listener(move |this, _, _, cx| {
                        this.tabs.check_error = None;
                        this.pick_project(&cns, &cdep, cx);
                    }))),
            );
        }
        if open {
            let q = read(&self.tabs.project_search, cx).to_lowercase();
            let all: Vec<(String, String)> = d.tabs.deployments.keys().cloned().collect();
            let filtered: Vec<&(String, String)> = all.iter().filter(|(ns, n)| q.is_empty() || format!("{ns}/{n}").to_lowercase().contains(&q)).collect();
            let mut items = vec![
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(icon("search", 14., t::fg3()))
                    .child(div().flex_1().min_w(px(0.)).text_size(px(12.)).child(self.tabs.project_search.clone()))
                    .into_any_element(),
            ];
            for (ns, name) in filtered.iter().map(|(a, b)| (a.clone(), b.clone())) {
                let id = format!("{ns}/{name}");
                let added = projects.contains(&id);
                items.push(
                    div()
                        .id(eid(format!("as-af-opt-{id}")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(6.))
                        .when(!added, |d| d.cursor_pointer().hover(|s| s.bg(t::white_a(0x0a))))
                        .when(added, |d| d.opacity(0.6))
                        .child(icon("box", 14., t::fg3()))
                        .child(div().flex().flex_col().min_w(px(0.)).gap(px(2.)).child(sans(12.).child(name.clone())).child(mono(10.).text_color(t::fg3()).child(ns.clone())))
                        .child(div().flex_1())
                        .when(added, |d| d.child(icon("check", 14., t::accent())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if added {
                                return;
                            }
                            this.menu = None;
                            this.pick_project(&ns, &name, cx);
                        }))
                        .into_any_element(),
                );
            }
            if filtered.is_empty() {
                items.push(sans(11.).italic().px(px(12.)).py(px(8.)).text_color(t::fg3()).child(if all.is_empty() { "No deployments found" } else { "No matching deployments" }).into_any_element());
            }
            col = col.child(self.menu_list(SEARCH, 420., items, cx));
        }
        col.into_any_element()
    }

    /// A picked deployment: linked → add to the scope; unlinked → Link to repo.
    fn pick_project(&mut self, ns: &str, name: &str, cx: &mut Context<Self>) {
        let Some(d) = self.cache.as_ref().map(|(_, _, d)| d.clone()) else { return };
        if d.tabs.git_sources.is_none() {
            self.tabs.check_error = Some((ns.into(), name.into()));
            cx.notify();
            return;
        }
        if d.tabs.deployments.get(&(ns.to_string(), name.to_string())).is_some_and(Option::is_some) {
            let mut next = r::parse_autofix(&d.config).projects;
            next.push(format!("{ns}/{name}"));
            self.patch_config(&d.ns(), &format!("Add {name} to auto-fix"), r::autofix_updates(None, None, Some(&next)), None, cx);
        } else {
            self.open_link(ns, name, cx);
        }
    }

    fn open_link(&mut self, ns: &str, name: &str, cx: &mut Context<Self>) {
        let st = &self.tabs;
        let (u, b, p) = (st.link_url.clone(), st.link_branch.clone(), st.link_path.clone());
        set_text(&u, "", cx);
        set_text(&b, "main", cx);
        set_text(&p, "", cx);
        self.tabs.link = Some((ns.into(), name.into()));
        self.tabs.link_error = None;
        self.menu = None;
        cx.notify();
    }

    pub fn link_dialog(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let Some((lns, dep)) = self.tabs.link.clone() else { return div().into_any_element() };
        let close = close_x("as-link-x").on_click(cx.listener(|this, _, _, cx| {
            this.close_tab_dialogs();
            cx.notify();
        }));
        let title = dialog_title("git-branch", "Link to repo".into(), Some(format!("{dep} · creates a GitOps source")), close);
        let field = |label: &'static str, e: &gpui::Entity<crate::input::TextInput>| div().flex().flex_col().flex_1().gap(px(8.)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(label)).child(div().flex().child(input_box(e, true, cx)));
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .pt(px(10.))
            .child(sans(12.).line_height(px(18.)).text_color(t::fg2()).child("Point Rigel at this project's GitHub repo. It creates a GitOps source (the repo mapping) and stamps the deployment so it can open fix PRs. It won't deploy from the repo unless you set that up separately."))
            .child(field("Repository URL", &self.tabs.link_url))
            .child(div().flex().gap(px(12.)).child(field("Branch", &self.tabs.link_branch)).child(field("Manifest path (optional)", &self.tabs.link_path)))
            .child(div().flex().items_center().gap(px(8.)).px(px(12.)).py(px(10.)).rounded(px(8.4)).bg(t::accent_dim()).child(icon("info", 14., t::accent())).child(sans(11.).text_color(t::fg2()).child("Writes a rigel-git-sources entry and annotates the live deployment. No redeploy.")));
        if let Some(e) = &self.tabs.link_error {
            body = body.child(mono(11.).text_color(t::bad()).child(e.clone()));
        }
        let can = !read(&self.tabs.link_url, cx).trim().is_empty();
        let ns = d.ns();
        let footer = div()
            .child(ui::button("as-link-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.close_tab_dialogs();
                cx.notify();
            })))
            .child(primary_button("as-link-go", "Create source & link", can).on_click(cx.listener(move |this, _, _, cx| {
                if can {
                    this.submit_link(&ns, &lns, &dep, cx);
                }
            })));
        self.modal("as-link-dialog", 540., title, body, footer, cx)
    }

    /// `linkRepo` + `onLinked`: save the source, stamp the Deployment, opt it in.
    fn submit_link(&mut self, agent_ns: &str, ns: &str, dep: &str, cx: &mut Context<Self>) {
        let Some(d) = self.cache.as_ref().map(|(_, _, d)| d.clone()) else { return };
        let sources = d.tabs.git_sources.clone().unwrap_or_default();
        let st = &self.tabs;
        let (url, branch, path) = (read(&st.link_url, cx), read(&st.link_branch, cx), read(&st.link_path, cx));
        let plan = match crate::gitops::plan_repo_link(&sources, ns, dep, &url, &branch, &path) {
            Ok(p) => p,
            Err(e) => {
                self.tabs.link_error = Some(e);
                cx.notify();
                return;
            }
        };
        let mut projects = r::parse_autofix(&d.config).projects;
        projects.push(format!("{ns}/{dep}"));
        let mut opt_in = command(crate::assistant_model::config_patch_args(agent_ns, &r::autofix_updates(None, None, Some(&projects))));
        opt_in.label = Some(format!("Add {dep} to auto-fix"));
        let mut stamp = crate::gitops::link_action(ns, dep, &plan.dep);
        stamp.then = Some(Box::new(opt_in));
        let mut save = crate::gitops::save_action(format!("Link {dep} to {}", plan.repo), &plan.sources);
        save.notice = Some(format!(
            "Step 1 of 3: saves the {} source in the rigel-git-sources ConfigMap. Next: annotate the live deployment (no redeploy), then add it to auto-fix.",
            plan.repo
        ));
        save.then = Some(Box::new(stamp));
        self.close_tab_dialogs();
        self.emit_confirm(save, cx);
    }
}
