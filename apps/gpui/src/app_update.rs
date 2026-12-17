//! In-app updates: Electron's appUpdater.ts state machine (check → download →
//! "Restart to update"), the header's update chip (AppUpdateChip.tsx) and the
//! Settings → Overview "Software updates" card (OverviewTab.tsx). The work
//! itself (releases API, packages, checksums, swapping the app) is updater.rs.
//!
//! One AppUpdate per process (a gpui Global), checked at start and every six
//! hours; nothing downloads or installs until the user clicks.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext, Context, Entity, FontWeight, Global, InteractiveElement, IntoElement, ParentElement, PromptLevel, Render, SharedString, StatefulInteractiveElement, Styled,
    Transformation, Window, div, percentage, prelude::FluentBuilder, px,
};

use crate::theme as t;
use crate::ui::{icon, mono, sans};
use crate::updater::{self, Plan, Release, Staged};

const SIX_HOURS: Duration = Duration::from_secs(6 * 60 * 60);

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// UpdateStatus (appUpdater.ts), carrying what each state needs.
#[derive(Clone)]
pub enum Status {
    Idle,
    Checking,
    /// A newer release; `plan` says whether the chip downloads or opens the page.
    Available,
    Downloading(u8),
    /// Verified and staged: "Restart to update".
    Ready(Staged),
    /// macOS without write access to the app's folder: the verified .dmg to drag from.
    ReadyDmg(PathBuf),
    Error(String),
}

pub struct AppUpdate {
    status: Status,
    release: Option<Release>,
    plan: Option<Plan>,
    /// The last check failed (network, rate limit); shown in Settings only.
    check_failed: bool,
    checked: Option<chrono::DateTime<chrono::Local>>,
}

struct Shared(Entity<AppUpdate>);
impl Global for Shared {}

/// The process-wide updater, created (and its checks started) on first use.
pub fn entity(cx: &mut App) -> Entity<AppUpdate> {
    if let Some(s) = cx.try_global::<Shared>() {
        return s.0.clone();
    }
    let e = cx.new(AppUpdate::new);
    cx.set_global(Shared(e.clone()));
    e
}

/// The header chip for one window.
pub struct UpdateChip(Entity<AppUpdate>);

impl UpdateChip {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let e = entity(cx);
        cx.observe(&e, |_, _, cx| cx.notify()).detach();
        Self(e)
    }
}

