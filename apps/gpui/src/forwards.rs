//! Port-forwards: one `kubectl port-forward` child per forward, bound to
//! 127.0.0.1. Mirrors apps/server/src/portForward.ts (process lifecycle) and
//! apps/web/src/panels/services/{PortForwardDialog,ActiveForwardsList,ForwardRow}.tsx
//! (the start dialog, the "Forwarded ports" card and the per-forward rows).
//! Forwards live in memory only, like Electron: children are killed when
//! stopped and when the app exits.

use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{
    Focusable,
    AnyElement, BoxShadow, ClipboardItem, Context, Entity, FocusHandle, FontWeight, MouseButton, SharedString, Subscription,
    Window, div, point, prelude::*, px,
};

use crate::input::{InputEvent, TextInput};
use crate::theme as t;
use crate::ui::{self, icon, mono, ns_pill, sans};

/// Where automatic port allocation starts (server DEFAULT_START_PORT).
pub const START_PORT: u16 = 8000;

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Starting,
    Running,
    Failed(String),
}

pub struct Forward {
    pub id: u64,
    pub namespace: String,
    /// "svc" or "pod"
    pub target_kind: &'static str,
    pub name: String,
    pub local: u16,
    pub remote: u16,
    pub status: Status,
    child: Arc<Mutex<Option<Child>>>,
}

impl Forward {
    pub fn address(&self) -> String {
        format!("localhost:{}", self.local)
    }
    pub fn url(&self) -> String {
        format!("http://{}", self.address())
    }
    /// formatForwardLabel: `svc/name:remotePort`.
    pub fn label(&self) -> String {
        label(self.target_kind, &self.name, self.remote)
    }
    fn holds_port(&self) -> bool {
        !matches!(self.status, Status::Failed(_))
    }
}

pub fn label(kind: &str, name: &str, remote: u16) -> String {
    format!("{kind}/{}:{remote}", if name.is_empty() { "?" } else { name })
}

/// What the start dialog forwards to.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub namespace: String,
    /// "svc" or "pod"
    pub kind: &'static str,
    pub name: String,
    pub remote: u16,
}

impl Target {
    pub fn service(namespace: &str, name: &str, remote: u16) -> Self {
        Target { namespace: namespace.into(), kind: "svc", name: name.into(), remote }
    }
}

/// kubectl args after the binary, same order as buildPortForwardArgs.
pub fn args(context: &str, kind: &str, name: &str, ns: &str, local: u16, remote: u16) -> Vec<String> {
    let mut v = Vec::new();
    if !context.is_empty() {
        v.extend(["--context".to_string(), context.to_string()]);
    }
    v.extend(["port-forward".into(), format!("{kind}/{name}"), format!("{local}:{remote}"), "-n".into(), ns.to_string()]);
    v
}

/// First port from `start` that no live forward holds and that the OS lets us bind.
pub fn free_port(held: &[u16], start: u16) -> Option<u16> {
    (start..=u16::MAX).find(|p| !held.contains(p) && TcpListener::bind(("127.0.0.1", *p)).is_ok())
}

/// buildLocalPortDefault: the remote port itself when it's a valid port, else 8000.
pub fn default_local_port(remote: u16) -> u16 {
    if remote >= 1 { remote } else { START_PORT }
}

/// validateLocalPort: the inline error under the dialog's field, or None when valid.
pub fn validate_local_port(value: &str, held: &[u16]) -> Result<u16, String> {
    let s = value.trim();
    if s.is_empty() {
        return Err("Local port is required".into());
    }
    if !s.chars().all(|c| c.is_ascii_digit()) {
        return Err("Local port must be a number".into());
    }
    let port = s.parse::<u64>().unwrap_or(u64::MAX);
    if !(1..=65535).contains(&port) {
        return Err("Local port must be between 1 and 65535".into());
    }
    let port = port as u16;
    if held.contains(&port) {
        return Err(format!("Port {port} is already in use by another forward"));
    }
    Ok(port)
}

