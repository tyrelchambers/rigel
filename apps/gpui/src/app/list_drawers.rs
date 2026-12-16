//! Drawers for the Workloads, Namespaces, Storage, Services and Certificates
//! pages: DetailDrawer.tsx (header, status chip, problem card, toolbar) with
//! each panel's own sections (WorkloadDrawer, NamespaceDrawer, StorageDrawer,
//! ServiceDrawer, CertificateDrawer). Every mutation goes through the confirm
//! sheet. The health logic lives in crate::list_parity.

use chrono::Utc;
use serde_json::Value;

use super::*;
use crate::list_parity::{self as lp, Summary, Tone};

/// Kinds these drawers own.
const KINDS: [&str; 10] = [
    "statefulsets",
    "daemonsets",
    "jobs",
    "cronjobs",
    "services",
    "persistentvolumeclaims",
    "persistentvolumes",
    "storageclasses",
    "namespaces",
    "certificates",
];

use lp::panel_for;

fn chip(text: &str, tone: Tone) -> gpui::Div {
    sans(10.5)
        .font_weight(FontWeight::MEDIUM)
        .px(px(6.))
        .py(px(1.))
        .rounded(px(3.))
        .border_1()
        .border_color(if tone == Tone::Inactive { t::border_strong() } else { tone.color().alpha(0.25) })
        .bg(if tone == Tone::Inactive { t::white_a(0x0a) } else { tone.color().alpha(0.1) })
        .text_color(tone.text())
        .child(text.to_string())
}

/// A bordered list with dividers (the drawers' `CARD`).
fn card_list() -> gpui::Div {
    div().flex().flex_col().rounded(px(8.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08)).overflow_hidden()
}

fn card_row(i: usize) -> gpui::Div {
    div().flex().items_center().gap(px(10.)).px(px(12.)).py(px(9.)).when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
}

fn muted(text: impl Into<SharedString>) -> gpui::Div {
    sans(12.).text_color(t::fg2()).child(text.into())
}

fn meter(fraction: f64, h: f32) -> gpui::Div {
    let f = fraction.clamp(0., 1.) as f32;
    div()
        .w_full()
        .h(px(h))
        .rounded(px(h))
        .bg(t::border())
        .overflow_hidden()
        .child(div().h_full().w(gpui::relative(f)).rounded(px(h)).bg(lp::meter_color(fraction)))
}

/// MeterRow: label and value over a full-width bar.
fn meter_row(label: impl Into<SharedString>, value: String, fraction: f64) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).child(label.into()))
                .child(mono(11.).text_color(if fraction >= 0.9 { t::bad() } else { t::fg2() }).child(value)),
        )
        .child(meter(fraction, 8.))
}

fn pill(id: impl Into<SharedString>, ic: &'static str, label: String, trailing: Option<&'static str>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(4.))
        .bg(t::white_a(0x0d))
        .border_1()
        .border_color(t::border_strong())
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x17)))
        .child(icon(ic, 12., t::fg2()))
        .child(mono(11.5).font_weight(FontWeight::MEDIUM).truncate().child(label))
        .children(trailing.map(|i| icon(i, 12., t::fg2())))
}

fn kv_el(label: &'static str, el: impl IntoElement) -> gpui::Div {
    kv(label, div().flex_1().min_w(px(0.)).child(el).into_any_element())
}

fn kv_sans(label: &'static str, value: impl Into<SharedString>) -> gpui::Div {
    kv(label, sans(12.).flex_1().text_color(t::fg()).child(value.into()).into_any_element())
}

/// Friendly names for well-known annotations (annotationLabels.ts).
fn annotation_label(key: &str) -> Option<&'static str> {
    Some(match key {
        "cert-manager.io/cluster-issuer" | "cert-manager.io/issuer" => "Certificate issuer",
        "external-dns.alpha.kubernetes.io/hostname" => "DNS hostname",
        "kubernetes.io/ingress.class" => "Ingress class",
        "nginx.ingress.kubernetes.io/proxy-body-size" => "Upload size limit",
        "nginx.ingress.kubernetes.io/ssl-redirect" => "Redirect to HTTPS",
        "traefik.ingress.kubernetes.io/router.entrypoints" => "Traefik entry points",
        "traefik.ingress.kubernetes.io/router.middlewares" => "Traefik middleware",
        "deployment.kubernetes.io/revision" => "Revision",
        "kubectl.kubernetes.io/last-applied-configuration" => "Last applied configuration",
        "kubernetes.io/change-cause" => "Change cause",
        "meta.helm.sh/release-name" => "Helm release",
        "meta.helm.sh/release-namespace" => "Helm release namespace",
        "prometheus.io/path" => "Prometheus path",
        "prometheus.io/port" => "Prometheus port",
        "prometheus.io/scrape" => "Prometheus scraping",
        "rigel.dev/source-path" => "GitOps source path",
        "rigel.dev/source-repo" => "GitOps source",
        _ => return None,
    })
}

impl RigelApp {
    /// The drawer for a row on one of these pages, or None for other kinds.
    pub(super) fn render_list_drawer(&self, id: &RowId, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (kind, key) = id;
        if !KINDS.contains(kind) {
            return None;
        }
        let Some(v) = self.store.of(kind).get(key) else { return Some(self.drawer_gone(cx)) };
        Some(match *kind {
            "statefulsets" | "daemonsets" | "jobs" | "cronjobs" => self.workload_drawer(kind, key, v, cx),
            "namespaces" => self.namespace_drawer(key, v, cx),
            "services" => self.service_drawer(key, v, cx),
            "certificates" => self.certificate_drawer(key, v, cx),
            _ => self.storage_drawer(kind, key, v, cx),
        })
    }

    fn go_to(&mut self, kind: &'static str, key: Key) {
        if let Some(p) = panel_for(kind) {
            self.navigate(p);
            self.select(Some((kind, key)));
        }
    }

    /// An internal link pill (DrawerPill with an arrow) to another row.
    fn row_link(&self, id: impl Into<SharedString>, ic: &'static str, label: String, kind: &'static str, key: Key, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        pill(id, ic, label, Some("arrow-right")).on_click(cx.listener(move |this, _, _, cx| {
            this.go_to(kind, key.clone());
            cx.notify();
        }))
    }