impl AppUpdate {
    fn new(cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |this, cx| this.check(false, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(SIX_HOURS).await;
            }
        })
        .detach();
        Self { status: Status::Idle, release: None, plan: None, check_failed: false, checked: None }
    }

    fn busy(&self) -> bool {
        matches!(self.status, Status::Checking | Status::Downloading(_) | Status::Ready(_) | Status::ReadyDmg(_))
    }

    /// checkForUpdates. A manual check keeps "Checking…" up for at least 600ms
    /// (fallbackCheck's minimum-visible window).
    pub fn check(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.status = Status::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let started = std::time::Instant::now();
            let r = cx
                .background_spawn(async move {
                    updater::fetch_latest().map(|rel| {
                        let rel = rel.filter(|r| updater::is_newer(&r.version, current_version()));
                        let plan = rel.as_ref().map(updater::plan_here);
                        (rel, plan)
                    })
                })
                .await;
            let min = Duration::from_millis(600);
            if manual && started.elapsed() < min {
                cx.background_executor().timer(min - started.elapsed()).await;
            }
            let _ = this.update(cx, |this, cx| {
                this.checked = Some(chrono::Local::now());
                this.check_failed = r.is_err();
                // Every failure reads as "no update", like checkForUpdate.
                let (release, plan) = r.unwrap_or((None, None));
                this.status = if release.is_some() { Status::Available } else { Status::Idle };
                this.release = release;
                this.plan = plan;
                cx.notify();
            });
        })
        .detach();
    }

    fn version(&self) -> String {
        self.release.as_ref().map(|r| r.version.clone()).unwrap_or_default()
    }

    /// The chip / "Update now" click: download in place, or open the release page.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        let (Some(release), Some(plan)) = (self.release.clone(), self.plan.clone()) else { return };
        let (asset, sums, target) = match plan {
            Plan::Page(_) => {
                cx.open_url(&release.html_url);
                return;
            }
            Plan::Install { target, asset, sums } => (asset, sums, Some(target)),
            Plan::OpenDmg { asset, sums } => (asset, sums, None),
        };
        if matches!(self.status, Status::Downloading(_)) {
            return;
        }
        self.status = Status::Downloading(0);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result: Result<Status, String> = async {
                let dir = updater::download_dir(&release.version)?;
                let file = dir.join(&asset.name);
                let mut child = updater::start_download(&asset.url, &file)?;
                loop {
                    if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                        if !status.success() {
                            let mut err = String::new();
                            if let Some(mut s) = child.stderr.take() {
                                let _ = std::io::Read::read_to_string(&mut s, &mut err);
                            }
                            return Err(format!("The download failed: {}", err.trim()));
                        }
                        break;
                    }
                    let got = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                    let pct = if asset.size > 0 { (got * 100 / asset.size).min(99) as u8 } else { 0 };
                    let _ = this.update(cx, |this, cx| {
                        this.status = Status::Downloading(pct);
                        cx.notify();
                    });
                    cx.background_executor().timer(Duration::from_millis(200)).await;
                }
                let _ = this.update(cx, |this, cx| {
                    this.status = Status::Downloading(100);
                    cx.notify();
                });
                cx.background_spawn(async move {
                    updater::verify_download(&file, &asset, &sums)?;
                    match target {
                        Some(target) => updater::stage(&target, &file).map(Status::Ready),
                        None => Ok(Status::ReadyDmg(file)),
                    }
                })
                .await
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                this.status = result.unwrap_or_else(Status::Error);
                cx.notify();
            });
        })
        .detach();
    }

    /// "Retry" after an error: download again when there's a release, else re-check.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        self.status = Status::Idle;
        if self.release.is_some() { self.start(cx) } else { self.check(true, cx) }
    }

    /// "Restart to update" (quitAndInstall). An update the running app couldn't
    /// signature-check (it isn't signed itself) needs an explicit OK first.
    pub fn install(entity: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let status = entity.read(cx).status.clone();
        match status {
            Status::ReadyDmg(dmg) => {
                if let Err(e) = updater::open_file(&dmg) {
                    entity.update(cx, |this, cx| {
                        this.status = Status::Error(format!("Couldn't open the disk image: {e}"));
                        cx.notify();
                    });
                }
            }
            Status::Ready(staged) if staged.unverified => {
                let answer = window.prompt(
                    PromptLevel::Warning,
                    "Install an unverified update?",
                    Some("This copy of Rigel isn't signed, so it can't check the update's code signature. The download matched the release's checksum. Install it and restart?"),
                    &["Install and restart", "Cancel"],
                    cx,
                );
                let entity = entity.clone();
                cx.spawn(async move |cx| {
                    if answer.await == Ok(0) {
                        let _ = cx.update(|cx| Self::swap_and_quit(&entity, &staged, cx));
                    }
                })
                .detach();
            }
            Status::Ready(staged) => Self::swap_and_quit(entity, &staged, cx),
            _ => {}
        }
    }

    fn swap_and_quit(entity: &Entity<Self>, staged: &Staged, cx: &mut App) {
        match updater::install_and_relaunch(staged) {
            Ok(()) => cx.quit(),
            Err(e) => entity.update(cx, |this, cx| {
                this.status = Status::Error(e);
                cx.notify();
            }),
        }
    }
}

// ── the header chip ────────────────────────────────────────────────────────

fn chip(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .px(px(11.))
        .mr(px(10.))
        .rounded(px(20.))
        .bg(t::accent_dim())
        .border_1()
        .border_color(t::accent().alpha(0.36))
}