/// canForward: TCP ports of a non-ExternalName service.
pub fn can_forward(svc: &serde_json::Value, port: &serde_json::Value) -> bool {
    svc["spec"]["type"].as_str() != Some("ExternalName") && port["protocol"].as_str().unwrap_or("TCP") == "TCP"
}

/// portSummary: `80 → 8080 (node 30080)`.
pub fn port_summary(p: &serde_json::Value) -> String {
    let port = p["port"].as_u64().map(|n| n.to_string()).unwrap_or_default();
    let target = match &p["targetPort"] {
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::String(s) => Some(s.clone()),
        _ => None,
    };
    let arrow = target.filter(|t| *t != port).map(|t| format!(" → {t}")).unwrap_or_default();
    let node = p["nodePort"].as_u64().map(|n| format!(" (node {n})")).unwrap_or_default();
    format!("{port}{arrow}{node}")
}

enum Msg {
    Status(u64, Status),
}

/// The open "Forward port" dialog.
struct Dialog {
    target: Target,
    context: String,
    demo: bool,
    input: Entity<TextInput>,
    submit_error: Option<String>,
    return_focus: Option<FocusHandle>,
    _sub: Subscription,
}

pub struct Forwards {
    /// Newest first, like PortForwardManager.list().
    pub list: Vec<Forward>,
    next: u64,
    tx: UnboundedSender<Msg>,
    dialog: Option<Dialog>,
    /// The Services page's "Forwarded ports" card is expanded.
    card_open: bool,
    /// (forward id, in the drawer) whose Copy pill shows "Copied".
    copied: Option<(u64, bool)>,
    copy_seq: u64,
    _quit: gpui::Subscription,
}

