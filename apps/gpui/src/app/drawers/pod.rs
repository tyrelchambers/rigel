//! The pod drawer (PodDrawer.tsx in DetailDrawer.tsx): status chip and
//! problem card, Logs (the Logs page), Shell and View YAML, the "…" menu (Ask
//! Rigel, Delete), then Usage, Containers (each with Shell, Files and Debug), Details
//! (owner, node, pod IP), Related, Labels, Annotations and Raw spec.

use chrono::Utc;

use super::*;
use crate::list_parity as lp;
use crate::pod_shell::PodTarget;

/// Owner kinds shown as Details facts instead of under Related.
const OWNER_KINDS: [&str; 3] = ["deployments", "statefulsets", "daemonsets"];

impl RigelApp {
    pub(super) fn pod_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let Some(p) = s.pods.get(key) else { return self.drawer_gone(cx) };
        let now = Utc::now();
        let raw = &*p.raw;
        let sm = lp::pod_summary(raw, now);
        let subtitle = [
            p.created.map(|c| format!("Created {}", lp::fuzzy_rel(c, now))),
            (!p.node.is_empty()).then(|| format!("on {}", p.node)),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");

        let (lkey, lraw) = (key.clone(), raw.clone());
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(ui::button("pod-logs", Some("scroll-text"), "Logs").on_click(cx.listener(move |this, _, _, cx| {
                this.open_workload_logs("pods", &lkey, &lraw, cx);
                cx.notify();
            })))
            .when_some(crate::pod_shell::default_container(raw).filter(|c| crate::pod_shell::container_running(raw, c)), |d, c| {
                let target = PodTarget { namespace: p.namespace.clone(), pod: p.name.clone(), container: c };
                d.child(ui::button("pod-shell", Some("terminal"), "Shell").on_click(cx.listener(move |this, _, window, cx| this.open_pod_shell(target.clone(), window, cx))))
            })
            .child(self.view_yaml_button("pods", key, cx));

        let mut body: Vec<AnyElement> = Vec::new();

        // Usage: CPU and memory now, over their recent history.
        if s.has_metrics && !p.cpu.is_empty() {
            let cpu = p.cpu.last().copied().unwrap_or(0.);
            let mem = p.mem.last().copied().unwrap_or(p.mem_mi);
            let mem_text = match crate::pods::memory_limit_mi(raw) {
                Some(limit) if limit > 0 => format!("{mem:.0}Mi of {limit}Mi"),
                _ => format!("{mem:.0}Mi"),
            };
            let usage = |label: &'static str, value: String, series: &[f32], color: Rgba| {
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .justify_between()
                            .gap(px(8.))
                            .child(sans(11.).text_color(t::fg2()).child(label))
                            .child(mono(11.).font_weight(FontWeight::SEMIBOLD).child(value)),
                    )
                    .child(crate::pods::line_sparkline(series, color, None, 28.))
            };
            body.push(
                section(
                    "Usage",
                    div()
                        .flex()
                        .gap(px(24.))
                        .child(usage("CPU", format!("{cpu:.0}m"), &p.cpu, crate::pods::cpu_color()))
                        .child(usage("Memory", mem_text, &p.mem, crate::pods::mem_color())),
                )
                .into_any_element(),
            );
        }

        // Containers: a dot for each one's state, its image and restarts.
        let containers = raw["spec"]["containers"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        let statuses = raw["status"]["containerStatuses"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        // The API server's version, else the pod's node's kubelet (never newer than the server).
        let kubelet = s.server_version.clone().or_else(|| s.nodes.iter().find(|(k, _)| k.1 == p.node).and_then(|(_, n)| crate::pod_shell::kubelet_version(&n.raw).map(str::to_string)));
        let blocked = crate::pod_shell::debug_blocked(raw, kubelet.as_deref());
        let mut list = div().flex().flex_col().gap(px(10.));
        for (ci, c) in containers.iter().enumerate() {
            let name = c["name"].as_str().unwrap_or_default();
            let status = statuses.iter().find(|st| st["name"].as_str() == Some(name));
            let (tone, label) = crate::pods::container_state(status);
            let restarts = status.and_then(|st| st["restartCount"].as_i64()).unwrap_or(0);
            let recent = status.is_some_and(|st| crate::pods::restarts_recent(st, chrono::Utc::now()));
            let last = status.and_then(crate::pods::last_restart).filter(|_| restarts > 0);
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(tone.color(), tone.hollow()).size(px(6.)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(mono(11.).font_weight(FontWeight::MEDIUM).min_w(px(0.)).child(name.to_string()))
                            .children(label.map(|l| sans(10.).text_color(tone.text()).child(l)))
                            .child(mono(10.).text_color(t::fg2()).child(c["image"].as_str().unwrap_or_default().to_string())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(4.))
                            .children(last.map(|l| mono(10.).text_color(t::fg3()).child(format!("{} ago", crate::pods::compact_age(Some(l), chrono::Utc::now())))))
                            .child(icon("rotate-cw", 10., if recent { t::warn() } else { t::fg3() }))
                            .child(mono(11.).text_color(if recent { t::warn() } else { t::fg3() }).child(restarts.to_string())),
                    )
                    .child(self.container_session_buttons(ci, PodTarget { namespace: p.namespace.clone(), pod: p.name.clone(), container: name.to_string() }, raw, blocked, cx)),
            );
        }
        body.push(section(if containers.len() > 1 { "Containers" } else { "Container" }, list).into_any_element());

        // Details: the owning workload, the node and the pod IP.
        for k in crate::related::kinds_for("pods") {
            self.source.ensure(k);
        }
        let groups = crate::related::groups(s, "pods", raw);
        let mut facts = kv_list();
        for g in groups.iter().filter(|g| OWNER_KINDS.contains(&g.kind)) {
            for (i, r) in g.items.iter().enumerate() {
                facts = facts.child(kv(
                    g.singular,
                    div()
                        .flex()
                        .flex_1()
                        .min_w(px(0.))
                        .child(self.row_link(SharedString::from(format!("pod-owner-{}-{i}", g.kind)), "layers", r.name.clone(), g.kind, r.key(), cx))
                        .into_any_element(),
                ));
            }
        }
        if let Some(node) = groups.iter().find(|g| g.kind == "nodes").and_then(|g| g.items.first()) {
            facts = facts.child(kv(
                "Node",
                div().flex().flex_1().min_w(px(0.)).child(self.row_link("pod-node", "server", node.name.clone(), "nodes", node.key(), cx)).into_any_element(),
            ));
        }
        facts = facts.child(kv(
            "Pod IP",
            mono(11.).font_weight(FontWeight::MEDIUM).child(if p.ip.is_empty() { "Not assigned".to_string() } else { p.ip.clone() }).into_any_element(),
        ));
        body.push(section("Details", facts).into_any_element());

        let mut skip: Vec<&str> = OWNER_KINDS.to_vec();
        skip.push("nodes");
        body.extend(self.related_section("pods", raw, &skip, cx));
        body.extend(self.meta_sections("pods", key, raw, None, cx));

        let ask = lp::handoff_prompt("pod", &p.name, Some(&p.namespace), sm.group == 0);
        let ns = if p.namespace.is_empty() { "default" } else { p.namespace.as_str() };
        self.list_frame(&p.name, ns, &sm, subtitle, toolbar, None, ask, body, cx)
    }
}

