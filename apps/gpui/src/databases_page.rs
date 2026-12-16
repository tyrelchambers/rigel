//! Databases page rows, empty state and drawer (DatabaseRow.tsx,
//! DatabaseDrawer.tsx, DatabasesPanel.tsx). A child module of `app` so it can
//! reuse the drawer frame and section helpers; the logic lives in
//! `crate::databases`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{AnyElement, ClipboardItem, Context, FontWeight, Rgba, SharedString, div, prelude::*, px};
use serde_json::Value;

use super::{RigelApp, collapsible, rgba_a, section};
use crate::actions::{self, Action};
use crate::databases::{self as db, DbAction, Instance, Tone};
use crate::forwards::Status as FwdStatus;
use crate::model::Key;
use crate::panels::{Cell, Panel, RowId, RowView};
use crate::theme as t;
use crate::ui::{self, dot, icon, mono, ns_pill, sans};

const USAGE_EVERY: Duration = Duration::from_secs(30);

pub(super) fn tone_color(tone: Tone) -> Rgba {
    match tone {
        Tone::Failing => t::bad(),
        Tone::Progressing => t::accent(),
        Tone::Ok => t::ok(),
        Tone::Paused => t::fg3(),
    }
}

fn backup_color(b: &Value) -> Rgba {
    match crate::backups::backup_status(crate::panels::js(b, &["status", "phase"])) {
        crate::backups::Status::Completed => t::ok(),
        crate::backups::Status::Failed => t::bad(),
        crate::backups::Status::Running => t::accent(),
        crate::backups::Status::Other => t::fg3(),
    }
}

fn space_text(v: &db::Volume) -> String {
    match v.used {
        None => db::format_bytes(v.size),
        Some(u) => {
            let used = db::format_bytes(u);
            format!("{} of {}", used.rsplit_once(' ').map_or(used.as_str(), |(n, _)| n), db::format_bytes(v.size))
        }
    }
}

/// A rounded list box with dividers, like the drawer lists in the web app.
fn list_box() -> gpui::Div {
    div().flex().flex_col().rounded(px(8.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08)).overflow_hidden()
}

fn fact(label: &'static str, value: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .min_h(px(26.))
        .child(sans(11.).text_color(t::fg3()).w(px(110.)).flex_none().child(label))
        .child(div().flex().flex_1().min_w(px(0.)).flex_wrap().items_center().gap(px(6.)).child(value))
}

/// A small pill button (DrawerPill).
fn pill(id: impl Into<gpui::ElementId>, ic: &'static str, label: impl Into<SharedString>, mono_text: bool) -> gpui::Stateful<gpui::Div> {
    let text = if mono_text { mono(11.5) } else { sans(11.5) };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .px(px(8.))
        .rounded(px(4.))
        .bg(t::white_a(0x0d))
        .border_1()
        .border_color(t::border_strong())
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x17)))
        .child(icon(ic, 12., t::fg2()))
        .child(text.font_weight(FontWeight::SEMIBOLD).truncate().child(label.into()))
}