impl Forwards {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = unbounded::<Msg>();
        cx.spawn(async move |this, cx| {
            while let Some(Msg::Status(id, st)) = rx.next().await {
                if this
                    .update(cx, |f, cx| {
                        if let Some(fw) = f.list.iter_mut().find(|x| x.id == id) {
                            fw.status = st;
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        // Quit doesn't drop entities, so stop the children explicitly.
        let quit = cx.on_app_quit(|this: &mut Forwards, _| {
            for f in this.list.drain(..) {
                kill(&f.child);
            }
            async {}
        });
        Forwards { list: Vec::new(), next: 1, tx, dialog: None, card_open: true, copied: None, copy_seq: 0, _quit: quit }
    }

    /// forwardsTo: the forwards to one service, newest first.
    pub fn to_service<'a>(&'a self, ns: &'a str, name: &'a str) -> impl Iterator<Item = &'a Forward> + 'a {
        self.list.iter().filter(move |f| f.target_kind == "svc" && f.namespace == ns && f.name == name)
    }

    /// A running forward to this service (the row's "Forwarding" badge).
    pub fn forwarding(&self, ns: &str, name: &str) -> bool {
        self.to_service(ns, name).any(|f| f.status == Status::Running)
    }

    fn held(&self) -> Vec<u16> {
        self.list.iter().filter(|f| f.holds_port()).map(|f| f.local).collect()
    }

    /// PortForwardManager.start: validates, spawns kubectl and tracks the
    /// forward as Starting. `Err` is what the dialog shows under its fields.
    #[allow(clippy::too_many_arguments)]
    pub fn start(&mut self, context: &str, demo: bool, target: &Target, local: Option<u16>, cx: &mut Context<Self>) -> Result<u64, String> {
        if target.namespace.trim().is_empty() || target.name.trim().is_empty() {
            return Err("namespace and service are required".into());
        }
        if target.remote == 0 {
            return Err("remotePort must be an integer 1–65535".into());
        }
        let held = self.held();
        let local = match local {
            Some(0) => return Err("localPort must be an integer 1–65535".into()),
            Some(p) if held.contains(&p) => return Err(format!("Local port {p} is already in use by another forward")),
            Some(p) => p,
            None => free_port(&held, START_PORT).ok_or("No free local ports available")?,
        };
        let id = self.next;
        self.next += 1;
        let child_slot: Arc<Mutex<Option<Child>>> = Default::default();
        let mut fwd = Forward {
            id,
            namespace: target.namespace.clone(),
            target_kind: target.kind,
            name: target.name.clone(),
            local,
            remote: target.remote,
            status: Status::Starting,
            child: child_slot.clone(),
        };
        if demo {
            // The demo cluster isn't real: show the forward as up without kubectl.
            fwd.status = Status::Running;
            self.list.insert(0, fwd);
            cx.notify();
            return Ok(id);
        }
        let argv = args(context, target.kind, &target.name, &target.namespace, local, target.remote);
        let mut child = Command::new(crate::actions::find_program("kubectl"))
            .args(&argv)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("kubectl not found: {e}"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        *child_slot.lock().unwrap() = Some(child);
        self.list.insert(0, fwd);
        let tx = self.tx.clone();
        thread::spawn(move || {
            // Drain stderr on its own thread so a chatty kubectl can't block.
            let err_buf = Arc::new(Mutex::new(String::new()));
            let err_thread = stderr.map(|mut e| {
                let buf = err_buf.clone();
                thread::spawn(move || {
                    let mut s = String::new();
                    let _ = e.read_to_string(&mut s);
                    buf.lock().unwrap().push_str(&s);
                })
            });
            if let Some(out) = stdout {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if line.contains("Forwarding from") {
                        let _ = tx.unbounded_send(Msg::Status(id, Status::Running));
                    }
                }
            }
            // stdout closed: kubectl exited (or was stopped).
            if let Some(h) = err_thread {
                let _ = h.join();
            }
            let stopped = child_slot.lock().unwrap().take().map(|mut c| c.wait().ok()).is_none();
            if !stopped {
                let _ = tx.unbounded_send(Msg::Status(id, Status::Failed(failure_message(&err_buf.lock().unwrap()))));
            }
        });
        cx.notify();
        Ok(id)
    }

    /// Stop (or dismiss) a forward: kill kubectl and drop it from the list.
    pub fn stop(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(i) = self.list.iter().position(|f| f.id == id) {
            let f = self.list.remove(i);
            kill(&f.child);
        }
        cx.notify();
    }

    // ---- start dialog ------------------------------------------------------

    pub fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }

    /// Open the "Forward port" dialog for `target`, its local port prefilled
    /// with the remote port and focused.
    pub fn open_dialog(&mut self, target: Target, context: String, demo: bool, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut i = TextInput::new("", cx);
            i.set_text(default_local_port(target.remote).to_string(), cx);
            i
        });
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Submit => this.submit(window, cx),
            InputEvent::Cancel => this.close_dialog(window, cx),
            InputEvent::Changed => {
                if let Some(d) = this.dialog.as_mut() {
                    d.submit_error = None;
                }
                cx.notify();
            }
            _ => {}
        });
        let return_focus = window.focused(cx);
        window.focus(&input.read(cx).focus_handle(cx), cx);
        self.dialog = Some(Dialog { target, context, demo, input, submit_error: None, return_focus, _sub: sub });
        cx.notify();
    }

    pub fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(d) = self.dialog.take()
            && let Some(f) = d.return_focus
        {
            window.focus(&f, cx);
        }
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.dialog.as_ref() else { return };
        let Ok(local) = validate_local_port(d.input.read(cx).text(), &self.held()) else { return };
        let (target, context, demo) = (d.target.clone(), d.context.clone(), d.demo);
        match self.start(&context, demo, &target, Some(local), cx) {
            Ok(_) => self.close_dialog(window, cx),
            Err(e) => {
                if let Some(d) = self.dialog.as_mut() {
                    d.submit_error = Some(e);
                }
                cx.notify();
            }
        }
    }

    /// PortForwardDialog, laid over the window. None when closed.
    pub fn render_dialog(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.dialog.as_ref()?;
        let text = d.input.read(cx).text().to_string();
        let validation = validate_local_port(&text, &self.held()).err();
        let invalid = validation.is_some();
        let focused = d.input.read(cx).focus_handle(cx).is_focused(window);
        let tg = &d.target;
        let fact = |l: &'static str, v: String| {
            div()
                .flex()
                .gap(px(16.))
                .child(sans(14.).w(px(92.)).flex_none().text_color(t::fg2()).child(l))
                .child(mono(14.).flex_1().min_w(px(0.)).truncate().child(v))
        };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .px(px(18.))
            .py(px(14.))
            .border_b_1()
            .border_color(t::white_a(0x12))
            .child(sans(16.).font_weight(FontWeight::MEDIUM).line_height(px(16.)).child("Forward port"))
            .child(ui::icon_button("pf-close", "x", 28., t::fg3()).on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx))));
        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(24.))
            .pt(px(24.))
            .pb(px(28.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .text_size(px(14.))
                    .text_color(t::fg2())
                    .child(sans(14.).child("Forward a port on this computer to\u{a0}"))
                    .child(mono(14.).child(format!("svc/{}:{}", tg.name, tg.remote)))
                    .child(sans(14.).child(".")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(fact("Service", tg.name.clone()))
                    .child(fact("Namespace", tg.namespace.clone()))
                    .child(fact("Remote port", tg.remote.to_string())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(sans(14.).text_color(t::fg2()).child("Local port"))
                    .child(
                        div()
                            .id("pf-local")
                            .h(px(34.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .rounded(px(4.8))
                            .bg(t::surface())
                            .border_1()
                            .border_color(if invalid { t::bad() } else { t::border() })
                            .when(focused, |d| {
                                d.shadow(vec![BoxShadow {
                                    color: if invalid { t::bad().alpha(0.4) } else { t::accent().alpha(0.5) }.into(),
                                    offset: point(px(0.), px(0.)),
                                    blur_radius: px(0.),
                                    spread_radius: px(2.),
                                    inset: false,
                                }])
                            })
                            .font_family(t::MONO)
                            .text_size(px(14.))
                            .cursor_text()
                            .child(div().flex_1().child(d.input.clone())),
                    )
                    .children(validation.map(|e| sans(12.).text_color(t::bad()).child(e))),
            )
            .children(d.submit_error.clone().map(|e| {
                sans(12.).px(px(12.)).py(px(8.)).rounded(px(4.8)).bg(t::bad().alpha(0.1)).text_color(t::bad()).child(e)
            }));
        let footer = div()
            .flex()
            .flex_none()
            .justify_end()
            .gap(px(8.))
            .px(px(24.))
            .py(px(16.))
            .border_t_1()
            .border_color(t::white_a(0x12))
            .child(
                dialog_button("pf-cancel", "Cancel", false)
                    .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx))),
            )
            .child(
                dialog_button("pf-start", "Start", true)
                    .when(invalid, |b| b.opacity(0.45).cursor_default())
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            );
        let card = div()
            .id("pf-dialog")
            .mt(px(80.))
            .w(px(448.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(t::white_a(0x1a))
            .shadow(vec![BoxShadow {
                color: gpui::rgba(0x00000073).into(),
                offset: point(px(0.), px(30.)),
                blur_radius: px(80.),
                spread_radius: px(0.),
                                    inset: false,
            }])
            .text_color(t::fg())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(body)
            .child(footer);
        Some(
            div()
                .id("pf-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .bg(gpui::rgba(0x0000001a))
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_dialog(window, cx)))
                .child(card)
                .into_any_element(),
        )
    }

    // ---- rows, card and drawer sections -------------------------------------

    fn copy(&mut self, text: String, key: (u64, bool), cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(key);
        self.copy_seq += 1;
        let seq = self.copy_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let _ = this.update(cx, |f, cx| {
                if f.copy_seq == seq {
                    f.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// ForwardRow: status dot, target, namespace, failure / Starting…, the
    /// address (opens the browser), Copy, and Stop / Dismiss.
    fn render_row(&self, f: &Forward, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = f.id;
        let tag = if compact { "d" } else { "l" };
        let color = match f.status {
            Status::Running => t::ok(),
            Status::Starting => t::accent(),
            Status::Failed(_) => t::bad(),
        };
        let failed = matches!(f.status, Status::Failed(_));
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(8.))
            .min_h(px(40.))
            .text_size(px(11.))
            .child(div().size(px(6.)).flex_none().rounded_full().bg(color))
            .child(
                mono(11.)
                    .flex_shrink_0()
                    .max_w(px(if compact { 120. } else { 320. }))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(if compact { format!("Port {}", f.remote) } else { f.label() }),
            )
            .when(!compact, |d| d.child(ns_pill(f.namespace.clone())))
            .child(
                sans(11.)
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_color(t::bad())
                    .children(match &f.status {
                        Status::Failed(m) => Some(m.clone()),
                        _ => None,
                    }),
            );
        if f.status == Status::Starting {
            row = row.child(sans(11.).text_color(t::fg2()).child("Starting…"));
        }
        if f.status == Status::Running {
            let url = f.url();
            let addr = f.address();
            let copied = self.copied == Some((id, compact));
            row = row
                .child(
                    pill(SharedString::from(format!("pf-open-{tag}-{id}")), "globe", addr.clone(), true, Some("arrow-up-right"))
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
                .child(
                    pill(SharedString::from(format!("pf-copy-{tag}-{id}")), if copied { "check" } else { "copy" }, if copied { "Copied" } else { "Copy" }.into(), false, None)
                        .on_click(cx.listener(move |this, _, _, cx| this.copy(addr.clone(), (id, compact), cx))),
                );
        }
        row.child(
            muted_xs_button(SharedString::from(format!("pf-stop-{tag}-{id}")), if failed { "Dismiss" } else { "Stop" })
                .on_click(cx.listener(move |this, _, _, cx| this.stop(id, cx))),
        )
        .into_any_element()
    }

    /// ActiveForwardsList: the collapsible "Forwarded ports" card leading the
    /// Services list. None when nothing is forwarded.
    pub fn render_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.list.is_empty() {
            return None;
        }
        let open = self.card_open;
        let mut rows = div().flex().flex_col().gap(px(2.)).p(px(6.));
        for f in &self.list {
            rows = rows.child(self.render_row(f, false, cx));
        }
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .overflow_hidden()
                .rounded(px(8.4))
                .border_1()
                .border_color(t::border())
                .child(
                    div()
                        .id("pf-card")
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(16.))
                        .py(px(12.))
                        .bg(t::elevated())
                        .when(open, |d| d.border_b_1().border_color(t::border()))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::white_a(0x0f)))
                        .child(icon(if open { "chevron-down" } else { "chevron-right" }, 12., t::fg2()))
                        .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Forwarded ports"))
                        .child(mono(11.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(self.list.len().to_string()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.card_open = !this.card_open;
                            cx.notify();
                        })),
                )
                .when(open, |d| d.child(rows))
                .into_any_element(),
        )
    }

    /// The service drawer's "Forwarded ports" and "Ports" sections.
    pub fn render_drawer_sections(&self, svc: &serde_json::Value, ns: &str, name: &str, context: &str, demo: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let mine: Vec<&Forward> = self.to_service(ns, name).collect();
        if !mine.is_empty() {
            let mut list = drawer_card();
            for (i, f) in mine.iter().enumerate() {
                list = list.child(div().when(i > 0, |d| d.border_t_1().border_color(t::border_strong())).child(self.render_row(f, true, cx)));
            }
            out.push(drawer_section("Forwarded ports", list));
        }
        let ports = svc["spec"]["ports"].as_array().cloned().unwrap_or_default();
        if !ports.is_empty() {
            let mut list = drawer_card();
            for (i, p) in ports.iter().enumerate() {
                let protocol = p["protocol"].as_str().unwrap_or("TCP").to_string();
                let summary = port_summary(p);
                let mut row = div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .min_h(px(40.))
                    .px(px(12.))
                    .py(px(6.))
                    .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                    .children(p["name"].as_str().map(|n| mono(11.).w(px(96.)).flex_none().truncate().font_weight(FontWeight::MEDIUM).child(n.to_string())))
                    .child(mono(11.).flex_1().min_w(px(0.)).truncate().font_weight(FontWeight::MEDIUM).child(summary))
                    .child(sans(11.).flex_none().text_color(t::fg2()).child(protocol));
                if let Some(remote) = p["port"].as_u64().map(|n| n as u16).filter(|_| can_forward(svc, p)) {
                    let target = Target::service(ns, name, remote);
                    let ctx = context.to_string();
                    row = row.child(
                        pill(SharedString::from(format!("pf-port-{i}")), "arrow-right-left", "Forward".into(), false, None)
                            .on_click(cx.listener(move |this, _, window, cx| this.open_dialog(target.clone(), ctx.clone(), demo, window, cx))),
                    );
                }
                list = list.child(row);
            }
            out.push(drawer_section(if ports.len() > 1 { "Ports" } else { "Port" }, list));
        }
        out
    }
}

