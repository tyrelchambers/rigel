//! The Nodes page's row meters and drawer (NodeRow.tsx's Meter and
//! NodeDrawer.tsx): usage, the biggest pods, conditions, details, taints,
//! then labels, annotations and the raw spec. Cordon, uncordon and drain go
//! through the confirm sheet with the same actions as the row menu.

use chrono::Utc;

use super::*;
use crate::list_parity as lp;
use crate::nodes as nd;

const SHOWN_PODS: usize = 5;

/// A hover card: a bold title over a muted line (the Electron Tooltip).
struct Tip {
    title: SharedString,
    body: SharedString,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(6.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow(crate::theme::popover_shadow())
            .child(sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child(self.title.clone()))
            .child(sans(11.).text_color(t::fg2()).child(self.body.clone()))
    }
}

fn bar(fraction: f64, w: Option<f32>, h: f32) -> gpui::Div {
    let f = fraction.clamp(0., 1.) as f32;
    div()
        .map(|d| match w {
            Some(w) => d.w(px(w)).flex_none(),
            None => d.w_full(),
        })
        .h(px(h))
        .rounded(px(h))
        .bg(t::border())
        .overflow_hidden()
        .child(div().h_full().w(gpui::relative(f)).rounded(px(h)).bg(lp::meter_color(fraction)))
}

