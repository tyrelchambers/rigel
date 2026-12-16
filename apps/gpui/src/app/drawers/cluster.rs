//! Drawers for the core kinds: deployments and events (pods are in pod.rs,
//! nodes in nodes.rs).

use super::*;

impl RigelApp {
    pub(super) fn deployment_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let mut parts = Parts::new();
        let Some(d) = s.deployments.get(key) else { return self.drawer_gone(cx) };
        let (h, why) = s.health(d);
        parts.color = panels::health_color(h);
        parts.sub = format!("Created {}", ago(d.created));
        parts.raw = Some(&*d.raw);
        parts.selector = Some(&d.raw["spec"]["selector"]["matchLabels"]);
        parts.related_skip = Some(&["pods"]);
        let (ns, nm) = (d.namespace.as_str(), d.name.as_str());
        parts.buttons = parts.buttons
            .child(self.action_button("restart", "refresh-cw", "Restart", Action::named("restart", ns, nm), cx))
            .child(self.action_button("scale", "sliders-horizontal", "Scale", Action { replicas: Some(d.desired), ..Action::named("scale", ns, nm) }, cx))
            .child(self.action_button("rollback", "history", "Roll back", Action::named("rollback", ns, nm), cx))
            .child(if d.paused {
                self.action_button("resume", "play", "Resume", Action::named("resume", ns, nm), cx)
            } else {
                self.action_button("pause", "square-dashed", "Pause", Action::named("pause", ns, nm), cx)
            });
        let mut details = kv_list()
            .child(kv_text("Replicas", &format!("{} ready of {} · {} updated", d.ready, d.desired, d.updated)))
            .child(kv_text("Health", if why.is_empty() { h.label() } else { &why }))
            .child(kv_text("Selector", &d.selector));
        for img in &d.images {
            details = details.child(kv_text("Image", img));
        }
        let mut pods = div().flex().flex_col().gap(px(2.));
        for (k, p) in s.pods.range((d.namespace.clone(), d.name.clone())..).take_while(|(k, _)| k.0 == d.namespace && k.1.starts_with(&d.name)) {
            if p.deployment_name() != Some(d.name.as_str()) {
                continue;
            }
            let target: RowId = ("pods", k.clone());
            pods = pods.child(
                div()
                    .id(SharedString::from(format!("dp-{}", p.name)))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(28.))
                    .px(px(6.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t::hover()))
                    .child(dot(panels::pod_color(p), false).size(px(6.)))
                    .child(mono(12.).flex_1().truncate().child(p.name.clone()))
                    .child(sans(11.).text_color(t::fg2()).child(p.status.clone()))
                    .child(mono(11.).text_color(t::fg3()).child(age(p.created)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate(Panel::Pods);
                        this.select(Some(target.clone()));
                        cx.notify();
                    })),
            );
        }
        parts.body = parts.body.child(section("Details", details)).child(section("Pods", pods));
        self.finish_drawer("deployments", key, parts, cx)
    }

    pub(super) fn event_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let mut parts = Parts::new();
        let Some(e) = s.events.get(key) else { return self.drawer_gone(cx) };
        parts.color = if e.warning { t::warn() } else { t::fg3() };
        parts.sub = format!("{} · {}", e.reason, ago(e.last));
        parts.body = parts.body.child(section(
            "Details",
            kv_list()
                .child(kv_text("Object", &e.object))
                .child(kv_text("Count", &e.count.to_string()))
                .child(kv_text("Message", &e.message)),
        ));
        self.finish_drawer("events", key, parts, cx)
    }
}
