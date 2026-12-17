//! Entry points to the port-forward dialog. The dialog itself
//! (PortForwardDialog.tsx: local-port field with Electron's validation
//! messages, Start closes it) lives on the `Forwards` entity in
//! src/forwards.rs; row menus, hover buttons and drawers open it from here.

use super::*;
use crate::forwards::Target;

impl RigelApp {
    pub(super) fn open_forward_dialog(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let (ctx, demo) = (self.kube_context(), self.is_demo());
        self.forwards.update(cx, |f, cx| f.open_dialog(target, ctx, demo, window, cx));
        cx.notify();
    }

    pub(super) fn close_forward_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.forwards.update(cx, |f, cx| f.close_dialog(window, cx));
        if !window.focused(cx).is_some() {
            window.focus(&self.focus_handle(), cx);
        }
        cx.notify();
    }

    pub(super) fn render_forward_dialog(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.forwards.update(cx, |f, cx| f.render_dialog(window, cx))
    }
}
