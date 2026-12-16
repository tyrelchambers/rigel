//! Drawers for the config editors' kinds (via `ConfigEditors::drawer`) and
//! every other kind: a generic details drawer, with ACME orders and challenges
//! and a Service's port-forwards.

use super::*;

impl RigelApp {
    pub(super) fn config_drawer(&self, id: &RowId, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let (k, key) = (id.0, &id.1);
        let mut parts = Parts::new();
        let ns = self.ns.clone();
        let Some(p) = self.pages.config_editors.update(cx, |e, cx| e.drawer(s, id, ns, cx)) else { return self.drawer_gone(cx) };
        parts.color = p.color;
        parts.chip = p.chip;
        parts.sub = p.sub;
        parts.buttons = p.buttons;
        parts.body = parts.body.child(p.body);
        parts.raw = s.of(k).get(key);
        if k == "ingresses" {
            parts.buttons = parts.buttons.child(self.view_yaml_button(k, key, cx));
            parts.related_skip = Some(&["services", "secrets"]);
        }
        self.finish_drawer(k, key, parts, cx)
    }

    pub(super) fn resource_drawer(&self, other: &'static str, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let mut parts = Parts::new();
        let Some(v) = s.of(other).get(key) else { return self.drawer_gone(cx) };
        parts.raw = Some(v);
        parts.color = t::ok();
        parts.sub = format!("Created {}", ago(panels::created(v)));
        let mut details = kv_list().child(kv_text("Kind", crate::kinds::spec(other).map_or(other, |k| k.kind)));
        if other == "orders" || other == "challenges" {
            let state = panels::js(v, &["status", "state"]);
            parts.color = panels::acme_color(panels::acme_group(state));
            let reason = panels::js(v, &["status", "reason"]);
            details = details.child(kv_text("State", if state.is_empty() { "—" } else { state }));
            if !reason.is_empty() {
                details = details.child(kv("Reason", sans(12.).flex_1().text_color(parts.color).child(reason.to_string()).into_any_element()));
            }
            let what = if other == "orders" { "order" } else { "challenge" };
            let del = Action { resource_kind: Some(what.into()), ..Action::named("deleteResource", &key.0, &key.1) };
            parts.buttons = parts.buttons.child(self.action_button("acme-delete", "trash-2", "Delete", del, cx));
        }
        if other == "orders" {
            details = details.child(kv_text("Issuer", &panels::issuer_label(v)));
            if let Some(cert) = panels::order_certificate(s, v) {
                let target = ("certificates", (key.0.clone(), cert.clone()));
                details = details.child(kv("Certificate", self.nav_link("shield-check", cert, Panel::Certificates, target, cx).into_any_element()));
            }
            let names: Vec<&str> = v["spec"]["dnsNames"].as_array().into_iter().flatten().filter_map(|n| n.as_str()).collect();
            details = details.child(kv_text("DNS names", &if names.is_empty() { "—".to_string() } else { names.join(", ") }));
            let mut chs = div().flex().flex_col().gap(px(6.));
            let mut n = 0;
            for (ck, ch) in s.of("challenges").iter().filter(|(_, ch)| panels::owned_by(ch, v)) {
                n += 1;
                let st = panels::js(ch, &["status", "state"]);
                chs = chs.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t::border())
                        .bg(t::elevated())
                        .child(dot(panels::acme_color(panels::acme_group(st)), false).size(px(6.)))
                        .child(mono(12.).flex_1().min_w(px(0.)).truncate().child(ck.1.clone()))
                        .child(mono(11.).text_color(t::fg3()).child(panels::js(ch, &["spec", "type"]).to_string()))
                        .child(sans(11.).text_color(t::fg2()).child(if st.is_empty() { "—".to_string() } else { st.to_string() })),
                );
            }
            parts.body = parts.body.child(section("Details", details));
            parts.body = parts.body.child(section(if n == 1 { "Challenge" } else { "Challenges" }, if n == 0 { sans(12.).text_color(t::fg3()).child("No challenges") } else { chs }));
            details = kv_list();
        } else if other == "challenges" {
            let wildcard = v["spec"]["wildcard"].as_bool().unwrap_or(false);
            let yn = |b: bool| if b { "Yes" } else { "No" };
            details = details
                .child(kv_text("Type", panels::js(v, &["spec", "type"])))
                .child(kv_text("DNS name", &format!("{}{}", panels::js(v, &["spec", "dnsName"]), if wildcard { " (wildcard)" } else { "" })))
                .child(kv_text("Token", panels::js(v, &["spec", "token"])))
                .child(kv_text("Presented", yn(v["status"]["presented"].as_bool().unwrap_or(false))))
                .child(kv_text("Processing", yn(v["status"]["processing"].as_bool().unwrap_or(false))));
        }
        if other != "orders" {
            parts.body = parts.body.child(section("Details", details));
        }
        if other == "services" {
            let (ctx, demo) = (self.kube_context(), self.is_demo());
            parts.body = parts.body.children(self.forwards.update(cx, |f, cx| f.render_drawer_sections(v, &key.0, &key.1, &ctx, demo, cx)));
        }
        self.finish_drawer(other, key, parts, cx)
    }
}
