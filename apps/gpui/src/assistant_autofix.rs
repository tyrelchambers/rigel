//! Assistant page, the auto-fix card in Settings: one switch, the apps it
//! covers (each with its own), the repositories suggested for the rest, and a
//! dialog to give one by hand. Changes are merge patches of assistant-config.

use std::rc::Rc;

use gpui::{AnyElement, Context, Focusable, FontWeight, div, prelude::*, px};

use crate::assistant_forms::input_box;
use crate::assistant_page::{AssistantPage, Derived, Menu, eid, primary_button};
use crate::assistant_rules as r;
use crate::assistant_tabs::{close_x, dialog_title, info_line, read, set_text, switch};
use crate::repo_suggest::{self, Found};
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

const SEARCH: Menu = Menu::Pick("autofix-add");

/// One covered app and where its repository comes from.
struct Covered {
    app: String,
    repo: String,
    /// Given here (and so removable here), not through a GitOps source.
    given: bool,
}

fn covered(d: &Derived, af: &r::Autofix) -> Vec<Covered> {
    d.tabs
        .deployments
        .iter()
        .filter_map(|((ns, name), link)| {
            let app = format!("{ns}/{name}");
            let given = af.repos.get(&app).cloned();
            let repo = given.clone().or_else(|| link.as_ref().map(|l| l.repo_url.clone()))?;
            Some(Covered { app, given: given.is_some(), repo: crate::repo_fix::parse_repo_slug(&repo).map_or(repo, |(o, r)| format!("{o}/{r}")) })
        })
        .collect()
}

fn list() -> gpui::Div {
    div().flex().flex_col().rounded(px(8.4)).border_1().border_color(t::border()).bg(t::sunken())
}

/// An app's name over its namespace, its repository, and what goes at the end.
fn row(first: bool, app: &str, repo: &str, dim: bool) -> gpui::Div {
    let (ns, name) = r::split_project(app);
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(12.))
        .py(px(10.))
        .when(!first, |d| d.border_t_1().border_color(t::border()))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap(px(10.))
                .when(dim, |d| d.opacity(0.5))
                .child(icon("box", 15., t::fg3()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.))
                        .gap(px(2.))
                        .child(sans(12.).font_weight(FontWeight::MEDIUM).overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
                        .child(mono(10.).text_color(t::fg3()).child(ns)),
                )
                .child(div().flex_1())
                .child(icon("git-branch", 13., t::fg3()))
                .child(mono(11.).min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(t::fg2()).child(repo.to_string())),
        )
}

fn dismiss(id: String, tip: &'static str) -> gpui::Stateful<gpui::Div> {
    div().id(eid(id)).flex_none().cursor_pointer().child(icon("x", 14., t::fg3())).tooltip(ui::tip(tip))
}

impl AssistantPage {
    /// Changes the auto-fix settings through the confirm sheet.
    fn patch_autofix(&mut self, label: &str, change: impl FnOnce(&mut r::Autofix), cx: &mut Context<Self>) {
        let Some(d) = self.cache.as_ref().map(|(_, _, d)| d.clone()) else { return };
        let mut af = r::parse_autofix(&d.config);
        change(&mut af);
        self.patch_config(&d.ns(), label, r::autofix_updates(&af), None, cx);
    }

