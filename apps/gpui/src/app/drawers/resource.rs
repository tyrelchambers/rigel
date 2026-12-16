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
            parts.body = parts.body.child(self.render_forward_ports(key, v, cx));
        }
        self.finish_drawer(other, key, parts, cx)
    }

    pub(in crate::app) fn render_forward_ports(&self, key: &Key, v: &serde_json::Value, cx: &mut Context<Self>) -> AnyElement {
        let fw = self.forwards.read(cx);
        let mut rows = div().flex().flex_col().gap(px(8.));
        let ports = v["spec"]["ports"].as_array().cloned().unwrap_or_default();
        if ports.is_empty() || js(v, &["spec", "type"]) == "ExternalName" {
            rows = rows.child(sans(12.).text_color(t::fg3()).child("No ports to forward."));
        }
        for (i, p) in ports.iter().enumerate() {
            let Some(port) = p["port"].as_u64().map(|x| x as u16) else { continue };
            let label = format!("{}{}/{}", p["name"].as_str().map(|n| format!("{n} · ")).unwrap_or_default(), port, p["protocol"].as_str().unwrap_or("TCP"));
            let active = fw.find(&key.0, "svc", &key.1, port);
            let mut row = div().flex().items_center().gap(px(10.)).min_h(px(30.)).child(mono(12.).flex_1().truncate().child(label));
            match active {
                Some(f) => {
                    let (id, url) = (f.id, f.url());
                    let (color, text) = match &f.status {
                        FwdStatus::Starting => (t::warn(), format!("starting on :{}", f.local)),
                        FwdStatus::Running => (t::ok(), format!("localhost:{}", f.local)),
                        FwdStatus::Failed(e) => (t::bad(), e.clone()),
                    };
                    row = row
                        .child(dot(color, false).size(px(6.)))
                        .child(mono(11.5).max_w(px(180.)).truncate().text_color(color).child(text))
                        .when(f.status == FwdStatus::Running, |d| {
                            d.child(ui::button(SharedString::from(format!("open-{i}")), Some("globe"), "Open").on_click(move |_, _, cx| cx.open_url(&url)))
                        })
                        .child(ui::button(SharedString::from(format!("stop-{i}")), None, if matches!(f.status, FwdStatus::Failed(_)) { "Dismiss" } else { "Stop" }).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.forwards.update(cx, |f, cx| f.stop(id, cx));
                            },
                        )));
                }
                None => {
                    let (ns, name, ctx) = (key.0.clone(), key.1.clone(), self.kube_context());
                    let demo = self.source.demo;
                    row = row.child(
                        ui::button(SharedString::from(format!("fwd-{i}")), Some("arrow-right-left"), "Forward")
                            .when(demo, |d| d.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !demo {
                                    this.forwards.update(cx, |f, cx| f.start(&ctx, &ns, "svc", &name, port, cx));
                                }
                            })),
                    );
                }
            }
            rows = rows.child(row);
        }
        section("Port-forward", rows).into_any_element()
    }
}
