//! The Deployments drawer (DeploymentDrawer.tsx in DetailDrawer: Restart,
//! Scale, Roll back, Logs; the problem card's roll back; Replicas, Pods,
//! Release; Related, labels, annotations, raw spec) and the app side of the
//! Deployment dialogs in crate::deployment_dialogs (Scale, Edit config, Move
//! to namespace). Every mutation goes through the confirm or batch sheet.

use chrono::Utc;
use gpui::{anchored, deferred};

use super::*;
use crate::deployment_dialogs::{Dialog, DeploymentEvent, replica_bar};
use crate::deployments as dp;
use crate::list_parity as lp;

/// DrawerPill.
fn pill(id: impl Into<SharedString>, ic: &'static str, label: String, mono_font: bool, trailing: Option<&'static str>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(6.))
        .bg(t::white_a(0x0a))
        .border_1()
        .border_color(t::border_strong())
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x14)))
        .child(icon(ic, 12., t::fg2()))
        .child(if mono_font { mono(11.).font_weight(FontWeight::MEDIUM) } else { sans(11.).font_weight(FontWeight::SEMIBOLD) }.truncate().child(label))
        .children(trailing.map(|i| icon(i, 12., t::fg2())))
}

/// DrawerSection with an action on the right of its title.
fn dsection(title: &'static str, action: Option<AnyElement>, body: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .px(px(18.))
        .py(px(14.))
        .border_b_1()
        .border_color(t::border())
        .child(div().flex().items_center().justify_between().min_h(px(24.)).child(ui::section_title(title)).children(action))
        .child(body)
}

/// Fact: a 7rem label column and its value.
fn fact(label: impl Into<SharedString>, value: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(sans(11.).w(px(112.)).flex_none().text_color(t::fg3()).child(label.into()))
        .child(div().flex_1().min_w(px(0.)).child(value))
}

fn legend(color: Rgba, label: String) -> gpui::Div {
    div().flex().items_center().gap(px(6.)).child(div().size(px(6.)).rounded_full().bg(color)).child(sans(11.).font_weight(FontWeight::SEMIBOLD).child(label))
}

impl RigelApp {
    pub(super) fn deployment_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let Some(d) = s.deployments.get(key) else { return self.drawer_gone(cx) };
        let now = Utc::now();
        let sm = dp::summarize(s, d, now);
        let v = &*d.raw;
        let (ns, name) = (d.namespace.as_str(), d.name.as_str());
        let image = dp::first_image(d);
        let tag = dp::image_tag(image);
        let revision = dp::revision(v);
        let previous = dp::previous_release(s, d);
        let acts = crate::row_menu::deployment_actions(d);

        let subtitle = [Some(tag.clone()), sm.deployed_at.map(|t| format!("deployed {}", lp::fuzzy_rel(t, now)))].into_iter().flatten().collect::<Vec<_>>().join(", ");

        let scale_key = key.clone();
        let logs_key = key.clone();
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(self.action_button_owned("dep-restart", "rotate-cw", "Restart".into(), acts.restart.clone(), cx))
            .child(ui::button("dep-scale", Some("sliders-horizontal"), "Scale").on_click(cx.listener(move |this, _, window, cx| this.deployment_act(&scale_key, Dialog::Scale, window, cx))))
            .child(self.action_button_owned("dep-rollback", "history", "Roll back".into(), acts.rollback.clone(), cx))
            .child(ui::button("dep-logs", Some("scroll-text"), "Logs").on_click(cx.listener(move |this, _, _, cx| {
                if let Some(v) = this.store.deployments.get(&logs_key).map(|d| d.raw.clone()) {
                    this.open_workload_logs("deployments", &logs_key, &v, cx);
                }
                cx.notify();
            })));

        let problem_action = previous.as_ref().map(|(rev, ptag)| {
            let label = if *ptag == tag { format!("Roll back to revision {rev}") } else { format!("Roll back to {ptag}") };
            self.action_button_owned("dep-problem-rollback", "history", label, acts.rollback.clone(), cx).into_any_element()
        });

        let mut body: Vec<AnyElement> = Vec::new();

