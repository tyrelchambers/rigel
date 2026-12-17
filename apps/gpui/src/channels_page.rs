//! Settings → Channels: port of tabs/ChannelsTab.tsx and its cards
//! (SignalSection, MatrixSection + MatrixConnectModal wizard,
//! WebhookChannelSection for Discord/Slack, NotifyToggle,
//! ChannelDisconnectDialog). The cluster/HTTP side lives in `channels.rs`.
//!
//! Config writes (`assistant-config`, the Matrix token Secret) go straight to
//! the cluster like Electron's Settings do; deploying the Signal bridge creates
//! workloads, so it goes through the confirm sheet as an applyManifest.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, ClipboardItem, Context, Entity, EventEmitter, FontWeight, Image, ImageFormat, MouseButton, Rgba, SharedString, Subscription, Transformation, div, img,
    percentage, prelude::*, px, rgb, rgba,
};

use crate::{
    actions::Action,
    channels::{self as ch, ChannelId, ConfigData, ErrInfo, PollResult, SignalStatus, Snapshot},
    input::{InputEvent, TextInput},
    theme as t,
    ui::{icon, mono, sans},
};

/// The page asks for the confirm sheet (the Signal bridge deploy).
pub type ChannelsEvent = crate::app::PageEvent;

// The wizard's verbatim greys (MatrixWizardParts.tsx).
fn sub() -> Rgba {
    rgb(0x8c8c95)
}
fn label_c() -> Rgba {
    rgb(0x9a9aa2)
}
fn caption() -> Rgba {
    rgb(0x6e6e77)
}
fn step_txt() -> Rgba {
    rgb(0xc9c9cf)
}
fn hairline() -> Rgba {
    t::white_a(0x12)
}

const BRAND_DISCORD: u32 = 0x5865f2;
const BRAND_SLACK: u32 = 0x36c5f0;

#[derive(Clone, Copy, PartialEq)]
enum WizPath {
    A,
    B,
}

#[derive(Clone, Copy, PartialEq)]
enum AuthMode {
    Token,
    Login,
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Where,
    Details,
    FirstContact,
    Connected,
}

struct Wizard {
    view: View,
    selected: Option<WizPath>,
    path: WizPath,
    auth: AuthMode,
    busy: bool,
    error: Option<String>,
    user_id: String,
    room_id: String,
    token: String,
    senders: Vec<String>,
    poll: PollResult,
    sending_test: bool,
    /// Bumped whenever the poll loop should stop.
    poll_gen: u64,
}

impl Wizard {
    fn new() -> Self {
        Wizard {
            view: View::Where,
            selected: None,
            path: WizPath::A,
            auth: AuthMode::Token,
            busy: false,
            error: None,
            user_id: String::new(),
            room_id: String::new(),
            token: String::new(),
            senders: Vec::new(),
            poll: PollResult::default(),
            sending_test: false,
            poll_gen: 0,
        }
    }
}

struct Hook {
    id: ChannelId,
    url: Entity<TextInput>,
    seeded: String,
    error: Option<String>,
    tested: bool,
    testing: bool,
}