    /// Looks up the repositories of the apps without one, once per context.
    fn find_repos(&mut self, d: &Rc<Derived>, af: &r::Autofix, cx: &mut Context<Self>) {
        if self.demo || self.tabs.found.as_ref().is_some_and(|(c, _)| *c == self.context) || d.tabs.deployments.is_empty() {
            return;
        }
        let context = self.context.clone();
        self.tabs.found = Some((context.clone(), None));
        self.tabs.skipped.clear();
        let apps = d
            .tabs
            .deployments
            .iter()
            .filter(|((ns, name), link)| link.is_none() && !af.repos.contains_key(&format!("{ns}/{name}")))
            .map(|((ns, name), _)| (format!("{ns}/{name}"), name.clone(), d.tabs.images.get(&(ns.clone(), name.clone())).cloned().unwrap_or_default()))
            .collect();
        let ctx = context.clone();
        let task = cx.background_spawn(async move { repo_suggest::find(&ctx, apps) });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some((_, slot)) = this.tabs.found.as_mut().filter(|(c, _)| *c == context) {
                    *slot = Some(found);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn render_autofix(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let af = r::parse_autofix(&d.config);
        let on = af.enabled;
        let mut card = div().flex().flex_col().gap(px(14.)).p(px(16.)).rounded(px(8.4)).bg(t::elevated()).border_1().border_color(t::border()).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.))
                        .gap(px(2.))
                        .child(sans(16.).font_weight(FontWeight::SEMIBOLD).child("Auto-fix"))
                        .child(sans(12.).text_color(t::fg2()).child("When an app logs an error, the assistant finds the cause in its source, fixes it and opens a pull request. You review and merge.")),
                )
                .child(switch("as-af-toggle", on, t::ok()).on_click(cx.listener(move |this, _, _, cx| {
                    this.patch_autofix(if on { "Turn auto-fix off" } else { "Turn auto-fix on" }, |a| a.enabled = !on, cx);
                }))),
        );
        if !on {
            return card.into_any_element();
        }
        self.find_repos(d, &af, cx);

        let apps = covered(d, &af);
        let mut rows = list();
        for (i, a) in apps.iter().enumerate() {
            let is_on = !af.off.contains(&a.app);
            let (app, name) = (a.app.clone(), r::split_project(&a.app).1);
            let mut line = row(i == 0, &a.app, &a.repo, !is_on);
            if a.given {
                let (app, name) = (app.clone(), name.clone());
                line = line.child(dismiss(format!("as-af-rm-{app}"), "Unlink the repository").on_click(cx.listener(move |this, _, _, cx| {
                    this.patch_autofix(
                        &format!("Unlink {name} from its repository"),
                        |a| {
                            a.repos.remove(&app);
                            a.off.remove(&app);
                        },
                        cx,
                    );
                })));
            }
            rows = rows.child(line.child(switch(eid(format!("as-af-app-{app}")), is_on, t::ok()).on_click(cx.listener(move |this, _, _, cx| {
                this.patch_autofix(
                    &format!("Turn auto-fix {} for {name}", if is_on { "off" } else { "on" }),
                    |a| {
                        if !a.off.remove(&app) {
                            a.off.insert(app.clone());
                        }
                    },
                    cx,
                );
            }))));
        }
        if apps.is_empty() {
            rows = rows.child(sans(12.).px(px(12.)).py(px(10.)).text_color(t::fg3()).child("No app has a repository yet."));
        }
        let rows = rows.child(self.link_another(d, &apps, cx));
        let section = |title: &str| div().flex().flex_col().gap(px(8.)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(title.to_string()));
        card = card.children(self.suggestions(d, &apps, cx));
        card.child(section("Apps").child(rows)).into_any_element()
    }

    /// The repositories found for apps that have none, to confirm together.
    fn suggestions(&mut self, d: &Rc<Derived>, apps: &[Covered], cx: &mut Context<Self>) -> Option<AnyElement> {
        let again = |label: &'static str, cx: &mut Context<Self>| {
            ui::button("as-af-again", None, label).on_click(cx.listener(|this, _, _, cx| {
                this.tabs.found = None;
                cx.notify();
            }))
        };
        let note = |text: String, button: gpui::Stateful<gpui::Div>| div().flex().items_center().gap(px(10.)).child(info_line(text).flex_1().min_w(px(0.))).child(button).into_any_element();
        let found = match &self.tabs.found.as_ref()?.1 {
            None => return Some(info_line("Looking for your apps' repositories…").into_any_element()),
            Some(Found::NoAccount) => return Some(note("Connect GitHub on the GitOps page, so repositories can be suggested and pull requests opened.".into(), again("Check again", cx))),
            Some(Found::Failed(e)) => return Some(note(format!("Couldn't read your GitHub repositories: {e}"), again("Try again", cx))),
            Some(Found::Repos(f)) => f,
        };
        let open: Vec<(String, String)> = found
            .iter()
            .filter(|(app, _)| !self.tabs.skipped.contains(app) && !apps.iter().any(|a| a.app == *app) && d.tabs.deployments.contains_key(&r::split_project(app)))
            .cloned()
            .collect();
        if open.is_empty() {
            return None;
        }
        let mut rows = list();
        for (i, (app, url)) in open.iter().enumerate() {
            let skip = app.clone();
            rows = rows.child(row(i == 0, app, url.trim_start_matches("https://github.com/"), false).child(dismiss(format!("as-af-skip-{app}"), "Not this one").on_click(cx.listener(move |this, _, _, cx| {
                this.tabs.skipped.insert(skip.clone());
                cx.notify();
            }))));
        }
        let n = open.len();
        let label = if n == 1 { "Add it".to_string() } else { format!("Add all {n}") };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w(px(0.))
                                .gap(px(2.))
                                .child(sans(12.).font_weight(FontWeight::MEDIUM).child(if n == 1 { "Found a repository for 1 app".to_string() } else { format!("Found repositories for {n} apps") }))
                                .child(sans(11.).text_color(t::fg3()).child("Remove any that look wrong, then add the rest.")),
                        )
                        .child(primary_button("as-af-add-all", &label, true).on_click(cx.listener(move |this, _, _, cx| {
                            let add = open.clone();
                            this.patch_autofix(&if n == 1 { "Add 1 app to auto-fix".to_string() } else { format!("Add {n} apps to auto-fix") }, |a| a.repos.extend(add), cx);
                        }))),
                )
                .child(rows)
                .into_any_element(),
        )
    }

    /// The "Link another app" row and its deployment search.
    fn link_another(&mut self, d: &Rc<Derived>, apps: &[Covered], cx: &mut Context<Self>) -> AnyElement {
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
                .child(icon("plus", 14., t::accent()))
                .child(sans(12.).text_color(t::accent()).child("Link another app"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_menu(SEARCH, cx);
                    if this.menu == Some(SEARCH) {
                        let e = this.tabs.project_search.clone();
                        set_text(&e, "", cx);
                        window.focus(&e.read(cx).focus_handle(cx), cx);
                    }
                })),
        );
        if open {
            let q = read(&self.tabs.project_search, cx).to_lowercase();
            let left: Vec<String> = d.tabs.deployments.keys().map(|(ns, n)| format!("{ns}/{n}")).filter(|id| !apps.iter().any(|a| a.app == *id)).collect();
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
            for app in left.iter().filter(|id| id.to_lowercase().contains(&q)).cloned() {
                let (ns, name) = r::split_project(&app);
                items.push(
                    div()
                        .id(eid(format!("as-af-opt-{app}")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::white_a(0x0a)))
                        .child(icon("box", 14., t::fg3()))
                        .child(div().flex().flex_col().min_w(px(0.)).gap(px(2.)).child(sans(12.).child(name)).child(mono(10.).text_color(t::fg3()).child(ns)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.menu = None;
                            this.tabs.link = Some(app.clone());
                            this.tabs.link_error = None;
                            let e = this.tabs.link_url.clone();
                            set_text(&e, "", cx);
                            window.focus(&e.read(cx).focus_handle(cx), cx);
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
            if items.len() == 1 {
                items.push(sans(11.).px(px(12.)).py(px(8.)).text_color(t::fg3()).child(if left.is_empty() { "Every deployment is linked" } else { "No matching deployments" }).into_any_element());
            }
            col = col.child(self.menu_list(SEARCH, 420., items, cx));
        }
        col.into_any_element()
    }

    pub fn link_dialog(&mut self, _: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let Some(app) = self.tabs.link.clone() else { return div().into_any_element() };
        let close = close_x("as-link-x").on_click(cx.listener(|this, _, _, cx| {
            this.close_tab_dialogs();
            cx.notify();
        }));
        let title = dialog_title("git-branch", format!("Link {}", r::split_project(&app).1), Some("The GitHub repository its source is in".into()), close);
        let mut body = div().flex().flex_col().gap(px(10.)).pt(px(10.)).child(div().flex().child(input_box(&self.tabs.link_url, true, cx)));
        if let Some(e) = &self.tabs.link_error {
            body = body.child(sans(12.).text_color(t::bad()).child(e.clone()));
        }
        let can = !read(&self.tabs.link_url, cx).trim().is_empty();
        let footer = div()
            .child(ui::button("as-link-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.close_tab_dialogs();
                cx.notify();
            })))
            .child(primary_button("as-link-go", "Link", can).on_click(cx.listener(move |this, _, _, cx| {
                let url = read(&this.tabs.link_url, cx);
                let Some(repo) = repo_suggest::normalize(&url) else {
                    this.tabs.link_error = Some("That isn't a GitHub repository address, such as https://github.com/owner/repo.".into());
                    cx.notify();
                    return;
                };
                let app = app.clone();
                this.close_tab_dialogs();
                this.patch_autofix(&format!("Link {} for auto-fix", r::split_project(&app).1), |a| drop(a.repos.insert(app, repo)), cx);
            })));
        self.modal("as-link-dialog", 460., title, body, footer, cx)
    }
}
