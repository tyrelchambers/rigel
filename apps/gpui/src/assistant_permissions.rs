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
use crate::assistant_model::{self as m, Policy};
use crate::assistant_page::{AssistantEvent, AssistantPage, Derived, Tab, command, eid, primary_button};
use crate::image_updates::{self as iu, UpdateResult};
use crate::rbac_policy::{self as rp, CapState, MATRIX_RESOURCES, PolicyRisk, VERBS};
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

/// `stagedDiff`: the pending change between the applied and staged policy.
pub fn staged_diff(applied: &Policy, staged: &Policy) -> (rp::PolicyDiff, usize) {
    let d = rp::diff_policies(applied, staged);
    let n = d.added.len() + d.removed.len();
    (d, n)
}

/// `humanizeCell`: `apiGroup|resource|verb` as "<verb> <resource>".
pub fn humanize_cell(c: &str) -> String {
    let p: Vec<&str> = c.split('|').collect();
    format!("{} {}", p.get(2).unwrap_or(&""), p.get(1).unwrap_or(&""))
}

/// The stored policy (assistant-config `rbacPolicy`), DEFAULT_POLICY when absent.
pub fn applied_policy(config: &m::Config) -> Policy {
    config.get("rbacPolicy").filter(|s| !s.is_empty()).map(|s| rp::parse_policy(Some(s))).unwrap_or_else(rp::default_policy)
}

/// `setRbac` for each context: persist the policy, then write the ClusterRole's
/// rules (baseline + policy). `None` targets the active context.
pub fn set_rbac_actions(ns: &str, policy: &Policy, contexts: &[(Option<String>, String)]) -> Vec<Action> {
    let mut updates = BTreeMap::new();
    updates.insert("rbacPolicy".to_string(), rp::serialize_policy(policy));
    let rules: Vec<Value> = m::cluster_role_rules(policy).iter().map(|r| json!({"apiGroups": r.api_groups, "resources": r.resources, "verbs": r.verbs})).collect();
    let patch = json!({ "rules": rules }).to_string();
    let mut out = Vec::new();
    for (target, name) in contexts {
        let mut save = command(m::config_patch_args(ns, &updates));
        save.label = Some(format!("Save the permissions policy · {name}"));
        save.target_context = target.clone();
        let mut role = command(["patch", "clusterrole", m::DEPLOYMENT_NAME, "--type=merge", "-p", &patch].map(String::from).to_vec());
        role.label = Some(format!("Apply ClusterRole {} · {name}", m::DEPLOYMENT_NAME));
        role.target_context = target.clone();
        out.extend([save, role]);
    }
    out
}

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

/// Kubeconfig contexts with the assistant installed in `ns` (a Deployment we
/// manage), flagging the active one. Read-only; one `kubectl get` per context.
fn discover_installed(ns: &str, active: &str) -> Vec<(String, bool)> {
    let names: Vec<String> = kube::config::Kubeconfig::read().map(|k| k.contexts.into_iter().map(|c| c.name).collect()).unwrap_or_default();
    std::thread::scope(|s| {
        let jobs: Vec<_> = names
            .iter()
            .map(|c| {
                s.spawn(move || {
                    let argv = ["kubectl", "--context", c, "get", "deployment", m::DEPLOYMENT_NAME, "-n", ns, "-o", "json"].map(String::from);
                    let r = crate::actions::execute(&argv, None);
                    r.ok && serde_json::from_str::<Value>(&r.output).is_ok_and(|v| m::is_managed(&v["metadata"]["labels"]))
                })
            })
            .collect();
        names.iter().zip(jobs).filter_map(|(n, j)| j.join().unwrap_or(false).then(|| (n.clone(), n == active))).collect()
    })
}

// ── state ──────────────────────────────────────────────────────────────────

pub enum PermsDialog {
    /// ReviewDialog: apply the staged policy to these (target, name) contexts.
    Review { contexts: Vec<(Option<String>, String)>, label: String },
    /// CopyToClustersDialog: the other installed clusters picked so far.
    Copy { checked: BTreeSet<String> },
}

#[derive(Default)]
pub struct PermsState {
    advanced: bool,
    /// The staged edit, seeded once per context from the stored policy.
    staged: Option<(String, Policy)>,
    dialog: Option<PermsDialog>,
    apply_menu: bool,
    /// When a click outside last closed the menu (so its own trigger doesn't reopen it).
    menu_closed: Option<Instant>,
    /// (context, namespace) the discovery ran for; None while it runs.
    installed: Option<((String, String), Option<Vec<(String, bool)>>)>,
    all_activity: bool,
    expanded: HashSet<String>,
    copied: Option<String>,
    /// The checked image, when, and its result (None while checking).
    update: Option<(String, Instant, Option<UpdateResult>)>,
}