pub struct ChannelsPage {
    context: String,
    snap: Option<Snapshot>,
    load_err: Option<String>,
    loading: bool,
    last_render: Instant,
    poller: bool,
    /// In-flight writes, per card ("signal", "matrix", "discord", …) and per
    /// notify toggle ("notify-signal", …).
    pending: Vec<String>,
    // Signal
    sig_error: Option<String>,
    show_manifest: bool,
    linking: bool,
    link_gen: u64,
    qr: Option<Arc<Image>>,
    recipients: Entity<TextInput>,
    recipients_seeded: String,
    sig_tested: bool,
    sig_sending: bool,
    // Discord / Slack
    hooks: Vec<Hook>,
    // Disconnect confirm
    disconnect: Option<ChannelId>,
    disconnect_err: Option<String>,
    // Matrix wizard
    wizard: Option<Wizard>,
    hs: Entity<TextInput>,
    token: Entity<TextInput>,
    user: Entity<TextInput>,
    password: Entity<TextInput>,
    allowed: Entity<TextInput>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ChannelsEvent> for ChannelsPage {}

impl ChannelsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let field = |cx: &mut Context<Self>, ph: &str| cx.new(|cx| TextInput::new(ph.to_string(), cx));
        let recipients = field(cx, "+15551234567, +15559876543");
        let hooks = vec![
            Hook { id: ChannelId::Discord, url: field(cx, "https://…/webhooks/…"), seeded: String::new(), error: None, tested: false, testing: false },
            Hook { id: ChannelId::Slack, url: field(cx, "https://…/services/…"), seeded: String::new(), error: None, tested: false, testing: false },
        ];
        let hs = field(cx, "https://matrix.example.com");
        let token = field(cx, "syt_…");
        let user = field(cx, "@rigel:matrix.example.com");
        let password = cx.new(|cx| {
            let mut i = TextInput::new("", cx);
            i.set_masked(true);
            i
        });
        let allowed = field(cx, "@you:example.com");
        let mut all = vec![recipients.clone(), hs.clone(), token.clone(), user.clone(), password.clone(), allowed.clone()];
        all.extend(hooks.iter().map(|h| h.url.clone()));
        let subs = all
            .iter()
            .map(|e| {
                cx.subscribe(e, |_: &mut Self, _, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Changed) {
                        cx.notify();
                    }
                })
            })
            .collect();
        ChannelsPage {
            context: "\u{0}".into(),
            snap: None,
            load_err: None,
            loading: false,
            last_render: Instant::now(),
            poller: false,
            pending: Vec::new(),
            sig_error: None,
            show_manifest: false,
            linking: false,
            link_gen: 0,
            qr: None,
            recipients,
            recipients_seeded: String::new(),
            sig_tested: false,
            sig_sending: false,
            hooks,
            disconnect: None,
            disconnect_err: None,
            wizard: None,
            hs,
            token,
            user,
            password,
            allowed,
            _subs: subs,
        }
    }

    fn ns(&self) -> String {
        self.snap.as_ref().map(|s| s.namespace.clone()).unwrap_or_else(|| "default".into())
    }

    fn config(&self) -> ConfigData {
        self.snap.as_ref().map(|s| s.config.clone()).unwrap_or_default()
    }

    fn is_pending(&self, k: &str) -> bool {
        self.pending.iter().any(|p| p == k)
    }

    fn set_pending(&mut self, k: &str, on: bool) {
        self.pending.retain(|p| p != k);
        if on {
            self.pending.push(k.to_string());
        }
    }

    // ── loading (useSettings: the live deployments + configmaps watch) ──────

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        let ctx = self.context.clone();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { ch::load_snapshot(&ctx) }).await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match r {
                    Ok(s) => {
                        this.load_err = None;
                        if this.snap.as_ref() != Some(&s) {
                            this.snap = Some(s);
                            this.reseed(cx);
                        }
                    }
                    Err(e) => this.load_err = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-seed the edit buffers when the saved value changes remotely.
    fn reseed(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.snap.clone() else { return };
        let r = s.config.get("signalRecipients").cloned().unwrap_or_default();
        if r != self.recipients_seeded {
            self.recipients.update(cx, |i, cx| i.set_text(r.clone(), cx));
            self.recipients_seeded = r;
        }
        for h in &mut self.hooks {
            let u = s.webhook_url(h.id);
            if u != h.seeded {
                h.url.update(cx, |i, cx| i.set_text(u.clone(), cx));
                h.seeded = u;
            }
        }
    }

    /// Poll every 3s while the tab is on screen, so the bridge's
    /// deploying → starting → ready progression shows up.
    fn ensure_poller(&mut self, cx: &mut Context<Self>) {
        if self.poller {
            return;
        }
        self.poller = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let Ok(()) = this.update(cx, |this, cx| {
                    if this.last_render.elapsed() < Duration::from_secs(5) {
                        this.refresh(cx);
                    }
                }) else {
                    break;
                };
            }
        })
        .detach();
    }

    /// One config write, then a reload. `key` marks the card busy meanwhile.
    fn write(&mut self, key: &str, cx: &mut Context<Self>, job: impl FnOnce(String, String) -> Result<(), String> + Send + 'static, done: impl FnOnce(&mut Self, Result<(), String>) + 'static) {
        let (ctx, ns) = (self.context.clone(), self.ns());
        let key = key.to_string();
        self.set_pending(&key, true);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { job(ctx, ns) }).await;
            let _ = this.update(cx, |this, cx| {
                this.set_pending(&key, false);
                done(this, r);
                this.loading = false;
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn set_notify(&mut self, c: ChannelId, on: bool, cx: &mut Context<Self>) {
        // Show the flip right away, like the Switch does.
        if let Some(s) = self.snap.as_mut() {
            s.config.extend(ch::set_notify_allowlist(&s.config, c, on));
        }
        self.write(&format!("notify-{}", c.id()), cx, move |ctx, ns| ch::set_channel(&ctx, &ns, c, ConfigData::new(), Some(on)), |_, _| {});
    }

    // ── Signal ──────────────────────────────────────────────────────────────

    fn deploy_bridge(&mut self, cx: &mut Context<Self>) {
        self.sig_error = None;
        let ns = self.ns();
        let mut a = Action::new("applyManifest");
        a.label = Some("Deploy the Signal bridge".into());
        a.namespace = Some(ns.clone());
        a.manifest = Some(ch::signal_bridge_manifest(&ns));
        a.notice = Some(format!("Creates the Signal bridge (PVC, Deployment, Service) in {ns}."));
        cx.emit(ChannelsEvent::Confirm(a));
    }

    fn stop_linking(&mut self) {
        self.link_gen += 1;
        self.linking = false;
        self.qr = None;
    }

    fn start_linking(&mut self, cx: &mut Context<Self>) {
        self.sig_error = None;
        self.link_gen += 1;
        let generation = self.link_gen;
        self.linking = true;
        self.qr = None;
        cx.notify();
        let (ctx, ns) = (self.context.clone(), self.ns());
        cx.spawn(async move |this, cx| {
            let (c2, n2) = (ctx.clone(), ns.clone());
            let r = cx.background_spawn(async move { ch::signal_qr(&c2, &n2) }).await;
            let ok = this
                .update(cx, |this, cx| {
                    if this.link_gen != generation {
                        return false;
                    }
                    match r {
                        Ok(png) => {
                            this.qr = Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)));
                            cx.notify();
                            true
                        }
                        Err(e) => {
                            this.sig_error = Some(e);
                            this.stop_linking();
                            cx.notify();
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if !ok {
                return;
            }
            // Poll accounts every 2s; the first non-empty number is the link.
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                if this.update(cx, |this, _| this.link_gen != generation).unwrap_or(true) {
                    return;
                }
                let (c2, n2) = (ctx.clone(), ns.clone());
                let accounts = cx.background_spawn(async move { ch::signal_accounts(&c2, &n2) }).await;
                let Some(number) = accounts.ok().and_then(|a| a.into_iter().find(|s| !s.trim().is_empty())) else { continue };
                let _ = this.update(cx, |this, cx| {
                    if this.link_gen != generation {
                        return;
                    }
                    let recipients = this.config().get("signalRecipients").cloned().unwrap_or_default();
                    this.write("signal", cx, move |ctx, ns| ch::set_signal(&ctx, &ns, &ch::signal_api_url(&ns), &number, &recipients), |this, r| match r {
                        Ok(()) => this.stop_linking(),
                        Err(e) => this.sig_error = Some(e),
                    });
                });
                return;
            }
        })
        .detach();
    }

    fn save_recipients(&mut self, cx: &mut Context<Self>) {
        self.sig_error = None;
        let text = self.recipients.read(cx).text().to_string();
        let number = self.config().get("signalNumber").cloned().unwrap_or_default();
        self.write("signal", cx, move |ctx, ns| ch::set_signal(&ctx, &ns, &ch::signal_api_url(&ns), &number, &text), |this, r| {
            if let Err(e) = r {
                this.sig_error = Some(e);
            }
        });
    }

    fn signal_test(&mut self, cx: &mut Context<Self>) {
        self.sig_error = None;
        self.sig_tested = false;
        if self.linking {
            self.sig_error = Some("Finish linking before sending a test.".into());
            return cx.notify();
        }
        let cfg = self.config();
        let number = cfg.get("signalNumber").cloned().unwrap_or_default();
        if number.trim().is_empty() {
            self.sig_error = Some("No linked sender number — link your phone first.".into());
            return cx.notify();
        }
        let list = ch::parse_recipients(cfg.get("signalRecipients").map(String::as_str).unwrap_or(""));
        if list.is_empty() {
            self.sig_error = Some("Add at least one recipient (then Save) before sending a test.".into());
            return cx.notify();
        }
        self.sig_sending = true;
        cx.notify();
        let (ctx, ns) = (self.context.clone(), self.ns());
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { ch::signal_send_test(&ctx, &ns, &number, &list) }).await;
            let _ = this.update(cx, |this, cx| {
                this.sig_sending = false;
                match r {
                    Ok(()) => this.sig_tested = true,
                    Err(e) => this.sig_error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── Discord / Slack ─────────────────────────────────────────────────────

    fn hook_mut(&mut self, c: ChannelId) -> &mut Hook {
        self.hooks.iter_mut().find(|h| h.id == c).expect("hook")
    }

    fn hook_save(&mut self, c: ChannelId, cx: &mut Context<Self>) {
        let text = self.hook_mut(c).url.read(cx).text().trim().to_string();
        let h = self.hook_mut(c);
        h.error = None;
        h.tested = false;
        if text.is_empty() {
            h.error = Some("Paste a webhook URL first.".into());
            return cx.notify();
        }
        let data = ConfigData::from([(c.config_keys()[0].to_string(), text)]);
        self.write(c.id(), cx, move |ctx, ns| ch::set_channel(&ctx, &ns, c, data, None), move |this, r| {
            if let Err(e) = r {
                this.hook_mut(c).error = Some(e);
            }
        });
    }

    fn hook_test(&mut self, c: ChannelId, cx: &mut Context<Self>) {
        let text = self.hook_mut(c).url.read(cx).text().trim().to_string();
        let h = self.hook_mut(c);
        h.error = None;
        h.tested = false;
        if text.is_empty() {
            h.error = Some("Paste a webhook URL first.".into());
            return cx.notify();
        }
        h.testing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { ch::send_channel_test(c, &text) }).await;
            let _ = this.update(cx, |this, cx| {
                let h = this.hook_mut(c);
                h.testing = false;
                match r {
                    Ok(()) => h.tested = true,
                    Err(e) => h.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── disconnect ──────────────────────────────────────────────────────────

    fn confirm_disconnect(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.disconnect else { return };
        self.disconnect_err = None;
        let key = format!("disconnect-{}", c.id());
        self.write(
            &key,
            cx,
            move |ctx, ns| match c {
                ChannelId::Signal => ch::set_signal(&ctx, &ns, "", "", ""),
                ChannelId::Matrix => ch::set_matrix(&ctx, &ns, "", "", "", "", ""),
                _ => ch::set_channel(&ctx, &ns, c, c.disconnect_updates(), None),
            },
            |this, r| match r {
                Ok(()) => this.disconnect = None,
                Err(e) => this.disconnect_err = Some(e),
            },
        );
    }

    // ── Matrix wizard ───────────────────────────────────────────────────────

    fn open_wizard(&mut self, cx: &mut Context<Self>) {
        let allowed = self.config().get("matrixAllowedSenders").cloned().unwrap_or_default();
        for e in [&self.hs, &self.token, &self.user, &self.password] {
            e.update(cx, |i, cx| i.set_text("", cx));
        }
        self.allowed.update(cx, |i, cx| i.set_text(allowed, cx));
        self.wizard = Some(Wizard::new());
        cx.notify();
    }

    fn close_wizard(&mut self, cx: &mut Context<Self>) {
        self.wizard = None;
        self.password.update(cx, |i, cx| i.set_text("", cx));
        self.token.update(cx, |i, cx| i.set_text("", cx));
        cx.notify();
    }

    fn go_details(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.wizard.as_mut() else { return };
        let Some(sel) = w.selected else { return };
        w.path = sel;
        w.auth = if sel == WizPath::B { AuthMode::Login } else { AuthMode::Token };
        w.view = View::Details;
        let hs = if sel == WizPath::B { "https://matrix.org" } else { "" };
        self.hs.update(cx, |i, cx| i.set_text(hs, cx));
        let (uph, aph) = if sel == WizPath::B { ("rigel-bot", "@you:matrix.org") } else { ("@rigel:matrix.example.com", "@you:example.com") };
        self.user.update(cx, |i, _| i.set_placeholder(uph));
        self.allowed.update(cx, |i, _| i.set_placeholder(aph));
        cx.notify();
    }

    /// token → validate → createRoom → setMatrix; login → login → createRoom → setMatrix.
    fn connect(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.wizard.as_mut() else { return };
        w.error = None;
        w.busy = true;
        let auth = w.auth;
        let hs = self.hs.read(cx).text().to_string();
        let token = self.token.read(cx).text().trim().to_string();
        let user = self.user.read(cx).text().to_string();
        let password = self.password.read(cx).text().to_string();
        let senders = ch::parse_allowed_senders(self.allowed.read(cx).text());
        let (ctx, ns) = (self.context.clone(), self.ns());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let (token, user_id) = match auth {
                        AuthMode::Login => ch::matrix_login(&hs, &user, &password)?,
                        AuthMode::Token => {
                            let id = ch::matrix_validate(&hs, &token)?;
                            (token, id)
                        }
                    };
                    let room = ch::matrix_create_room(&hs, &token, "Rigel", &senders)?;
                    ch::set_matrix(&ctx, &ns, &hs, &user_id, &token, &room, &senders.join(", "))?;
                    Ok::<_, String>((token, user_id, room, senders))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(w) = this.wizard.as_mut() else { return };
                w.busy = false;
                match r {
                    Ok((token, user_id, room, senders)) => {
                        w.token = token;
                        w.user_id = user_id;
                        w.room_id = room;
                        w.senders = senders;
                        w.view = View::FirstContact;
                        this.start_matrix_poll(cx);
                        this.password.update(cx, |i, cx| i.set_text("", cx));
                    }
                    Err(e) => w.error = Some(e),
                }
                this.loading = false;
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Poll the bot room every 3.5s while on the first-contact screen, until
    /// the bot has replied. Monotonic: a stale poll never regresses the tracker.
    fn start_matrix_poll(&mut self, cx: &mut Context<Self>) {
        let hs = self.hs.read(cx).text().to_string();
        let Some(w) = self.wizard.as_mut() else { return };
        w.poll_gen += 1;
        let generation = w.poll_gen;
        let (token, room, bot, senders) = (w.token.clone(), w.room_id.clone(), w.user_id.clone(), w.senders.clone());
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(3500)).await;
                let live = this.update(cx, |this, _| this.wizard.as_ref().is_some_and(|w| w.poll_gen == generation && w.view == View::FirstContact && !w.poll.bot_replied)).unwrap_or(false);
                if !live {
                    return;
                }
                let (h, t, r, b, s) = (hs.clone(), token.clone(), room.clone(), bot.clone(), senders.clone());
                let res = cx.background_spawn(async move { ch::matrix_poll(&h, &t, &r, &b, &s) }).await;
                let _ = this.update(cx, |this, cx| {
                    if let (Some(w), Ok(p)) = (this.wizard.as_mut(), res)
                        && !w.poll.bot_replied
                    {
                        w.poll = p;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn matrix_send_test(&mut self, cx: &mut Context<Self>) {
        let hs = self.hs.read(cx).text().to_string();
        let Some(w) = self.wizard.as_mut() else { return };
        w.sending_test = true;
        let (token, room) = (w.token.clone(), w.room_id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            // Failures surface nothing intrusive; the button just re-enables.
            let _ = cx.background_spawn(async move { ch::matrix_send_test(&hs, &token, &room) }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(w) = this.wizard.as_mut() {
                    w.sending_test = false;
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── rendering ───────────────────────────────────────────────────────────

    /// The tab body plus any open modal (absolute, over the page).
    pub fn render_tab(&mut self, context: &str, cx: &mut Context<Self>) -> (AnyElement, Option<AnyElement>) {
        self.last_render = Instant::now();
        if self.context != context {
            self.context = context.to_string();
            self.snap = None;
            self.stop_linking();
            self.loading = false;
            self.refresh(cx);
        }
        self.ensure_poller(cx);
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(div().flex().flex_col().gap(px(2.)).child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Channels")).child(sans(12.).text_color(t::fg2()).child("How you reach the assistant from your phone.")));
        if self.snap.is_none() {
            let msg = match &self.load_err {
                Some(e) => format!("Couldn't read the cluster: {e}"),
                None => "Reading the assistant config…".into(),
            };
            return (col.child(sans(12.).text_color(if self.load_err.is_some() { t::bad() } else { t::fg3() }).child(msg)).into_any_element(), None);
        }
        col = col.child(self.render_signal(cx)).child(self.render_matrix(cx));
        for c in [ChannelId::Discord, ChannelId::Slack] {
            col = col.child(self.render_hook(c, cx));
        }
        let modal = if self.wizard.is_some() {
            Some(self.render_wizard(cx))
        } else if self.disconnect.is_some() {
            Some(self.render_disconnect(cx))
        } else {
            None
        };
        (col.into_any_element(), modal)
    }

    fn notify_toggle(&self, c: ChannelId, cx: &mut Context<Self>) -> AnyElement {
        let on = self.snap.as_ref().is_some_and(|s| ch::notify_enabled_channels(&s.config).contains(&c));
        let busy = self.is_pending(&format!("notify-{}", c.id()));
        div()
            .id(SharedString::from(format!("notify-{}", c.id())))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(sans(12.).text_color(t::fg2()).child("Notifications"))
            .child(switch(on, busy))
            .when(!busy, |d| d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.set_notify(c, !on, cx))))
            .into_any_element()
    }

    fn disconnect_link(&self, c: ChannelId, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.is_pending(c.id()) || self.is_pending(&format!("disconnect-{}", c.id()));
        div()
            .id(SharedString::from(format!("disc-{}", c.id())))
            .flex()
            .items_center()
            .gap(px(7.))
            .when(busy, |d| d.opacity(0.5))
            .when(!busy, |d| d.cursor_pointer().hover(|s| s.opacity(0.8)))
            .child(icon("unplug", 14., t::bad()))
            .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::bad()).child("Disconnect"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.disconnect_err = None;
                this.disconnect = Some(c);
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_signal(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.snap.clone().unwrap_or_default();
        let status = SignalStatus::derive(s.bridge_ready, ch::has_saved_number(&s.config), false);
        let dot = match status.color() {
            "amber" => t::warn(),
            "blue" => t::accent(),
            "green" => t::ok(),
            _ => t::fg3(),
        };
        let busy = matches!(status, SignalStatus::Deploying | SignalStatus::Starting);
        let action: Option<AnyElement> = match status {
            SignalStatus::NotDeployed => Some(btn_primary("sig-deploy", "Deploy bridge", false).on_click(cx.listener(|this, _, _, cx| this.deploy_bridge(cx))).into_any_element()),
            SignalStatus::Ready if !self.linking => Some(btn_primary("sig-link", "Link phone", false).on_click(cx.listener(|this, _, _, cx| this.start_linking(cx))).into_any_element()),
            SignalStatus::Linked => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(self.notify_toggle(ChannelId::Signal, cx))
                    .child(btn_muted("sig-relink", "Re-link", self.linking).when(!self.linking, |b| b.on_click(cx.listener(|this, _, _, cx| this.start_linking(cx)))))
                    .child(self.disconnect_link(ChannelId::Signal, cx))
                    .into_any_element(),
            ),
            _ => None,
        };
        let mut card = card().child(card_header(icon("message-circle", 16., t::accent()), t::accent_dim(), "Signal", dot, status.label(), false, busy, action));
        if let Some(e) = &self.sig_error {
            card = card.child(error_banner(e));
        }
        if status == SignalStatus::NotDeployed {
            let open = self.show_manifest;
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        sans(12.)
                            .id("sig-manifest")
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_color(t::fg2())
                            .cursor_pointer()
                            .hover(|s| s.text_color(t::fg()))
                            .child(icon(if open { "chevron-down" } else { "chevron-right" }, 12., t::fg2()))
                            .child("Show manifest")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_manifest = !this.show_manifest;
                                cx.notify();
                            })),
                    )
                    .when(open, |d| {
                        d.child(
                            div()
                                .id("sig-manifest-pre")
                                .max_h(px(288.))
                                .overflow_y_scroll()
                                .rounded(px(4.8))
                                .bg(t::sunken())
                                .p(px(8.))
                                .child(mono(11.).text_color(t::fg()).whitespace_nowrap().children(ch::signal_bridge_manifest(&s.namespace).lines().map(|l| div().child(if l.is_empty() { " ".to_string() } else { l.to_string() })))),
                        )
                    }),
            );
        }
        if busy {
            card = card.child(sans(12.).text_color(t::fg2()).child(if status == SignalStatus::Deploying { "Applying manifest…" } else { "Waiting for the bridge pod to start…" }));
        }
        if self.linking {
            let mut p = div().flex().flex_col().gap(px(8.));
            p = match &self.qr {
                Some(q) => p
                    .child(div().size(px(192.)).rounded(px(4.8)).border_1().border_color(t::border()).bg(rgb(0xffffff)).p(px(4.)).child(img(q.clone()).size_full()))
                    .child(sans(12.).text_color(t::fg2()).child("Scan in Signal → Settings → Linked devices → Link new device. Waiting for the link…")),
                None => p.child(div().flex().items_center().gap(px(8.)).child(spinner("sig-qr-spin", 14., t::fg2())).child(sans(12.).text_color(t::fg2()).child("Opening link channel…"))),
            };
            p = p.child(div().flex().child(btn_muted("sig-cancel-link", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
                this.stop_linking();
                cx.notify();
            }))));
            card = card.child(p);
        }
        if status == SignalStatus::Linked && !self.linking {
            let saved = s.config.get("signalRecipients").cloned().unwrap_or_default();
            let dirty = self.recipients.read(cx).text() != saved;
            let pend = self.is_pending("signal");
            card = card.child(divider()).child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(div().flex().flex_col().gap(px(4.)).child(sans(10.).text_color(t::fg3()).child("SENDER")).child(mono(12.).text_color(t::fg()).child(s.config.get("signalNumber").cloned().unwrap_or_default())))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(sans(12.).text_color(t::fg2()).child("Recipients (comma-separated). Empty sends to yourself."))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(input_box(&self.recipients, false, cx).flex_1())
                                    .child(btn_outline("sig-rcpt-cancel", "Cancel", pend || !dirty).when(!pend && dirty, |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            let v = this.recipients_seeded.clone();
                                            this.recipients.update(cx, |i, cx| i.set_text(v, cx));
                                        }))
                                    }))
                                    .child(btn_primary("sig-rcpt-save", "Save", pend).when(!pend, |b| b.on_click(cx.listener(|this, _, _, cx| this.save_recipients(cx))))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(btn_muted("sig-test", if self.sig_sending { "Sending…" } else { "Send test notification" }, self.sig_sending).when(!self.sig_sending, |b| b.on_click(cx.listener(|this, _, _, cx| this.signal_test(cx)))))
                            .when(self.sig_tested, |d| d.child(sent_badge("Sent."))),
                    ),
            );
        }
        card.into_any_element()
    }

    fn render_matrix(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.snap.clone().unwrap_or_default();
        let tile = icon("message-square", 16., t::accent());
        if ch::matrix_connected(&s.config) {
            let g = |k: &str| s.config.get(k).cloned().unwrap_or_default();
            let senders = ch::parse_allowed_senders(&g("matrixAllowedSenders")).join(", ");
            let hs = g("matrixHomeserverUrl");
            let rows = [
                ("HOMESERVER", if ch::strip_scheme(&hs).is_empty() { "—".to_string() } else { ch::strip_scheme(&hs).to_string() }),
                ("BOT", if g("matrixUserId").is_empty() { "—".into() } else { g("matrixUserId") }),
                ("ALLOWED SENDERS", if senders.is_empty() { "(bot only)".into() } else { senders }),
            ];
            let mut grid = div().grid().grid_cols(3).gap(px(32.));
            for (k, v) in rows {
                grid = grid.child(div().flex().flex_col().gap(px(4.)).min_w(px(0.)).child(mono(10.).text_color(t::fg3()).child(k)).child(mono(12.).text_color(t::fg()).child(v)));
            }
            let action = div().flex().items_center().gap(px(16.)).child(self.notify_toggle(ChannelId::Matrix, cx)).child(self.disconnect_link(ChannelId::Matrix, cx)).into_any_element();
            return card().child(card_header(tile, t::accent_dim(), "Matrix", t::ok(), "Connected", false, false, Some(action))).child(divider()).child(grid).into_any_element();
        }
        let action = btn_primary("mx-connect", "Connect", false).on_click(cx.listener(|this, _, _, cx| this.open_wizard(cx))).into_any_element();
        card()
            .child(card_header(tile, t::accent_dim(), "Matrix", t::fg3(), "Not connected", false, false, Some(action)))
            .child(sans(12.).text_color(t::fg2()).line_height(px(17.4)).child("Message Rigel from Element. Runs alongside Signal."))
            .into_any_element()
    }

    fn render_hook(&mut self, c: ChannelId, cx: &mut Context<Self>) -> AnyElement {
        let s = self.snap.clone().unwrap_or_default();
        let connected = c.is_configured(&s.config);
        let brand = if c == ChannelId::Discord { BRAND_DISCORD } else { BRAND_SLACK };
        let glyph = if c == ChannelId::Discord { "brand-discord" } else { "brand-slack" };
        let pend = self.is_pending(c.id());
        let label = c.label();
        let h = self.hooks.iter().find(|h| h.id == c).expect("hook");
        let (url, saved, err, tested, testing) = (h.url.clone(), h.seeded.clone(), h.error.clone(), h.tested, h.testing);
        let dirty = url.read(cx).text() != saved;
        let action = div()
            .flex()
            .items_center()
            .gap(px(16.))
            .child(self.notify_toggle(c, cx))
            .when(connected, |d| d.child(self.disconnect_link(c, cx)))
            .into_any_element();
        let mut card = card().child(card_header(icon(glyph, 18., rgb(brand)), rgba((brand << 8) | 0x29), label, if connected { t::ok() } else { t::fg3() }, if connected { "Connected" } else { "Not connected" }, false, false, Some(action)));
        if !connected {
            card = card.child(sans(12.).text_color(t::fg2()).line_height(px(17.4)).child(format!("Paste an incoming webhook URL to send {label} alerts and remediation notifications.")));
        }
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(input_box(&url, false, cx).flex_1().min_w(px(200.)))
            .child(btn_outline(SharedString::from(format!("{}-cancel", c.id())), "Cancel", pend || !dirty).when(!pend && dirty, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    let h = this.hook_mut(c);
                    let (u, v) = (h.url.clone(), h.seeded.clone());
                    h.error = None;
                    h.tested = false;
                    u.update(cx, |i, cx| i.set_text(v, cx));
                }))
            }))
            .child(btn_primary(SharedString::from(format!("{}-save", c.id())), if connected { "Save" } else { "Connect" }, pend).when(!pend, |b| b.on_click(cx.listener(move |this, _, _, cx| this.hook_save(c, cx)))));
        if connected {
            row = row.child(btn_muted(SharedString::from(format!("{}-test", c.id())), if testing { "Sending…" } else { "Send test" }, testing).when(!testing, |b| b.on_click(cx.listener(move |this, _, _, cx| this.hook_test(c, cx)))));
        }
        if tested {
            row = row.child(sent_badge("Sent"));
        }
        card = card.child(divider()).child(div().flex().flex_col().gap(px(6.)).child(mono(10.).text_color(t::fg3()).child("WEBHOOK URL")).child(row).children(err.map(|e| error_banner(&e))));
        card.into_any_element()
    }

    fn render_disconnect(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = self.disconnect.unwrap_or(ChannelId::Discord);
        let label = c.label();
        let pend = self.is_pending(&format!("disconnect-{}", c.id()));
        let desc = match c {
            ChannelId::Signal => "This removes the linked phone number and recipients from Rigel's config. Notifications stop immediately. The signal-cli-rest bridge stays deployed, so you can re-link anytime.".to_string(),
            ChannelId::Matrix => "This clears the homeserver, bot user, and allowed senders from Rigel's config. Notifications stop immediately. You can reconnect anytime.".to_string(),
            _ => format!("This removes the {label} webhook from Rigel's config. Notifications stop immediately. You can reconnect anytime."),
        };
        let close = cx.listener(|this, _, _, cx| {
            if !this.pending.iter().any(|p| p.starts_with("disconnect-")) {
                this.disconnect = None;
            }
            cx.notify();
        });
        let content = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .px(px(18.))
                    .py(px(14.))
                    .border_b_1()
                    .border_color(hairline())
                    .child(sans(16.).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(format!("Disconnect {label}")))
                    .child(close_x("disc-close", 28., 16., t::fg3()).on_click(close)),
            )
            .child(
                div()
                    .px(px(24.))
                    .pt(px(24.))
                    .pb(px(28.))
                    .child(sans(14.).text_color(t::fg2()).line_height(px(22.75)).child(desc))
                    .children(self.disconnect_err.clone().map(|e| error_banner(&e).mt(px(12.)))),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(24.))
                    .py(px(16.))
                    .border_t_1()
                    .border_color(hairline())
                    .child(btn_outline("disc-cancel", "Cancel", pend).h(px(32.)).when(!pend, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.disconnect = None;
                            cx.notify();
                        }))
                    }))
                    .child(
                        button_base("disc-confirm", pend)
                            .h(px(32.))
                            .bg(crate::theme::bad_a(0x1a))
                            .border_color(crate::theme::bad_a(0x40))
                            .text_color(t::bad())
                            .text_size(px(14.))
                            .when(!pend, |b| b.hover(|s| s.bg(crate::theme::bad_a(0x33))).on_click(cx.listener(|this, _, _, cx| this.confirm_disconnect(cx))))
                            .child(icon("unplug", 14., t::bad()))
                            .child(if pend { "Disconnecting…" } else { "Disconnect" }),
                    ),
            );
        modal_frame("disc", 448., content, cx)
    }

    fn render_wizard(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let w = self.wizard.as_ref().expect("wizard");
        let (view, busy, error) = (w.view, w.busy, w.error.clone());
        let hs_text = self.hs.read(cx).text().to_string();
        if let Some(e) = error {
            let info = ch::classify_error(&e, &hs_text);
            return self.wizard_error(info, busy, cx);
        }
        if busy && view == View::Details {
            let body = wiz_body(18.).child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(16.))
                    .py(px(40.))
                    .child(spinner("mx-connecting", 28., t::accent()))
                    .child(div().flex().flex_col().items_center().gap(px(4.)).child(sans(14.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child("Connecting…")).child(mono(12.).text_color(sub()).child(hs_text))),
            );
            return self.wizard_shell("Set up Matrix", "message-square", Tone::Neutral, Some(2. / 3.), Some(2), body, None, cx);
        }
        match view {
            View::Where => self.wizard_where(cx),
            View::Details => self.wizard_details(cx),
            View::FirstContact => self.wizard_first_contact(cx),
            View::Connected => self.wizard_connected(cx),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn wizard_shell(&mut self, title: &str, ic: &'static str, tone: Tone, progress: Option<f32>, step: Option<u8>, body: gpui::Div, footer: Option<gpui::Div>, cx: &mut Context<Self>) -> AnyElement {
        let (tbg, tfg) = tone.colors();
        let mut content = div().flex().flex_col().max_h(px(780.));
        if let Some(p) = progress {
            content = content.child(div().h(px(3.)).w_full().flex_none().bg(t::white_a(0x0a)).child(div().h_full().w(gpui::relative(p)).bg(t::accent())));
        }
        let mut titles = div().flex().flex_col().gap(px(5.)).child(sans(18.).font_weight(FontWeight::BOLD).text_color(t::fg()).line_height(px(19.8)).child(title.to_string()));
        if let Some(s) = step {
            let mut bars = div().flex().items_center().gap(px(6.));
            for i in 0..3u8 {
                bars = bars.child(div().h(px(4.)).w(px(22.)).rounded(px(2.)).bg(if i < s { t::accent() } else { t::white_a(0x1f) }));
            }
            titles = titles.child(div().flex().items_center().gap(px(12.)).child(bars).child(mono(10.).text_color(caption()).child(if s == 1 { "Step 1".to_string() } else { format!("Step {s} of 3") })));
        }
        content = content
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px(px(22.))
                    .py(px(16.))
                    .border_b_1()
                    .border_color(hairline())
                    .child(div().flex().items_center().gap(px(12.)).child(div().size(px(32.)).rounded(px(8.4)).flex().items_center().justify_center().bg(tbg).child(icon(ic, 17., tfg))).child(titles))
                    .child(close_x("wiz-close", 32., 18., sub()).on_click(cx.listener(|this, _, _, cx| this.close_wizard(cx)))),
            )
            .child(div().id("wiz-body").flex_1().min_h(px(0.)).overflow_y_scroll().child(body))
            .children(footer);
        modal_frame("wiz", 540., content, cx)
    }

    fn wizard_error(&mut self, info: ErrInfo, busy: bool, cx: &mut Context<Self>) -> AnyElement {
        let body = wiz_body(13.)
            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child(info.lead))
            .child(sans(12.).text_color(sub()).line_height(px(18.)).child(info.cause.clone()))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .rounded(px(8.4))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(hairline())
                    .px(px(12.))
                    .py(px(10.))
                    .child(icon("terminal", 13., caption()).mt(px(2.)))
                    .child(mono(11.).flex_1().min_w(px(0.)).text_color(rgb(0xb6b6be)).line_height(px(15.4)).child(info.detail.clone())),
            );
        let footer = wiz_footer(
            back_btn("wiz-err-back", "Back", Some("chevron-left"), false).on_click(cx.listener(|this, _, _, cx| {
                if let Some(w) = this.wizard.as_mut() {
                    w.error = None;
                }
                cx.notify();
            })),
            primary_btn("wiz-retry", "Retry", "refresh-cw", false, busy).when(!busy, |b| b.on_click(cx.listener(|this, _, _, cx| this.connect(cx)))),
        );
        self.wizard_shell(info.title, info.icon, Tone::Red, None, None, body, Some(footer), cx)
    }

    fn wizard_where(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let sel = self.wizard.as_ref().and_then(|w| w.selected);
        let opt = |this: &Self, id: &'static str, tone: Tone, tag: &'static str, title: &'static str, desc: &'static str, ic: &'static str, path: Option<WizPath>, cx: &mut Context<Self>| {
            let selected = path.is_some() && sel == path;
            let disabled = path.is_none();
            let (tint, fg) = tone.colors();
            let _ = this;
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(14.))
                .w_full()
                .p(px(16.))
                .rounded(px(13.2))
                .bg(crate::theme::raised())
                .border_1()
                .border_color(if selected { t::accent() } else { t::white_a(0x14) })
                .when(selected, |d| d.border_2().p(px(15.)))
                .when(disabled, |d| d.opacity(0.55))
                .when(!disabled, |d| d.cursor_pointer().hover(|s| s.bg(rgb(0x1e1e21))))
                .child(div().size(px(40.)).flex_none().rounded(px(10.8)).flex().items_center().justify_center().bg(tint).child(icon(ic, 20., fg)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .gap(px(6.))
                        .child(div().flex().child(mono(10.).px(px(8.)).py(px(3.)).rounded_full().bg(tint).text_color(fg).child(tag)))
                        .child(sans(16.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child(title))
                        .child(sans(12.).text_color(sub()).line_height(px(16.8)).child(desc))
                        .when(disabled, |d| d.child(mono(10.).text_color(caption()).child("Coming soon"))),
                )
                .child(icon("chevron-right", 18., caption()))
                .when_some(path, |d, p| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(w) = this.wizard.as_mut() {
                            w.selected = Some(p);
                        }
                        cx.notify();
                    }))
                })
        };
        let body = wiz_body(18.).child(intro("Where should Rigel's Matrix live?", "Rigel dials out to a Matrix homeserver as the @rigel bot, and you message it from Element. Pick where that homeserver runs.")).child(
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(opt(self, "wiz-opt-a", Tone::Green, "MOST PRIVATE", "I already have a homeserver", "Point Rigel at a Synapse or Dendrite you already run.", "server", Some(WizPath::A), cx))
                .child(opt(self, "wiz-opt-b", Tone::Accent, "EASIEST", "Use a public homeserver (matrix.org)", "Connect through shared infrastructure. Up and running in a minute.", "globe", Some(WizPath::B), cx))
                .child(opt(self, "wiz-opt-c", Tone::Amber, "ADVANCED", "Install Matrix in my cluster", "Rigel deploys Synapse into your cluster and wires up the bot.", "boxes", None, cx)),
        );
        let footer = wiz_footer(
            back_btn("wiz-cancel", "Cancel", None, false).on_click(cx.listener(|this, _, _, cx| this.close_wizard(cx))),
            primary_btn("wiz-continue-1", "Continue", "arrow-right", sel.is_none(), false).when(sel.is_some(), |b| b.on_click(cx.listener(|this, _, _, cx| this.go_details(cx)))),
        );
        self.wizard_shell("Set up Matrix", "message-square", Tone::Neutral, Some(1. / 3.), Some(1), body, Some(footer), cx)
    }

    fn wizard_details(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let w = self.wizard.as_ref().expect("wizard");
        let (public, auth, busy) = (w.path == WizPath::B, w.auth, w.busy);
        let empty = ch::parse_allowed_senders(self.allowed.read(cx).text()).is_empty();
        let mut body = wiz_body(18.).child(if public {
            intro("Use a public homeserver", "Quickest way to try Rigel over Matrix. You'll create a bot account on a shared server.")
        } else {
            intro("Connect your homeserver", "Rigel signs in as @rigel and only answers people you explicitly allow.")
        });
        body = body.child(wiz_input(if public { "Homeserver" } else { "Homeserver URL" }, &self.hs, true, None, None));
        if !public {
            let seg = |id: &'static str, label: &'static str, ic: &'static str, mode: AuthMode, cx: &mut Context<Self>| {
                let active = auth == mode;
                sans(12.)
                    .id(id)
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .bg(if active { t::white_a(0x12) } else { t::transparent() })
                    .text_color(if active { t::fg() } else { sub() })
                    .child(icon(ic, 14., if active { t::fg() } else { sub() }))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(w) = this.wizard.as_mut() {
                            w.auth = mode;
                        }
                        cx.notify();
                    }))
            };
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(label_c()).child("Bot sign-in"))
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .gap(px(4.))
                            .p(px(3.))
                            .rounded(px(8.4))
                            .bg(t::sunken())
                            .border_1()
                            .border_color(hairline())
                            .child(seg("wiz-auth-token", "Paste access token", "key-round", AuthMode::Token, cx))
                            .child(seg("wiz-auth-login", "Log in", "log-in", AuthMode::Login, cx)),
                    )
                    .child(sans(11.).text_color(caption()).line_height(px(15.4)).child(if auth == AuthMode::Token {
                        "Use a token you already created — best for SSO accounts or a scoped, dedicated bot token. Rigel never sees your password."
                    } else {
                        "Rigel signs in with these once, stores the access token, and forgets the password."
                    })),
            );
        }
        if public || auth == AuthMode::Login {
            body = body.child(wiz_input("Bot username", &self.user, true, None, None)).child(wiz_input(if public { "Bot password" } else { "Password" }, &self.password, false, (!public).then_some("lock"), None));
        } else {
            body = body.child(wiz_input("Access token", &self.token, true, Some("key-round"), None));
        }
        body = body.child(wiz_input("Allowed senders", &self.allowed, true, Some("plus"), Some("Only these Matrix IDs can command Rigel.")));
        if public {
            body = body.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(11.))
                    .rounded(px(10.8))
                    .bg(crate::theme::warn_a(0x14))
                    .border_1()
                    .border_color(crate::theme::warn_a(0x30))
                    .p(px(13.))
                    .child(icon("shield-alert", 18., t::warn()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .gap(px(3.))
                            .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(rgb(0xf4c77a)).child("This server isn't yours"))
                            .child(sans(12.).text_color(rgb(0xc9a56a)).line_height(px(17.4)).child("On a homeserver you don't run, your cluster chatter isn't private to you. Use your own or an in-cluster homeserver for sensitive clusters.")),
                    ),
            );
        }
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon("book-open", 13., caption()))
                .child(sans(11.).text_color(label_c()).child("New to access tokens?"))
                .child(sans(11.).id("wiz-guide").text_color(t::accent()).cursor_pointer().hover(|s| s.underline()).child("Read the guide").on_click(|_, _, cx| cx.open_url("https://matrix.org/docs/"))),
        );
        let footer = wiz_footer(
            back_btn("wiz-back-2", "Back", Some("chevron-left"), false).on_click(cx.listener(|this, _, _, cx| {
                if let Some(w) = this.wizard.as_mut() {
                    w.view = View::Where;
                }
                cx.notify();
            })),
            primary_btn("wiz-continue-2", "Continue", "arrow-right", empty, busy).when(!empty && !busy, |b| b.on_click(cx.listener(|this, _, _, cx| this.connect(cx)))),
        );
        self.wizard_shell("Set up Matrix", "message-square", Tone::Neutral, Some(2. / 3.), Some(2), body, Some(footer), cx)
    }

    fn bot_handle(&self) -> String {
        self.wizard.as_ref().map(|w| w.user_id.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| "@rigel:example.com".into())
    }

    fn test_button(&self, id: &'static str, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let sending = self.wizard.as_ref().is_some_and(|w| w.sending_test);
        div()
            .id(id)
            .flex()
            .w_full()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .py(px(11.))
            .rounded(px(8.4))
            .bg(t::white_a(0x08))
            .border_1()
            .border_color(t::white_a(0x1a))
            .when(sending, |d| d.opacity(0.6))
            .when(!sending, |d| d.cursor_pointer().hover(|s| s.bg(t::white_a(0x14))).on_click(cx.listener(|this, _, _, cx| this.matrix_send_test(cx))))
            .child(if sending { spinner("wiz-test-spin", 15., step_txt()) } else { icon("send", 15., step_txt()).into_any_element() })
            .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child("Send a test message from Rigel"))
    }

    fn wizard_first_contact(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let poll = self.wizard.as_ref().map(|w| w.poll).unwrap_or_default();
        let handle = self.bot_handle();
        let h2 = handle.clone();
        let mut steps = div().flex().flex_col().gap(px(11.));
        for (i, s) in ["Open Element on your phone", "Start a new chat with @rigel", "Send \"status\" — Rigel replies right in the room"].iter().enumerate() {
            steps = steps.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .child(mono(11.).size(px(22.)).flex_none().rounded_full().flex().items_center().justify_center().bg(t::white_a(0x0f)).text_color(step_txt()).child(format!("{}", i + 1)))
                    .child(sans(12.).text_color(step_txt()).child(*s)),
            );
        }
        let st = |done: bool, active: bool| if done { Track::Done } else if active { Track::Active } else { Track::Pending };
        let tracker = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .rounded(px(10.8))
            .bg(rgb(0x17181b))
            .border_1()
            .border_color(hairline())
            .px(px(16.))
            .py(px(8.))
            .child(tracker_row("tr-1", st(poll.user_messaged, true), "Waiting for your message", "Listening in the matrix room", (!poll.user_messaged).then(|| mono(11.).text_color(t::accent()).child("Live").into_any_element())))
            .child(tracker_row("tr-2", st(poll.bot_replied, poll.user_messaged), "Message received", "Rigel sees your text", None))
            .child(tracker_row("tr-3", st(poll.bot_replied, false), "Rigel replied", "Reply delivered to Element", None));
        let body = wiz_body(18.)
            .child(intro("Say hello to Rigel", "Open Element, start a chat with the bot, and send any message to confirm the channel works."))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded(px(10.8))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(hairline())
                    .px(px(14.))
                    .py(px(12.))
                    .child(div().flex().flex_col().gap(px(5.)).child(mono(10.).text_color(caption()).child("MESSAGE THIS BOT")).child(mono(14.).text_color(t::fg()).child(handle)))
                    .child(
                        div()
                            .id("wiz-copy")
                            .size(px(30.))
                            .rounded(px(8.4))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(t::white_a(0x0d))
                            .cursor_pointer()
                            .hover(|s| s.bg(t::white_a(0x14)))
                            .child(icon("copy", 15., sub()))
                            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(h2.clone()))),
                    ),
            )
            .child(steps)
            .child(tracker)
            .child(self.test_button("wiz-test", cx));
        let footer = wiz_footer(
            back_btn("wiz-back-3", "Back", Some("chevron-left"), false).on_click(cx.listener(|this, _, _, cx| {
                if let Some(w) = this.wizard.as_mut() {
                    w.view = View::Details;
                }
                cx.notify();
            })),
            primary_btn("wiz-finish", "Finish", "check", false, false).on_click(cx.listener(|this, _, _, cx| {
                if let Some(w) = this.wizard.as_mut() {
                    w.view = View::Connected;
                }
                cx.notify();
            })),
        );
        self.wizard_shell("Set up Matrix", "message-square", Tone::Neutral, Some(1.), Some(3), body, Some(footer), cx)
    }

    fn wizard_connected(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let hs = self.hs.read(cx).text().to_string();
        let senders = ch::parse_allowed_senders(self.allowed.read(cx).text()).join(", ");
        let rows = [
            ("Homeserver", if ch::strip_scheme(&hs).is_empty() { "matrix.example.com".to_string() } else { ch::strip_scheme(&hs).to_string() }),
            ("Bot", self.bot_handle()),
            ("Allowed senders", if senders.is_empty() { "@you:example.com".into() } else { senders }),
        ];
        let mut table = div().flex().flex_col().rounded(px(10.8)).bg(rgb(0x17181b)).border_1().border_color(hairline()).px(px(16.)).py(px(4.));
        for (i, (k, v)) in rows.into_iter().enumerate() {
            if i > 0 {
                table = table.child(div().h(px(1.)).bg(t::white_a(0x0d)));
            }
            table = table.child(div().flex().items_center().justify_between().gap(px(16.)).py(px(12.)).child(sans(12.).text_color(sub()).child(k)).child(mono(12.).text_color(t::fg()).child(v)));
        }
        table = table.child(div().h(px(1.)).bg(t::white_a(0x0d))).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .py(px(12.))
                .child(div().flex().flex_col().gap(px(2.)).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child("Channel")).child(sans(11.).text_color(sub()).child("Enabled and listening")))
                .child(div().w(px(40.)).h(px(24.)).p(px(3.)).rounded_full().flex().justify_end().bg(t::ok()).child(div().size(px(18.)).rounded_full().bg(rgb(0xffffff)))),
        );
        let body = wiz_body(16.)
            .child(sans(12.).text_color(sub()).line_height(px(18.)).child("Rigel is reachable over Matrix. Message the bot from Element any time to query or act on your cluster."))
            .child(table)
            .child(div().flex().items_center().gap(px(10.)).child(icon("message-square", 15., t::accent())).child(sans(12.).text_color(step_txt()).child("Message @rigel from Element to query your cluster.")));
        let sending = self.wizard.as_ref().is_some_and(|w| w.sending_test);
        let footer = wiz_footer(
            back_btn("wiz-send-test", "Send a test", Some(if sending { "loader-circle" } else { "send" }), sending).when(!sending, |b| b.on_click(cx.listener(|this, _, _, cx| this.matrix_send_test(cx)))),
            primary_btn("wiz-done", "Done", "check", false, false).on_click(cx.listener(|this, _, _, cx| this.close_wizard(cx))),
        );
        self.wizard_shell("Matrix connected", "circle-check", Tone::Green, None, None, body, Some(footer), cx)
    }
}