    fn copy_pill(&self, id: impl Into<SharedString>, text: String) -> gpui::Stateful<gpui::Div> {
        pill(id, "copy", text.clone(), None).on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone())))
    }

    fn confirm_button(&self, id: &'static str, ic: &'static str, label: impl Into<String>, action: Action, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        self.action_button_owned(id, ic, label.into(), action, cx)
    }

    /// Pods with their tone; a click opens the pod (PodList.tsx).
    fn pod_list(&self, pods: &[(&crate::model::Pod, Tone)], cx: &mut Context<Self>) -> gpui::Div {
        let mut list = card_list();
        for (i, (p, tone)) in pods.iter().enumerate() {
            let target: RowId = ("pods", (p.namespace.clone(), p.name.clone()));
            list = list.child(
                card_row(i)
                    .id(SharedString::from(format!("lp-pod-{i}")))
                    .cursor_pointer()
                    .hover(|d| d.bg(t::white_a(0x0f)))
                    .child(dot(tone.color(), tone.hollow()).size(px(6.)))
                    .child(mono(12.).font_weight(FontWeight::SEMIBOLD).flex_1().min_w(px(0.)).truncate().child(p.name.clone()))
                    .child(sans(11.).text_color(if *tone == Tone::Failing { t::bad() } else { t::fg2() }).child(p.status.clone()))
                    .child(mono(11.).text_color(t::fg3()).child(age(p.created)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate(Panel::Pods);
                        this.select(Some(target.clone()));
                        cx.notify();
                    })),
            );
        }
        list
    }

    /// "View YAML" for a drawer toolbar: the shared YAML sheet, read-only.
    pub(super) fn view_yaml_button(&self, kind: &str, key: &Key, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let target = crate::yaml_sheet::YamlTarget::of(kind, key, false);
        ui::button("view-yaml", Some("eye"), "View YAML").on_click(cx.listener(move |this, _, _, cx| this.open_yaml(target.clone(), cx)))
    }

    /// RelatedSection: what this object is wired to, minus the kinds the
    /// drawer already shows above (`skip`). Each row opens its drawer.
    pub(super) fn related_section(&self, kind: &str, v: &Value, skip: &[&str], cx: &mut Context<Self>) -> Option<AnyElement> {
        for k in crate::related::kinds_for(kind) {
            self.source.ensure(k);
        }
        let items: Vec<(crate::related::Ref, &'static str)> = crate::related::groups(&self.store, kind, v)
            .into_iter()
            .filter(|g| !skip.contains(&g.kind))
            .flat_map(|g| g.items.into_iter().map(move |r| (r, g.singular)))
            .collect();
        if items.is_empty() {
            return None;
        }
        let open = self.open_sections.contains("related");
        let mut list = div().flex().flex_col();
        if open {
            for (i, (r, singular)) in items.iter().enumerate() {
                let missing = r.status == crate::related::Status::Missing;
                let mut row = div()
                    .id(SharedString::from(format!("rel-{i}")))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .py(px(8.))
                    .when(i > 0, |d| d.border_t_1().border_color(t::border()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                mono(12.)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .when(missing, |d| d.text_color(t::fg2()).line_through())
                                    .child(r.name.clone()),
                            )
                            .child(sans(10.5).text_color(if missing { t::bad() } else { t::fg2() }).child(if missing { format!("{singular} not found") } else { singular.to_string() })),
                    );
                if !missing {
                    let (k, key) = (r.kind, r.key());
                    row = row
                        .cursor_pointer()
                        .child(icon("arrow-right", 12., t::fg2()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.go_to(k, key.clone());
                            cx.notify();
                        }));
                }
                list = list.child(row);
            }
        }
        Some(collapsible("related", "Related resources", Some(items.len()), open, list, cx))
    }

    /// Labels, Annotations and Raw spec (ResourceSections.tsx), shared by every
    /// drawer. `selector` adds the "Selects pods" pills; the spec's Edit YAML
    /// opens the shared YAML sheet for the kinds Electron lets you edit.
    pub(super) fn meta_sections(&self, kind: &str, key: &Key, v: &Value, selector: Option<&Value>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(labels) = v["metadata"]["labels"].as_object().filter(|m| !m.is_empty()) {
            let open = self.open_sections.contains("labels");
            let mut l = div().flex().flex_col();
            if open {
                for (i, (k, val)) in labels.iter().enumerate() {
                    l = l.child(
                        div()
                            .flex()
                            .justify_between()
                            .gap(px(12.))
                            .py(px(8.))
                            .when(i > 0, |d| d.border_t_1().border_color(t::border()))
                            .child(mono(11.).min_w(px(0.)).text_color(t::fg2()).child(k.clone()))
                            .child(mono(11.).max_w(gpui::relative(0.5)).flex_none().font_weight(FontWeight::SEMIBOLD).text_right().child(val.as_str().unwrap_or_default().to_string())),
                    );
                }
            }
            out.push(collapsible("labels", "Labels", Some(labels.len()), open, l, cx));
        }
        if let Some(ann) = v["metadata"]["annotations"].as_object().filter(|m| !m.is_empty()) {
            let open = self.open_sections.contains("annotations");
            let mut l = div().flex().flex_col();
            if open {
                for (i, (k, val)) in ann.iter().enumerate() {
                    l = l.child(self.annotation_row(i, k, val.as_str().unwrap_or_default(), cx));
                }
            }
            out.push(collapsible("annotations", "Annotations", Some(ann.len()), open, l, cx));
        }
        // Electron's Secret drawer has no spec section.
        if kind == "secrets" {
            return out;
        }
        let sel = selector.and_then(|s| s.as_object()).filter(|m| !m.is_empty());
        let open = self.open_sections.contains("raw");
        let mut l = div().flex().flex_col().gap(px(14.));
        if open {
            if let Some(sel) = sel {
                let mut pills = div().flex().flex_wrap().items_center().gap(px(8.)).child(sans(11.).text_color(t::fg2()).child("Selects pods"));
                for (k, v) in sel {
                    pills = pills.child(
                        mono(11.)
                            .font_weight(FontWeight::MEDIUM)
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(t::border_strong())
                            .bg(t::white_a(0x0a))
                            .child(format!("{k}={}", v.as_str().unwrap_or_default())),
                    );
                }
                l = l.child(pills);
            }
            l = l.child(self.spec_block(kind, key, v, cx));
        }
        let title = if selector.is_some() { "Selector & raw spec" } else { "Raw spec" };
        out.push(collapsible("raw", title, selector.map(|_| sel.map_or(0, |s| s.len())), open, l, cx));
        out
    }

    /// AnnotationRow: a known label over the key, the value on the right, or
    /// View JSON for a JSON object or array.
    fn annotation_row(&self, i: usize, k: &str, val: &str, cx: &mut Context<Self>) -> gpui::Div {
        let json = serde_json::from_str::<Value>(val).ok().filter(|j| j.is_object() || j.is_array());
        let shown = self.open_json.contains(k);
        let id = k.to_string();
        let mut row = div().flex().flex_col().py(px(8.)).when(i > 0, |d| d.border_t_1().border_color(t::border()));
        let name = div()
            .flex()
            .flex_col()
            .min_w(px(0.))
            .children(annotation_label(k).map(|l| sans(12.).font_weight(FontWeight::SEMIBOLD).child(l)))
            .child(mono(10.5).text_color(t::fg2()).child(k.to_string()));
        let right: AnyElement = match &json {
            Some(_) => pill(SharedString::from(format!("ann-{i}")), "braces", if shown { "Hide JSON" } else { "View JSON" }.into(), None)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.open_json.remove(&id) {
                        this.open_json.insert(id.clone());
                    }
                    cx.notify();
                }))
                .into_any_element(),
            None => mono(11.).max_w(gpui::relative(0.5)).flex_none().font_weight(FontWeight::SEMIBOLD).text_right().child(val.to_string()).into_any_element(),
        };
        row = row.child(div().flex().items_center().justify_between().gap(px(12.)).child(name).child(right));
        if let (true, Some(j)) = (shown, json) {
            let mut body = div().flex().flex_col().mt(px(8.)).p(px(12.)).rounded(px(8.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08));
            for line in serde_json::to_string_pretty(&j).unwrap_or_default().lines().take(400) {
                body = body.child(mono(11.).text_color(t::fg2()).whitespace_nowrap().child(line.to_string()));
            }
            row = row.child(body);
        }
        row
    }

    /// SpecBlock: the object's `spec:` with line numbers, the first 12 lines
    /// until "Show all", Copy, and Edit YAML where Electron offers it.
    fn spec_block(&self, kind: &str, key: &Key, v: &Value, cx: &mut Context<Self>) -> gpui::Div {
        const PREVIEW: usize = 12;
        let lines = crate::yaml_sheet::spec_lines(&crate::ui::to_yaml(v));
        let all = self.open_sections.contains("raw-all");
        let text = lines.join("\n");
        let mut header = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .py(px(6.))
            .pl(px(12.))
            .pr(px(8.))
            .border_b_1()
            .border_color(t::border_strong())
            .child(sans(12.).flex_1().font_weight(FontWeight::SEMIBOLD).child("Spec"))
            .child(pill("spec-copy", "copy", "Copy".into(), None).on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()))));
        if matches!(kind, "deployments" | "services" | "ingresses" | "configmaps") {
            let target = crate::yaml_sheet::YamlTarget::of(kind, key, true);
            header = header.child(pill("spec-edit", "pencil", "Edit YAML".into(), None).on_click(cx.listener(move |this, _, _, cx| this.open_yaml(target.clone(), cx))));
        }
        let mut card = div().flex().flex_col().rounded(px(8.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08)).overflow_hidden().child(header);
        if !lines.is_empty() {
            let mut list = div().flex().flex_col().px(px(12.)).py(px(10.));
            for (i, line) in lines.iter().enumerate().take(if all { usize::MAX } else { PREVIEW }) {
                let cut = line.find(": ").map(|c| c + 1).or_else(|| line.ends_with(':').then_some(line.len())).unwrap_or(0);
                list = list.child(
                    div()
                        .flex()
                        .whitespace_nowrap()
                        .child(mono(11.).w(px(32.)).flex_none().text_color(t::fg3()).child((i + 1).to_string()))
                        .child(mono(11.).text_color(t::fg2()).child(line[..cut].to_string()))
                        .child(mono(11.).child(line[cut..].to_string())),
                );
            }
            card = card.child(list);
        }
        if lines.len() > PREVIEW {
            card = card.child(
                sans(11.)
                    .id("spec-more")
                    .px(px(12.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(t::border_strong())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t::fg2())
                    .cursor_pointer()
                    .hover(|d| d.text_color(t::fg()))
                    .child(if all { "Show fewer lines".to_string() } else { format!("Show all {} lines", lines.len()) })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.open_sections.remove("raw-all") {
                            this.open_sections.insert("raw-all");
                        }
                        cx.notify();
                    })),
            );
        }
        card
    }

    /// DetailDrawer: header with status chip, toolbar, problem card, then the body.
    #[allow(clippy::too_many_arguments)]
    fn list_frame(
        &self,
        name: &str,
        ns_label: &str,
        sm: &Summary,
        subtitle: String,
        toolbar: gpui::Div,
        problem_action: Option<AnyElement>,
        ask: String,
        body: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ask2 = ask.clone();
        let header = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(18.))
            .border_b_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(dot(sm.tone.color(), sm.tone.hollow()))
                    .child(mono(16.).font_weight(FontWeight::BOLD).truncate().child(name.to_string()))
                    .when(!ns_label.is_empty(), |d| d.child(ns_pill(ns_label.to_string())))
                    .children(sm.status.as_ref().map(|s| chip(s, sm.tone)))
                    .child(div().flex_1())
                    .child(icon_button("close", "x", 26., t::fg2()).on_click(cx.listener(|this, _, _, cx| {
                        this.select(None);
                        cx.notify();
                    }))),
            )
            .when(!subtitle.is_empty(), |d| d.child(sans(12.).text_color(t::fg2()).child(subtitle)))
            .child(
                toolbar.flex_wrap().child(div().flex_1()).child(
                    ui::button("lp-ask", Some("sparkles"), "Ask Rigel").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(ask.clone(), cx))),
                ),
            );
        let mut content = div().flex().flex_col().flex_none();
        if let Some((headline, detail)) = &sm.problem {
            content = content.child(
                div().px(px(18.)).py(px(14.)).border_b_1().border_color(t::border()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(14.))
                        .rounded(px(8.))
                        .bg(t::bad().alpha(0.1))
                        .border_1()
                        .border_color(t::bad().alpha(0.25))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(icon("circle-alert", 14., t::bad()))
                                .child(sans(13.).font_weight(FontWeight::BOLD).child(headline.clone())),
                        )
                        .child(sans(12.).text_color(t::fg2()).child(detail.clone()))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(
                                    ui::button("lp-ask-why", Some("sparkles"), "Ask Rigel why")
                                        .bg(t::accent_dim())
                                        .border_color(t::accent())
                                        .on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(ask2.clone(), cx))),
                                )
                                .children(problem_action),
                        ),
                ),
            );
        }
        for b in body {
            content = content.child(b);
        }
        let scroll = div().id(SharedString::from(format!("lp-drawer-{name}"))).flex_1().overflow_y_scroll().child(content).into_any_element();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(DRAWER_W))
            .bg(t::elevated())
            .border_l_1()
            .border_color(t::border())
            .child(header)
            .child(scroll)
            .into_any_element()
    }

    // ── workloads ───────────────────────────────────────────────────────────

    fn workload_drawer(&self, kind: &'static str, key: &Key, v: &Value, cx: &mut Context<Self>) -> AnyElement {
        let now = Utc::now();
        let s = &self.store;
        let view = lp::workload(s, kind, key, v, now);
        let sm = &view.summary;
        let (ns, name) = (key.0.as_str(), key.1.as_str());
        let rk = lp::resource_kind(kind);
        let created = lp::ts(v, &["metadata", "creationTimestamp"]).map(|c| format!("created {}", lp::fuzzy_rel(c, now))).unwrap_or_default();
        let subtitle = match kind {
            "cronjobs" => {
                let mut parts = vec![format!("CronJob, {}", lp::schedule_in_words(v["spec"]["schedule"].as_str()).to_lowercase())];
                parts.extend(lp::next_run(v, now).map(|n| format!("next run {}", lp::strict_rel(n, now))));
                parts.join(", ")
            }
            "statefulsets" => format!("StatefulSet, {} replicas, {created}", lp::sts_desired(v)),
            "daemonsets" => format!("DaemonSet, on {} nodes, {created}", lp::ds_desired(v)),
            _ => format!("Job, {created}"),
        };

        let paused = v["spec"]["suspend"] == true;
        let mut toolbar = div().flex().items_center().gap(px(8.));
        if kind == "cronjobs" {
            let run = Action { pod: Some(lp::trigger_job_name(name, now)), label: Some(format!("Run {name} now")), ..Action::named("triggerCronJob", ns, name) };
            toolbar = toolbar.child(self.confirm_button("wl-run", "play", "Run now", run, cx));
            let toggle = Action {
                label: Some(format!("{} cronjob {name}", if paused { "Resume" } else { "Suspend" })),
                ..Action::named(if paused { "resumeCronJob" } else { "suspendCronJob" }, ns, name)
            };
            toolbar = toolbar.child(self.confirm_button("wl-pause", if paused { "play" } else { "pause" }, if paused { "Resume" } else { "Suspend" }, toggle, cx));
        }
        if kind == "statefulsets" || kind == "daemonsets" {
            let restart = Action { resource_kind: Some(rk.into()), label: Some(format!("Restart {rk} {name}")), ..Action::named("restart", ns, name) };
            toolbar = toolbar.child(self.confirm_button("wl-restart", "rotate-cw", "Restart", restart, cx));
        }
        if kind == "statefulsets" {
            let scale = Action { resource_kind: Some(rk.into()), replicas: Some(lp::sts_desired(v)), ..Action::named("scale", ns, name) };
            toolbar = toolbar.child(self.confirm_button("wl-scale", "sliders-horizontal", "Scale", scale, cx));
        }
        if kind == "statefulsets" || kind == "daemonsets" {
            let selector: Vec<(String, String)> = v["spec"]["selector"]["matchLabels"]
                .as_object()
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect())
                .unwrap_or_default();
            let (ns2, name2) = (ns.to_string(), name.to_string());
            toolbar = toolbar.child(ui::button("wl-logs", Some("scroll-text"), "Logs").on_click(cx.listener(move |this, _, _, cx| {
                this.logs_page.update(cx, |p, _| p.open(kind, &ns2, &name2, selector.clone()));
                this.navigate(Panel::Logs);
                cx.notify();
            })));
        }
        let delete = Action { resource_kind: Some(rk.into()), destructive: Some(true), label: Some(format!("Delete {rk} {name}")), ..Action::named("deleteWorkload", ns, name) };
        toolbar = toolbar.child(self.view_yaml_button(kind, key, cx));
        toolbar = toolbar.child(self.confirm_button("wl-delete", "trash-2", "Delete", delete, cx));

        let mut body: Vec<AnyElement> = Vec::new();
        if kind == "cronjobs" {
            let runs = if view.runs.is_empty() {
                sans(11.5).text_color(t::fg2()).child("No runs yet")
            } else {
                let mut list = card_list();
                for (i, (_, run)) in view.runs.iter().take(6).enumerate() {
                    let (tone, text) = lp::job_outcome(run, now);
                    let at = lp::ts(run, &["status", "startTime"]).or(lp::ts(run, &["metadata", "creationTimestamp"]));
                    list = list.child(
                        card_row(i)
                            .child(dot(tone.color(), tone.hollow()).size(px(6.)))
                            .child(sans(11.5).font_weight(FontWeight::SEMIBOLD).w(px(112.)).flex_none().child(at.map_or("Not started".into(), lp::short_local)))
                            .child(sans(11.5).flex_1().min_w(px(0.)).truncate().text_color(if tone == Tone::Failing { t::bad() } else { t::fg2() }).child(text)),
                    );
                }
                list
            };
            body.push(section("Recent runs", runs).into_any_element());
            let next = lp::next_run(v, now);
            let schedule = v["spec"]["schedule"].as_str().unwrap_or("");
            let concurrency = match v["spec"]["concurrencyPolicy"].as_str().unwrap_or("Allow") {
                "Allow" => "Let them overlap".to_string(),
                "Forbid" => "Skip a run if the last one is still going".to_string(),
                "Replace" => "Stop the last run and start the new one".to_string(),
                other => other.to_string(),
            };
            let keeps = format!(
                "{} successful and {} failed runs",
                v["spec"]["successfulJobsHistoryLimit"].as_i64().unwrap_or(3),
                v["spec"]["failedJobsHistoryLimit"].as_i64().unwrap_or(1)
            );
            let facts = kv_list()
                .child(kv_el(
                    "Runs",
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.))
                        .child(sans(12.).child(lp::schedule_in_words(Some(schedule).filter(|s| !s.is_empty()))))
                        .child(mono(11.5).text_color(t::fg2()).child(format!("({schedule})"))),
                ))
                .child(kv_sans("Time zone", v["spec"]["timeZone"].as_str().unwrap_or("The cluster's time zone").to_string()))
                .child(kv_sans(
                    "Next run",
                    match next {
                        Some(n) => format!("{}, {}", lp::short_local(n), lp::strict_rel(n, now)),
                        None if paused => "Suspended".into(),
                        None => "Not scheduled".into(),
                    },
                ))
                .child(kv_sans("If one is still going", concurrency))
                .child(kv_sans("Keeps", keeps));
            body.push(section("Schedule", facts).into_any_element());
        }
        if kind == "jobs" {
            let (tone, text) = lp::job_outcome(v, now);
            let mut facts = kv_list()
                .child(kv(
                    "Result",
                    sans(12.).flex_1().font_weight(FontWeight::MEDIUM).text_color(if tone == Tone::Failing { t::bad() } else { t::fg() }).child(text).into_any_element(),
                ))
                .child(kv_sans("Completions", lp::job_completions(v)))
                .child(kv_sans(
                    "Failed attempts",
                    format!("{} of {} allowed", v["status"]["failed"].as_i64().unwrap_or(0), v["spec"]["backoffLimit"].as_i64().unwrap_or(6)),
                ));
            if let Some(st) = lp::ts(v, &["status", "startTime"]) {
                facts = facts.child(kv_sans("Started", lp::fuzzy_rel(st, now)));
            }
            body.push(section("Progress", facts).into_any_element());
        }
        if !view.pods.is_empty() {
            body.push(section("Pods", self.pod_list(&view.pods, cx)).into_any_element());
        }
        if kind == "statefulsets" {
            if let Some(claims) = v["spec"]["volumeClaimTemplates"].as_array().filter(|a| !a.is_empty()) {
                let mut list = card_list();
                for (i, c) in claims.iter().enumerate() {
                    let class = c["spec"]["storageClassName"].as_str();
                    list = list.child(
                        card_row(i)
                            .child(mono(11.5).font_weight(FontWeight::SEMIBOLD).w(px(128.)).flex_none().truncate().child(c["metadata"]["name"].as_str().unwrap_or("—").to_string()))
                            .child(sans(11.5).flex_1().text_color(t::fg2()).child(class.unwrap_or("Default storage class").to_string()))
                            .child(mono(11.5).child(c["spec"]["resources"]["requests"]["storage"].as_str().unwrap_or("—").to_string())),
                    );
                }
                body.push(section("Storage per pod", list).into_any_element());
            }
        }
        let mut images: Vec<&str> = Vec::new();
        for c in lp::containers(kind, v) {
            if let Some(i) = c["image"].as_str().filter(|i| !i.is_empty() && !images.contains(i)) {
                images.push(i);
            }
        }
        let mut details = kv_list();
        if !images.is_empty() {
            let mut col = div().flex().flex_col().gap(px(2.));
            for i in &images {
                col = col.child(mono(12.).font_weight(FontWeight::MEDIUM).child(i.to_string()));
            }
            details = details.child(kv_el(if images.len() > 1 { "Images" } else { "Image" }, col));
        }
        if kind == "statefulsets" {
            details = details.child(kv_text("Service", v["spec"]["serviceName"].as_str().unwrap_or("None")));
        }
        if kind == "daemonsets" {
            let sel = lp::format_selector(&v["spec"]["template"]["spec"]["nodeSelector"]);
            details = details.child(kv_text("Runs on", if sel == "—" { "Every node" } else { &sel }));
        }
        if kind == "statefulsets" || kind == "daemonsets" {
            let on_delete = v["spec"]["updateStrategy"]["type"] == "OnDelete";
            details = details.child(kv_sans("Updates", if on_delete { "When you delete a pod" } else { "One pod at a time" }));
        }
        details = details.child(kv_sans("Kind", lp::kind_singular(kind)));
        body.push(section("Details", details).into_any_element());
        let selector = (kind != "cronjobs").then(|| &v["spec"]["selector"]["matchLabels"]);
        body.extend(self.related_section(kind, v, &["pods"], cx));
        body.extend(self.meta_sections(kind, key, v, selector, cx));

        let ask = lp::handoff_prompt(rk, name, Some(ns), sm.group == 0);
        self.list_frame(name, ns, sm, subtitle, toolbar, None, ask, body, cx)
    }

    // ── namespaces ──────────────────────────────────────────────────────────

    fn namespace_drawer(&self, key: &Key, v: &Value, cx: &mut Context<Self>) -> AnyElement {
        let now = Utc::now();
        let s = &self.store;
        let name = key.1.clone();
        let (sm, problems) = lp::namespace(s, v, now);
        let (apps, pods, _) = lp::ns_counts(s, &name);
        let mut sub = Vec::new();
        sub.extend(lp::ts(v, &["metadata", "creationTimestamp"]).map(|c| format!("Created {}", lp::fuzzy_rel(c, now))));
        sub.push(format!("{} and {}", lp::plural(apps, "app"), lp::plural(pods, "pod")));

        let focus = name.clone();
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(ui::button("ns-focus", Some("funnel"), format!("Show only {name}")).on_click(cx.listener(move |this, _, _, cx| {
                this.ns = Some(focus.clone());
                cx.notify();
            })))
            .child(self.view_yaml_button("namespaces", key, cx))
            .child(self.confirm_button(
                "ns-delete",
                "trash-2",
                "Delete",
                Action { destructive: Some(true), label: Some(format!("Delete namespace {name}")), ..Action::named("deleteNamespace", "", &name) },
                cx,
            ));

        let mut body: Vec<AnyElement> = Vec::new();
        if !problems.is_empty() {
            let mut list = card_list();
            for (i, p) in problems.iter().enumerate() {
                let (kind, target) = (p.kind, (name.clone(), p.name.clone()));
                list = list.child(
                    card_row(i)
                        .id(SharedString::from(format!("ns-problem-{i}")))
                        .cursor_pointer()
                        .hover(|d| d.bg(t::white_a(0x0f)))
                        .child(dot(t::bad(), false).size(px(6.)))
                        .child(mono(11.5).font_weight(FontWeight::SEMIBOLD).w(px(144.)).flex_none().truncate().child(p.name.clone()))
                        .child(sans(11.5).flex_1().min_w(px(0.)).truncate().text_color(t::bad()).child(p.reason.clone()))
                        .child(icon("arrow-right", 12., t::fg3()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.go_to(kind, target.clone());
                            cx.notify();
                        })),
                );
            }
            body.push(section("Needs attention", list).into_any_element());
        }
        let quota = lp::quota_lines(s, &name);
        if !quota.is_empty() {
            let mut col = div().flex().flex_col().gap(px(14.));
            for q in quota {
                col = col.child(meter_row(q.label, q.value, q.fraction));
            }
            body.push(section("Quota", col).into_any_element());
        }
        let mut list = card_list();
        for (i, (kind, label)) in lp::NS_CONTENTS.into_iter().enumerate() {
            let ns = name.clone();
            list = list.child(
                card_row(i)
                    .id(SharedString::from(format!("ns-content-{i}")))
                    .cursor_pointer()
                    .hover(|d| d.bg(t::white_a(0x0f)))
                    .child(sans(11.5).flex_1().child(label))
                    .child(mono(11.5).font_weight(FontWeight::SEMIBOLD).child(lp::ns_count(s, kind, &name).to_string()))
                    .child(icon("arrow-right", 12., t::fg3()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(p) = panel_for(kind) {
                            this.ns = Some(ns.clone());
                            this.navigate(p);
                            cx.notify();
                        }
                    })),
            );
        }
        body.push(section("What's in it", list).into_any_element());
        body.extend(self.meta_sections("namespaces", key, v, None, cx));
        let ask = lp::handoff_prompt("namespace", &name, None, sm.group != 2);
        self.list_frame(&name, "namespace", &sm, sub.join(", "), toolbar, None, ask, body, cx)
    }

    // ── storage ─────────────────────────────────────────────────────────────

    fn storage_drawer(&self, kind: &'static str, key: &Key, v: &Value, cx: &mut Context<Self>) -> AnyElement {
        let now = Utc::now();
        let s = &self.store;
        let ctx = lp::StorageCtx::new(s);
        let sm = lp::storage(s, &ctx, kind, key, v, now);
        let name = key.1.clone();
        let expand = (kind == "persistentvolumeclaims" && lp::can_expand(s, v)).then(|| {
            let size = lp::claim_size(v);
            Action {
                replicas: Some(lp::suggested_size(size)),
                current_bytes: Some(size as i64),
                notice: Some(format!(
                    "It's {} now. Claims can grow but never shrink, and some storage drivers only resize once the pod restarts.",
                    lp::fmt_bytes(size)
                )),
                ..Action::named("ui:expandClaim", &key.0, &name)
            }
        });
        let mut toolbar = div().flex().items_center().gap(px(8.));
        if let Some(a) = expand.clone() {
            toolbar = toolbar.child(self.confirm_button("st-expand", "maximize-2", "Expand", a, cx));
        }
        toolbar = toolbar.child(self.view_yaml_button(kind, key, cx));
        let problem_action = expand.clone().filter(|_| sm.status.as_deref() == Some("Almost full")).map(|a| {
            let gib = a.replicas.unwrap_or(0);
            self.confirm_button("st-expand-problem", "maximize-2", format!("Expand to {gib} GiB"), a, cx).into_any_element()
        });

        let mut body: Vec<AnyElement> = Vec::new();
        let (ns_label, subtitle, rk) = match kind {
            "persistentvolumeclaims" => {
                let mounts = ctx.mounts.get(key).cloned().unwrap_or_default();
                let sc = lp::class_of(s, v);
                let pv = v["spec"]["volumeName"].as_str().and_then(|n| s.of("persistentvolumes").get(&(String::new(), n.to_string())));
                let size = lp::claim_size(v);
                let class_name = sc.map(|c| lp::js(c, &["metadata", "name"]).to_string()).or(v["spec"]["storageClassName"].as_str().map(str::to_string));
                let subtitle = format!(
                    "{} claim on {}, {}",
                    lp::fmt_bytes(size),
                    class_name.clone().unwrap_or_else(|| "no storage class".into()),
                    lp::used_by_text(&mounts).to_lowercase()
                );
                let space = match lp::claim_fill(v, ctx.usage.get(key)) {
                    Some((used, total, f)) => meter_row("Used", format!("{} of {}", lp::fmt_bytes(used), lp::fmt_bytes(total)), f),
                    None => muted(format!("{}. How much is used shows up once a pod mounts it and the kubelet reports it.", lp::fmt_bytes(size))),
                };
                body.push(section("Space", space).into_any_element());
                let used_by = if mounts.is_empty() {
                    muted("No pod mounts it.")
                } else {
                    let mut list = card_list();
                    for (i, m) in mounts.iter().enumerate() {
                        let target: RowId = ("pods", (key.0.clone(), m.pod.clone()));
                        let place = format!("{}{}", m.path.as_ref().map(|p| format!("Mounted at {p}, ")).unwrap_or_default(), if m.read_only { "read only" } else { "read and write" });
                        list = list.child(
                            card_row(i)
                                .id(SharedString::from(format!("st-mount-{i}")))
                                .cursor_pointer()
                                .hover(|d| d.bg(t::white_a(0x0f)))
                                .child(dot(sm.tone.color(), sm.tone.hollow()).size(px(6.)))
                                .child(mono(11.5).font_weight(FontWeight::SEMIBOLD).flex_shrink(1.).min_w(px(0.)).truncate().child(m.pod.clone()))
                                .child(sans(11.5).flex_1().min_w(px(0.)).text_color(t::fg2()).flex().justify_end().child(place))
                                .child(icon("arrow-right", 12., t::fg3()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.navigate(Panel::Pods);
                                    this.select(Some(target.clone()));
                                    cx.notify();
                                })),
                        );
                    }
                    list
                };
                body.push(section("Used by", used_by).into_any_element());
                let mut facts = kv_list();
                if let Some(vol) = v["spec"]["volumeName"].as_str() {
                    facts = facts.child(kv_el("Volume", self.row_link("st-pv", "hard-drive", vol.to_string(), "persistentvolumes", (String::new(), vol.to_string()), cx)));
                }
                facts = facts.child(kv_sans("Storage class", class_name.unwrap_or_else(|| "—".into())));
                if let Some(node) = pv.and_then(lp::volume_node) {
                    facts = facts.child(kv_sans("Lives on", node));
                }
                let modes = if v["status"]["accessModes"].is_array() { &v["status"]["accessModes"] } else { &v["spec"]["accessModes"] };
                facts = facts.child(kv_sans("Access", lp::access_in_words(modes)));
                if let Some(p) = pv.and_then(|p| p["spec"]["persistentVolumeReclaimPolicy"].as_str()) {
                    facts = facts.child(kv_sans("When deleted", lp::reclaim_text(p)));
                }
                let (text, warn) = match sc {
                    None => ("Unknown, its storage class isn't here".to_string(), true),
                    Some(c) if c["allowVolumeExpansion"] == true => ("Yes".to_string(), false),
                    Some(c) => (format!("No, {} doesn't allow it", lp::js(c, &["metadata", "name"])), true),
                };
                facts = facts.child(kv("Can expand", sans(12.).flex_1().text_color(if warn { t::warn() } else { t::fg() }).child(text).into_any_element()));
                body.push(section("Volume", facts).into_any_element());
                (key.0.clone(), subtitle, "persistentvolumeclaim")
            }
            "persistentvolumes" => {
                let class = v["spec"]["storageClassName"].as_str();
                let subtitle = format!(
                    "{} volume{}",
                    lp::fmt_bytes(lp::parse_bytes(lp::js(v, &["spec", "capacity", "storage"]))),
                    class.map(|c| format!(" on {c}")).unwrap_or_default()
                );
                let mut facts = kv_list();
                facts = facts.child(match lp::claim_ref(v) {
                    Some(r) => {
                        let c = &v["spec"]["claimRef"];
                        let target = (c["namespace"].as_str().unwrap_or("default").to_string(), c["name"].as_str().unwrap_or_default().to_string());
                        kv_el("Claim", self.row_link("st-pvc", "hard-drive", r, "persistentvolumeclaims", target, cx))
                    }
                    None => kv_sans("Claim", "None"),
                });
                facts = facts.child(kv_sans("Storage class", class.unwrap_or("—").to_string()));
                if let Some(node) = lp::volume_node(v) {
                    facts = facts.child(kv_sans("Lives on", node));
                }
                facts = facts
                    .child(kv_sans("Access", lp::access_in_words(&v["spec"]["accessModes"])))
                    .child(kv_sans("When its claim is deleted", lp::reclaim_text(lp::js(v, &["spec", "persistentVolumeReclaimPolicy"]))));
                body.push(section("Volume", facts).into_any_element());
                ("volume".to_string(), subtitle, "persistentvolume")
            }
            _ => {
                let n = lp::claims_per_class(s).get(&name).copied().unwrap_or(0);
                let subtitle = format!("{}{}", lp::plural(n, "claim"), if lp::is_default_class(v) { ", the default for claims that don't name a class" } else { "" });
                let facts = kv_list()
                    .child(kv_text("Provisioner", v["provisioner"].as_str().unwrap_or("—")))
                    .child(kv_sans("Makes volumes", if v["volumeBindingMode"] == "WaitForFirstConsumer" { "When a pod first uses the claim" } else { "As soon as a claim asks" }))
                    .child(kv_sans("When deleted", lp::reclaim_text(v["reclaimPolicy"].as_str().unwrap_or("Delete"))))
                    .child(kv_sans("Can expand", if v["allowVolumeExpansion"] == true { "Yes" } else { "No" }));
                body.push(section("Class", facts).into_any_element());
                ("storage class".to_string(), subtitle, "storageclass")
            }
        };
        body.extend(self.meta_sections(kind, key, v, None, cx));
        let ask = lp::handoff_prompt(rk, &name, (kind == "persistentvolumeclaims").then_some(key.0.as_str()), sm.group == 0);
        self.list_frame(&name, &ns_label, &sm, subtitle, toolbar, problem_action, ask, body, cx)
    }

    // ── services ────────────────────────────────────────────────────────────

    fn service_drawer(&self, key: &Key, v: &Value, cx: &mut Context<Self>) -> AnyElement {
        let now = Utc::now();
        let s = &self.store;
        let view = lp::service(s, key, v, now);
        let (ns, name) = (key.0.as_str(), key.1.as_str());
        let mut sub = vec![lp::type_label(v).to_string()];
        sub.extend(lp::ts(v, &["metadata", "creationTimestamp"]).map(|c| format!("created {}", lp::fuzzy_rel(c, now))));
        let delete = Action { resource_kind: Some("service".into()), destructive: Some(true), label: Some(format!("Delete service {name}")), ..Action::named("deleteResource", ns, name) };
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.view_yaml_button("services", key, cx))
            .child(self.confirm_button("svc-delete", "trash-2", "Delete", delete, cx));

        let mut body: Vec<AnyElement> = vec![self.render_forward_ports(key, v, cx)];
        if let Some(pods) = view.pods.as_ref().filter(|p| !p.is_empty()) {
            let header = div()
                .flex()
                .items_center()
                .justify_between()
                .child(ui::section_title("Pods"))
                .child(sans(11.5).text_color(t::fg2()).child(format!("{} of {} ready", view.ready, pods.len())));
            body.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .px(px(18.))
                    .py(px(16.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(header)
                    .child(self.pod_list(pods, cx))
                    .into_any_element(),
            );
        }
        let mut facts = kv_list();
        for (i, o) in view.owners.iter().enumerate() {
            let link = self.row_link(format!("svc-owner-{i}"), "layers", o.name.clone(), o.kind, (key.0.clone(), o.name.clone()), cx);
            facts = facts.child(kv_el(o.label, link));
        }
        let hosts = lp::service_hosts(s, key);
        if !hosts.is_empty() {
            let mut col = div().flex().flex_col().items_start().gap(px(4.));
            for (i, (host, url)) in hosts.iter().enumerate() {
                let url = url.clone();
                col = col.child(pill(format!("svc-host-{i}"), "globe", host.clone(), Some("external-link")).on_click(move |_, _, cx| cx.open_url(&url)));
            }
            facts = facts.child(kv_el(if hosts.len() > 1 { "Public addresses" } else { "Public address" }, col));
        }
        if let Some(ext) = lp::external_address(v) {
            facts = facts.child(kv_el(if lp::type_label(v) == "ExternalName" { "Points to" } else { "External IP" }, self.copy_pill("svc-ext", ext)));
        }
        facts = facts.child(kv_el("In-cluster name", self.copy_pill("svc-dns", format!("{name}.{ns}.svc"))));
        match v["spec"]["clusterIP"].as_str() {
            Some("None") => facts = facts.child(kv_sans("Cluster IP", "None (headless)")),
            Some(ip) if !ip.is_empty() => facts = facts.child(kv_el("Cluster IP", self.copy_pill("svc-ip", ip.to_string()))),
            _ => {}
        }
        body.push(section("Details", facts).into_any_element());
        body.extend(self.related_section("services", v, &["pods"], cx));
        body.extend(self.meta_sections("services", key, v, Some(&v["spec"]["selector"]), cx));
        let ask = lp::handoff_prompt("service", name, Some(ns), view.summary.group == 0);
        self.list_frame(name, ns, &view.summary, sub.join(", "), toolbar, None, ask, body, cx)
    }

    // ── certificates ────────────────────────────────────────────────────────

    fn certificate_drawer(&self, key: &Key, v: &Value, cx: &mut Context<Self>) -> AnyElement {
        let now = Utc::now();
        let s = &self.store;
        let view = lp::cert_view(s, key, v);
        let sm = lp::certificate(&view, now);
        let (ns, name) = (key.0.as_str(), key.1.as_str());
        let domains = lp::domains(&view);
        let issuer = v["spec"]["issuerRef"]["name"].as_str();
        let mut sub = Vec::new();
        if !domains.is_empty() {
            sub.push(domains.join(", "));
        }
        sub.extend(issuer.map(|i| format!("from {i}")));
        sub.extend(view.requests.first().and_then(|r| r.created).map(|c| format!("requested {}", lp::fuzzy_rel(c, now))));

        let retry = lp::cert_manager_plugin(&self.kube_context()).then(|| Action {
            args: Some(vec!["cert-manager".into(), "renew".into(), name.into(), "-n".into(), ns.into()]),
            label: Some(format!("Issue {name} again now")),
            ..Action::named("command", ns, "")
        });
        let mut toolbar = div().flex().items_center().gap(px(8.));
        if let Some(a) = retry.clone() {
            toolbar = toolbar.child(self.confirm_button("cert-retry", "refresh-cw", "Retry", a, cx));
        }
        if let Some(o) = lp::open_order(&view) {
            let a = Action {
                resource_kind: Some("order".into()),
                destructive: Some(true),
                label: Some(format!("Cancel order {}", o.name)),
                ..Action::named("deleteResource", &o.namespace, &o.name)
            };
            toolbar = toolbar.child(self.confirm_button("cert-cancel", "x", "Cancel order", a, cx));
        }
        if !view.secret.is_empty() {
            let a = Action {
                resource_kind: Some("secret".into()),
                destructive: Some(true),
                label: Some(format!("Delete {} so cert-manager issues a fresh certificate", view.secret)),
                ..Action::named("deleteResource", ns, &view.secret)
            };
            toolbar = toolbar.child(self.confirm_button("cert-del-secret", "trash-2", "Delete saved certificate", a, cx));
        }
        toolbar = toolbar.child(self.view_yaml_button("certificates", key, cx));
        let problem_action = retry.map(|a| self.confirm_button("cert-retry-problem", "refresh-cw", "Retry", a, cx).into_any_element());

        let mut body: Vec<AnyElement> = Vec::new();
        let mut steps = card_list();
        for (i, st) in lp::issuance_steps(&view, now).into_iter().enumerate() {
            let tone = st.state.tone();
            let mut row = card_row(i)
                .id(SharedString::from(format!("cert-step-{i}")))
                .child(dot(tone.color(), tone.hollow()).size(px(6.)))
                .child(sans(11.5).font_weight(FontWeight::SEMIBOLD).w(px(128.)).flex_none().child(st.label))
                .child(sans(11.5).flex_1().min_w(px(0.)).truncate().text_color(t::fg2()).child(st.detail));
            if let Some((kind, target)) = st.link {
                let k = (ns.to_string(), target);
                row = row
                    .cursor_pointer()
                    .hover(|d| d.bg(t::white_a(0x0f)))
                    .child(icon("arrow-right", 12., t::fg3()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.go_to(kind, k.clone());
                        cx.notify();
                    }));
            }
            steps = steps.child(row);
        }
        body.push(section("Progress", steps).into_any_element());
        let mut facts = kv_list()
            .child(kv_text("Domains", &if domains.is_empty() { "—".to_string() } else { domains.join(", ") }))
            .child(kv_sans("Issuer", view.issuer.clone()));
        if !view.secret.is_empty() {
            facts = facts.child(kv_el("Saved to", self.row_link("cert-secret", "key-round", view.secret.clone(), "secrets", (ns.to_string(), view.secret.clone()), cx)));
        }
        let users: Vec<String> = s
            .of("ingresses")
            .iter()
            .filter(|(k, ing)| k.0 == ns && !view.secret.is_empty() && ing["spec"]["tls"].as_array().into_iter().flatten().any(|t| t["secretName"] == view.secret.as_str()))
            .map(|(k, _)| k.1.clone())
            .collect();
        if !users.is_empty() {
            let mut row = div().flex().flex_wrap().gap(px(6.));
            for (i, u) in users.into_iter().enumerate() {
                row = row.child(self.row_link(format!("cert-ing-{i}"), "globe", u.clone(), "ingresses", (ns.to_string(), u), cx));
            }
            facts = facts.child(kv_el("Used by", row));
        }
        if let Some(n) = view.not_after {
            facts = facts.child(kv_sans("Expires", format!("{}, {}", lp::date_local(n), lp::fuzzy_rel(n, now))));
        }
        facts = facts.child(kv_sans("Renews", lp::renews_text(&view, now)));
        body.push(section("Certificate", facts).into_any_element());
        body.extend(self.meta_sections("certificates", key, v, None, cx));
        let ask = lp::handoff_prompt("certificate", name, Some(ns), sm.group != 2);
        self.list_frame(name, ns, &sm, sub.join(", "), toolbar, problem_action, ask, body, cx)
    }
}