/// The first forwardable port of a service (actions.forward in the Services panel).
pub fn first_forwardable(svc: &serde_json::Value) -> Option<u16> {
    svc["spec"]["ports"].as_array()?.iter().find(|p| can_forward(svc, p)).and_then(|p| p["port"].as_u64()).map(|n| n as u16)
}

/// The drawer toolbar's "Forward port" button for a service, if it has a forwardable port.
pub fn forward_button(forwards: &Entity<Forwards>, svc: &serde_json::Value, ns: &str, name: &str, context: String, demo: bool) -> Option<gpui::Stateful<gpui::Div>> {
    let remote = first_forwardable(svc)?;
    let target = Target::service(ns, name, remote);
    let fw = forwards.clone();
    Some(ui::button("pf-toolbar", Some("arrow-right-left"), "Forward port").on_click(move |_, window, cx| {
        fw.update(cx, |f, cx| f.open_dialog(target.clone(), context.clone(), demo, window, cx));
    }))
}

/// The service row's "Forwarding" badge.
pub fn badge() -> gpui::Svg {
    icon("arrow-right-left", 12., t::accent())
}

/// First non-empty stderr line, like the server's failure message.
fn failure_message(stderr: &str) -> String {
    stderr.trim().lines().next().map(str::trim).filter(|l| !l.is_empty()).unwrap_or("port-forward exited").to_string()
}