// ── pieces (ChannelCard.tsx, button.tsx, switch.tsx, MatrixWizardParts.tsx) ──

#[derive(Clone, Copy)]
enum Tone {
    Neutral,
    Green,
    Red,
    Accent,
    Amber,
}

impl Tone {
    /// (tile background, foreground)
    fn colors(self) -> (Rgba, Rgba) {
        match self {
            Tone::Neutral => (t::white_a(0x12), t::fg()),
            Tone::Green => (crate::theme::ok_a(0x1f), t::ok()),
            Tone::Red => (crate::theme::bad_a(0x1f), t::bad()),
            Tone::Accent => (t::accent_dim(), t::accent()),
            Tone::Amber => (crate::theme::warn_a(0x1f), t::warn()),
        }
    }
}

fn card() -> gpui::Div {
    div().flex().flex_col().gap(px(16.)).p(px(18.)).rounded(px(13.2)).bg(t::elevated()).border_1().border_color(t::border())
}

#[allow(clippy::too_many_arguments)]
fn card_header(tile: impl IntoElement, tile_bg: Rgba, title: &str, dot: Rgba, status: &str, destructive: bool, busy: bool, action: Option<AnyElement>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().size(px(36.)).flex_none().rounded(px(8.4)).flex().items_center().justify_center().bg(tile_bg).child(tile))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(sans(14.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child(title.to_string()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .child(div().size(px(6.)).rounded_full().bg(dot))
                                .child(sans(12.).text_color(if destructive { t::bad() } else { t::fg2() }).child(status.to_string()))
                                .when(busy, |d| d.child(spinner(SharedString::from(format!("hdr-spin-{title}")), 12., t::fg2()))),
                        ),
                ),
        )
        .children(action)
}