fn spinner(id: &'static str, glyph: &'static str, size: f32, color: gpui::Rgba) -> AnyElement {
    icon(glyph, size, color)
        .with_animation(id, Animation::new(Duration::from_millis(900)).repeat(), |s, d| s.with_transformation(Transformation::rotate(percentage(d))))
        .into_any_element()
}

/// The progress track: fixed width in the chip, full width in Settings.
fn bar(w: Option<f32>, h: f32, pct: u8) -> gpui::Div {
    let track = div().h(px(h)).rounded(px(h / 2.)).bg(t::accent().alpha(0.2)).overflow_hidden();
    let track = match w {
        Some(w) => track.w(px(w)).flex_none(),
        None => track.w_full(),
    };
    track.child(div().h_full().rounded(px(h / 2.)).bg(t::accent()).w(gpui::relative(pct.min(100) as f32 / 100.)))
}

/// --accent-soft
const SOFT: u32 = 0x7dd3fc;

impl Render for UpdateChip {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let e = self.0.clone();
        let u = e.read(cx);
        let version: SharedString = u.version().into();
        let el = match &u.status {
            Status::Ready(_) | Status::ReadyDmg(_) => {
                let dmg = matches!(u.status, Status::ReadyDmg(_));
                chip("app-update")
                    .bg(t::accent())
                    .border_color(t::accent())
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .child(icon(if dmg { "download" } else { "rotate-cw" }, 13., t::inverse()))
                    .child(sans(12.).font_weight(FontWeight::BOLD).text_color(t::inverse()).child(if dmg { "Open disk image" } else { "Restart to update" }))
                    .on_click(move |_, w, cx| AppUpdate::install(&e, w, cx))
                    .into_any_element()
            }
            Status::Downloading(p) => chip("app-update")
                .gap(px(8.))
                .child(spinner("app-update-spin", "loader-circle", 13., t::accent()))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(gpui::rgb(SOFT)).child("Downloading"))
                .child(bar(Some(46.), 4., *p))
                .child(mono(10.).text_color(t::accent()).child(format!("{p}%")))
                .into_any_element(),
            Status::Available => {
                let auto = u.plan.as_ref().is_some_and(Plan::downloads);
                chip("app-update")
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .child(icon("download", 13., t::accent()))
                    .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(gpui::rgb(SOFT)).child(if auto { "Update to" } else { "Update available" }))
                    .child(mono(10.).text_color(t::accent()).child(version))
                    .on_click(move |_, _, cx| e.update(cx, |this, cx| this.start(cx)))
                    .into_any_element()
            }
            Status::Error(_) => chip("app-update")
                .bg(t::warn().alpha(0.12))
                .border_color(t::warn().alpha(0.36))
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .child(icon("triangle-alert", 13., t::warn()))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::warn()).child("Update failed"))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child("Retry"))
                .on_click(move |_, _, cx| e.update(cx, |this, cx| this.retry(cx)))
                .into_any_element(),
            Status::Idle | Status::Checking => div().into_any_element(),
        };
        div().child(el)
    }
}

// ── Settings → Overview "Software updates" card ────────────────────────────

/// OverviewTab's PrimaryButton.
fn primary(id: &'static str, glyph: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    sans(14.)
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .px(px(16.))
        .py(px(10.))
        .rounded(px(6.))
        .bg(t::accent())
        .text_color(t::inverse())
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .child(icon(glyph, 14., t::inverse()))
        .child(label)
}

/// StatusRow: a round tinted icon beside a title and a line of detail.
fn status_row(glyph: AnyElement, tint: gpui::Rgba, title: impl Into<SharedString>, detail: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex()
        .flex_1()
        .items_center()
        .gap(px(14.))
        .px(px(16.))
        .py(px(16.))
        .rounded(px(6.))
        .bg(t::sunken())
        .border_1()
        .border_color(t::border())
        .child(div().size(px(36.)).flex_none().rounded_full().flex().items_center().justify_center().bg(tint.alpha(0.16)).child(glyph))
        .child(div().flex().flex_col().flex_1().min_w(px(0.)).gap(px(2.)).child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(title.into())).child(sans(13.).text_color(t::fg3()).child(detail.into())))
}