impl RigelApp {
    /// A container row's Shell and Debug (or "Attach to debug") buttons.
    fn container_session_buttons(&self, i: usize, target: PodTarget, raw: &serde_json::Value, blocked: Option<&'static str>, cx: &mut Context<Self>) -> AnyElement {
        let small = |b: gpui::Stateful<gpui::Div>| b.h(px(24.)).px(px(8.)).text_size(px(11.5));
        let running = crate::pod_shell::container_running(raw, &target.container);
        let attach = crate::pod_shell::running_debug(raw, &target.container);
        let mut row = div().flex().flex_none().items_center().gap(px(4.));
        if running {
            let t = target.clone();
            row = row.child(small(ui::button(("pod-container-shell", i), Some("terminal"), "Shell")).on_click(cx.listener(move |this, _, window, cx| this.open_pod_shell(t.clone(), window, cx))));
        }
        let (key, name) = ((target.namespace.clone(), target.pod.clone()), target.container.clone());
        row = row.child(small(ui::button(("pod-container-files", i), Some("folder-open"), "Files")).on_click(cx.listener(move |this, _, _, cx| this.open_files(key.clone(), name.clone(), cx))));
        row = match (attach, blocked) {
            (Some(debug), _) => {
                let t = target.clone();
                row.child(small(ui::button(("pod-container-attach", i), Some("bug"), "Attach to debug")).on_click(cx.listener(move |this, _, window, cx| this.attach_debug(t.clone(), debug.clone(), window, cx))))
            }
            (None, Some(reason)) => row.child(
                small(ui::button(("pod-container-debug", i), Some("bug"), "Debug"))
                    .opacity(0.45)
                    .cursor_default()
                    .tooltip(move |_, cx| cx.new(|_| ui::TextTip(reason.into())).into()),
            ),
            (None, None) => row.child(small(ui::button(("pod-container-debug", i), Some("bug"), "Debug")).on_click(cx.listener(move |this, _, window, cx| {
                let image = crate::pod_shell::custom_image().unwrap_or_else(|| crate::pod_shell::DEFAULT_IMAGE.into());
                actions::open_confirm(this, crate::pod_shell::debug_action(&target, &image), window, cx);
            }))),
        };
        row.into_any_element()
    }
}
