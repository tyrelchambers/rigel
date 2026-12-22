//! Assistant page pieces ported from apps/web/src/panels/assistant:
//! the Permissions tab (tabs/PermissionsTab.tsx, permissions/*: Simple and
//! Advanced views over a staged RbacPolicy, the review diff, save to all
//! clusters and copy to clusters), the Activity tab's ActivityCard with its
//! Revert, the full-activity dialog (AssistantContext.tsx), "Grant a role"
//! (GrantRoleButton.tsx) and the agent update indicator (AgentUpdate.tsx).
//!
//! Policy writes mirror the server's setRbac for each target context: store
//! the policy in assistant-config, then write the ClusterRole's rules. Both go
//! through the batch confirm sheet as exact kubectl commands.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, FontWeight, MouseButton, Rgba, div, prelude::*, px};
use serde_json::{Value, json};

use crate::actions::Action;
use crate::assistant_model as m;
use crate::assistant_page::{AssistantPage, Derived, Tab, eid};
use crate::image_updates::{self as iu, UpdateResult};
use crate::store::Store;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

// ── store-derived inputs ──────────────────────────────────────────────────

/// What these pieces read from the store, next to the page's `Derived`.
#[derive(Default)]
pub struct Extra {
    /// assistant-backups data: backupRef -> pre-mutation YAML.
    pub backups: BTreeMap<String, String>,
    /// The live ClusterRole's rules (None while unread or rule-less: never drift).
    pub live_rules: Option<Vec<Value>>,
    /// The agent container's (image, name).
    pub agent: Option<(String, String)>,
    /// ConfigMaps have loaded, so the stored policy is known.
    pub config_loaded: bool,
}

/// `pickAgentContainer`: the container named "agent", else the first; needs an image and a name.
pub fn pick_agent_container(containers: &Value) -> Option<(String, String)> {
    let list = containers.as_array()?;
    let c = list.iter().find(|c| c["name"] == "agent").or_else(|| list.first())?;
    Some((c["image"].as_str().filter(|s| !s.is_empty())?.to_string(), c["name"].as_str().filter(|s| !s.is_empty())?.to_string()))
}

pub fn extra(store: &Store, state_ns: &str) -> Extra {
    let cms = store.of("configmaps");
    let backups = cms
        .get(&(state_ns.to_string(), "assistant-backups".to_string()))
        .and_then(|c| c["data"].as_object())
        .map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect())
        .unwrap_or_default();
    let live_rules = store.of("clusterroles").get(&(String::new(), m::DEPLOYMENT_NAME.to_string())).and_then(|r| r["rules"].as_array().cloned());
    let agent = store.deployments.values().find(|d| d.name == m::DEPLOYMENT_NAME && m::is_managed(&d.labels)).and_then(|d| pick_agent_container(&d.containers));
    Extra { backups, live_rules, agent, config_loaded: !cms.is_empty() }
}

// ── pure helpers ───────────────────────────────────────────────────────────

/// `nameSuggestion` (GrantRoleButton.tsx): `rigel-assistant-<role>` as a valid name.
pub fn grant_name_suggestion(role: &str) -> String {
    if role.is_empty() {
        return String::new();
    }
    let lower = format!("{}-{role}", m::DEPLOYMENT_NAME).to_lowercase();
    let mut s = String::new();
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-' {
            s.push(c);
        } else if !s.ends_with('-') {
            s.push('-');
        }
    }
    s.trim_matches('-').chars().take(253).collect()
}

// ── state ──────────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct PermsState {
    all_activity: bool,
    expanded: HashSet<String>,
    copied: Option<String>,
    /// The checked image, when, and its result (None while checking).
    update: Option<(String, Instant, Option<UpdateResult>)>,
}

impl AssistantPage {
    pub fn open_permissions(&mut self, cx: &mut Context<Self>) {
        self.tab = Tab::Overview;
        self.menu = None;
        cx.notify();
    }

    // ── activity ────────────────────────────────────────────────────────