/// A body row with a status on the left and one action on the right.
fn status_with_action(row: gpui::Div, action: impl IntoElement) -> AnyElement {
    div().flex().flex_wrap().items_center().justify_between().gap(px(12.)).child(row).child(action).into_any_element()
}

/// The whole card, driven by the shared updater.
pub fn settings_card(e: &Entity<AppUpdate>, cx: &mut App) -> AnyElement {
    let u = e.read(cx);
    let checked = u.checked.map(|c| format!("Checked {}", c.format("%-I:%M %p")));
    let checked_el = || checked.clone().map(|c| sans(12.).flex_none().text_color(t::fg3()).child(c));
    let current = current_version();
    let version = u.version();
    let checking = matches!(u.status, Status::Checking);
    let show_check = !matches!(u.status, Status::Downloading(_) | Status::Ready(_) | Status::ReadyDmg(_));
    let e1 = e.clone();
    let check_btn = sans(12.)
        .id("set-check")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .px(px(14.))
        .py(px(8.))
        .rounded(px(6.))
        .bg(t::sunken())
        .border_1()
        .border_color(t::border())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t::fg2())
        .cursor_pointer()
        .hover(|s| s.text_color(t::fg()))
        .child(if checking { spinner("set-check-spin", "refresh-cw", 14., t::fg2()) } else { icon("refresh-cw", 14., t::fg2()).into_any_element() })
        .child("Check for updates")
        .on_click(move |_, _, cx| e1.update(cx, |this, cx| this.check(true, cx)));

    let body: AnyElement = match &u.status {
        Status::Error(msg) => {
            let e = e.clone();
            status_with_action(
                status_row(icon("triangle-alert", 18., t::warn()).into_any_element(), t::warn(), "Couldn't update Rigel", msg.clone()),
                primary("set-update-retry", "rotate-cw", "Try again").on_click(move |_, _, cx| e.update(cx, |this, cx| this.retry(cx))),
            )
        }
        Status::Ready(staged) => {
            let e = e.clone();
            let detail = if staged.unverified {
                format!("Rigel {version} has been downloaded. This build isn't signed, so you'll be asked to confirm before it installs.")
            } else {
                format!("Rigel {version} has been downloaded.")
            };
            status_with_action(
                status_row(icon("check", 18., t::ok()).into_any_element(), t::ok(), "Update ready to install", detail),
                primary("set-update-install", "rotate-cw", "Restart to update").on_click(move |_, w, cx| AppUpdate::install(&e, w, cx)),
            )
        }
        Status::ReadyDmg(_) => {
            let e = e.clone();
            status_with_action(
                status_row(
                    icon("download", 18., t::ok()).into_any_element(),
                    t::ok(),
                    "Update downloaded",
                    format!("Rigel {version} was downloaded and verified, but Rigel can't write to the folder it's installed in. Open the disk image and drag Rigel to Applications to replace this copy."),
                ),
                primary("set-update-dmg", "download", "Open disk image").on_click(move |_, w, cx| AppUpdate::install(&e, w, cx)),
            )
        }
        Status::Downloading(p) => div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(16.))
            .py(px(16.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(spinner("set-update-spin", "loader-circle", 16., t::accent()))
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(format!("Downloading {version}…")))
                    .child(div().flex_1())
                    .child(mono(12.).text_color(t::accent()).child(format!("{p}%"))),
            )
            .child(bar(None, 6., *p))
            .into_any_element(),
        Status::Available => {
            let plan = u.plan.clone();
            let auto = plan.as_ref().is_some_and(Plan::downloads);
            let notes = u.release.as_ref().map(Release::highlights).unwrap_or_default();
            let mut list = div().flex().flex_col().gap(px(8.));
            for n in &notes {
                list = list.child(div().flex().items_start().gap(px(10.)).child(icon("check", 14., t::ok()).mt(px(2.))).child(sans(13.).flex_1().min_w(px(0.)).text_color(t::fg2()).line_height(px(19.)).child(n.clone())));
            }
            let url = u.release.as_ref().map(|r| r.html_url.clone()).unwrap_or_default();
            let e = e.clone();
            let row = |label: &'static str, value: AnyElement| div().flex().items_center().justify_between().px(px(16.)).py(px(12.)).child(sans(13.).text_color(t::fg3()).child(label)).child(value);
            let badge = div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(4.))
                .rounded_full()
                .bg(t::ok().alpha(0.16))
                .child(div().size(px(6.)).rounded_full().bg(t::ok()))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::ok()).child("Update available"));
            let versions = div()
                .flex()
                .flex_col()
                .rounded(px(6.))
                .bg(t::sunken())
                .border_1()
                .border_color(t::border())
                .child(row("Current version", mono(13.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child(format!("v{current}")).into_any_element()))
                .child(div().h(px(1.)).bg(t::border()))
                .child(row("Latest version", div().flex().items_center().gap(px(10.)).child(mono(13.).font_weight(FontWeight::SEMIBOLD).child(format!("v{version}"))).child(badge).into_any_element()));
            let link = (!url.is_empty()).then(|| {
                div()
                    .id("set-release-notes")
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("Release notes"))
                    .child(icon("arrow-up-right", 14., t::accent()))
                    .on_click(move |_, _, cx| cx.open_url(&url))
            });
            // Say why the button won't update in place (Electron's download-page path).
            let why = match &plan {
                Some(Plan::Page(why)) => Some(format!("{why} The button opens the release page.")),
                Some(Plan::OpenDmg { .. }) => Some("Rigel can't write to the folder it's installed in, so it will download and verify the update, then open the disk image for you to drag into Applications.".to_string()),
                _ => None,
            };
            div()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(versions)
                .when(!notes.is_empty(), |d| d.child(div().flex().flex_col().gap(px(10.)).child(sans(13.).font_weight(FontWeight::SEMIBOLD).child(format!("What's new in v{version}"))).child(list)))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(16.))
                                .child(primary("set-update-now", "download", if auto { "Update now" } else { "Download update" }).on_click(move |_, _, cx| e.update(cx, |this, cx| this.start(cx))))
                                .children(link),
                        )
                        .children(checked_el()),
                )
                .children(why.map(|w| sans(12.).text_color(t::fg3()).child(w)))
                .into_any_element()
        }
        Status::Idle | Status::Checking => {
            let (glyph, tint, title, detail): (AnyElement, _, &str, String) = if checking {
                (spinner("set-check-row-spin", "loader-circle", 18., t::accent()), t::ok(), "Checking for updates…", "Looking for a newer release.".into())
            } else if u.check_failed {
                (icon("triangle-alert", 18., t::warn()).into_any_element(), t::warn(), "Couldn't check for updates", "Try again in a moment, or download from the website.".into())
            } else {
                (icon("check", 18., t::ok()).into_any_element(), t::ok(), "You're up to date", format!("Rigel v{current} is the latest version."))
            };
            status_row(glyph, tint, title, detail).when(!checking, |d| d.children(checked_el())).into_any_element()
        }
    };
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .p(px(20.))
        .rounded(px(8.4))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .child(div().flex().flex_col().gap(px(2.)).child(sans(15.).font_weight(FontWeight::SEMIBOLD).child("Software updates")).child(sans(12.).text_color(t::fg3()).child("Rigel checks for updates automatically every few hours.")))
                .when(show_check, |d| d.child(check_btn)),
        )
        .child(body)
        .into_any_element()
}