fn divider() -> gpui::Div {
    div().h(px(1.)).w_full().bg(t::border())
}

fn spinner(id: impl Into<gpui::ElementId>, size: f32, color: Rgba) -> AnyElement {
    icon("loader-circle", size, color)
        .with_animation(id.into(), Animation::new(Duration::from_millis(900)).repeat(), |s, d| s.with_transformation(Transformation::rotate(percentage(d))))
        .into_any_element()
}

fn switch(on: bool, disabled: bool) -> gpui::Div {
    div()
        .w(px(36.))
        .h(px(20.))
        .p(px(2.))
        .rounded_full()
        .flex()
        .items_center()
        .when(on, |d| d.justify_end())
        .bg(if on { t::accent() } else { t::white_a(0x26) })
        .when(disabled, |d| d.opacity(0.5))
        .child(div().size(px(16.)).rounded_full().bg(rgb(0xffffff)))
}

fn button_base(id: impl Into<gpui::ElementId>, disabled: bool) -> gpui::Stateful<gpui::Div> {
    sans(12.8)
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(4.))
        .h(px(28.))
        .px(px(10.))
        .rounded(px(4.8))
        .border_1()
        .border_color(t::transparent())
        .font_weight(FontWeight::SEMIBOLD)
        .when(disabled, |d| d.opacity(0.45))
        .when(!disabled, |d| d.cursor_pointer())
}