        // Replicas.
        let starting = sm.starting();
        let sk = key.clone();
        let mut legends = div().flex().flex_wrap().items_center().gap_x(px(14.)).gap_y(px(4.)).mt(px(2.)).child(legend(t::ok(), format!("{} ready", sm.ready)));
        if sm.failing > 0 {
            legends = legends.child(legend(t::bad(), format!("{} failing", sm.failing)));
        }
        if starting > 0 {
            legends = legends.child(legend(t::accent(), format!("{starting} starting")));
        }
        legends = legends.child(div().flex_1()).child(sans(11.).text_color(t::fg3()).child(format!("{} desired · {} on latest revision", sm.desired, sm.updated)));
        let scale_pill = pill("dep-scale-pill", "sliders-horizontal", "Scale".into(), false, None)
            .on_click(cx.listener(move |this, _, window, cx| this.deployment_act(&sk, Dialog::Scale, window, cx)))
            .into_any_element();
        body.push(dsection("Replicas", Some(scale_pill), div().flex().flex_col().gap(px(8.)).child(replica_bar(sm.ready, sm.failing, starting, sm.desired, 0., 10.)).child(legends)).into_any_element());

        // Pods.
        if let Some((first, _)) = sm.pods.first() {
            let target: RowId = ("pods", (first.namespace.clone(), first.name.clone()));
            let open = pill("dep-open-pods", "boxes", "Open in Pods".into(), false, Some("arrow-right"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.navigate(Panel::Pods);
                    this.select(Some(target.clone()));
                    cx.notify();
                }))
                .into_any_element();
            body.push(dsection("Pods", Some(open), self.pod_list(&sm.pods, cx)).into_any_element());
        }

        // Release.
        let mut images: Vec<&str> = Vec::new();
        for c in v["spec"]["template"]["spec"]["containers"].as_array().into_iter().flatten() {
            if let Some(i) = c["image"].as_str().filter(|i| !i.is_empty() && !images.contains(i)) {
                images.push(i);
            }
        }
        let mut image_col = div().flex().flex_col();
        for i in &images {
            image_col = image_col.child(mono(11.).font_weight(FontWeight::MEDIUM).child(i.to_string()));
        }
        let current = [Some(tag.clone()), revision.map(|r| format!("revision {r}"))].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let mut facts = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(fact(if images.len() > 1 { "Images" } else { "Image" }, image_col))
            .child(fact("Current", mono(11.).font_weight(FontWeight::MEDIUM).child(current)));
        if let Some((rev, ptag)) = &previous {
            facts = facts.child(fact("Previous", mono(11.).font_weight(FontWeight::MEDIUM).child(format!("{ptag} · revision {rev}"))));
        }
        facts = facts.child(fact("Strategy", sans(11.).font_weight(FontWeight::MEDIUM).child(dp::strategy_description(v))));
        if let Some(el) = self.gitops_fact(d, cx) {
            facts = facts.child(fact("GitOps source", el));
        }
        let endpoints = dp::endpoints(s, d);
        if !endpoints.is_empty() {
            let mut col = div().flex().flex_col().items_start().gap(px(4.));
            for (i, (host, url)) in endpoints.iter().enumerate() {
                let url = url.clone();
                col = col.child(pill(SharedString::from(format!("dep-ep-{i}")), "globe", host.clone(), true, Some("arrow-up-right")).on_click(move |_, _, cx| cx.open_url(&url)));
            }
            facts = facts.child(fact(if endpoints.len() > 1 { "Endpoints" } else { "Endpoint" }, col));
        }
        body.push(dsection("Release", None, facts).into_any_element());

        body.extend(self.related_section("deployments", v, &["pods"], cx));
        body.extend(self.meta_sections("deployments", key, v, Some(&v["spec"]["selector"]["matchLabels"]), cx));

        let ask = lp::handoff_prompt("deployment", name, Some(ns), sm.group() == dp::ATTENTION);
        self.list_frame(name, ns, &sm.summary, subtitle, toolbar, problem_action, ask, body, cx)
    }

    /// The Release section's GitOps source: the linked source as a pill to the
    /// GitOps page, or a "Link to GitOps…" select when there are targets.
    fn gitops_fact(&self, d: &crate::model::Deployment, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.source.ensure("configmaps");
        if let Some(src) = crate::gitops::linked_source(&d.annotations) {
            return Some(
                pill("dep-gitops", "git-branch", src.to_string(), true, Some("arrow-right"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.navigate(Panel::GitOps);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        let targets: Vec<(String, crate::gitops::GitDeployment)> =
            crate::gitops::sources(&self.store).unwrap_or_default().into_iter().flat_map(|r| r.deployments.into_iter().map(move |dep| (r.name.clone(), dep))).collect();
        if targets.is_empty() {
            return None;
        }
        let open = self.open_sections.contains("dep-gitops-link");
        let trigger = div()
            .id("dep-gitops-link")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .px(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border_strong())
            .bg(t::white_a(0x0a))
            .cursor_pointer()
            .child(sans(11.).font_weight(FontWeight::SEMIBOLD).child("Link to GitOps…"))
            .child(icon("chevron-down", 12., t::fg2()))
            .on_click(cx.listener(|this, _, _, cx| {
                if crate::ui::popover_just_closed("dep-gitops-link") {
                    return;
                }
                if !this.open_sections.remove("dep-gitops-link") {
                    this.open_sections.insert("dep-gitops-link");
                }
                cx.notify();
            }));
        let mut wrap = div().relative().flex().child(trigger);
        if open {
            let (ns, name) = (d.namespace.clone(), d.name.clone());
            let mut menu = ui::menu_box("dep-gitops-menu", 200.).on_mouse_down_out(cx.listener(|this, _, _, cx| {
                crate::ui::popover_closed("dep-gitops-link");
                this.open_sections.remove("dep-gitops-link");
                cx.notify();
            }));
            for (i, (repo, dep)) in targets.into_iter().enumerate() {
                let action = crate::gitops::link_action(&ns, &name, &dep);
                menu = menu.child(ui::menu_item(("dep-gitops-mi", i), None, format!("{repo}/{}", dep.name), false, false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_sections.remove("dep-gitops-link");
                        actions::open_confirm(this, action.clone(), window, cx);
                    }),
                ));
            }
            wrap = wrap.child(div().absolute().top(gpui::relative(1.)).left_0().child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(div().pt(px(4.)).child(menu))).with_priority(2)));
        }
        Some(wrap.into_any_element())
    }

    /// Open one of a Deployment's dialogs (row menu, hover button or drawer).
    pub(super) fn deployment_act(&mut self, key: &Key, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.store.deployments.get(key) else { return };
        let (desired, live) = (d.desired, (*d.raw).clone());
        match dialog {
            Dialog::Scale => self.pages.deployments.update(cx, |p, cx| p.open_scale(key.clone(), desired, window, cx)),
            Dialog::EditConfig => {
                // The env reference and pull-secret pickers list these.
                self.source.ensure("secrets");
                self.source.ensure("configmaps");
                self.pages.deployments.update(cx, |p, cx| p.open_edit(key.clone(), live, window, cx));
            }
            Dialog::Move => {
                let namespaces = dp::namespace_options(&self.store);
                self.pages.deployments.update(cx, |p, cx| p.open_move(key.clone(), namespaces, window, cx));
            }
        }
        cx.notify();
    }

    pub(crate) fn on_deployment_event(&mut self, ev: &DeploymentEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            DeploymentEvent::Confirm(a) => actions::open_confirm(self, a.clone(), window, cx),
            DeploymentEvent::Ask(prompt) => self.ask_rigel(prompt.clone(), cx),
            DeploymentEvent::Review(list) => actions::open_batch_confirm(self, list.clone(), window, cx, |app, ran, _, cx| {
                let error = ran.iter().find(|r| !r.1).map(|(cmd, _, out)| format!("{cmd}\n{}", if out.trim().is_empty() { "kubectl failed" } else { out.trim() }));
                app.pages.deployments.update(cx, |d, cx| d.batch_done(error, cx));
            }),
        }
        cx.notify();
    }
}
