//! FlowDrawer for the Connectivity page.

use super::*;

impl RigelApp {
    /// FlowDrawer: the path a request takes, the pods behind it, other routes on the host.
    pub(super) fn render_flow_drawer(&self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
        use crate::connectivity as cn;
        let s = &self.store;
        let Some(f) = cn::find(s, key) else { return self.drawer_gone(cx) };
        let color = [t::bad(), t::warn(), t::ok()][f.group()];
        let ns = f.namespace.clone();
        let host = f.hosts.first().cloned();
        let tls = host.as_ref().and_then(|h| cn::tls_for(s, &f, h));
        let (mine, others) = cn::host_routes(s, &f);
        let port = mine.first().map(|r| r.0.port.clone()).filter(|p| !p.is_empty());
        let scheme = if tls.is_some() { "https" } else { "http" };
        let sub = if f.external {
            format!("Public, through ingress {} in {ns}", f.ingresses.join(", "))
        } else {
            format!("Internal only, service {} in {ns}", f.service)
        };

        let prompt = cn::ask_prompt(&f);
        let mut buttons = div().flex().gap(px(8.));
        if let (true, Some(h)) = (f.external, host.clone()) {
            let url = format!("{scheme}://{h}");
            buttons = buttons.child(ui::button("flow-open", Some("external-link"), "Open site").on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))));
        }
        buttons = buttons.child(ui::button("flow-ask", Some("sparkles"), "Ask Rigel").on_click(cx.listener(move |this, _, _, cx| this.ask_rigel(prompt.clone(), cx))));

        // One row of a path/pods/routes list.
        let step = |id: SharedString, c: Rgba, label: Option<String>, detail: String, bad: bool, trail: Option<String>, target: Option<(Panel, RowId)>, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(12.))
                .py(px(9.))
                .child(dot(c, false).size(px(6.)))
                .children(label.map(|l| sans(12.).w(px(80.)).flex_none().font_weight(FontWeight::SEMIBOLD).child(l)))
                .child(mono(11.5).flex_1().min_w(px(0.)).truncate().text_color(if bad { t::bad() } else { t::fg2() }).child(detail))
                .children(trail.map(|x| sans(11.).text_color(t::fg2()).child(x)))
                .when_some(target, |d, (panel, target)| {
                    d.cursor_pointer().hover(|s| s.bg(t::white_a(0x0f))).child(icon("arrow-right", 12., t::fg3())).on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate(panel);
                        this.select(Some(target.clone()));
                        cx.notify();
                    }))
                })
        };
        let list = || div().flex().flex_col().rounded(px(8.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08)).overflow_hidden();

        let mut path = list();
        let mut n = 0;
        let mut add = |path: gpui::Div, row: gpui::Stateful<gpui::Div>| {
            n += 1;
            if n > 1 { path.child(div().h(px(1.)).bg(t::border_strong())).child(row) } else { path.child(row) }
        };
        if let (true, Some(h)) = (f.external, host.clone()) {
            let p = mine.first().map(|r| r.0.path.clone()).filter(|p| p != "/").unwrap_or_default();
            path = add(path, step("flow-visitor".into(), t::ok(), Some("Visitor".into()), format!("{scheme}://{h}{p}"), false, None, None, cx));
        }
        if f.external {
            let first = f.ingresses.first().cloned();
            let class = first.as_ref().and_then(|i| s.of("ingresses").get(&(ns.clone(), i.clone()))).and_then(|v| v["spec"]["ingressClassName"].as_str().map(str::to_string));
            let detail = [Some(f.ingresses.join(", ")), class, tls.as_ref().map(|t| format!("TLS from {t}"))].into_iter().flatten().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ");
            let target = first.map(|i| (Panel::Ingresses, ("ingresses", (ns.clone(), i))));
            path = add(path, step("flow-ingress".into(), t::ok(), Some("Ingress".into()), detail, false, None, target, cx));
        }
        let port_s = port.map(|p| format!(":{p}")).unwrap_or_default();
        path = if f.service_exists {
            add(path, step("flow-svc".into(), t::ok(), Some("Service".into()), format!("{}{port_s}, {}", f.service, f.service_type), false, None, Some((Panel::Services, ("services", (ns.clone(), f.service.clone())))), cx))
        } else {
            add(path, step("flow-svc".into(), t::bad(), Some("Service".into()), format!("{}{port_s} doesn't exist", f.service), true, None, None, cx))
        };
        let pods_ok = f.total() > 0 && f.ready > 0;
        let pc = if !f.service_exists { t::fg3() } else if pods_ok { if f.ready < f.total() { t::accent() } else { t::ok() } } else { t::bad() };
        let pd = if !f.service_exists { "Nothing to send traffic to".into() } else if f.total() == 0 { "No pods match the service".into() } else { f.pods_text() };
        path = add(path, step("flow-pods".into(), pc, Some("Pods".into()), pd, f.service_exists && !pods_ok, None, None, cx));

        let mut body = div().flex().flex_col().gap(px(18.)).p(px(18.));
        if let Some((_, headline, detail)) = cn::summary(&f, s) {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(color.alpha(0.08))
                    .border_1()
                    .border_color(color.alpha(0.3))
                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(color).child(headline))
                    .child(sans(12.).text_color(t::fg2()).child(detail)),
            );
        }
        body = body.child(div().flex().flex_col().gap(px(10.)).child(ui::section_title("Path")).child(path));
        if !f.pods.is_empty() {
            let mut l = list();
            for (i, p) in f.pods.iter().enumerate() {
                if i > 0 {
                    l = l.child(div().h(px(1.)).bg(t::border_strong()));
                }
                let target = Some((Panel::Pods, ("pods", (ns.clone(), p.name.clone()))));
                let state = if p.ready { "Ready".to_string() } else { p.phase.clone() };
                l = l.child(step(format!("flow-pod-{i}").into(), if p.ready { t::ok() } else { t::bad() }, None, p.name.clone(), false, Some(state), target, cx));
            }
            body = body.child(div().flex().flex_col().gap(px(10.)).child(ui::section_title("Pods")).child(l));
        }
        if !others.is_empty() {
            let mut l = list();
            for (i, (r, o)) in others.iter().enumerate() {
                if i > 0 {
                    l = l.child(div().h(px(1.)).bg(t::border_strong()));
                }
                let port = if r.port.is_empty() { String::new() } else { format!(":{}", r.port) };
                let target = Some((self.panel, (cn::KIND, (o.namespace.clone(), o.service.clone()))));
                l = l.child(step(
                    format!("flow-other-{i}").into(),
                    if o.issues.is_empty() { t::ok() } else { t::bad() },
                    Some(r.path.clone()),
                    format!("{}{port}, {}", o.service, o.pods_text()),
                    false,
                    None,
                    target,
                    cx,
                ));
            }
            body = body.child(div().flex().flex_col().gap(px(10.)).child(ui::section_title("Other routes on this host")).child(l));
        }
        let content = div().id(SharedString::from(format!("drawer-scroll-{}-{}", key.0, key.1))).flex_1().overflow_y_scroll().child(body).into_any_element();
        self.drawer_frame(color, &(ns.clone(), f.name()), None, sub, buttons, content, cx)
    }
}