impl RigelApp {
    /// Probe `kubectl cnpg` once per context and refresh volume usage from the
    /// kubelet every 30s while the page is open (read-only).
    pub(super) fn databases_poll(&mut self, cx: &mut Context<Self>) {
        if self.source.demo {
            return;
        }
        let ctx = self.kube_context();
        let st = &mut self.databases;
        if !st.plugin_busy && st.plugin.as_ref().is_none_or(|(c, _)| *c != ctx) {
            st.plugin_busy = true;
            let a = Action { args: Some(vec!["cnpg".into(), "version".into()]), ..Action::new("command") };
            if let Ok(argv) = actions::full_argv(&a, &ctx) {
                let ctx = ctx.clone();
                cx.spawn(async move |this, cx| {
                    let ok = cx.background_spawn(async move { actions::execute(&argv, None).ok }).await;
                    let _ = this.update(cx, |app, cx| {
                        app.databases.plugin = Some((ctx, ok));
                        app.databases.plugin_busy = false;
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        if st.usage_busy || st.usage_at.is_some_and(|at| at.elapsed() < USAGE_EVERY) || self.store.nodes.is_empty() {
            return;
        }
        st.usage_busy = true;
        let argvs: Vec<Vec<String>> = self
            .store
            .nodes
            .values()
            .filter_map(|n| {
                let a = Action { args: Some(vec!["get".into(), "--raw".into(), format!("/api/v1/nodes/{}/proxy/stats/summary", n.name)]), ..Action::new("command") };
                actions::full_argv(&a, &ctx).ok()
            })
            .collect();
        cx.spawn(async move |this, cx| {
            let usage = cx
                .background_spawn(async move {
                    let mut m: HashMap<Key, (u64, u64)> = HashMap::new();
                    for argv in argvs {
                        let r = actions::execute(&argv, None);
                        // A node whose kubelet proxy is blocked is left out.
                        if let Some(v) = r.ok.then(|| serde_json::from_str::<Value>(&r.output).ok()).flatten() {
                            m.extend(db::claim_usage(&v));
                        }
                    }
                    m
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.databases.usage = usage;
                app.databases.usage_at = Some(Instant::now());
                app.databases.usage_busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn cnpg_plugin(&self) -> bool {
        self.databases.plugin.as_ref().is_some_and(|(c, ok)| *ok && *c == self.kube_context())
    }

    pub(super) fn database_row(&self, id: &RowId) -> Option<RowView> {
        let i = db::find(&self.store, id)?;
        let sm = db::summary_of(&self.store, &i);
        let color = tone_color(sm.tone);
        let space = db::space(&db::volumes(&self.store, &i, &self.databases.usage));
        let meter = match &space {
            None => Cell::Meter { fraction: None, text: "No volume".into(), w: 160. },
            Some(v) => Cell::Meter { fraction: v.used.map(|u| (u as f64 / v.size.max(1) as f64) as f32), text: space_text(v).into(), w: 160. },
        };
        Some(RowView {
            dot: color,
            hollow: sm.tone == Tone::Paused,
            name: i.name.clone().into(),
            sub: sm.reason.map(|r| (r.into(), if sm.tone == Tone::Paused { t::fg2() } else { color })),
            cells: vec![
                Cell::Text { text: db::engine_label(&i).into(), w: 192., color: t::fg2(), mono: false },
                Cell::Text { text: format!("{} of {} ready", i.ready, i.desired).into(), w: 96., color: t::fg2(), mono: false },
                meter,
                Cell::Ns(i.namespace.clone().into()),
            ],
        })
    }

    /// The list body when nothing is shown (and the list has loaded).
    pub(super) fn databases_empty(&self) -> AnyElement {
        let any = db::instances(&self.store).iter().any(|i| self.ns.as_deref().is_none_or(|n| n == i.namespace));
        if any {
            return div().px(px(20.)).py(px(16.)).child(sans(13.).text_color(t::fg2()).child("No databases match your filters")).into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .py(px(64.))
            .child(icon("database", 32., t::fg2()))
            .child(sans(13.).font_weight(FontWeight::MEDIUM).child("No CloudNativePG clusters found"))
            .child(
                sans(12.)
                    .max_w(px(448.))
                    .text_center()
                    .text_color(t::fg2())
                    .child("Install the CloudNativePG operator and create a Cluster resource, or deploy a workload with a recognized database image to see it here."),
            )
            .into_any_element()
    }

    fn run_db_action(&mut self, a: &DbAction, i: &Instance, conn: Option<&db::Connection>, window: &mut gpui::Window, cx: &mut Context<Self>) {
        match a {
            DbAction::PortForward => {
                if let (Some(c), false) = (conn, self.source.demo) {
                    let ctx = self.kube_context();
                    let (ns, kind, name, port) = (c.namespace.clone(), c.target_kind, c.target.clone(), c.port);
                    let target = crate::forwards::Target { namespace: ns, kind, name, remote: port };
                    // A failure to spawn kubectl shows nowhere here; the row stays "Port-forward".
                    self.forwards.update(cx, |f, cx| {
                        let _ = f.start(&ctx, false, &target, None, cx);
                    });
                }
            }
            DbAction::CopyDsn => {
                if let Some(c) = conn {
                    cx.write_to_clipboard(ClipboardItem::new_string(db::dsn(c)));
                }
            }
            DbAction::RevealCredentials => {}
            _ => {
                if let Some(action) = db::to_action(a, i) {
                    actions::open_confirm(self, action, window, cx);
                }
            }
        }
    }

    fn db_button(&self, id: String, a: DbAction, label: String, i: &Instance, conn: Option<db::Connection>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let (inst, ic) = (i.clone(), a.icon());
        ui::button(SharedString::from(id), Some(ic), label).on_click(cx.listener(move |this, _, window, cx| {
            this.run_db_action(&a, &inst, conn.as_ref(), window, cx);
            cx.notify();
        }))
    }

    pub(super) fn render_database_drawer(&self, id: &RowId, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.store;
        let Some(i) = db::find(s, id) else { return self.drawer_gone(cx) };
        let key = id.1.clone();
        let cnpg = i.cnpg();
        let now = chrono::Utc::now();
        let runs = db::backups_of(s, &i);
        let sm = db::summarize(&i, &runs, now);
        let color = tone_color(sm.tone);
        let caps = db::capabilities(s, &i, self.cnpg_plugin());
        let conn = caps.connection.clone();

        let mut sub = vec![
            format!("{}{}", db::engine_name(&i), if cnpg { " on CloudNativePG" } else { "" }),
            format!("{} {}", i.desired, if i.desired == 1 { "instance" } else { "instances" }),
        ];
        if let Some(c) = i.created {
            sub.push(format!("created {}", ui::ago_words(c, now)));
        }
        let mut sub = sub.join(", ");
        if let Some(st) = sm.status {
            sub = format!("{st}. {sub}");
        }

        // Header: Ask Rigel, the toolbar actions, then the menu's.
        let attention = sm.group == 0;
        let prompt = db::ask_prompt(&i, attention);
        let p2 = prompt.clone();
        let mut buttons = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(ui::button("db-ask", Some("sparkles"), "Ask Rigel").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(prompt.clone(), cx))));
        let enabled: Vec<DbAction> = caps.enabled().cloned().collect();
        for (n, a) in enabled.iter().filter(|a| a.toolbar()).chain(enabled.iter().filter(|a| !a.toolbar() && **a != DbAction::RevealCredentials)).enumerate() {
            let mutates = !matches!(a, DbAction::PortForward | DbAction::CopyDsn);
            let label = format!("{}{}", a.label(), if mutates && !a.toolbar() { "…" } else { "" });
            buttons = buttons.child(self.db_button(format!("db-act-{n}"), a.clone(), label, &i, conn.clone(), cx));
        }

        let mut body = div().flex().flex_col();
        if let Some((headline, detail)) = &sm.problem {
            let mut acts = div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .pt(px(4.))
                .child(ui::button("db-ask-why", Some("sparkles"), "Ask Rigel why").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(p2.clone(), cx))));
            if enabled.contains(&DbAction::BackupNow) && sm.status.is_some_and(|st| st.to_lowercase().contains("backup")) {
                acts = acts.child(self.db_button("db-problem-backup".into(), DbAction::BackupNow, "Back up now".into(), &i, conn.clone(), cx));
            }
            body = body.child(
                div().px(px(18.)).pt(px(16.)).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(12.))
                        .rounded(px(6.))
                        .bg(rgba_a(t::bad(), 0x14))
                        .border_1()
                        .border_color(rgba_a(t::bad(), 0x40))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(icon("circle-alert", 14., t::bad()))
                                .child(sans(13.).font_weight(FontWeight::BOLD).child(headline.clone())),
                        )
                        .child(sans(12.).text_color(t::fg2()).child(detail.clone()))
                        .child(acts),
                ),
            );
        }

        // Instances
        let pods = db::match_pods(s, &i);
        let instances = if pods.is_empty() {
            sans(12.).text_color(t::fg2()).child("No pods running.")
        } else {
            let mut list = list_box();
            for (n, p) in pods.into_iter().enumerate() {
                let role = [cnpg.then(|| if p.primary { "Primary" } else { "Replica" }.to_string()), (!p.node.is_empty()).then(|| p.node.clone())]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(", ");
                let target: RowId = ("pods", (i.namespace.clone(), p.name.clone()));
                list = list.child(
                    div()
                        .id(SharedString::from(format!("db-pod-{n}")))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(9.))
                        .when(n > 0, |d| d.border_t_1().border_color(t::border_strong()))
                        .cursor_pointer()
                        .hover(|d| d.bg(t::white_a(0x0f)))
                        .child(dot(if p.ready { t::ok() } else { t::bad() }, false).size(px(6.)))
                        .child(mono(11.5).font_weight(FontWeight::SEMIBOLD).w(px(144.)).flex_none().truncate().child(p.name.clone()))
                        .child(sans(11.5).flex_1().min_w(px(0.)).truncate().text_color(t::fg2()).child(role))
                        .child(sans(11.5).flex_none().text_color(t::fg2()).child(if p.ready { "Ready".to_string() } else { p.phase.clone() }))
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
        body = body.child(section("Instances", instances));

        // Backups, with a link to the Backups page filtered to this database.
        if cnpg {
            let content = if runs.is_empty() {
                sans(12.).text_color(t::fg2()).child(match &i.schedule {
                    Some(sch) => format!("No backups yet. Scheduled {sch}."),
                    None => "No backups yet, and none scheduled.".into(),
                })
            } else {
                let mut list = list_box();
                for (n, (_, b)) in runs.iter().take(3).enumerate() {
                    let at = chrono::DateTime::parse_from_rfc3339(crate::panels::js(b, &["status", "startedAt"]))
                        .ok()
                        .map(|d| d.with_timezone(&chrono::Utc))
                        .or_else(|| crate::backups::finished_at(b));
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(12.))
                            .py(px(9.))
                            .when(n > 0, |d| d.border_t_1().border_color(t::border_strong()))
                            .child(dot(backup_color(b), false).size(px(6.)))
                            .child(sans(11.5).font_weight(FontWeight::SEMIBOLD).w(px(112.)).flex_none().child(crate::backups::when_text(at)))
                            .child(sans(11.5).flex_1().min_w(px(0.)).truncate().text_color(t::fg2()).child(db::backup_result(b))),
                    );
                }
                list
            };
            let (ns, name) = (i.namespace.clone(), i.name.clone());
            let all = pill("db-all-backups", "layers", "All backups", false).on_click(cx.listener(move |this, _, _, cx| {
                this.ns = Some(ns.clone());
                this.select(None);
                this.navigate(Panel::Backups);
                let q = name.clone();
                this.search_input.update(cx, |inp, cx| {
                    inp.set_placeholder(Panel::Backups.info().search);
                    inp.set_text(&q, cx);
                });
                this.query = name.clone();
                cx.notify();
            }));
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .px(px(18.))
                    .py(px(16.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(div().flex().items_center().child(ui::section_title("Backups")).child(div().flex_1()).child(all))
                    .child(content),
            );
        }

        // Storage: the fullest data and WAL volume (each instance has a copy).
        let vols = db::volumes(s, &i, &self.databases.usage);
        if !vols.is_empty() {
            let mut rows = div().flex().flex_col().gap(px(14.));
            for (label, wal) in [("Data", false), ("Write-ahead log", true)] {
                let group: Vec<&db::Volume> = vols.iter().filter(|v| v.wal() == wal).collect();
                let Some(v) = db::fullest(group.iter().copied()) else { continue };
                let label = if group.len() > 1 { format!("{label}, fullest of {}", group.len()) } else { label.to_string() };
                let frac = v.used.map(|u| (u as f64 / v.size.max(1) as f64) as f32);
                let value = match v.used {
                    Some(u) => format!("{} of {}", db::format_bytes(u), db::format_bytes(v.size)),
                    None => db::format_bytes(v.size),
                };
                let full = frac.is_some_and(|f| f >= 0.9);
                rows = rows.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).flex_1().child(label))
                                .child(mono(11.).text_color(if full { t::bad() } else { t::fg2() }).child(value)),
                        )
                        .child(meter(frac.unwrap_or(0.), None, 8.)),
                );
            }
            body = body.child(section("Storage", rows));
        }

        // Connect
        if let Some(c) = &conn {
            let host = |target: &str| format!("{target}.{}{}:{}", i.namespace, if cnpg { ".svc" } else { "" }, c.port);
            let copy = |id: &'static str, text: String, cx: &mut Context<Self>| {
                let t2 = text.clone();
                pill(id, "copy", text, true).on_click(cx.listener(move |_, _, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(t2.clone()))))
            };
            let mut facts = div().flex().flex_col().gap(px(8.)).child(fact(if cnpg { "Read and write" } else { "Address" }, copy("db-rw", host(&c.target), cx)));
            if cnpg {
                facts = facts.child(fact("Read only", copy("db-ro", host(&format!("{}-ro", i.name)), cx)));
            }
            let creds = c.secret.as_deref().and_then(|n| db::secret(s, &i.namespace, n));
            let showing = self.open_sections.contains("db-login");
            if let Some(sec) = &c.secret {
                let target: RowId = ("secrets", (i.namespace.clone(), sec.clone()));
                let mut login = div().flex().flex_wrap().items_center().gap(px(6.)).child(pill("db-secret", "key-round", sec.clone(), true).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.navigate(Panel::Secrets);
                        this.select(Some(target.clone()));
                        cx.notify();
                    },
                )));
                if creds.is_some() {
                    login = login.child(pill("db-show-login", if showing { "eye-off" } else { "eye" }, if showing { "Hide" } else { "Show" }, false).on_click(cx.listener(
                        |this, _, _, cx| {
                            if !this.open_sections.remove("db-login") {
                                this.open_sections.insert("db-login");
                            }
                            cx.notify();
                        },
                    )));
                }
                facts = facts.child(fact("Login", login));
            }
            // A running port-forward to this database.
            let fw = self.forwards.read(cx);
            if let Some(f) = fw.find(&c.namespace, c.target_kind, &c.target, c.port) {
                let (fid, url) = (f.id, f.url());
                let (fc, text) = match &f.status {
                    FwdStatus::Starting => (t::warn(), format!("starting on :{}", f.local)),
                    FwdStatus::Running => (t::ok(), format!("localhost:{}", f.local)),
                    FwdStatus::Failed(e) => (t::bad(), e.clone()),
                };
                let failed = matches!(f.status, FwdStatus::Failed(_));
                let running = f.status == FwdStatus::Running;
                let row = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(fc, false).size(px(6.)))
                    .child(mono(11.5).max_w(px(180.)).truncate().text_color(fc).child(text))
                    .when(running, |d| d.child(pill("db-fwd-open", "globe", "Open", false).on_click(move |_, _, cx| cx.open_url(&url))))
                    .child(pill("db-fwd-stop", "x", if failed { "Dismiss" } else { "Stop" }, false).on_click(cx.listener(move |this, _, _, cx| {
                        this.forwards.update(cx, |f, cx| f.stop(fid, cx));
                    })));
                facts = facts.child(fact("Port-forward", row));
            }
            let mut connect = div().flex().flex_col().child(facts);
            if let (true, Some(sec)) = (showing, creds) {
                let mut keys: Vec<(&String, &Value)> = sec["data"].as_object().map(|m| m.iter().collect()).unwrap_or_default();
                keys.sort_by(|a, b| a.0.cmp(b.0));
                let mut grid = div().mt(px(12.)).flex().flex_col().gap(px(6.)).p(px(10.)).rounded(px(6.)).bg(rgba_a(t::inverse(), 0x33));
                for (k, v) in keys {
                    let shown = v.as_str().and_then(db::decode).unwrap_or_else(|| "<binary>".into());
                    grid = grid.child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(mono(11.).w(px(112.)).flex_none().truncate().text_color(t::fg3()).child(k.clone()))
                            .child(mono(11.).flex_1().min_w(px(0.)).child(shown)),
                    );
                }
                connect = connect.child(grid);
            }
            body = body.child(section("Connect", connect));
        }

        // Settings (postgresql parameters), labels and the raw spec: CNPG only
        // has the first two; the spec shows for whatever the store keeps as JSON.
        let raw = s.of(i.kind).get(&key);
        if let Some(params) = raw.filter(|_| cnpg).and_then(|v| v["spec"]["postgresql"]["parameters"].as_object()).filter(|m| !m.is_empty()) {
            let open = self.open_sections.contains("db-settings");
            let mut l = div().flex().flex_col().gap(px(6.));
            if open {
                let mut ps: Vec<(&String, &Value)> = params.iter().collect();
                ps.sort_by(|a, b| a.0.cmp(b.0));
                for (k, v) in ps {
                    l = l.child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(mono(11.).flex_1().min_w(px(0.)).truncate().text_color(t::fg3()).child(k.clone()))
                            .child(mono(11.).flex_none().child(v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))),
                    );
                }
            }
            body = body.child(collapsible("db-settings", "Settings", Some(params.len()), open, l, cx));
        }
        if let Some(labels) = raw.filter(|_| cnpg).and_then(|v| v["metadata"]["labels"].as_object()).filter(|m| !m.is_empty()) {
            let open = self.open_sections.contains("labels");
            let mut l = div().flex().flex_wrap().gap(px(6.));
            if open {
                for (k, v) in labels {
                    l = l.child(ns_pill(format!("{k}={}", v.as_str().unwrap_or_default())));
                }
            }
            body = body.child(collapsible("labels", "Labels", Some(labels.len()), open, l, cx));
        }
        if let Some(v) = raw {
            let open = self.open_sections.contains("raw");
            let mut l = div().flex().flex_col();
            if open {
                for line in crate::ui::to_yaml(v).lines().take(400) {
                    l = l.child(mono(11.).text_color(t::fg2()).child(line.to_string()));
                }
            }
            body = body.child(collapsible("raw", "Raw spec", None, open, l, cx));
        }

        let content = div().id(SharedString::from(format!("drawer-scroll-{}-{}", key.0, key.1))).flex_1().overflow_y_scroll().child(body.flex_none()).into_any_element();
        self.drawer_frame(color, &key, None, sub, buttons, content, cx)
    }
}

/// A fill bar: green, amber from 70%, red from 90% (MeterBar). Full width
/// when `width` is None.
pub(super) fn meter(fraction: f32, width: Option<f32>, height: f32) -> gpui::Div {
    let f = fraction.clamp(0., 1.);
    let c = if f >= 0.9 { t::bad() } else if f >= 0.7 { t::warn() } else { t::ok() };
    let bar = div().h(px(height)).flex_none().rounded_full().bg(t::border()).overflow_hidden();
    match width {
        Some(w) => bar.w(px(w)).child(div().h_full().w(px(w * f)).rounded_full().bg(c)),
        None => bar.w_full().child(div().h_full().w(gpui::relative(f)).rounded_full().bg(c)),
    }
}