fn btn_primary(id: impl Into<gpui::ElementId>, label: &str, disabled: bool) -> gpui::Stateful<gpui::Div> {
    button_base(id, disabled).bg(t::accent()).text_color(t::inverse()).when(!disabled, |d| d.hover(|s| s.bg(crate::theme::accent_a(0xe6)))).child(label.to_string())
}

fn btn_outline(id: impl Into<gpui::ElementId>, label: &str, disabled: bool) -> gpui::Stateful<gpui::Div> {
    button_base(id, disabled).border_color(t::border()).text_color(t::fg2()).when(!disabled, |d| d.hover(|s| s.bg(t::white_a(0x0a)).text_color(t::fg()))).child(label.to_string())
}

fn btn_muted(id: impl Into<gpui::ElementId>, label: &str, disabled: bool) -> gpui::Stateful<gpui::Div> {
    button_base(id, disabled).border_color(t::border_strong()).bg(t::white_a(0x0d)).text_color(t::fg()).when(!disabled, |d| d.hover(|s| s.bg(t::white_a(0x1a)))).child(label.to_string())
}

fn sent_badge(text: &str) -> gpui::Div {
    div().flex().items_center().gap(px(4.)).child(icon("check", 14., t::ok())).child(sans(12.).text_color(t::ok()).child(text.to_string()))
}

