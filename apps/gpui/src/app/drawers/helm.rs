//! ReleaseDrawer for a Helm release.

use super::*;

impl RigelApp {
    fn helm_action(kind: &str, r: &crate::helm::Release, revision: Option<i64>) -> Action {
        Action { revision, ..Action::named(kind, &r.namespace, &r.name) }
    }

    /// ReleaseDrawer: history with per-revision roll back, what the chart
    /// installed, the values you set and the manifest.
    pub(super) fn render_helm_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let Some(r) = crate::helm::find(&self.store, key) else { return self.drawer_gone(cx) };
        let now = chrono::Utc::now();
        let summary = r.summary(now);
        let color = match summary.group {
            0 => t::bad(),
            1 => t::accent(),
            _ => t::ok(),
        };
        let sub = [
            Some(format!("{} {}", r.chart_name, r.chart_version)),
            Some(format!("revision {}", r.current)),
            r.updated.map(|u| format!("deployed {}", ui::ago_words(u, now))),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
        let target = r.suggested_rollback();
        let ask_prompt = format!(
            "{}",
            if summary.group == 0 {
                format!("Investigate errors on helm release {} in namespace {} — check pod statuses, recent events, and crash/restart reasons.", r.name, r.namespace)
            } else {
                format!("Explain what helm release {} in namespace {} does and its current state.", r.name, r.namespace)
            }
        );
        let up = r.clone();
        let mut buttons = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(ui::button("helm-ask", Some("rigel"), "Ask Rigel").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(ask_prompt.clone(), cx))))
            .child(ui::button("helm-upgrade", Some("arrow-up"), "Upgrade").on_click(cx.listener(move |this, _, _, cx| {
                this.pages.helm_tools.update(cx, |h, cx| h.prefill_release(&up, cx));
                this.select(None);
                cx.notify();
            })));
        if let Some(rev) = target {
            buttons = buttons.child(self.action_button_owned(
                "helm-rollback",
                "rotate-ccw",
                format!("Roll back to {rev}"),
                Self::helm_action("ui:helmRollback", &r, Some(rev)),
                cx,
            ));
        }
        buttons = buttons.child(self.action_button_owned("helm-uninstall", "trash-2", "Uninstall".into(), Self::helm_action("ui:helmUninstall", &r, None), cx));

        let mut body = div().flex().flex_col();
        if let Some((headline, detail)) = &summary.problem {
            let mut callout = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(12.))
                .rounded(px(6.))
                .bg(rgba_a(t::bad(), 0x14))
                .border_1()
                .border_color(rgba_a(t::bad(), 0x40))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::bad()).child(headline.clone()))
                .child(sans(12.).text_color(t::fg2()).child(detail.clone()));
            if let Some(rev) = target {
                callout = callout.child(div().pt(px(4.)).child(self.action_button_owned(
                    "helm-problem-rollback",
                    "rotate-ccw",
                    format!("Roll back to revision {rev}"),
                    Self::helm_action("ui:helmRollback", &r, Some(rev)),
                    cx,
                )));
            }
            body = body.child(div().px(px(18.)).pt(px(16.)).child(callout));
        }

        // History
        let mut hist = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08));
        for (i, rv) in r.revisions.iter().enumerate() {
            let tone = if rv.status == "failed" {
                t::bad()
            } else if rv.status == "deployed" || rv.status == "superseded" {
                t::ok()
            } else if rv.status.starts_with("pending") {
                t::accent()
            } else {
                t::fg3()
            };
            let restorable = rv.revision != r.current && (rv.status == "superseded" || rv.status == "deployed");
            let running = rv.revision == r.current;
            let text = crate::helm::revision_text(rv, r.revisions.get(i + 1));
            hist = hist.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .min_h(px(38.))
                    .px(px(12.))
                    .py(px(5.))
                    .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                    .child(dot(tone, false).size(px(6.)))
                    .child(mono(11.).font_weight(FontWeight::SEMIBOLD).w(px(24.)).flex_none().child(rv.revision.to_string()))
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
                                    .gap(px(6.))
                                    .child(sans(11.).text_color(t::fg2()).min_w(px(0.)).child(text))
                                    .when(running, |d| d.child(sans(11.).text_color(t::fg3()).child("(running)"))),
                            )
                            // Electron keeps helm's reason in a tooltip; show it, it's the useful part.
                            .when(rv.status == "failed" && !rv.description.is_empty(), |d| {
                                d.child(mono(11.).text_color(t::bad()).line_height(px(15.)).child(rv.description.clone()))
                            }),
                    )
                    .child(sans(11.).text_color(t::fg3()).flex_none().child(ago(rv.updated)))
                    .when(restorable, |d| {
                        d.child(self.action_button_owned(
                            SharedString::from(format!("helm-rb-{}", rv.revision)),
                            "rotate-ccw",
                            "Roll back".into(),
                            Self::helm_action("ui:helmRollback", &r, Some(rv.revision)),
                            cx,
                        ))
                    }),
            );
        }
        body = body.child(section("History", hist));

        // What it installed
        let current = r.revisions.iter().find(|x| x.revision == r.current).unwrap_or(r.latest());
        let kinds = crate::helm::manifest_kinds(&current.manifest);
        if !kinds.is_empty() {
            let mut list = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08));
            let mut n = 0;
            for (label, ks) in crate::helm::INSTALLED {
                let count: usize = kinds.iter().filter(|(k, _)| ks.contains(&k.as_str())).map(|(_, c)| c).sum();
                if count == 0 {
                    continue;
                }
                let to = match label {
                    "Deployments" => Panel::Deployments,
                    "Services" => Panel::Services,
                    "Ingresses" => Panel::Ingresses,
                    "ConfigMaps" => Panel::ConfigMaps,
                    "Secrets" => Panel::Secrets,
                    "Volume claims" => Panel::Storage,
                    _ => Panel::Workloads,
                };
                let ns = r.namespace.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("helm-inst-{label}")))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(9.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::hover()))
                        .when(n > 0, |d| d.border_t_1().border_color(t::border_strong()))
                        .child(sans(11.).flex_1().child(label))
                        .child(mono(11.).font_weight(FontWeight::SEMIBOLD).child(count.to_string()))
                        .child(icon("arrow-right", 12., t::fg3()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.ns = Some(ns.clone());
                            this.select(None);
                            this.navigate(to);
                            cx.notify();
                        })),
                );
                n += 1;
            }
            let other: Vec<&(String, usize)> = kinds.iter().filter(|(k, _)| !crate::helm::INSTALLED.iter().any(|(_, ks)| ks.contains(&k.as_str()))).collect();
            if !other.is_empty() {
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(9.))
                        .when(n > 0, |d| d.border_t_1().border_color(t::border_strong()))
                        .child(sans(11.).text_color(t::fg2()).flex_1().min_w(px(0.)).child(other.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(", ")))
                        .child(mono(11.).font_weight(FontWeight::SEMIBOLD).child(other.iter().map(|(_, c)| c).sum::<usize>().to_string())),
                );
            }
            body = body.child(section("What it installed", list));
        }

        let pre = |text: &str| {
            let mut l = div().flex().flex_col().p(px(10.)).rounded(px(6.)).bg(rgba_a(t::inverse(), 0x33));
            for line in text.lines().take(600) {
                l = l.child(mono(11.).text_color(t::fg2()).whitespace_nowrap().child(line.to_string()));
            }
            l
        };
        let has_values = current.config.as_object().is_some_and(|m| !m.is_empty());
        let values_text = if has_values { serde_json::to_string_pretty(&current.config).unwrap_or_default() } else { "# no values set".into() };
        let open = self.open_sections.contains("helm-values");
        body = body.child(collapsible(
            "helm-values",
            "Values you set",
            Some(if has_values { crate::helm::leaf_count(&current.config) } else { 0 }),
            open,
            if open { pre(&values_text) } else { div() },
            cx,
        ));
        let open = self.open_sections.contains("helm-manifest");
        let manifest = if current.manifest.is_empty() { "# empty".to_string() } else { current.manifest.clone() };
        body = body.child(collapsible("helm-manifest", "Manifest", None, open, if open { pre(&manifest) } else { div() }, cx));

        let content = div().id(SharedString::from(format!("drawer-scroll-{}-{}", key.0, key.1))).flex_1().overflow_y_scroll().child(body.flex_none()).into_any_element();
        let key = key.clone();
        self.drawer_frame(color, &key, None, sub, buttons, content, cx)
    }
}