fn drawer_section(title: &'static str, body: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .px(px(18.))
        .py(px(16.))
        .border_b_1()
        .border_color(t::border())
        .child(ui::section_title(title))
        .child(body)
        .into_any_element()
}

fn drawer_card() -> gpui::Div {
    div().flex().flex_col().overflow_hidden().rounded(px(6.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08))
}

/// DrawerPill: 11px semibold, strong hairline, 4% fill; `trail` is the
/// external-link arrow on href pills.
fn pill(id: SharedString, ic: &'static str, text: String, is_mono: bool, trail: Option<&'static str>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .px(px(8.))
        .py(px(4.))
        .rounded(px(4.8))
        .border_1()
        .border_color(t::border_strong())
        .bg(t::white_a(0x0a))
        .hover(|s| s.bg(t::white_a(0x14)))
        .cursor_pointer()
        .text_size(px(11.))
        .font_weight(if is_mono { FontWeight::MEDIUM } else { FontWeight::SEMIBOLD })
        .font_family(if is_mono { t::MONO } else { t::SANS })
        .child(icon(ic, 12., t::fg2()))
        .child(div().truncate().child(text))
        .children(trail.map(|i| icon(i, 12., t::fg2())))
}

/// Button variant="muted" size="xs".
fn muted_xs_button(id: SharedString, label: &'static str) -> gpui::Stateful<gpui::Div> {
    sans(12.)
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(24.))
        .px(px(8.))
        .rounded(px(4.8))
        .border_1()
        .border_color(t::border_strong())
        .bg(t::white_a(0x0d))
        .hover(|s| s.bg(t::white_a(0x1a)))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .child(label)
}

