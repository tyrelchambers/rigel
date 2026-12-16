//! The start-a-forward dialog (PortForwardDialog.tsx): the target and remote
//! port are shown, the local port is the only input (the remote port by
//! default, checked against the live forwards), and Start runs
//! `kubectl port-forward`. Once started it follows the forward and shows
//! its address.

use super::*;
use crate::forwards::{self, Dialog, Target};
use crate::input::{InputEvent, TextInput};

impl RigelApp {
    pub(super) fn open_forward_dialog(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut i = TextInput::new("local port", cx);
            i.set_text(forwards::default_local(target.remote).to_string(), cx);
            i
        });
        let sub = cx.subscribe_in(&input, window, |this: &mut RigelApp, _, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Submit => this.start_dialog_forward(cx),
                InputEvent::Cancel => this.close_forward_dialog(window, cx),
                _ => {}
            }
            cx.notify();
        });
        window.focus(&input.focus_handle(cx), cx);
        self.forwards.update(cx, |f, _| f.dialog = Some(Dialog { target, input, started: false, _sub: sub }));
        cx.notify();
    }

    pub(super) fn close_forward_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.forwards.update(cx, |f, _| f.dialog = None);
        window.focus(&self.focus_handle(), cx);
        cx.notify();
    }

    fn start_dialog_forward(&mut self, cx: &mut Context<Self>) {
        if self.is_demo() {
            return;
        }
        let ctx = self.kube_context();
        self.forwards.update(cx, |f, cx| {
            let Some(d) = f.dialog.as_ref().filter(|d| !d.started) else { return };
            let Ok(local) = forwards::validate_local(d.input.read(cx).text(), &f.list) else { return };
            let t = d.target.clone();
            f.start(&ctx, &t.namespace, t.kind, &t.name, t.remote, Some(local), cx);
            if let Some(d) = f.dialog.as_mut() {
                d.started = true;
            }
        });
        cx.notify();
    }

    pub(super) fn render_forward_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let fw = self.forwards.read(cx);
        let d = fw.dialog.as_ref()?;
        let t = &d.target;
        let text = d.input.read(cx).text().to_string();
        let running = d.started.then(|| fw.find(&t.namespace, t.kind, &t.name, t.remote)).flatten();
        let check = forwards::validate_local(&text, &fw.list);
        let demo = self.is_demo();
        let can_start = check.is_ok() && !d.started && !demo;

        let row = |label: &'static str, value: String| {
            div().flex().items_center().gap(px(16.)).child(sans(12.).w(px(96.)).flex_none().text_color(t::fg2()).child(label)).child(mono(12.).truncate().child(value))
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(18.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon("arrow-right-left", 16., t::accent()))
                    .child(sans(15.).font_weight(FontWeight::BOLD).child("Forward port")),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .child(sans(12.).text_color(t::fg2()).child("Forward a port on this computer to"))
                    .child(mono(12.).child(format!("{}/{}:{}.", t.kind, t.name, t.remote))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(row(if t.kind == "pod" { "Pod" } else { "Service" }, t.name.clone()))
                    .child(row("Namespace", t.namespace.clone()))
                    .child(row("Remote port", t.remote.to_string())),
            );

        match running {
            None => {
                let invalid = check.is_err();
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(sans(12.).text_color(t::fg2()).child("Local port"))
                        .child(
                            div()
                                .h(px(32.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .bg(t::sunken())
                                .border_1()
                                .border_color(if invalid { t::bad() } else { t::border_strong() })
                                .font_family(t::MONO)
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .child(d.input.clone()),
                        )
                        .child(match &check {
                            Err(e) => sans(11.).text_color(t::bad()).child(e.clone()),
                            Ok(p) => sans(11.).text_color(t::fg3()).child(format!("Opens at http://localhost:{p}")),
                        }),
                );
            }
            Some(f) => {
                let (color, status) = match &f.status {
                    FwdStatus::Starting => (t::warn(), "Starting…".to_string()),
                    FwdStatus::Running => (t::ok(), f.url()),
                    FwdStatus::Failed(e) => (t::bad(), e.clone()),
                };
                let url = f.url();
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .bg(t::white_a(0x0a))
                        .child(dot(color, false).size(px(6.)))
                        .child(mono(12.).flex_1().min_w(px(0.)).truncate().text_color(color).child(status))
                        .when(f.status == FwdStatus::Running, |d| d.child(ui::button("fwd-dialog-open", Some("globe"), "Open").on_click(move |_, _, cx| cx.open_url(&url)))),
                );
            }
        }
        if demo {
            body = body.child(sans(11.).text_color(t::fg3()).child("Demo mode: forwards don't run."));
        }

        let start = div()
            .id("fwd-dialog-start")
            .flex()
            .items_center()
            .h(px(30.))
            .px(px(14.))
            .rounded(px(4.8))
            .bg(if can_start { t::accent() } else { t::white_a(0x0d) })
            .text_color(if can_start { t::inverse() } else { t::fg3() })
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(12.8))
            .when(can_start, |d| d.cursor_pointer())
            .child("Start")
            .on_click(cx.listener(|this, _, _, cx| this.start_dialog_forward(cx)));
        let started = d.started;
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(18.))
            .py(px(12.))
            .border_t_1()
            .border_color(t::border())
            .child(ui::kbd("esc"))
            .child(sans(11.).text_color(t::fg3()).child(if started { "close" } else { "cancel" }))
            .child(div().flex_1())
            .child(ui::button("fwd-dialog-cancel", None, if started { "Close" } else { "Cancel" }).on_click(cx.listener(|this, _, window, cx| this.close_forward_dialog(window, cx))))
            .when(!started, |d| d.child(start));
        Some(
            div()
                .id("fwd-dialog-backdrop")
                .absolute()
                .inset_0()
                .bg(gpui::rgba(0x00000099))
                .flex()
                .justify_center()
                .items_start()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_forward_dialog(window, cx)))
                .child(
                    div()
                        .id("fwd-dialog")
                        .mt(px(120.))
                        .w(px(440.))
                        .rounded(px(10.))
                        .bg(t::elevated())
                        .border_1()
                        .border_color(t::border_strong())
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}
