//! Setting up the change timeline: the first-run card, the setup sheet
//! (choose, install, then share), the page a teammate without access sees,
//! and the settings sheet (how long to keep history, who can see it, hidden
//! objects). Every change to the cluster goes through the confirm sheet.

use std::time::{Duration, Instant};

use chrono::Local;
use gpui::{AnyElement, ClipboardItem, Context, FontWeight, SharedString, div, prelude::*, px};

use crate::actions::Action;
use crate::store::Store;
use crate::theme as t;
use crate::timeline::{self, Progress, Status, Subject, api};
use crate::timeline_page::{TimelineEvent, TimelinePage};
use crate::ui::{self, icon, mono, sans};

/// Who can read the timeline, and who could be given access.
#[derive(Default)]
pub struct Access {
    /// The context and namespace this was loaded for.
    pub loaded: Option<(String, String)>,
    pub loading: bool,
    pub at: Option<Instant>,
    pub readers: Vec<(Subject, String)>,
    pub known: Vec<(Subject, usize)>,
    pub can_grant: bool,
    pub error: Option<String>,
}

/// An install in flight. It outlives its sheet: hidden, the page shows the
/// same progress in place of the first-run card.
pub struct Install {
    pub ns: String,
    pub began: Instant,
    /// The last check of the cluster, and when it was asked for.
    pub progress: std::sync::Arc<std::sync::Mutex<(Progress, Option<Instant>)>>,
    /// When each step finished, from `began`.
    pub done: [Option<Duration>; 4],
    /// When the current step started, from `began`.
    pub step_began: Duration,
}

impl Install {
    pub fn new(ns: String) -> Self {
        Install { ns, began: Instant::now(), progress: Default::default(), done: [None; 4], step_began: Duration::ZERO }
    }
}

const STEPS: [&str; 4] = ["Namespace and access", "Volume bound", "Starting recorder", "First full sync"];

pub enum Sheet {
    /// Step 1: where and how.
    Setup { retention: u32, volume: u32, yaml: bool },
    /// Step 2: the install going through ([`Install`] on the page).
    Installing,
    /// Step 3: recording; share it.
    Recording { ns: String, started: chrono::DateTime<Local> },
    /// The gear: retention, access and hidden objects.
    Settings { ns: String, retention: u32 },
}

impl Sheet {
    /// Whether the sheet shows something that changes on its own.
    pub fn polls(&self) -> bool {
        matches!(self, Sheet::Installing)
    }
}

fn days(n: u32) -> String {
    if n == 1 { "1 day".into() } else { format!("{n} days") }
}

fn kind_short(k: &str) -> &str {
    match k {
        "ServiceAccount" => "SA",
        other => other,
    }
}

/// Only the Deployment from the install manifests: changing how long history
/// is kept only changes the recorder's environment.
fn deployment_doc(all: &str) -> String {
    all.split("\n---\n").find(|d| d.contains("\nkind: Deployment\n") || d.starts_with("kind: Deployment")).unwrap_or_default().trim().to_string()
}

fn namespace_ok(ns: &str) -> bool {
    !ns.is_empty() && ns.len() <= 63 && ns.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && !ns.starts_with('-') && !ns.ends_with('-')
}

fn label(text: &'static str) -> gpui::Div {
    sans(12.5).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(text)
}

/// The segmented control: the chosen segment in the primary colour.
fn segmented<T: Copy + PartialEq + 'static>(id: &'static str, choices: &[(T, String)], on: T, cx: &mut Context<TimelinePage>, pick: impl Fn(&mut TimelinePage, T) + Clone + 'static) -> gpui::Div {
    let mut row = div().flex().h(px(34.)).p(px(2.)).gap(px(2.)).rounded(px(6.)).bg(t::input_bg()).border_1().border_color(t::border_strong());
    for (i, (v, text)) in choices.iter().enumerate() {
        let (v, chosen) = (*v, *v == on);
        let pick = pick.clone();
        row = row.child(
            div()
                .id((id, i))
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .when(chosen, |d| d.bg(t::primary()))
                .when(!chosen, |d| d.hover(|s| s.bg(t::hover())))
                .child(sans(12.5).font_weight(if chosen { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).text_color(if chosen { t::inverse() } else { t::fg2() }).child(text.clone()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    pick(this, v);
                    cx.notify();
                })),
        );
    }
    row
}