fn error_banner(msg: &str) -> gpui::Div {
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .p(px(8.))
        .rounded(px(4.8))
        .border_1()
        .border_color(crate::theme::bad_a(0x66))
        .bg(crate::theme::bad_a(0x1a))
        .child(icon("triangle-alert", 14., t::bad()).mt(px(2.)))
        .child(sans(12.).flex_1().min_w(px(0.)).text_color(t::bad()).child(msg.to_string()))
}

fn input_box(input: &Entity<TextInput>, mono_font: bool, cx: &gpui::App) -> gpui::Div {
    let d = div()
        // The box takes the field's focus, so it can show it: an accent border
        // while you're typing in it.
        .track_focus(&gpui::Focusable::focus_handle(input.read(cx), cx))
        .in_focus(|s| s.border_color(t::accent()))
        .flex()
        .items_center()
        .px(px(12.))
        .py(px(8.))
        .min_h(px(38.))
        .rounded(px(4.8))
        .bg(t::input_bg())
        .border_1()
        .border_color(t::border())
        .text_size(px(14.))
        .text_color(t::fg())
        .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(input.clone()));
    if mono_font { d.font_family(t::MONO) } else { d }
}

fn close_x(id: &'static str, size: f32, icon_size: f32, color: Rgba) -> gpui::Stateful<gpui::Div> {
    div().id(id).size(px(size)).flex_none().rounded(px(8.4)).flex().items_center().justify_center().cursor_pointer().hover(|s| s.bg(t::white_a(0x0d))).child(icon("x", icon_size, color))
}