/// NodeRow's Meter: "MEM", a short bar and the percent, or "No data".
pub(in crate::app) fn usage_cell(label: &'static str, fraction: Option<f64>, detail: SharedString, missing: &'static str) -> AnyElement {
    let short = match label {
        "Memory" => "MEM",
        "CPU" => "CPU",
        _ => "DISK",
    };
    let pct = fraction.map(|f| (f * 100.).round() as i64);
    let tip_body: SharedString = match pct {
        Some(p) => format!("{detail} used ({p}%)").into(),
        None => format!("{detail}, {missing}").into(),
    };
    div()
        .id(SharedString::from(format!("node-meter-{label}-{detail}")))
        .w(px(144.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(sans(10.).w(px(28.)).flex_none().font_weight(FontWeight::MEDIUM).text_color(t::fg3()).child(short))
        .map(|d| match (fraction, pct) {
            (Some(f), Some(p)) => d.child(bar(f, Some(48.), 6.)).child(mono(11.).text_color(t::fg2()).child(format!("{p}%"))),
            _ => d.child(sans(11.).text_color(t::fg2()).child("No data")),
        })
        .tooltip(move |_, cx| cx.new(|_| Tip { title: label.into(), body: tip_body.clone() }).into())
        .into_any_element()
}

/// MeterRow: label and value over a full-width bar; an empty track without data.
fn meter_row(label: &'static str, value: String, fraction: Option<f64>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).child(label))
                .child(mono(11.).text_color(if fraction.is_some_and(|f| f >= 0.9) { t::bad() } else { t::fg2() }).child(value)),
        )
        .child(match fraction {
            Some(f) => bar(f, None, 8.),
            None => div().w_full().h(px(8.)).rounded(px(8.4)).bg(t::border()),
        })
}

fn fact(label: &'static str, value: String, monospace: bool) -> gpui::Div {
    kv(label, if monospace { mono(12.) } else { sans(12.) }.flex_1().min_w(px(0.)).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(value).into_any_element())
}

impl RigelApp {
    pub(super) fn node_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let Some(n) = s.nodes.get(key) else { return self.drawer_gone(cx) };
        let v = &*n.raw;
        let now = Utc::now();
        let sm = nd::summarize(v, now);
        let name = n.name.clone();
        let cordoned = nd::is_cordoned(v);
        let pods: Vec<&crate::model::Pod> = s.pods.values().filter(|p| p.node == name).collect();
        let disk = nd::disk(&s.context).get(&name).copied();
        let u = nd::usage(s, n, disk, pods.len());

        let mut subtitle = vec![nd::internal_ip(v)];
        subtitle.extend(n.created.map(|c| format!("joined {}", lp::fuzzy_rel(c, now))));

        let (toggle, drain) = crate::row_menu::node_actions(&name, cordoned);
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.action_button_owned("node-cordon", if cordoned { "play" } else { "ban" }, if cordoned { "Uncordon" } else { "Cordon" }.into(), toggle.clone(), cx))
            .child(self.action_button_owned("node-drain", "log-out", "Drain".into(), drain, cx))
            .child(self.action_button_owned("node-shell", "terminal", "Shell".into(), crate::pod_shell::node_debug_action(&name, ""), cx))
            .child(self.view_yaml_button("nodes", key, cx));
        let problem_action = (!cordoned).then(|| self.action_button_owned("node-problem-cordon", "ban", "Cordon".into(), toggle, cx).into_any_element());

        let mut body: Vec<AnyElement> = Vec::new();
        let usage = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(meter_row("Memory", match u.mem_used {
                Some(_) => u.memory_text(),
                None => format!("{}, no usage data", u.memory_text()),
            }, u.memory()))
            .child(meter_row("CPU", match u.cpu_used {
                Some(_) => u.cpu_text(),
                None => format!("{}, no usage data", u.cpu_text()),
            }, u.cpu()))
            .child(meter_row("Disk", match u.disk_used {
                Some(_) => u.disk_text(),
                None => format!("{}, no usage data", u.disk_text()),
            }, u.disk()))
            .child(meter_row("Pods", format!("{} of {}", u.pods, u.max_pods), u.pods_fraction()));
        body.push(section("Usage", usage).into_any_element());

        if !pods.is_empty() {
            let mem = |p: &crate::model::Pod| (s.has_metrics && p.mem_mi > 0.).then(|| p.mem_mi as f64 * 1024. * 1024.);
            let mut biggest: Vec<(&crate::model::Pod, Option<f64>)> = pods.iter().map(|p| (*p, mem(p))).collect();
            biggest.sort_by(|a, b| b.1.unwrap_or(-1.).total_cmp(&a.1.unwrap_or(-1.)).then(a.0.name.cmp(&b.0.name)));
            biggest.truncate(SHOWN_PODS);
            let title = if biggest.iter().any(|b| b.1.is_some()) { "Biggest pods" } else { "Pods" };
            let mut list = div().flex().flex_col().mx(px(-8.));
            for (i, (p, m)) in biggest.into_iter().enumerate() {
                let target: RowId = ("pods", (p.namespace.clone(), p.name.clone()));
                list = list.child(
                    div()
                        .id(("node-pod", i))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|d| d.bg(t::white_a(0x0f)))
                        .child(mono(11.).flex_1().min_w(px(0.)).font_weight(FontWeight::MEDIUM).child(p.name.clone()))
                        .children(m.map(|m| mono(11.).flex_none().text_color(t::fg2()).child(nd::format_bytes(m))))
                        .child(sans(11.).w(px(96.)).flex_none().min_w(px(0.)).text_right().text_color(t::fg2()).child(p.namespace.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.navigate(Panel::Pods);
                            this.select(Some(target.clone()));
                            cx.notify();
                        })),
                );
            }
            body.push(section_aside(title, Some(format!("{} on this node", pods.len())), list).into_any_element());
        }

        let conds = nd::condition_rows(v);
        if !conds.is_empty() {
            let mut list = div().flex().flex_col().rounded(px(8.4)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08)).overflow_hidden();
            for (i, (healthy, label, text, message)) in conds.into_iter().enumerate() {
                let tip_title: SharedString = label.clone().into();
                list = list.child(
                    div()
                        .id(("node-cond", i))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(10.))
                        .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                        .child(dot(if healthy { t::ok() } else { t::bad() }, false).size(px(6.)))
                        .child(sans(11.).w(px(96.)).flex_none().font_weight(FontWeight::SEMIBOLD).child(label))
                        .child(sans(11.).flex_1().min_w(px(0.)).text_color(t::fg2()).child(text))
                        .when(!message.is_empty(), |d| {
                            let body: SharedString = message.into();
                            d.tooltip(move |_, cx| cx.new(|_| Tip { title: tip_title.clone(), body: body.clone() }).into())
                        }),
                );
            }
            body.push(section("Conditions", list).into_any_element());
        }

        let info = &v["status"]["nodeInfo"];
        let info_s = |k: &str| info[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let joined = |parts: Vec<Option<String>>| {
            let p: Vec<String> = parts.into_iter().flatten().collect();
            if p.is_empty() { "—".to_string() } else { p.join(", ") }
        };
        let mut details = kv_list()
            .child(fact("Internal IP", nd::internal_ip(v), true))
            .child(fact("OS", joined(vec![info_s("osImage"), info_s("kernelVersion").map(|k| format!("kernel {k}"))]), false))
            .child(fact("Runtime", info_s("containerRuntimeVersion").unwrap_or_else(|| "—".into()), false))
            .child(fact("Kubelet", joined(vec![info_s("kubeletVersion"), info_s("architecture")]), false));
        if let Some(zone) = v["metadata"]["labels"]["topology.kubernetes.io/zone"].as_str().filter(|z| !z.is_empty()) {
            details = details.child(fact("Zone", zone.to_string(), false));
        }
        if let Some(cidr) = v["spec"]["podCIDR"].as_str().filter(|c| !c.is_empty()) {
            details = details.child(fact("Pod addresses", cidr.to_string(), true));
        }
        body.push(section("Details", details).into_any_element());

        let taints = v["spec"]["taints"].as_array().cloned().unwrap_or_default();
        let open = self.open_sections.contains("taints");
        let mut tl = div().flex().flex_col();
        if open {
            if taints.is_empty() {
                tl = tl.child(sans(11.).pb(px(8.)).text_color(t::fg2()).child("Any pod can run here."));
            }
            for (i, taint) in taints.iter().enumerate() {
                let k = taint["key"].as_str().unwrap_or_default();
                let val = taint["value"].as_str().filter(|v| !v.is_empty()).map(|v| format!("={v}")).unwrap_or_default();
                tl = tl.child(
                    div()
                        .flex()
                        .justify_between()
                        .gap(px(12.))
                        .py(px(8.))
                        .when(i > 0, |d| d.border_t_1().border_color(t::border()))
                        .child(mono(11.).min_w(px(0.)).text_color(t::fg2()).child(format!("{k}{val}")))
                        .child(mono(11.).flex_none().font_weight(FontWeight::SEMIBOLD).child(taint["effect"].as_str().unwrap_or_default().to_string())),
                );
            }
        }
        body.push(collapsible("taints", "Taints", Some(taints.len()), open, tl, cx));
        body.extend(self.meta_sections("nodes", key, v, None, cx));

        let ask = lp::handoff_prompt("node", &name, None, sm.group == 0);
        self.list_frame(&name, nd::role_label(v), &sm, subtitle.join(", "), toolbar, problem_action, ask, body, cx)
    }
}