fn sheet_card(step: Option<&'static str>, title: impl Into<SharedString>) -> gpui::Div {
    div()
        .w(px(440.))
        .max_h(px(720.))
        .flex()
        .flex_col()
        .rounded(px(10.))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border_strong())
        .shadow(t::popover_shadow())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(20.))
                .pt(px(20.))
                .pb(px(14.))
                .children(step.map(|s| sans(11.5).text_color(t::fg2()).child(s)))
                .child(sans(16.).font_weight(FontWeight::SEMIBOLD).child(title.into())),
        )
}

fn sheet_body() -> gpui::Stateful<gpui::Div> {
    div().id("tl-sheet-body").flex().flex_col().gap(px(14.)).px(px(20.)).pb(px(18.)).overflow_y_scroll()
}

fn sheet_footer() -> gpui::Div {
    div().flex().items_center().gap(px(8.)).px(px(20.)).py(px(14.)).border_t_1().border_color(t::border())
}

impl TimelinePage {
    pub(crate) fn open_settings(&mut self, cx: &mut Context<Self>) {
        let ns = timeline::namespace(&self.context);
        let retention = timeline::index(&self.context).read().unwrap().retention_days.max(1);
        self.sheet = Some(Sheet::Settings { ns, retention });
        cx.notify();
    }