/// Dialog shell: dimmed backdrop over the page, panel anchored near the top
/// (DialogContent: top 8vh, rounded-2xl, ring white/10, big shadow).
fn modal_frame(id: &'static str, width: f32, content: gpui::Div, cx: &mut Context<ChannelsPage>) -> AnyElement {
    div()
        .id(SharedString::from(format!("{id}-backdrop")))
        .absolute()
        .inset_0()
        .bg(crate::theme::black_a(0x99))
        .flex()
        .justify_center()
        .items_start()
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                // Outside click dismisses, except while a write is in flight.
                if this.wizard.as_ref().is_some_and(|w| !w.busy) {
                    this.close_wizard(cx);
                } else if this.wizard.is_none() && !this.pending.iter().any(|p| p.starts_with("disconnect-")) {
                    this.disconnect = None;
                }
                cx.notify();
            }),
        )
        .child(
            div()
                .id(id)
                .mt(px(64.))
                .w(px(width))
                .max_w(gpui::relative(0.94))
                .rounded(px(15.6))
                .bg(t::elevated())
                .border_1()
                .border_color(t::white_a(0x1a))
                .shadow(crate::theme::popover_shadow())
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(content),
        )
        .into_any_element()
}

fn wiz_body(gap: f32) -> gpui::Div {
    div().flex().flex_col().p(px(22.)).gap(px(gap))
}