    /// ActivityCard.tsx: the Activity tab's audit card, with command and Revert.
    pub fn audit_card(&mut self, e: &m::AuditEntry, d: &Derived, cx: &mut Context<Self>) -> AnyElement {
        let id = format!("{}|{}|{}|{}", e.at, e.fingerprint, e.proposal.as_deref().unwrap_or(""), e.outcome);
        let open = self.perms.expanded.contains(&id);
        let can_expand = m::can_expand(&e.detail, e.analysis.as_deref());
        let (st_icon, st_color) = match e.outcome.as_str() {
            "success" => ("circle-check", t::ok()),
            "failure" => ("circle-alert", t::bad()),
            "queued" => ("clock", t::warn()),
            _ => ("triangle-alert", t::warn()),
        };
        let toggle = |this: &mut Self, id: &str, cx: &mut Context<Self>| {
            if !this.perms.expanded.remove(id) {
                this.perms.expanded.insert(id.to_string());
            }
            cx.notify();
        };
        let mut right = div().flex().flex_none().items_center().gap(px(12.));
        if let Some(l) = m::actor_label(e.actor.as_deref()) {
            right = right.child(mono(10.).px(px(8.)).py(px(2.)).rounded(px(4.8)).bg(t::white_a(0x0d)).text_color(t::fg3()).child(l.to_uppercase()));
        }
        if !e.tier.is_empty() {
            right = right.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(4.8))
                    .bg(t::white_a(0x0d))
                    .child(div().size(px(6.)).rounded_full().bg(t::fg3()))
                    .child(mono(10.).text_color(t::fg3()).child(m::tier_label(&e.tier).to_uppercase())),
            );
        }
        right = right.child(mono(12.).text_color(t::fg3()).child(m::relative_time(&e.at, chrono::Utc::now())));
        if can_expand {
            let tid = id.clone();
            right = right.child(
                div()
                    .id(eid(format!("as-ac-x-{id}")))
                    .cursor_pointer()
                    .child(icon(if open { "chevron-up" } else { "chevron-down" }, 16., t::fg3()))
                    .on_click(cx.listener(move |this, _, _, cx| toggle(this, &tid, cx))),
            );
        }
        let backup = e.backup_ref.as_ref().and_then(|r| d.extra.backups.get(r)).cloned();
        let mut card = div()
            .id(eid(format!("as-ac-{id}")))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(18.))
            .rounded(px(8.4))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(div().flex().min_w(px(0.)).items_center().gap(px(10.)).child(icon(st_icon, 18., st_color)).child(mono(13.).font_weight(FontWeight::SEMIBOLD).overflow_hidden().text_ellipsis().whitespace_nowrap().child(e.incident.clone())))
                    .child(right),
            );
        if let Some(p) = e.proposal.as_ref().filter(|p| !p.is_empty()) {
            card = card.child(sans(13.).font_weight(FontWeight::MEDIUM).child(p.clone()));
        }
        if let Some(c) = e.command.clone().filter(|c| !c.is_empty()) {
            let copied = self.perms.copied.as_deref() == Some(id.as_str());
            let (cid, text) = (id.clone(), c.clone());
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(4.8))
                    .border_1()
                    .border_color(t::border())
                    .bg(t::sunken())
                    .child(mono(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::accent()).child("$"))
                    .child(mono(12.).flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(t::fg2()).child(c))
                    .child(
                        div()
                            .id(eid(format!("as-ac-copy-{id}")))
                            .cursor_pointer()
                            .child(icon(if copied { "check" } else { "copy" }, 14., if copied { t::ok() } else { t::fg3() }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                                this.perms.copied = Some(cid.clone());
                                cx.notify();
                                cx.spawn(async move |this, cx| {
                                    cx.background_executor().timer(Duration::from_millis(1500)).await;
                                    let _ = this.update(cx, |p, cx| {
                                        p.perms.copied = None;
                                        cx.notify();
                                    });
                                })
                                .detach();
                            })),
                    ),
            );
        }
        if !e.detail.is_empty() {
            let detail = if open { e.detail.clone() } else { e.detail.lines().take(2).collect::<Vec<_>>().join("\n") };
            card = card.child(mono(12.).text_color(t::fg2()).child(detail));
        }
        if let Some(a) = e.analysis.as_ref().filter(|a| !a.is_empty()) {
            let text = if open { a.clone() } else { a.lines().take(3).collect::<Vec<_>>().join("\n") };
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().flex().child(div().flex().items_center().gap(px(6.)).px(px(8.)).py(px(2.)).rounded(px(4.8)).bg(t::accent().alpha(0.08)).child(icon("rigel", 10., t::fg())).child(mono(10.).text_color(t::accent()).child("AI ANALYSIS"))))
                    .child(sans(12.).line_height(px(18.6)).text_color(t::fg2()).child(text)),
            );
        }
        if can_expand && !open {
            let tid = id.clone();
            card = card.child(div().flex().child(div().id(eid(format!("as-ac-more-{id}"))).cursor_pointer().child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child("Show more")).on_click(cx.listener(move |this, _, _, cx| toggle(this, &tid, cx)))));
        }
        if let Some(yaml) = backup {
            let label = e.proposal.clone().unwrap_or_else(|| e.incident.clone());
            card = card.child(div().flex().child(ui::button(eid(format!("as-ac-revert-{id}")), Some("rotate-ccw"), "Revert").on_click(cx.listener(move |this, _, _, cx| this.revert(&yaml, &label, cx)))));
        }
        let (fp, ns, silenced) = (e.fingerprint.clone(), d.ns(), m::silenced(&d.config));
        card.on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| this.silence(&ns, silenced.clone(), &fp, cx))).into_any_element()
    }

    /// The revert dialog: re-apply the agent's pre-mutation snapshot.
    fn revert(&mut self, yaml: &str, label: &str, cx: &mut Context<Self>) {
        let a = Action {
            kind: "applyManifest".into(),
            label: Some(format!("Revert \"{label}\"?")),
            manifest: Some(yaml.to_string()),
            notice: Some("Re-applies the pre-mutation snapshot the agent captured. Review the exact YAML before it runs.".into()),
            ..Default::default()
        };
        self.emit_confirm(a, cx);
    }

    /// Right-click on an audit row: add its incident to the silenced set.
    fn silence(&mut self, ns: &str, mut s: BTreeSet<String>, fp: &str, cx: &mut Context<Self>) {
        s.insert(fp.to_string());
        let mut u = BTreeMap::new();
        u.insert("silenced".to_string(), s.into_iter().collect::<Vec<_>>().join("\n"));
        self.patch_config(ns, "Silence this incident", u, None, cx);
    }

    /// "See all" (shown past one page): opens the full-activity dialog.
    pub fn see_all_link(&mut self, n: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        (n > 10).then(|| {
            div()
                .id("as-see-all")
                .cursor_pointer()
                .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child("See all"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.perms.all_activity = true;
                    cx.notify();
                }))
                .into_any_element()
        })
    }

    // ── status strip ────────────────────────────────────────────────────

    /// AgentUpdate: the running agent image against its registry, with an Update
    /// action (setImage). Nothing until a result is in.
    pub fn agent_update(&mut self, d: &Derived, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (image, container) = d.extra.agent.clone()?;
        let stale = self.perms.update.as_ref().is_none_or(|(img, at, _)| *img != image || at.elapsed() > Duration::from_secs(600));
        if stale && !self.demo {
            self.perms.update = Some((image.clone(), Instant::now(), None));
            let img = image.clone();
            let task = cx.background_spawn(async move { iu::check_image(&img) });
            cx.spawn(async move |this, cx| {
                let r = task.await;
                let _ = this.update(cx, |p, cx| {
                    if let Some(u) = p.perms.update.as_mut().filter(|u| u.0 == image) {
                        u.2 = Some(r);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        let r = self.perms.update.as_ref().filter(|(img, ..)| Some(img) == d.extra.agent.as_ref().map(|a| &a.0)).and_then(|(_, _, r)| r.clone())?;
        let divider = div().w(px(1.)).h(px(22.)).flex_none().bg(t::border_strong());
        let amber = t::warn();
        let row = div().flex().items_center().gap(px(12.));
        if let (true, Some(latest)) = (r.update_available, r.latest.clone()) {
            let ns = d.ns();
            let img = d.extra.agent.as_ref().map(|a| a.0.clone()).unwrap_or_default();
            return Some(
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(amber.alpha(0.3))
                        .bg(amber.alpha(0.1))
                        .child(icon("circle-arrow-up", 14., amber))
                        .children(r.current_tag.clone().map(|c| mono(12.).text_color(t::fg3()).child(format!("{c} →"))))
                        .child(mono(12.).font_weight(FontWeight::SEMIBOLD).text_color(amber).child(latest.clone())),
                )
                .child(
                    div()
                        .id("as-agent-update")
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(amber.alpha(0.3))
                        .bg(amber.alpha(0.06))
                        .cursor_pointer()
                        .hover(|s| s.bg(amber.alpha(0.12)).border_color(amber.alpha(0.5)))
                        .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(amber).child("Update"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let a = Action {
                                kind: "setImage".into(),
                                label: Some(format!("Update agent to {latest}")),
                                name: Some(m::DEPLOYMENT_NAME.into()),
                                namespace: Some(ns.clone()),
                                resource_kind: Some("deployment".into()),
                                container: Some(container.clone()),
                                image: Some(iu::with_tag(&img, &latest)),
                                ..Default::default()
                            };
                            this.emit_confirm(a, cx);
                        })),
                )
                .child(divider)
                .into_any_element(),
            );
        }
        let status = if r.kind == "unknown" {
            div().flex().items_center().gap(px(6.)).child(icon("cloud-off", 14., t::fg3())).child(sans(12.).text_color(t::fg3()).child("Couldn't check for updates")).child(icon("info", 12., t::fg3()))
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon("check", 14., t::ok()))
                .child(sans(12.).text_color(t::fg3()).child("Up to date"))
                .children(r.current_tag.clone().map(|c| mono(12.).text_color(t::fg3()).child(c)))
        };
        Some(row.child(status).child(divider).into_any_element())
    }

    // ── dialogs ─────────────────────────────────────────────────────────

    pub fn perms_dialogs(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.perms.all_activity {
            return Some(self.all_activity_dialog(d, cx));
        }
        None
    }

    fn close_perms_dialog(&mut self, cx: &mut Context<Self>) {
        self.perms.all_activity = false;
        cx.notify();
    }

    /// The full-activity dialog: every audit entry as a compact row.
    fn all_activity_dialog(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let audit: Vec<m::AuditEntry> = d.state.as_ref().map(|s| s.audit.clone()).unwrap_or_default();
        let ns = d.ns();
        let mut list = div().flex().flex_col().gap(px(8.));
        for (i, e) in audit.iter().enumerate() {
            let (glyph, color): (&str, Rgba) = match e.outcome.as_str() {
                "success" => ("✓", crate::theme::ok_soft()),
                "failure" => ("✗", crate::theme::bad_soft()),
                "queued" => ("▸", crate::theme::warn_soft()),
                _ => ("•", t::fg3()),
            };
            let backup = e.backup_ref.as_ref().and_then(|r| d.extra.backups.get(r)).cloned();
            let (fp, sns, silenced) = (e.fingerprint.clone(), ns.clone(), m::silenced(&d.config));
            let mut row = div()
                .id(eid(format!("as-all-{i}")))
                .flex()
                .flex_col()
                .p(px(8.))
                .rounded(px(6.))
                .border_1()
                .border_color(t::border())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(sans(13.).text_color(color).child(glyph))
                        .child(mono(13.).font_weight(FontWeight::MEDIUM).overflow_hidden().text_ellipsis().whitespace_nowrap().child(e.incident.clone()))
                        .child(div().flex_1())
                        .child(mono(10.).text_color(t::fg3()).child(m::relative_time(&e.at, chrono::Utc::now()))),
                )
                .children(e.proposal.clone().map(|p| sans(13.).mt(px(4.)).text_color(t::fg3()).child(p)))
                .children(e.command.clone().map(|c| mono(10.).text_color(t::fg3()).child(c)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| this.silence(&sns, silenced.clone(), &fp, cx)));
            if let Some(yaml) = backup {
                let label = e.proposal.clone().unwrap_or_else(|| e.incident.clone());
                row = row.child(div().flex().mt(px(4.)).child(ui::button(eid(format!("as-all-rev-{i}")), None, "Revert").on_click(cx.listener(move |this, _, _, cx| this.revert(&yaml, &label, cx)))));
            }
            list = list.child(row);
        }
        modal("as-all-activity", &format!("Activity — {} entries", audit.len()), div().child(list), None, 672., cx)
    }
}