    /// First run: what the timeline is, and one button to set it up.
    pub(crate) fn render_first_run(&mut self, ctx: &str, cx: &mut Context<Self>) -> AnyElement {
        let ns = timeline::namespace(ctx);
        let point = |ic: &'static str, text: String| div().flex().items_center().gap(px(8.)).child(icon(ic, 13., t::fg2())).child(sans(12.).text_color(t::fg2()).child(text));
        let card = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(20.))
            .rounded(px(10.))
            .bg(t::surface())
            .border_1()
            .border_color(t::border())
            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Set up the timeline"))
            .child(sans(12.5).text_color(t::fg2()).line_height(px(19.)).child("A small recorder runs in the cluster. Everyone with access sees the same history, including who made each change."))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .py(px(4.))
                    .child(point("timer", "Records around the clock, even when nobody has Rigel open".into()))
                    .child(point("shield", "Read-only access, Secret values are never stored".into()))
                    .child(point("box", format!("1 Deployment and a 1 Gi volume in {ns}"))),
            )
            .child(div().flex().pt(px(4.)).child(ui::primary_button("tl-setup", None, "Set up in cluster").child(icon("arrow-right", 13., t::inverse())).on_click(cx.listener(move |this, _, window, cx| {
                let ns = timeline::namespace(&this.context);
                this.ns_input.update(cx, |i, cx| i.set_text(ns, cx));
                let _ = window;
                this.sheet = Some(Sheet::Setup { retention: 7, volume: 1, yaml: false });
                cx.notify();
            }))));
        div()
            .flex_1()
            .flex()
            .justify_center()
            .pt(px(72.))
            .child(
                div()
                    .w(px(480.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(sans(20.).font_weight(FontWeight::SEMIBOLD).child("See what changed in this cluster, and when"))
                    .child(sans(13.).text_color(t::fg2()).line_height(px(21.)).pb(px(12.)).child(
                        "The timeline records every change to workloads, config, networking and nodes, keeps a diff of each one, and lets you roll back. It runs in the cluster, so it never misses a change and your whole team sees the same history.",
                    ))
                    .child(card),
            )
            .into_any_element()
    }

    /// A teammate without the reader role: what to ask for.
    pub(crate) fn render_no_access(&mut self, ctx: &str, cx: &mut Context<Self>) -> AnyElement {
        let ns = timeline::namespace(ctx);
        let user = timeline::user_of(ctx).unwrap_or_else(|| "<you>".into());
        let command = format!("kubectl create rolebinding {}-{} \\\n  --clusterrole={} \\\n  --user={user} -n {ns}", api::READER_ROLE, slug(&user), api::READER_ROLE);
        let request = format!("Could you give me read access to the cluster's change timeline in Rigel?\n\n{command}");
        div()
            .flex_1()
            .flex()
            .justify_center()
            .pt(px(72.))
            .child(
                div()
                    .w(px(560.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(sans(20.).font_weight(FontWeight::SEMIBOLD).child("This cluster's timeline is shared"))
                    .child(sans(13.).text_color(t::fg2()).line_height(px(21.)).child(format!(
                        "A recorder in {ns} keeps the history for your team, but your account can't read it yet. Ask whoever runs the cluster to add you to the reader role."
                    )))
                    .child(mono(12.).mt(px(8.)).p(px(12.)).rounded(px(8.)).bg(t::sunken()).border_1().border_color(t::border()).line_height(px(19.)).whitespace_normal().child(command))
                    .child(div().flex().pt(px(10.)).child(ui::primary_button("tl-copy-request", Some("copy"), "Copy request").on_click(cx.listener(move |_, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(request.clone()));
                    })))),
            )
            .into_any_element()
    }

    /// Move an install along: check the cluster every so often, mark steps
    /// done, and once the recorder answers, go on to sharing it. A recorder
    /// found starting (Rigel restarted mid-install) gets one too.
    pub(crate) fn tick_install(&mut self, ctx: &str, status: &Status) {
        if self.install.is_none() && *status == Status::Starting && ctx != timeline::DEMO {
            self.install = Some(Install::new(timeline::namespace(ctx)));
        }
        let Some(i) = self.install.as_mut() else { return };
        let (p, checked) = i.progress.lock().unwrap().clone();
        if checked.is_none_or(|c| c.elapsed() > Duration::from_millis(1500)) {
            i.progress.lock().unwrap().1 = Some(Instant::now());
            let (slot, c, n) = (i.progress.clone(), ctx.to_string(), i.ns.clone());
            timeline::spawn(async move { timeline::install_progress(&c, &n).await }, move |p| {
                slot.lock().unwrap().0 = p;
            });
            // The poller backs off while nothing answers; ask now.
            if p.running && *status != Status::Ready {
                timeline::refresh(ctx);
            }
        }
        let steps = [p.access, p.access && p.volume_bound, p.running, *status == Status::Ready];
        for (n, ok) in steps.into_iter().enumerate() {
            if ok && i.done[n].is_none() {
                i.done[n] = Some(i.began.elapsed());
                i.step_began = i.began.elapsed();
            }
        }
        if *status == Status::Ready {
            let ns = i.ns.clone();
            self.install = None;
            if matches!(self.sheet, Some(Sheet::Installing)) {
                self.sheet = Some(Sheet::Recording { ns, started: Local::now() });
            }
        }
    }

    /// The install's steps: done ones with how long each took, the current
    /// one with how long it's been going and what it's waiting on.
    fn install_steps(&self) -> gpui::Div {
        let mut list = div().flex().flex_col().gap(px(14.));
        let Some(i) = self.install.as_ref() else { return list };
        let p = i.progress.lock().unwrap().0.clone();
        let current = i.done.iter().position(|d| d.is_none());
        for (n, name) in STEPS.into_iter().enumerate() {
            let stuck = current == Some(n) && n == 2 && p.stuck();
            let took = |d: Duration| d.saturating_sub(if n == 0 { Duration::ZERO } else { i.done[n - 1].unwrap_or_default() });
            let (ic, color, note): (&'static str, gpui::Rgba, Option<String>) = match i.done[n] {
                Some(d) => ("check", t::ok(), Some(format!("{:.1}s", took(d).as_secs_f32()))),
                None if stuck => ("circle-alert", t::bad(), p.waiting.clone()),
                None if current == Some(n) => {
                    let secs = i.began.elapsed().saturating_sub(i.step_began).as_secs();
                    let what = if n == 2 { p.waiting.clone() } else { None };
                    ("loader", t::fg(), Some(what.map_or(format!("{secs}s"), |w| format!("{w} · {secs}s"))))
                }
                None => ("circle", t::faint(), None),
            };
            let row = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(if ic == "loader" {
                    icon("loader-circle", 14., color).with_timed_transformation(gpui::TimedTransformation::rotation(Duration::from_millis(900), gpui::Transformation::default())).into_any_element()
                } else {
                    icon(ic, 14., color).into_any_element()
                })
                .child(sans(12.5).flex_1().text_color(if i.done[n].is_some() || current == Some(n) { t::fg() } else { t::fg2() }).child(name))
                .children(note.map(|n| mono(11.).text_color(if stuck { t::bad() } else { t::fg2() }).child(n)));
            list = list.child(row);
            if stuck {
                let text = match p.waiting.as_deref() {
                    Some("ImagePullBackOff" | "ErrImagePull") => format!("The cluster can't pull {}:{}. Kubernetes keeps retrying, so the install goes on once the image is reachable.", api::IMAGE, api::IMAGE_TAG),
                    _ => "The recorder isn't starting. Kubernetes keeps retrying; the pod's events say why.".to_string(),
                };
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .ml(px(24.))
                        .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child(text))
                        .children(p.detail.clone().map(|d| mono(11.).text_color(t::fg2()).line_height(px(16.)).whitespace_normal().child(d))),
                );
            }
        }
        list
    }

    /// In place of the first-run card while an install runs with its sheet hidden.
    pub(crate) fn render_install_inline(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let ns = self.install.as_ref().map(|i| i.ns.clone()).unwrap_or_default();
        let card = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .p(px(20.))
            .rounded(px(10.))
            .bg(t::surface())
            .border_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .flex_1()
                            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Installing the recorder"))
                            .child(sans(12.).text_color(t::fg2()).child(format!("In {ns}. The timeline opens here once it's running."))),
                    )
                    .child(ui::button("tl-install-show", None, "Show details").on_click(cx.listener(|this, _, _, cx| {
                        this.sheet = Some(Sheet::Installing);
                        cx.notify();
                    }))),
            )
            .child(self.install_steps());
        div().flex_1().flex().justify_center().pt(px(72.)).child(div().w(px(520.)).child(card)).into_any_element()
    }

    pub(crate) fn render_sheet(&mut self, ctx: &str, store: &Store, cx: &mut Context<Self>) -> Option<AnyElement> {
        let _ = (ctx, store);
        let card = match self.sheet.as_ref()? {
            Sheet::Setup { retention, volume, yaml } => self.setup_card(ctx, *retention, *volume, *yaml, cx),
            Sheet::Installing => self.installing_card(cx),
            Sheet::Recording { ns, started } => {
                let (ns, started) = (ns.clone(), *started);
                self.recording_card(ctx, &ns, started, cx)
            }
            Sheet::Settings { ns, retention } => {
                let (ns, retention) = (ns.clone(), *retention);
                self.settings_card(ctx, &ns, retention, cx)
            }
        };
        Some(
            div()
                .id("tl-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(t::scrim())
                .occlude()
                .child(div().id("tl-sheet").occlude().on_click(cx.listener(|_, _, _, cx| cx.stop_propagation())).child(card))
                .into_any_element(),
        )
    }

    fn setup_card(&mut self, ctx: &str, retention: u32, volume: u32, yaml: bool, cx: &mut Context<Self>) -> gpui::Div {
        let ns = self.ns_input.read(cx).text().trim().to_string();
        let ns = if ns.is_empty() { api::DEFAULT_NAMESPACE.to_string() } else { ns };
        let ok = namespace_ok(&ns);
        let install = api::Install { namespace: ns.clone(), retention_days: retention, volume_gi: volume };
        let manifests = api::manifests(&install);
        let keep = segmented("tl-keep", &api::RETENTION_CHOICES.map(|d| (d, days(d))), retention, cx, |this, d| {
            if let Some(Sheet::Setup { retention, .. }) = this.sheet.as_mut() {
                *retention = d;
            }
        });
        let step = |id: &'static str, ic: &'static str, delta: i64| {
            div().id(id).flex().items_center().justify_center().h(px(16.)).w(px(22.)).cursor_pointer().hover(|s| s.bg(t::hover())).child(icon(ic, 11., t::fg2())).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(Sheet::Setup { volume, .. }) = this.sheet.as_mut() {
                    *volume = (*volume as i64 + delta).clamp(1, 50) as u32;
                }
                cx.notify();
            }))
        };
        let volume_box = div()
            .flex()
            .items_center()
            .h(px(34.))
            .pl(px(10.))
            .rounded(px(6.))
            .bg(t::input_bg())
            .border_1()
            .border_color(t::border_strong())
            .child(sans(12.5).flex_1().child(volume.to_string()))
            .child(sans(12.).text_color(t::fg2()).pr(px(10.)).child("Gi"))
            .child(div().flex().flex_col().border_l_1().border_color(t::border_strong()).child(step("tl-vol-up", "chevron-up", 1)).child(div().h(px(1.)).bg(t::border_strong())).child(step("tl-vol-down", "chevron-down", -1)));
        let ns_box = ui::input_box(&self.ns_input, false, cx).h(px(34.)).when(!ok, |d| d.border_color(t::bad()));
        let created = [
            ("Deployment", api::NAME.to_string(), "1 replica".to_string()),
            ("PVC", api::NAME.to_string(), format!("{volume} Gi")),
            ("Service", api::NAME.to_string(), "in-cluster only".to_string()),
            ("ClusterRole", api::NAME.to_string(), "read-only".to_string()),
            ("ClusterRole", api::READER_ROLE.to_string(), "teammates".to_string()),
        ];
        let mut what = div().flex().flex_col().gap(px(8.));
        for (k, n, note) in created {
            what = what.child(div().flex().items_center().gap(px(10.)).child(sans(12.).w(px(84.)).text_color(t::fg2()).child(k)).child(mono(12.).flex_1().child(n)).child(sans(12.).text_color(t::fg2()).child(note)));
        }
        let lower: AnyElement = if yaml {
            div().id("tl-yaml").max_h(px(260.)).overflow_y_scroll().p(px(10.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border()).child(mono(11.).line_height(px(16.)).whitespace_normal().child(manifests.clone())).into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(label("What gets created"))
                .child(what)
                .child(sans(11.5).text_color(t::fg2()).line_height(px(17.)).child("Secrets are watched for changes, but their values are hashed and never stored."))
                .into_any_element()
        };
        let body = sheet_body()
            .child(div().flex().flex_col().gap(px(6.)).child(label("Namespace")).child(ns_box).when(!ok, |d| d.child(sans(11.5).text_color(t::bad()).child("Lowercase letters, digits and dashes only."))))
            .child(div().flex().flex_col().gap(px(6.)).child(label("Keep history")).child(keep))
            .child(div().flex().flex_col().gap(px(6.)).child(label("Volume size")).child(volume_box))
            .child(div().h(px(1.)).bg(t::border()))
            .child(lower);
        let ctx_s = ctx.to_string();
        let footer = sheet_footer()
            .child(
                div()
                    .id("tl-view-yaml")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .child(icon("file-code", 13., t::fg2()))
                    .child(sans(12.).text_color(t::fg2()).child(if yaml { "Hide YAML" } else { "View YAML" }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(Sheet::Setup { yaml, .. }) = this.sheet.as_mut() {
                            *yaml = !*yaml;
                        }
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(ui::button("tl-setup-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.sheet = None;
                cx.notify();
            })))
            .child(ui::primary_button("tl-install", None, "Install").when(!ok, |d| d.opacity(0.5)).on_click(cx.listener(move |this, _, _, cx| {
                if !ok {
                    return;
                }
                timeline::set_namespace(&ctx_s, &install.namespace);
                cx.emit(TimelineEvent::Confirm(Action {
                    kind: "applyManifest".into(),
                    label: Some(format!("Set up the change timeline in {}", install.namespace)),
                    manifest: Some(manifests.clone()),
                    apply_source: Some("timeline-install".into()),
                    ..Default::default()
                }));
                this.install = Some(Install::new(install.namespace.clone()));
                this.sheet = Some(Sheet::Installing);
                cx.notify();
            })));
        sheet_card(Some("Step 1 of 3"), "Set up the timeline").child(body).child(footer)
    }

    fn installing_card(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let list = div().px(px(20.)).pb(px(18.)).child(self.install_steps());
        let footer = sheet_footer().child(div().flex_1()).child(ui::button("tl-install-hide", None, "Hide").on_click(cx.listener(|this, _, _, cx| {
            this.sheet = None;
            cx.notify();
        })));
        sheet_card(Some("Step 2 of 3"), "Installing the recorder").child(list).child(footer)
    }

    fn recording_card(&mut self, ctx: &str, ns: &str, started: chrono::DateTime<Local>, cx: &mut Context<Self>) -> gpui::Div {
        let body = sheet_body()
            .child(sans(12.5).text_color(t::fg2()).line_height(px(19.)).child(format!("Started {}. Changes show up in the timeline as they happen.", started.format("%H:%M"))))
            .child(div().h(px(1.)).bg(t::border()))
            .child(self.access_section(ctx, ns, cx));
        let footer = sheet_footer()
            .child(icon("users", 13., t::fg2()))
            .child(sans(12.).text_color(t::fg2()).child("You already have access"))
            .child(div().flex_1())
            .child(ui::primary_button("tl-done", None, "Done").on_click(cx.listener(|this, _, _, cx| {
                this.sheet = None;
                cx.notify();
            })));
        sheet_card(Some("Step 3 of 3"), "Recording in the cluster").child(body).child(footer)
    }

    fn settings_card(&mut self, ctx: &str, ns: &str, retention: u32, cx: &mut Context<Self>) -> gpui::Div {
        let current = timeline::index(ctx).read().unwrap().retention_days;
        let keep = segmented("tl-set-keep", &api::RETENTION_CHOICES.map(|d| (d, days(d))), retention, cx, |this, d| {
            if let Some(Sheet::Settings { retention, .. }) = this.sheet.as_mut() {
                *retention = d;
            }
        });
        let hidden = timeline::prefs().hidden;
        let mut hidden_list = div().flex().flex_col().gap(px(6.));
        for (i, key) in hidden.iter().enumerate() {
            let k = key.clone();
            let text = match crate::timeline_store::parse_state_key(key) {
                Some((kind, ns, name)) => {
                    let kind = crate::kinds::KINDS.iter().find(|x| x.name == kind).map_or(kind, |x| x.kind);
                    if ns.is_empty() { format!("{kind} {name}") } else { format!("{kind} {ns}/{name}") }
                }
                None => key.clone(),
            };
            hidden_list = hidden_list.child(
                div().flex().items_center().gap(px(10.)).child(mono(12.).text_color(t::fg2()).flex_1().min_w(px(0.)).truncate().child(text)).child(
                    div()
                        .id(("tl-unhide", i))
                        .cursor_pointer()
                        .child(sans(12.).text_color(t::primary()).child("Show again"))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            let mut p = timeline::prefs();
                            p.hidden.retain(|h| *h != k);
                            timeline::set_prefs(p);
                            cx.notify();
                        })),
                ),
            );
        }
        let changed = retention != current;
        let ns_s = ns.to_string();
        let body = sheet_body()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(label("Keep history"))
                    .child(keep)
                    .child(sans(11.5).text_color(t::fg2()).child(format!("The recorder in {ns} removes anything older on its own."))),
            )
            .child(div().h(px(1.)).bg(t::border()))
            .child(self.access_section(ctx, ns, cx))
            .when(!hidden.is_empty(), |d| {
                d.child(div().h(px(1.)).bg(t::border()))
                    .child(div().flex().flex_col().gap(px(8.)).child(label("Hidden objects")).child(sans(11.5).text_color(t::fg2()).child("Still recorded, but left out of your timeline.")).child(hidden_list))
            });
        let footer = sheet_footer()
            .child(div().flex_1())
            .child(ui::button("tl-settings-close", None, if changed { "Cancel" } else { "Close" }).on_click(cx.listener(|this, _, _, cx| {
                this.sheet = None;
                cx.notify();
            })))
            .when(changed, |d| {
                d.child(ui::primary_button("tl-settings-save", None, "Save").on_click(cx.listener(move |this, _, _, cx| {
                    let doc = deployment_doc(&api::manifests(&api::Install { namespace: ns_s.clone(), retention_days: retention, volume_gi: 1 }));
                    cx.emit(TimelineEvent::Confirm(Action {
                        kind: "applyManifest".into(),
                        label: Some(format!("Keep the change timeline for {}", days(retention))),
                        manifest: Some(doc),
                        apply_source: Some("timeline-settings".into()),
                        ..Default::default()
                    }));
                    this.sheet = None;
                    cx.notify();
                })))
            });
        sheet_card(None, "Timeline settings").child(body).child(footer)
    }

    /// "Who can see it": the reader role's subjects, and a picker to add one.
    fn access_section(&mut self, ctx: &str, ns: &str, cx: &mut Context<Self>) -> gpui::Div {
        let key = (ctx.to_string(), ns.to_string());
        {
            let mut a = self.access.lock().unwrap();
            let stale = a.loaded.as_ref() != Some(&key) || a.at.is_none_or(|at| at.elapsed() > Duration::from_secs(6));
            if ctx == timeline::DEMO && a.loaded.is_none() {
                // Made-up people for the demo cluster.
                let sub = |k: &str, n: &str| Subject { kind: k.into(), name: n.into() };
                a.loaded = Some(key.clone());
                a.readers = vec![(sub("Group", "platform-team"), "rigel-timeline-reader-group-platform-team".into())];
                a.known = vec![(sub("Group", "developers"), 3), (sub("User", "dev@example.com"), 1), (sub("ServiceAccount", "ci/deployer"), 1)];
                a.can_grant = true;
            }
            if stale && !a.loading && ctx != timeline::DEMO {
                a.loading = true;
                let first = a.loaded.as_ref() != Some(&key);
                let (slot, c, n) = (self.access.clone(), ctx.to_string(), ns.to_string());
                timeline::spawn(
                    async move {
                        let readers = timeline::readers(&c, &n).await;
                        let (known, can) = if first { (Some(timeline::known_subjects(&c).await), Some(timeline::can_grant(&c, &n).await)) } else { (None, None) };
                        (readers, known, can)
                    },
                    move |(readers, known, can)| {
                        let mut a = slot.lock().unwrap();
                        a.loading = false;
                        a.at = Some(Instant::now());
                        a.loaded = Some(key);
                        match readers {
                            Ok(r) => {
                                a.readers = r;
                                a.error = None;
                            }
                            Err(e) => a.error = Some(e),
                        }
                        if let Some(k) = known {
                            a.known = k;
                        }
                        if let Some(c) = can {
                            a.can_grant = c;
                        }
                    },
                );
            }
        }
        let a = self.access.lock().unwrap();
        let mut list = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border()).bg(t::sunken());
        let me = if ctx == timeline::DEMO { Some("you".to_string()) } else { timeline::user_of(ctx) };
        let mut rows = 0;
        if let Some(me) = me.as_ref() {
            list = list.child(subject_row("User", "you".into(), sans(11.5).text_color(t::fg2()).child("admin"), false).id(SharedString::from(format!("tl-me-{me}"))));
            rows += 1;
        }
        for (i, (s, binding)) in a.readers.iter().enumerate() {
            let action = Action { kind: "deleteResource".into(), resource_kind: Some("rolebinding".into()), name: Some(binding.clone()), namespace: Some(ns.to_string()), label: Some(format!("Remove {}'s access to the timeline", s.name)), ..Default::default() };
            let remove = div().id(("tl-remove", i)).cursor_pointer().child(sans(11.5).text_color(t::fg2()).hover(|s| s.text_color(t::fg())).child("Remove")).on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(TimelineEvent::Confirm(action.clone()));
            }));
            list = list.child(subject_row(kind_short(&s.kind), s.name.clone(), div().child(remove), rows > 0).id(("tl-reader", i)));
            rows += 1;
        }
        let q = self.grant_search.read(cx).text().trim().to_lowercase();
        let chosen = a.known.iter().map(|(s, _)| s).chain(a.readers.iter().map(|(s, _)| s)).find(|s| s.name.to_lowercase() == q).cloned();
        let suggestions: Vec<(Subject, usize)> = if q.is_empty() {
            vec![]
        } else {
            a.known.iter().filter(|(s, _)| s.name.to_lowercase().contains(&q) && !a.readers.iter().any(|(r, _)| r == s)).take(5).cloned().collect()
        };
        // Typed but not known: grant to a user by that name.
        let target = chosen.or_else(|| (!q.is_empty()).then(|| Subject { kind: "User".into(), name: self.grant_search.read(cx).text().trim().to_string() }));
        let can = a.can_grant || ctx == timeline::DEMO;
        let picker = div()
            .flex()
            .gap(px(8.))
            .child(div().flex_1().child(ui::input_box(&self.grant_search, false, cx).h(px(34.)).child(div())))
            .child(ui::button("tl-grant", None, "Grant access").when(target.is_none() || !can, |d| d.opacity(0.5)).on_click(cx.listener({
                let ns = ns.to_string();
                let target = target.clone();
                move |this, _, _, cx| {
                    let Some(s) = target.clone().filter(|_| can) else { return };
                    cx.emit(TimelineEvent::Confirm(Action {
                        kind: "applyManifest".into(),
                        label: Some(format!("Give {} access to the change timeline", s.name)),
                        manifest: Some(api::reader_binding(&ns, &s.kind, &s.name)),
                        apply_source: Some("timeline-grant".into()),
                        ..Default::default()
                    }));
                    this.grant_search.update(cx, |i, cx| i.set_text("", cx));
                    this.access.lock().unwrap().at = None;
                }
            })));
        let mut out = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(label("Who can see it"))
            .child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child("People and groups with the reader role see the timeline the next time they open it in Rigel. They don't need to install anything."))
            .when(rows > 0, |d| d.child(list))
            .children(a.error.clone().map(|e| sans(11.5).text_color(t::bad()).child(e)))
            .child(picker);
        if !suggestions.is_empty() {
            let mut box_ = div().flex().flex_col().p(px(4.)).rounded(px(6.)).border_1().border_color(t::border()).bg(t::sunken());
            for (i, (s, n)) in suggestions.into_iter().enumerate() {
                let name = s.name.clone();
                let note = if s.kind == "ServiceAccount" { "service account".to_string() } else if n == 1 { "in 1 binding".to_string() } else { format!("in {n} bindings") };
                box_ = box_.child(
                    subject_row(kind_short(&s.kind), s.name.clone(), sans(11.5).text_color(t::fg2()).child(note), false)
                        .id(("tl-suggest", i))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|st| st.bg(t::hover()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.grant_search.update(cx, |inp, cx| inp.set_text(name.clone(), cx));
                            cx.notify();
                        })),
                );
            }
            out = out.child(box_);
        }
        if !can && a.loaded.is_some() {
            out = out.child(sans(11.5).text_color(t::fg2()).child("Your account can't create role bindings here, so it can't grant access."));
        }
        out
    }
}

fn subject_row(kind: &str, name: String, right: gpui::Div, divider: bool) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(32.))
        .px(px(10.))
        .when(divider, |d| d.border_t_1().border_color(t::border()))
        .child(sans(11.5).w(px(44.)).text_color(t::fg2()).child(kind.to_string()))
        .child(mono(12.).flex_1().min_w(px(0.)).truncate().child(name))
        .child(right)
}

fn slug(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    s.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_changes_only_the_deployment() {
        let doc = deployment_doc(&api::manifests(&api::Install { retention_days: 30, ..Default::default() }));
        assert!(doc.starts_with("apiVersion: apps/v1\nkind: Deployment"), "{doc}");
        assert!(doc.contains("\"30\"") || doc.contains("value: 30"), "{doc}");
        assert!(!doc.contains("PersistentVolumeClaim\n"));
    }

    #[test]
    fn namespaces() {
        assert!(namespace_ok("rigel-system"));
        assert!(!namespace_ok("Rigel"));
        assert!(!namespace_ok("-x"));
        assert!(!namespace_ok(""));
    }
}
