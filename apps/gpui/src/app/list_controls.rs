//! The shared list page's header selects ("Group:", "All kinds", "All
//! types"), row hover actions and right-click menu (ResourceRow.tsx), all
//! driven by `Panel::group_bys`, `Panel::pick_options` and `row_menu`.
//! Every mutation goes through the confirm sheet.

use chrono::Utc;
use gpui::{ClickEvent, MouseDownEvent, Pixels, Point, anchored, deferred};
use serde_json::Value;

use super::*;
use crate::row_menu::{self, Act};

#[derive(Clone, PartialEq)]
pub(super) enum ListMenu {
    /// The "Group:" dropdown.
    Group,
    /// The kind or type filter dropdown.
    Pick,
    /// The ACME pages' state filter dropdown.
    State,
    /// A row's menu, opened at this window position; true for the drawer's
    /// "…" menu (omitToolbar).
    Row(RowId, Point<Pixels>, bool),
}

impl RigelApp {
    pub(super) fn group_by_of(&self) -> usize {
        self.group_by.get(&self.panel).copied().filter(|b| *b < self.panel.group_bys().len()).unwrap_or(0)
    }

    /// Changes in the header selects and section folds, for the list cache key.
    pub(super) fn controls_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let by = self.group_by_of();
        by.hash(&mut h);
        self.pick.get(&self.panel).hash(&mut h);
        self.state_pick.get(&self.panel).hash(&mut h);
        let mut shut: Vec<&String> = self.collapsed_sections.get(&(self.panel, by)).into_iter().flatten().collect();
        shut.sort();
        shut.hash(&mut h);
        if self.panel == Panel::Events {
            // The time window moves with the clock.
            (Utc::now().timestamp() / 30).hash(&mut h);
        }
        h.finish()
    }

    pub(super) fn section_collapsed(&self, name: &str) -> bool {
        self.collapsed_sections.get(&(self.panel, self.group_by_of())).is_some_and(|s| s.contains(name))
    }

    pub(super) fn toggle_section(&mut self, i: usize) {
        let Some((name, _)) = self.sections.get(i).cloned() else { return };
        let set = self.collapsed_sections.entry((self.panel, self.group_by_of())).or_default();
        if !set.remove(&name) {
            set.insert(name);
        }
    }

    /// The Logs page on a pod, or on a Deployment's, StatefulSet's or DaemonSet's pods.
    pub(super) fn open_workload_logs(&mut self, kind: &str, key: &Key, v: &Value, cx: &mut Context<Self>) {
        let selector: Vec<(String, String)> = v["spec"]["selector"]["matchLabels"]
            .as_object()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect())
            .unwrap_or_default();
        self.pages.logs_page.update(cx, |p, _| p.open(kind, &key.0, &key.1, selector));
        self.navigate(Panel::Logs);
    }

    fn run_row_act(&mut self, id: RowId, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        self.list_menu = None;
        let (kind, key) = id.clone();
        let live = match kind {
            "deployments" => self.store.deployments.get(&key).map(|d| (*d.raw).clone()),
            "pods" => self.store.pods.get(&key).map(|p| (*p.raw).clone()),
            "nodes" => self.store.nodes.get(&key).map(|n| (*n.raw).clone()),
            _ => self.store.of(kind.trim_end_matches("-missing")).get(&key).cloned(),
        };
        match act {
            Act::Confirm(a) => actions::open_confirm(self, a, window, cx),
            Act::Ask(prompt) => self.ask_rigel(prompt, cx),
            Act::Logs => {
                if let Some(v) = live {
                    self.open_workload_logs(kind, &key, &v, cx);
                }
            }
            Act::Forward(port) => {
                let target_kind = if kind == "pods" { "pod" } else { "svc" };
                if kind == "services" {
                    // The drawer lists the forward's address and Stop.
                    self.select(Some(id));
                }
                self.open_forward_dialog(crate::forwards::Target { namespace: key.0.clone(), kind: target_kind, name: key.1.clone(), remote: port }, window, cx);
            }
            Act::Yaml { editable } => self.open_yaml(crate::yaml_sheet::YamlTarget::of(kind, &key, editable), cx),
            Act::ShowNamespace => self.ns = Some(key.1.clone()),
            Act::Compare => self.open_compare(id, window, cx),
            Act::Deployment(d) => self.deployment_act(&key, d, window, cx),
            Act::OpenSite(url) => cx.open_url(&url),
            Act::Shell(container) => self.open_pod_shell(crate::pod_shell::PodTarget { namespace: key.0.clone(), pod: key.1.clone(), container }, window, cx),
            Act::Open((kind, key)) => self.go_to(kind, key),
            Act::Edit => {
                let ns = self.ns.clone();
                self.pages.config_editors.update(cx, |e, cx| match kind {
                    "configmaps" => e.edit_configmap(live, None, None, cx),
                    "configmaps-missing" => e.edit_configmap(None, Some(key), ns, cx),
                    "secrets" => e.edit_secret(live, None, cx),
                    "secrets-missing" => e.edit_secret(None, Some(key), cx),
                    _ => {
                        if let Some(v) = live {
                            e.edit_ingress(&v, cx)
                        }
                    }
                });
            }
        }
        cx.notify();
    }

    /// The header's kind/type filter and "Group:" select, where Electron has them.
    pub(super) fn list_selects(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if self.panel == Panel::Events {
            out.push(self.events_window_select(cx));
        }
        if let Some((all, options)) = self.panel.pick_options(&self.store, self.ns.as_deref()) {
            let current = self.pick.get(&self.panel);
            let label = current.cloned().unwrap_or_else(|| all.to_string());
            let mut choices = vec![(all.to_string(), current.is_none())];
            choices.extend(options.into_iter().map(|o| {
                let on = current == Some(&o);
                (o, on)
            }));
            out.push(self.dropdown(ListMenu::Pick, "list-pick", label, 176., choices, cx));
        }
        if let Some((all, options)) = self.panel.state_options() {
            let current = self.state_pick.get(&self.panel);
            let label = current.cloned().unwrap_or_else(|| all.to_string());
            let mut choices = vec![(all.to_string(), current.is_none())];
            choices.extend(options.into_iter().map(|o| {
                let on = current == Some(&o);
                (o, on)
            }));
            out.push(self.dropdown(ListMenu::State, "list-state", label, 176., choices, cx));
        }
        let bys = self.panel.group_bys();
        if bys.len() > 1 {
            let by = self.group_by_of();
            let choices = bys.iter().enumerate().map(|(i, b)| (format!("Group: {b}"), i == by)).collect();
            out.push(self.dropdown(ListMenu::Group, "list-group", format!("Group: {}", bys[by]), 160., choices, cx));
        }
        out
    }

    fn dropdown(&self, which: ListMenu, id: &'static str, label: String, w: f32, choices: Vec<(String, bool)>, cx: &mut Context<Self>) -> AnyElement {
        let open = self.list_menu.as_ref() == Some(&which);
        let w2 = which.clone();
        let trigger = ui::select(id, label, w, 36.).on_click(cx.listener(move |this, _, _, cx| {
            if crate::ui::popover_just_closed("list-menu") {
                return;
            }
            this.list_menu = if this.list_menu.as_ref() == Some(&w2) { None } else { Some(w2.clone()) };
            cx.notify();
        }));
        let mut wrap = div().relative().flex_none().child(trigger);
        if open {
            let mut menu = ui::menu_box(SharedString::from(format!("{id}-menu")), w).on_mouse_down_out(cx.listener(|this, _, _, cx| {
                crate::ui::popover_closed("list-menu");
                this.list_menu = None;
                cx.notify();
            }));
            for (i, (text, on)) in choices.into_iter().enumerate() {
                let which = which.clone();
                let value = text.clone();
                menu = menu.child(ui::menu_item((id, i), None, text, false, on).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        match which {
                            ListMenu::Group => {
                                this.group_by.insert(this.panel, i);
                            }
                            ListMenu::State if i == 0 => {
                                this.state_pick.remove(&this.panel);
                            }
                            ListMenu::State => {
                                this.state_pick.insert(this.panel, value.clone());
                            }
                            _ if i == 0 => {
                                this.pick.remove(&this.panel);
                            }
                            _ => {
                                this.pick.insert(this.panel, value.clone());
                            }
                        }
                        this.tab = None;
                        this.list_menu = None;
                        this.scroll_list_top();
                        cx.notify();
                    }),
                ));
            }
            wrap = wrap.child(div().absolute().top(gpui::relative(1.)).left_0().child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(div().pt(px(4.)).child(menu))).with_priority(2)));
        }
        wrap.into_any_element()
    }

    /// A row's hover buttons and "More" button, shown while the pointer is over
    /// the row (or its menu is open). None for kinds without actions.
    pub(super) fn row_quick_actions(&self, ix: usize, id: &RowId, group: SharedString, cx: &mut Context<Self>) -> Option<AnyElement> {
        // The Databases page has its own menus (databaseMenu).
        if self.panel == Panel::Databases {
            return None;
        }
        let m = row_menu::for_row(&self.store, id, Utc::now(), false)?;
        let open = matches!(&self.list_menu, Some(ListMenu::Row(r, _, false)) if r == id);
        let mut el = div().flex().flex_none().items_center().opacity(if open { 1. } else { 0. }).group_hover(group, |s| s.opacity(1.));
        for (qi, q) in m.quick.into_iter().enumerate() {
            let (id, act) = (id.clone(), q.act);
            el = el.child(icon_button(("rq", ix * 8 + qi), q.icon, 24., t::fg2()).on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.run_row_act(id.clone(), act.clone(), window, cx);
            })));
        }
        let id = id.clone();
        el = el.child(icon_button(("rm", ix), "ellipsis", 24., t::fg2()).on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
            cx.stop_propagation();
            if crate::ui::popover_just_closed("row-menu") {
                return;
            }
            this.list_menu = if matches!(&this.list_menu, Some(ListMenu::Row(r, _, false)) if *r == id) { None } else { Some(ListMenu::Row(id.clone(), ev.position(), false)) };
            cx.notify();
        })));
        Some(el.into_any_element())
    }

    /// Right-click on a row opens its menu at the pointer.
    pub(super) fn open_row_menu(&mut self, id: RowId, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        if self.panel != Panel::Databases && row_menu::for_row(&self.store, &id, Utc::now(), false).is_some() {
            self.list_menu = Some(ListMenu::Row(id, ev.position, false));
            cx.notify();
        }
    }

    /// The open row menu, floating at the point it was opened from.
    pub(super) fn render_row_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(ListMenu::Row(id, at, drawer)) = &self.list_menu else { return None };
        let m = row_menu::for_row(&self.store, id, Utc::now(), *drawer)?;
        let mut menu = ui::menu_box("row-menu", 200.).on_mouse_down_out(cx.listener(|this, _, _, cx| {
            crate::ui::popover_closed("row-menu");
            this.list_menu = None;
            cx.notify();
        }));
        for (gi, group) in m.menu.into_iter().enumerate() {
            if gi > 0 {
                menu = menu.child(ui::menu_separator());
            }
            for (ei, entry) in group.into_iter().enumerate() {
                let (id, act) = (id.clone(), entry.act);
                menu = menu.child(ui::menu_item(("row-mi", gi * 16 + ei), Some(entry.icon), entry.label, entry.destructive, false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.run_row_act(id.clone(), act.clone(), window, cx);
                    }),
                ));
            }
        }
        Some(deferred(anchored().position(*at).snap_to_window_with_margin(px(8.)).child(menu)).with_priority(2).into_any_element())
    }

    /// The drawer header's "…" button (DetailDrawer's More actions), for the
    /// selected row's kind. None for kinds without a menu.
    pub(super) fn drawer_more(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = self.selected.clone().filter(|_| self.panel != Panel::Databases)?;
        row_menu::for_row(&self.store, &id, Utc::now(), true)?;
        Some(
            icon_button("drawer-more", "ellipsis", 26., t::fg2())
                .ml_auto()
                .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if crate::ui::popover_just_closed("row-menu") {
                        return;
                    }
                    this.list_menu = if matches!(&this.list_menu, Some(ListMenu::Row(_, _, true))) { None } else { Some(ListMenu::Row(id.clone(), ev.position(), true)) };
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}