/// A centred dialog over the page; clicking the scrim closes it.
fn modal(id: &'static str, title: &str, body: gpui::Div, footer: Option<gpui::Div>, width: f32, cx: &mut Context<AssistantPage>) -> AnyElement {
    crate::modal::backdrop(id)
        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_perms_dialog(cx)))
        .child(
            crate::modal::card("as-perm-modal", width, crate::modal::Kind::Run)
                .max_h(px(640.))
                .overflow_y_scroll()
                .child(sans(15.).font_weight(FontWeight::SEMIBOLD).px(px(20.)).pt(px(18.)).pb(px(8.)).child(title.to_string()))
                .child(body.px(px(20.)).pb(px(16.)))
                .children(footer.map(|f| f.flex().justify_end().gap(px(8.)).px(px(18.)).py(px(12.)).border_t_1().border_color(t::border()))),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grant_name_suggestions() {
        assert_eq!(grant_name_suggestion("view"), "rigel-assistant-view");
        assert_eq!(grant_name_suggestion("system:controller:Foo"), "rigel-assistant-system-controller-foo");
        assert_eq!(grant_name_suggestion(""), "");
    }

    #[test]
    fn picks_agent_container() {
        let c = json!([{"name": "sidecar", "image": "busybox:1"}, {"name": "agent", "image": "ghcr.io/x/rigel-assistant:0.1.415"}]);
        assert_eq!(pick_agent_container(&c), Some(("ghcr.io/x/rigel-assistant:0.1.415".into(), "agent".into())));
        assert_eq!(pick_agent_container(&json!([{"name": "app", "image": "ghcr.io/x/y:1"}])), Some(("ghcr.io/x/y:1".into(), "app".into())));
        assert_eq!(pick_agent_container(&json!([])), None);
        assert_eq!(pick_agent_container(&Value::Null), None);
        assert_eq!(pick_agent_container(&json!([{"name": "agent"}])), None);
    }
}