fn wiz_footer(left: impl IntoElement, right: impl IntoElement) -> gpui::Div {
    div().flex().flex_none().items_center().justify_between().px(px(22.)).pt(px(10.)).pb(px(18.)).child(left).child(right)
}

fn intro(lead: &str, sub_text: &str) -> gpui::Div {
    div().flex().flex_col().gap(px(5.)).child(sans(16.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child(lead.to_string())).child(sans(12.).text_color(sub()).line_height(px(18.)).child(sub_text.to_string()))
}

fn wiz_input(label: &str, input: &Entity<TextInput>, mono_font: bool, trailing: Option<&'static str>, hint: Option<&str>) -> gpui::Div {
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(8.4))
        .bg(t::sunken())
        .border_1()
        .border_color(hairline())
        .px(px(13.))
        .py(px(11.))
        .text_size(px(12.))
        .text_color(t::fg())
        .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(input.clone()));
    if mono_font {
        row = row.font_family(t::MONO);
    }
    if let Some(ic) = trailing {
        row = row.child(icon(ic, 15., caption()));
    }
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(label_c()).child(label.to_string()))
        .child(row)
        .children(hint.map(|h| sans(11.).text_color(caption()).child(h.to_string())))
}

fn back_btn(id: &'static str, label: &str, ic: Option<&'static str>, disabled: bool) -> gpui::Stateful<gpui::Div> {
    let spinning = ic == Some("loader-circle");
    sans(14.)
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(12.))
        .py(px(10.))
        .rounded(px(8.4))
        .font_weight(FontWeight::MEDIUM)
        .text_color(sub())
        .when(disabled, |d| d.opacity(0.5))
        .when(!disabled, |d| d.cursor_pointer().hover(|s| s.bg(t::white_a(0x0a))))
        .children(ic.map(|i| if spinning { spinner("back-spin", 15., sub()) } else { icon(i, 15., sub()).into_any_element() }))
        .child(label.to_string())
}

fn primary_btn(id: &'static str, label: &str, ic: &'static str, disabled: bool, busy: bool) -> gpui::Stateful<gpui::Div> {
    let dark = rgb(0x0a0a0a);
    sans(14.)
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .px(px(18.))
        .py(px(11.))
        .rounded(px(8.4))
        .bg(t::accent())
        .text_color(dark)
        .font_weight(FontWeight::SEMIBOLD)
        .when(disabled || busy, |d| d.opacity(0.5))
        .when(!disabled && !busy, |d| d.cursor_pointer())
        .when(busy, |d| d.child(spinner("primary-spin", 16., dark)).child("Connecting…"))
        .when(!busy, |d| d.child(label.to_string()).child(icon(ic, 16., dark)))
}

#[derive(Clone, Copy)]
enum Track {
    Active,
    Pending,
    Done,
}

fn tracker_row(id: &'static str, state: Track, title: &str, sub_text: &str, right: Option<AnyElement>) -> gpui::Div {
    let glyph = match state {
        Track::Active => spinner(id, 18., t::accent()),
        Track::Done => icon("circle-check", 18., t::ok()).into_any_element(),
        Track::Pending => icon("circle", 18., rgb(0x48484f)).into_any_element(),
    };
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .py(px(3.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().size(px(22.)).flex_none().flex().items_center().justify_center().child(glyph))
                .child(div().flex().flex_col().gap(px(2.)).child(sans(14.).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(title.to_string())).child(sans(12.).text_color(sub()).child(sub_text.to_string()))),
        )
        .child(right.unwrap_or_else(|| mono(11.).text_color(caption()).child("—").into_any_element()))
}