/// Dialog footer buttons: outline (Cancel) and default (accent fill).
fn dialog_button(id: &'static str, label: &'static str, primary: bool) -> gpui::Stateful<gpui::Div> {
    let b = sans(14.)
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(32.))
        .px(px(10.))
        .rounded(px(6.))
        .border_1()
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .child(label);
    if primary {
        b.bg(t::accent()).border_color(t::accent()).text_color(t::inverse()).hover(|s| s.opacity(0.9))
    } else {
        b.border_color(t::border()).text_color(t::fg2()).hover(|s| s.bg(t::white_a(0x0a)).text_color(t::fg()))
    }
}

fn kill(slot: &Arc<Mutex<Option<Child>>>) {
    if let Some(mut c) = slot.lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

impl Drop for Forwards {
    fn drop(&mut self) {
        for f in &self.list {
            kill(&f.child);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_matches_electron() {
        assert_eq!(args("prod", "svc", "web", "shop", 8000, 80).join(" "), "--context prod port-forward svc/web 8000:80 -n shop");
        assert_eq!(args("", "pod", "web-1", "shop", 8001, 8080).join(" "), "port-forward pod/web-1 8001:8080 -n shop");
    }

    #[test]
    fn skips_held_ports() {
        let p = free_port(&[START_PORT, START_PORT + 1], START_PORT).unwrap();
        assert!(p >= START_PORT + 2);
    }

    #[test]
    fn local_port_validation_matches_dialog() {
        assert_eq!(validate_local_port("", &[]), Err("Local port is required".into()));
        assert_eq!(validate_local_port("  ", &[]), Err("Local port is required".into()));
        assert_eq!(validate_local_port("80a", &[]), Err("Local port must be a number".into()));
        assert_eq!(validate_local_port("-1", &[]), Err("Local port must be a number".into()));
        assert_eq!(validate_local_port("0", &[]), Err("Local port must be between 1 and 65535".into()));
        assert_eq!(validate_local_port("70000", &[]), Err("Local port must be between 1 and 65535".into()));
        assert_eq!(validate_local_port("99999999999999999999", &[]), Err("Local port must be between 1 and 65535".into()));
        assert_eq!(validate_local_port("8080", &[8080]), Err("Port 8080 is already in use by another forward".into()));
        assert_eq!(validate_local_port(" 8080 ", &[80]), Ok(8080));
    }

    #[test]
    fn defaults_and_labels() {
        assert_eq!(default_local_port(80), 80);
        assert_eq!(default_local_port(0), 8000);
        assert_eq!(label("svc", "web", 80), "svc/web:80");
        assert_eq!(label("svc", "", 80), "svc/?:80");
    }

    #[test]
    fn port_summary_and_can_forward() {
        let svc = serde_json::json!({"spec":{"type":"NodePort","ports":[
            {"port":80,"targetPort":8080,"nodePort":30080},
            {"port":53,"protocol":"UDP","targetPort":53},
            {"port":443,"targetPort":"https"}]}});
        let ports = svc["spec"]["ports"].as_array().unwrap();
        assert_eq!(port_summary(&ports[0]), "80 → 8080 (node 30080)");
        assert_eq!(port_summary(&ports[1]), "53");
        assert_eq!(port_summary(&ports[2]), "443 → https");
        assert!(can_forward(&svc, &ports[0]));
        assert!(!can_forward(&svc, &ports[1]));
        assert_eq!(first_forwardable(&svc), Some(80));
        let ext = serde_json::json!({"spec":{"type":"ExternalName","ports":[{"port":80}]}});
        assert_eq!(first_forwardable(&ext), None);
    }

    #[test]
    fn failure_message_is_first_stderr_line() {
        assert_eq!(failure_message("\nerror: unable to forward port 80\nmore\n"), "error: unable to forward port 80");
        assert_eq!(failure_message(""), "port-forward exited");
    }
}
