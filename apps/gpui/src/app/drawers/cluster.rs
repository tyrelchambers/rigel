//! Drawers for the core kinds: pods (with their logs tab), deployments,
//! nodes and events.

use super::*;

impl RigelApp {
    pub(super) fn pod_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let mut parts = Parts::new();
        let Some(p) = s.pods.get(key) else { return self.drawer_gone(cx) };
        parts.color = panels::pod_color(p);
        parts.sub = format!("Created {} on {}", ago(p.created), if p.node.is_empty() { "no node yet" } else { &p.node });
        parts.raw = Some(&*p.raw);
        parts.related_skip = Some(&["deployments", "statefulsets", "daemonsets", "nodes"]);
        let del = Action { pod: Some(p.name.clone()), ..Action::named("deletePod", &p.namespace, "") };
        parts.buttons = parts.buttons
            .child(ui::button("logs-btn", Some("scroll-text"), "Logs").on_click(cx.listener(|this, _, _, cx| this.open_logs(cx))))
            .child(self.view_yaml_button("pods", key, cx))
            .child(self.action_button("delete-pod", "trash-2", "Delete", Action { name: None, ..del }, cx))
            .when(self.drawer_tab == DrawerTab::Logs, |d| {
                d.child(ui::button("details-btn", Some("info"), "Details").on_click(cx.listener(|this, _, _, cx| {
                    this.drawer_tab = DrawerTab::Details;
                    this.log_tail = None;
                    cx.notify();
                })))
            });
        if self.drawer_tab == DrawerTab::Logs {
            return self.drawer_frame(parts.color, key, None, parts.sub, parts.buttons, self.render_logs(cx), cx);
        }
        let mut containers = div().flex().flex_col().gap(px(10.));
        for c in &p.containers {
            let (repo, tag) = split_image(&c.image);
            let color = if c.state == "running" && c.ready { t::ok() } else if c.state == "running" || c.state == "Completed" { t::warn() } else { t::bad() };
            containers = containers.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(dot(color, false).size(px(6.)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(mono(12.).font_weight(FontWeight::SEMIBOLD).child(c.name.clone()))
                            .child(mono(11.).text_color(t::fg2()).child(format!("{repo}:{tag}")))
                            .when(c.state != "running", |d| {
                                d.child(sans(11.).text_color(color).child(match &c.last_exit {
                                    Some(l) => format!("{} · last exit {l}", c.state),
                                    None => c.state.clone(),
                                }))
                            }),
                    )
                    .child(icon("rotate-cw", 12., t::fg3()))
                    .child(mono(11.).text_color(if c.restarts > 0 { t::warn() } else { t::fg3() }).child(c.restarts.to_string())),
            );
        }
        let mut details = kv_list();
        if let Some(d) = p.deployment_name().filter(|_| p.owner_kind == "ReplicaSet") {
            let k = (p.namespace.clone(), d.to_string());
            if s.deployments.contains_key(&k) {
                details = details.child(kv("Deployment", self.nav_link("layers", d.to_string(), Panel::Deployments, ("deployments", k), cx).into_any_element()));
            }
        }
        if !p.node.is_empty() {
            details = details.child(kv("Node", self.nav_link("server", p.node.clone(), Panel::Nodes, ("nodes", (String::new(), p.node.clone())), cx).into_any_element()));
        }
        details = details
            .child(kv_text("Pod IP", if p.ip.is_empty() { "—" } else { &p.ip }))
            .child(kv_text("Status", &p.status))
            .child(kv_text("Restarts", &p.restarts.to_string()));
        if !p.cpu.is_empty() {
            details = details.child(kv("CPU", div().flex().items_center().gap(px(10.)).child(ui::sparkline(&p.cpu, 120.)).child(mono(12.).child(format!("{:.0}m · {:.0} MiB", p.cpu.last().unwrap(), p.mem_mi))).into_any_element()));
        }
        parts.body = parts.body.child(section("Container", containers)).child(section("Details", details));
        self.finish_drawer("pods", key, parts, cx)
    }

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

    pub(super) fn node_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let mut parts = Parts::new();
        let Some(n) = s.nodes.get(key) else { return self.drawer_gone(cx) };
        parts.color = if n.ready { t::ok() } else { t::bad() };
        parts.sub = format!("Joined {} · {}", ago(n.created), n.version);
        parts.raw = Some(&*n.raw);
        let node = |k: &str| Action { node: Some(n.name.clone()), ..Action::new(k) };
        parts.buttons = parts.buttons
            .child(if n.unschedulable {
                self.action_button("uncordon", "lock-open", "Uncordon", node("uncordon"), cx)
            } else {
                self.action_button("cordon", "lock", "Cordon", node("cordon"), cx)
            })
            .child(self.action_button("drain", "arrow-down", "Drain", node("drain"), cx))
            .child(self.view_yaml_button("nodes", key, cx));
        let mut details = kv_list()
            .child(kv_text("Roles", &if n.roles.is_empty() { "worker".into() } else { n.roles.join(", ") }))
            .child(kv_text("Internal IP", &n.ip))
            .child(kv_text("Allocatable", &format!("{} CPU · {}", n.cpu, n.memory)))
            .child(kv_text("Scheduling", if n.unschedulable { "Cordoned" } else { "Accepting pods" }));
        if let Some((c, m)) = s.node_usage.get(&n.name) {
            details = details.child(kv_text("Usage", &format!("{c:.0}m CPU · {:.1} GiB", m / 1024.)));
        }
        if !n.pressure.is_empty() {
            details = details.child(kv_text("Pressure", &n.pressure.join(", ")));
        }
        let pods: Vec<_> = s.pods.values().filter(|p| p.node == n.name).collect();
        let mut list = div().flex().flex_col().gap(px(2.));
        for p in pods.iter().take(200) {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(24.))
                    .child(dot(panels::pod_color(p), false).size(px(6.)))
                    .child(mono(12.).flex_1().truncate().child(p.name.clone()))
                    .child(ns_pill(p.namespace.clone())),
            );
        }
        parts.body = parts.body.child(section("Details", details)).child(section(if pods.len() > 200 { "Pods (first 200)" } else { "Pods" }, list));
        self.finish_drawer("nodes", key, parts, cx)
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

    fn render_logs(&self, cx: &mut Context<Self>) -> AnyElement {
        let bar = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(32.))
            .px(px(14.))
            .border_b_1()
            .border_color(t::border())
            .child(mono(11.).text_color(t::fg3()).child(format!("{} lines", self.logs.len())))
            .child(
                div()
                    .id("follow")
                    .px(px(8.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(if self.follow { rgba_a(t::accent(), 0x4d) } else { t::border_strong() })
                    .bg(if self.follow { rgba_a(t::accent(), 0x1f) } else { t::transparent() })
                    .child(sans(11.).text_color(if self.follow { t::accent() } else { t::fg2() }).child(if self.follow { "Following" } else { "Follow" }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.follow = !this.follow;
                        if this.follow && !this.logs.is_empty() {
                            this.logs_scroll.scroll_to_item(this.logs.len() - 1, ScrollStrategy::Bottom);
                        }
                        cx.notify();
                    })),
            );
        let list = uniform_list(
            "logs",
            self.logs.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _w, _cx| {
                range
                    .filter_map(|ix| {
                        let line = this.logs.get(ix)?;
                        let color = if line.contains(" ERROR ") || line.contains("error") {
                            t::bad()
                        } else if line.contains(" WARN ") {
                            t::warn()
                        } else {
                            t::fg2()
                        };
                        Some(mono(11.).w_full().px(px(14.)).h(px(18.)).whitespace_nowrap().truncate().text_color(color).child(line.clone()).into_any_element())
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.logs_scroll)
        .flex_1();
        div()
            .id("logs-wrap")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .bg(t::sunken())
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                // Scrolling up pauses follow, like a terminal.
                if ev.delta.pixel_delta(px(18.)).y > px(0.) && this.follow {
                    this.follow = false;
                    cx.notify();
                }
            }))
            .child(bar)
            .child(list)
            .into_any_element()
    }
}