impl AssistantPage {
    pub fn open_permissions(&mut self, cx: &mut Context<Self>) {
        self.tab = Tab::Permissions;
        self.menu = None;
        cx.notify();
    }

    fn installed_list(&self) -> Vec<(String, bool)> {
        self.perms.installed.as_ref().and_then(|(_, l)| l.clone()).unwrap_or_default()
    }

    fn ensure_installed(&mut self, ns: &str, cx: &mut Context<Self>) {
        let key = (self.context.clone(), ns.to_string());
        if self.demo || self.perms.installed.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        self.perms.installed = Some((key.clone(), None));
        let (ns, active) = (ns.to_string(), self.context.clone());
        let task = cx.background_spawn(async move { discover_installed(&ns, &active) });
        cx.spawn(async move |this, cx| {
            let got = task.await;
            let _ = this.update(cx, |p, cx| {
                if p.perms.installed.as_ref().is_some_and(|(k, _)| *k == key) {
                    p.perms.installed = Some((key, Some(got)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn staged_policy(&mut self, d: &Derived) -> Policy {
        let applied = applied_policy(&d.config);
        match &self.perms.staged {
            Some((ctx, p)) if *ctx == self.context => p.clone(),
            _ if d.extra.config_loaded => {
                self.perms.staged = Some((self.context.clone(), applied.clone()));
                applied
            }
            _ => applied,
        }
    }

    fn set_staged(&mut self, p: Policy, cx: &mut Context<Self>) {
        self.perms.staged = Some((self.context.clone(), p));
        cx.notify();
    }

    fn push_policy(&mut self, ns: &str, policy: &Policy, contexts: &[(Option<String>, String)], cx: &mut Context<Self>) {
        cx.emit(AssistantEvent::Batch(set_rbac_actions(ns, policy, contexts)));
    }

    /// (target, name) for a kubeconfig context: None targets the active one.
    fn target(&self, name: &str) -> (Option<String>, String) {
        ((name != self.context).then(|| name.to_string()), name.to_string())
    }

    // ── permissions tab ─────────────────────────────────────────────────

    pub fn render_permissions(&mut self, d: &Rc<Derived>, cx: &mut Context<Self>) -> AnyElement {
        let ns = d.ns();
        self.ensure_installed(&ns, cx);
        let applied = applied_policy(&d.config);
        let staged = self.staged_policy(d);
        let (_, count) = staged_diff(&applied, &staged);
        let drift = d.extra.live_rules.as_ref().is_some_and(|r| !m::live_matches_policy(r, &applied));
        let active = self.context.clone();
        let installed = self.installed_list();
        let has_others = installed.iter().any(|(n, _)| *n != active);

        let segment = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .flex()
                .items_center()
                .h(px(28.))
                .px(px(12.))
                .rounded(px(4.8))
                .cursor_pointer()
                .bg(if on { t::white_a(0x14) } else { t::transparent() })
                .child(sans(13.).font_weight(FontWeight::MEDIUM).text_color(if on { t::fg() } else { t::fg2() }).child(label))
        };
        let adv = self.perms.advanced;
        let header = div()
            .flex()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .max_w(px(560.))
                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child("Permissions"))
                    .child(sans(12.).text_color(t::fg3()).child("What this cluster's assistant is allowed to do. Saved as a ClusterRole and live on the next API call — no restart.")),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .p(px(3.))
                    .gap(px(2.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border())
                    .child(segment("as-perm-simple", "Simple", !adv).on_click(cx.listener(|this, _, _, cx| {
                        this.perms.advanced = false;
                        cx.notify();
                    })))
                    .child(segment("as-perm-adv", "Advanced", adv).on_click(cx.listener(|this, _, _, cx| {
                        this.perms.advanced = true;
                        cx.notify();
                    }))),
            );
        let mut col = div().flex().flex_col().gap(px(14.)).child(header);
        if drift {
            let (rns, policy, tgt) = (ns.clone(), applied.clone(), self.target(&active));
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::warn().alpha(0.3))
                    .bg(t::warn().alpha(0.1))
                    .child(sans(12.).text_color(crate::theme::warn_soft()).child("This cluster's live permissions differ from your saved policy."))
                    .child(ui::button("as-perm-reapply", None, "Re-apply").on_click(cx.listener(move |this, _, _, cx| this.push_policy(&rns, &policy, std::slice::from_ref(&tgt), cx)))),
            );
        }
        col = col.child(if adv { self.advanced_view(&staged, cx) } else { self.simple_view(&staged, cx) });

        // Footer: pending count, Apply, and the more-options chevron.
        let label = format!("Active cluster · {active}");
        let apply_target = vec![self.target(&active)];
        let chevron = div()
            .id("as-perm-more")
            .flex()
            .items_center()
            .ml(px(4.))
            .px(px(6.))
            .h(px(30.))
            .rounded(px(4.8))
            .border_1()
            .border_color(t::border())
            .bg(t::sunken())
            .child(icon("chevron-down", 16., t::fg2()));
        let chevron = if has_others {
            chevron.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                let just_closed = this.perms.menu_closed.is_some_and(|at| at.elapsed() < Duration::from_millis(250));
                this.perms.apply_menu = !this.perms.apply_menu && !just_closed;
                cx.notify();
            }))
        } else {
            chevron.opacity(0.4)
        };
        let mut apply_group = div()
            .relative()
            .flex()
            .items_center()
            .child(primary_button("as-perm-apply", "Apply", count > 0).when(count > 0, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    this.perms.dialog = Some(PermsDialog::Review { contexts: apply_target.clone(), label: label.clone() });
                    cx.notify();
                }))
            }))
            .child(chevron);
        if self.perms.apply_menu && has_others {
            let all: Vec<(Option<String>, String)> = installed.iter().map(|(n, _)| self.target(n)).collect();
            let n = all.len();
            let item = |id: &'static str, text: String, enabled: bool| {
                div()
                    .id(id)
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(4.8))
                    .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(t::white_a(0x0d))))
                    .child(sans(13.).text_color(if enabled { t::fg() } else { t::fg3() }).child(text))
            };
            let menu = div()
                .id("as-perm-menu")
                .absolute()
                .top(px(34.))
                .right(px(0.))
                .w(px(220.))
                .p(px(4.))
                .rounded(px(8.4))
                .bg(t::elevated())
                .border_1()
                .border_color(t::border_strong())
                .shadow(crate::theme::popover_shadow())
                .child(item("as-perm-all", format!("Save to all clusters ({n})"), count > 0).when(count > 0, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        this.perms.apply_menu = false;
                        this.perms.dialog = Some(PermsDialog::Review { contexts: all.clone(), label: format!("All installed clusters ({n})") });
                        cx.notify();
                    }))
                }))
                .child(item("as-perm-copy", "Copy to clusters…".into(), true).on_click(cx.listener(|this, _, _, cx| {
                    this.perms.apply_menu = false;
                    this.perms.dialog = Some(PermsDialog::Copy { checked: BTreeSet::new() });
                    cx.notify();
                })))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.perms.apply_menu = false;
                    this.perms.menu_closed = Some(Instant::now());
                    cx.notify();
                }));
            apply_group = apply_group.child(gpui::deferred(menu).with_priority(1));
        }
        col.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .pt(px(12.))
                .border_t_1()
                .border_color(t::border())
                .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(if count == 0 { t::transparent() } else { crate::theme::warn_soft() }).child(format!("{count} change{} pending", if count == 1 { "" } else { "s" })))
                .child(apply_group),
        )
        .into_any_element()
    }

    /// SimpleView: one row per capability with its risk chip and toggle.
    fn simple_view(&mut self, staged: &Policy, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().rounded(px(8.4)).border_1().border_color(t::border()).bg(t::elevated());
        for (i, cap) in rp::capabilities().into_iter().enumerate() {
            let state = rp::capability_state(staged, cap.id);
            let chip = match cap.risk {
                PolicyRisk::Safe => None,
                PolicyRisk::Secret => Some((cap.risk_label.unwrap_or("Secrets"), crate::theme::bad_soft(), t::bad().alpha(0.15))),
                PolicyRisk::Destructive => Some((cap.risk_label.unwrap_or("Destructive"), crate::theme::warn_soft(), t::warn().alpha(0.15))),
            };
            let control: AnyElement = if cap.baseline {
                sans(11.).flex_none().font_weight(FontWeight::SEMIBOLD).px(px(10.)).py(px(4.)).rounded_full().bg(t::accent_dim()).text_color(t::accent()).child("Always on").into_any_element()
            } else {
                let (id, sp) = (cap.id, staged.clone());
                let track = div().id(eid(format!("as-cap-{id}"))).flex().flex_none().items_center().w(px(36.)).h(px(20.)).p(px(2.)).rounded_full().cursor_pointer();
                let track = match state {
                    CapState::Partial => track.justify_center().bg(t::accent_dim()).child(icon("minus", 12., t::accent())),
                    CapState::On => track.justify_end().bg(t::accent()).child(div().size(px(16.)).rounded_full().bg(t::fg())),
                    CapState::Off => track.bg(t::white_a(0x26)).child(div().size(px(16.)).rounded_full().bg(t::fg())),
                };
                // Partial clears the capability, like the dash-marked pill.
                let on = state == CapState::Off;
                track.on_click(cx.listener(move |this, _, _, cx| this.set_staged(rp::set_capability(&sp, id, on), cx))).into_any_element()
            };
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .px(px(22.))
                    .py(px(14.))
                    .when(i > 0, |d| d.border_t_1().border_color(t::border()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).child(cap.label))
                                    .children(chip.map(|(text, fg, bg)| sans(10.).font_weight(FontWeight::SEMIBOLD).px(px(8.)).py(px(2.)).rounded_full().bg(bg).text_color(fg).child(text.to_uppercase()))),
                            )
                            .child(sans(12.).text_color(t::fg3()).child(cap.description)),
                    )
                    .child(control),
            );
        }
        list.into_any_element()
    }

    /// AdvancedView: the resource x verb matrix, grouped by apiGroup.
    fn advanced_view(&mut self, staged: &Policy, cx: &mut Context<Self>) -> AnyElement {
        const RES_W: f32 = 220.;
        let cell_w = |d: gpui::Div| d.flex_1().min_w(px(48.)).flex().justify_center();
        let mut table = div().flex().flex_col().min_w(px(560.)).child(
            div()
                .flex()
                .items_center()
                .px(px(16.))
                .py(px(10.))
                .border_b_1()
                .border_color(t::border())
                .child(mono(10.).w(px(RES_W)).text_color(t::fg3()).child("RESOURCE"))
                .children(VERBS.iter().map(|v| cell_w(div()).child(mono(10.).text_color(t::fg3()).child(v.to_uppercase())))),
        );
        let mut groups: Vec<&str> = Vec::new();
        for r in MATRIX_RESOURCES {
            if !groups.contains(&r.api_group) {
                groups.push(r.api_group);
            }
        }
        for g in groups {
            table = table.child(div().px(px(16.)).py(px(6.)).bg(t::white_a(0x08)).child(mono(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child(if g.is_empty() { "core" } else { g })));
            for r in MATRIX_RESOURCES.iter().filter(|r| r.api_group == g) {
                let allowed = r.only_verbs.unwrap_or(&VERBS);
                let mut row = div()
                    .flex()
                    .items_center()
                    .px(px(16.))
                    .py(px(8.))
                    .border_b_1()
                    .border_color(t::border().alpha(0.6))
                    .when(r.secret, |d| d.bg(t::bad().alpha(0.04)))
                    .child(div().w(px(RES_W)).flex().items_center().gap(px(6.)).child(mono(12.).child(r.resource)).when(r.secret, |d| d.child(icon("lock", 12., crate::theme::bad_soft()))));
                for v in VERBS {
                    let c = rp::cell(r.api_group, r.resource, v);
                    let baseline = rp::is_baseline_read_cell(&c);
                    let checked = baseline || rp::has_cell(staged, &c);
                    let enabled = allowed.contains(&v) && !baseline;
                    let mut b = div()
                        .id(eid(format!("as-cell-{c}")))
                        .size(px(15.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(3.6))
                        .border_1()
                        .border_color(if checked { t::accent() } else { t::border_strong() })
                        .when(checked, |d| d.bg(t::accent()).child(icon("check", 11., t::inverse())))
                        .when(!enabled, |d| d.opacity(0.2));
                    if enabled {
                        let sp = staged.clone();
                        b = b.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.set_staged(rp::toggle_cell(&sp, &c, !checked), cx)));
                    }
                    row = row.child(cell_w(div()).child(b));
                }
                table = table.child(row);
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().id("as-perm-matrix").overflow_x_scroll().rounded(px(8.4)).border_1().border_color(t::border()).bg(t::elevated()).child(table))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .child(icon("lock", 14., t::fg3()))
                    .child(sans(12.).text_color(t::fg3()).child("Secrets and roles / rolebindings aren't editable here — the assistant can never read secrets or escalate itself. Reads are always on (a non-editable baseline).")),
            )
            .into_any_element()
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

    // ── overview ────────────────────────────────────────────────────────

    /// GrantRoleButton: binds the assistant's ServiceAccount to a chosen role.
    pub fn grant_role_button(&mut self, ns: &str, cx: &mut Context<Self>) -> AnyElement {
        let ns = ns.to_string();
        ui::button("as-grant-role", Some("shield-plus"), "Grant a role").on_click(cx.listener(move |_, _, _, cx| cx.emit(AssistantEvent::GrantRole(ns.clone())))).into_any_element()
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
        match self.perms.dialog.as_ref()? {
            PermsDialog::Review { contexts, label } => {
                let (contexts, label) = (contexts.clone(), label.clone());
                Some(self.review_dialog(d, contexts, label, cx))
            }
            PermsDialog::Copy { checked } => {
                let checked = checked.clone();
                Some(self.copy_dialog(d, checked, cx))
            }
        }
    }

    fn diff_list(applied: &Policy, staged: &Policy, empty: &'static str) -> gpui::Div {
        let (diff, n) = staged_diff(applied, staged);
        if n == 0 {
            return div().mt(px(12.)).child(sans(13.).text_color(t::fg3()).child(empty));
        }
        div()
            .mt(px(12.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(diff.added.iter().map(|c| mono(12.).text_color(crate::theme::ok()).child(format!("+ {}", humanize_cell(c)))))
            .children(diff.removed.iter().map(|c| mono(12.).text_color(crate::theme::bad_soft()).child(format!("− {}", humanize_cell(c)))))
    }

    fn review_dialog(&mut self, d: &Rc<Derived>, contexts: Vec<(Option<String>, String)>, label: String, cx: &mut Context<Self>) -> AnyElement {
        let applied = applied_policy(&d.config);
        let staged = self.staged_policy(d);
        let (_, n) = staged_diff(&applied, &staged);
        let body = div().flex().flex_col().child(sans(13.).text_color(t::fg2()).child(format!("Applying to {label}."))).child(Self::diff_list(&applied, &staged, "No pending changes."));
        let ns = d.ns();
        let footer = div().child(ui::button("as-rev-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| this.close_perms_dialog(cx)))).child(primary_button("as-rev-apply", "Apply", n > 0).when(n > 0, |b| {
            b.on_click(cx.listener(move |this, _, _, cx| {
                this.close_perms_dialog(cx);
                this.push_policy(&ns, &staged, &contexts, cx);
            }))
        }));
        modal("as-review", "Review changes", body, Some(footer), 520., cx)
    }

    fn copy_dialog(&mut self, d: &Rc<Derived>, checked: BTreeSet<String>, cx: &mut Context<Self>) -> AnyElement {
        let applied = applied_policy(&d.config);
        let staged = self.staged_policy(d);
        let others: Vec<String> = self.installed_list().into_iter().filter(|(_, active)| !active).map(|(n, _)| n).collect();
        let mut body = div()
            .flex()
            .flex_col()
            .child(sans(13.).text_color(t::fg2()).child("Apply this cluster's current permissions to the clusters you select."))
            .child(Self::diff_list(&applied, &staged, "No pending changes — copies the current saved policy."));
        if others.is_empty() {
            body = body.child(sans(13.).mt(px(12.)).text_color(t::fg3()).child("No other installed clusters."));
        } else {
            let mut list = div().mt(px(12.)).flex().flex_col().gap(px(4.));
            for name in &others {
                let on = checked.contains(name);
                let n2 = name.clone();
                list = list.child(
                    div()
                        .id(eid(format!("as-copy-{name}")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .child(
                            div()
                                .size(px(15.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(3.6))
                                .border_1()
                                .border_color(if on { t::accent() } else { t::border_strong() })
                                .when(on, |d| d.bg(t::accent()).child(icon("check", 11., t::inverse()))),
                        )
                        .child(mono(12.).child(name.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(PermsDialog::Copy { checked }) = this.perms.dialog.as_mut()
                                && !checked.remove(&n2)
                            {
                                checked.insert(n2.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            body = body.child(list);
        }
        let selected: Vec<String> = others.into_iter().filter(|n| checked.contains(n)).collect();
        let k = selected.len();
        let label = if k == 0 { "Copy to clusters".to_string() } else { format!("Copy to {k} cluster{}", if k == 1 { "" } else { "s" }) };
        let ns = d.ns();
        let footer = div().child(ui::button("as-copy-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| this.close_perms_dialog(cx)))).child(primary_button("as-copy-go", &label, k > 0).when(k > 0, |b| {
            b.on_click(cx.listener(move |this, _, _, cx| {
                let targets: Vec<(Option<String>, String)> = selected.iter().map(|n| this.target(n)).collect();
                this.close_perms_dialog(cx);
                this.push_policy(&ns, &staged, &targets, cx);
            }))
        }));
        modal("as-copy", "Copy permissions to clusters", body, Some(footer), 520., cx)
    }

    fn close_perms_dialog(&mut self, cx: &mut Context<Self>) {
        self.perms.dialog = None;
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
    div()
        .id(id)
        .absolute()
        .inset_0()
        .occlude()
        .bg(crate::theme::black_a(0x99))
        .flex()
        .justify_center()
        .items_start()
        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_perms_dialog(cx)))
        .child(
            div()
                .id("as-perm-modal")
                .mt(px(80.))
                .w(px(width))
                .max_h(px(640.))
                .overflow_y_scroll()
                .rounded(px(10.8))
                .bg(t::elevated())
                .border_1()
                .border_color(t::border_strong())
                .shadow(crate::theme::popover_shadow())
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(sans(16.).font_weight(FontWeight::SEMIBOLD).px(px(20.)).pt(px(18.)).pb(px(8.)).child(title.to_string()))
                .child(body.px(px(20.)).pb(px(16.)))
                .children(footer.map(|f| f.flex().justify_end().gap(px(8.)).px(px(18.)).py(px(12.)).border_t_1().border_color(t::border()))),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rbac_policy::{cell, default_policy, set_capability};

    #[test]
    fn staged_diff_counts_both_directions() {
        let d = default_policy();
        let next = set_capability(&d, "deleteWorkloads", true);
        let (diff, n) = staged_diff(&d, &next);
        assert!(n > 0 && !diff.added.is_empty());
        assert_eq!(staged_diff(&d, &d).1, 0);
        let removed = Policy { cells: d.cells[1..].to_vec() };
        let (diff, n) = staged_diff(&d, &removed);
        assert_eq!(diff.removed, vec![d.cells[0].clone()]);
        assert_eq!(n, 1);
    }

    #[test]
    fn humanizes_cells() {
        assert_eq!(humanize_cell(&cell("apps", "deployments", "delete")), "delete deployments");
        assert_eq!(humanize_cell(&cell("", "pods", "get")), "get pods");
    }

    #[test]
    fn applied_policy_defaults_when_unset() {
        let mut c = m::Config::new();
        assert_eq!(applied_policy(&c), default_policy());
        c.insert("rbacPolicy".into(), String::new());
        assert_eq!(applied_policy(&c), default_policy());
        let p = set_capability(&default_policy(), "drain", true);
        c.insert("rbacPolicy".into(), rp::serialize_policy(&p));
        assert_eq!(applied_policy(&c), p);
    }

    #[test]
    fn set_rbac_writes_policy_then_role_per_context() {
        let p = set_capability(&default_policy(), "exec", true);
        let acts = set_rbac_actions("agents", &p, &[(None, "here".into()), (Some("other".into()), "other".into())]);
        assert_eq!(acts.len(), 4);
        let args = |a: &Action| a.args.clone().unwrap();
        assert_eq!(&args(&acts[0])[..5], ["patch", "configmap", "assistant-config", "-n", "agents"].map(String::from));
        assert!(args(&acts[0]).last().unwrap().contains("rbacPolicy"));
        assert_eq!(&args(&acts[1])[..4], ["patch", "clusterrole", "rigel-assistant", "--type=merge"].map(String::from));
        let body: Value = serde_json::from_str(args(&acts[1]).last().unwrap()).unwrap();
        assert!(m::live_matches_policy(body["rules"].as_array().unwrap(), &p));
        assert_eq!(acts[0].target_context, None);
        assert_eq!(acts[3].target_context.as_deref(), Some("other"));
        let argv = crate::actions::full_argv(&acts[3], "here").unwrap();
        assert_eq!(&argv[..3], ["kubectl", "--context", "other"].map(String::from));
    }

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
