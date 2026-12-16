//! Access page: port of RbacPanel. "Who has access" groups every bound
//! subject by how much it can change, with a drawer per subject (what it can
//! do, the bindings behind it, an impersonated `can-i` check, the workloads
//! that run as it). "Roles" lists Roles and ClusterRoles with a status strip,
//! a detail pane and per-subject access tests. Role and binding editors, the
//! New menu, Edit YAML and Delete all end in the confirm sheet.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use gpui::{
    AnyElement, ClipboardItem, Context, Entity, EventEmitter, Focusable, FontWeight, MouseButton, Rgba, ScrollHandle, Subscription, Window, anchored, deferred, div,
    prelude::*, point, px, relative,
};

use crate::{
    actions::Action,
    input::{InputEvent, TextInput},
    panels::{Panel, RowId},
    rbac::{self as rb, ApiResources, Binding, BindingKind, Check, CheckResult, Grant, ListSubject, Power, Rbac, Role, Rule, Scope, SubjectRef, Summary, Tone},
    store::Store,
    theme as t,
    ui::{self, icon, mono, ns_pill, sans},
};

pub enum RbacEvent {
    Confirm(Action),
    AskRigel(String),
    /// Open a row on another page (a workload that runs as a service account).
    Open(Panel, RowId),
    /// The assistant's own ClusterRole: edit it on Assistant → Permissions.
    ManageAssistant,
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Subjects,
    Roles,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum ScopeFilter {
    All,
    Namespaced,
    Cluster,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Power,
    Name,
}

/// The open dropdown, if any.
#[derive(Clone, PartialEq)]
enum Menu {
    New,
    View,
    Sort,
    RoleNamespace,
    BindingNamespace,
    RoleRefName,
    SubjectKind(usize),
    SubjectNamespace(usize),
}

/// One access test (AccessTest.tsx): results of impersonated `can-i` runs.
#[derive(Default)]
struct Test {
    loading: bool,
    results: Option<Vec<CheckResult>>,
    note: Option<String>,
}

struct RuleDraft {
    id: u64,
    rule: Rule,
    /// Add-token fields: API groups, resources, verbs.
    inputs: [Entity<TextInput>; 3],
}

struct RoleEditor {
    edit: bool,
    title_name: String,
    kind: &'static str,
    name: Entity<TextInput>,
    namespace: String,
    rules: Vec<RuleDraft>,
    preset: Option<&'static str>,
    labels: std::collections::BTreeMap<String, String>,
    annotations: std::collections::BTreeMap<String, String>,
    _subs: Vec<Subscription>,
}

struct SubjectDraft {
    kind: String,
    name: Entity<TextInput>,
    namespace: Option<String>,
}

struct BindingEditor {
    edit: bool,
    title_name: String,
    kind: BindingKind,
    name: Entity<TextInput>,
    namespace: String,
    role_kind: String,
    role_name: String,
    /// Free-typed role name when no role matches the kind/namespace.
    role_input: Entity<TextInput>,
    subjects: Vec<SubjectDraft>,
    labels: std::collections::BTreeMap<String, String>,
    annotations: std::collections::BTreeMap<String, String>,
    /// The name the binding was last given from its role (`nameSuggestion`):
    /// picking a role renames it until the name is edited by hand.
    suggested: Option<String>,
    _subs: Vec<Subscription>,
}

enum YamlState {
    Loading,
    Failed(String),
    Ready(String),
}

/// ResourceYamlViewer in editable mode.
struct YamlDialog {
    kind: String,
    name: String,
    namespace: Option<String>,
    state: YamlState,
    editing: bool,
    editor: Entity<TextInput>,
    copied: bool,
    _subs: Vec<Subscription>,
}

impl YamlDialog {
    fn title(&self) -> String {
        format!("{}/{}", self.kind, self.name)
    }
}

struct Analyzed {
    s: ListSubject,
    grants: Vec<Grant>,
    summary: Summary,
    used_by: Vec<(String, String)>,
}

#[derive(Clone)]
struct RoleItem {
    key: String,
    kind: &'static str,
    name: String,
    namespace: Option<String>,
    dangerous: bool,
}

/// Everything derived from the store for one (generation, namespace, scope, query).
struct Data {
    rbac: Rbac,
    rb: Vec<Binding>,
    crb: Vec<Binding>,
    counts: rb::Counts,
    subjects: Vec<Analyzed>,
    roles: Vec<RoleItem>,
}

type CacheKey = (u64, Option<String>, ScopeFilter, String);

pub struct RbacPage {
    search: Entity<TextInput>,
    view: View,
    scope: ScopeFilter,
    sort: Sort,
    desc: bool,
    filter: Option<Power>,
    collapsed: HashSet<Power>,
    pub selected: Option<String>,
    checking: bool,
    menu: Option<Menu>,
    tests: HashMap<String, Test>,
    role_editor: Option<RoleEditor>,
    binding_editor: Option<BindingEditor>,
    yaml: Option<YamlDialog>,
    api: Option<(String, ApiResources)>,
    api_loading: bool,
    context: String,
    next_id: u64,
    cache: Option<(CacheKey, Rc<Data>)>,
    drawer_scroll: ScrollHandle,
    slide: crate::ui::DrawerSlide,
    _subs: Vec<Subscription>,
}

impl EventEmitter<RbacEvent> for RbacPage {}

const SUBJECTS_PLACEHOLDER: &str = "Search user, group, service account";

fn build(store: &Store, ns: Option<&str>, scope: ScopeFilter, query: &str) -> Data {
    let rbac = Rbac::from_store(store, ns);
    // Scope limits which bindings/roles are listed and counted; rule resolution
    // always uses the full role pools (a RoleBinding can grant a ClusterRole).
    let rbs = if scope == ScopeFilter::Cluster { Vec::new() } else { rbac.role_bindings.clone() };
    let crbs = if scope == ScopeFilter::Namespaced { Vec::new() } else { rbac.cluster_role_bindings.clone() };
    let list_roles: &[Role] = if scope == ScopeFilter::Cluster { &[] } else { &rbac.roles };
    let list_crs: &[Role] = if scope == ScopeFilter::Namespaced { &[] } else { &rbac.cluster_roles };
    let counts = rb::rbac_counts(&rbs, &crbs, list_roles, list_crs, &rbac.roles, &rbac.cluster_roles);
    let used = rb::used_by(store);
    let subjects = rb::collect_subjects(&rbs, &crbs, &rbac.roles, &rbac.cluster_roles)
        .into_iter()
        .filter(|s| rb::matches_search(&[s.subject.name.as_str(), s.subject.kind.as_str(), s.subject.namespace.as_deref().unwrap_or("")], query))
        .map(|s| {
            let grants = rb::effective_grants(&s.key, &rbs, &crbs, &rbac.roles, &rbac.cluster_roles);
            let used_by = if s.subject.kind == "ServiceAccount" {
                used.get(&format!("{}/{}", s.subject.namespace.as_deref().unwrap_or("default"), s.subject.name)).cloned().unwrap_or_default()
            } else {
                Vec::new()
            };
            let names: Vec<String> = used_by.iter().map(|w| w.1.clone()).collect();
            let summary = rb::summarize_subject(&s.subject, &grants, &names);
            Analyzed { s, grants, summary, used_by }
        })
        .collect();
    let mut roles: Vec<RoleItem> = list_roles
        .iter()
        .map(|r| RoleItem {
            key: format!("Role {} {}", r.meta.namespace, r.meta.name),
            kind: "Role",
            name: r.meta.name.clone(),
            namespace: Some(r.meta.namespace.clone()),
            dangerous: rb::grant_risk(&r.rules) == Some(rb::Risk::Dangerous),
        })
        .collect();
    roles.extend(list_crs.iter().map(|r| RoleItem {
        key: format!("ClusterRole  {}", r.meta.name),
        kind: "ClusterRole",
        name: r.meta.name.clone(),
        namespace: None,
        dangerous: rb::grant_risk(&r.rules) == Some(rb::Risk::Dangerous),
    }));
    roles.retain(|r| rb::matches_search(&[r.name.as_str(), r.kind, r.namespace.as_deref().unwrap_or("")], query));
    Data { rbac, rb: rbs, crb: crbs, counts, subjects, roles }
}

/// The page and row a workload kind opens on.
fn workload_target(kind: &str, ns: &str, name: &str) -> Option<(Panel, RowId)> {
    let (panel, k) = match kind {
        "Deployment" => (Panel::Deployments, "deployments"),
        "StatefulSet" => (Panel::Workloads, "statefulsets"),
        "DaemonSet" => (Panel::Workloads, "daemonsets"),
        "Job" => (Panel::Workloads, "jobs"),
        "CronJob" => (Panel::Workloads, "cronjobs"),
        "Pod" => (Panel::Pods, "pods"),
        _ => return None,
    };
    Some((panel, (k, (ns.to_string(), name.to_string()))))
}

fn subject_icon(kind: &str) -> &'static str {
    match kind {
        "Group" => "users",
        "ServiceAccount" => "server",
        _ => "user",
    }
}

/// Which managed-by label marks the assistant's own ClusterRole.
fn assistant_managed(labels: &std::collections::BTreeMap<String, String>) -> bool {
    labels.get("app.kubernetes.io/managed-by").map(String::as_str) == Some("rigel-assistant")
}

impl RbacPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new(SUBJECTS_PLACEHOLDER, cx));
        let subs = vec![cx.subscribe(&search, |_: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                cx.notify();
            }
        })];
        RbacPage {
            search,
            view: View::Subjects,
            scope: ScopeFilter::All,
            sort: Sort::Power,
            desc: false,
            filter: None,
            collapsed: [Power::System].into(),
            selected: None,
            checking: false,
            menu: None,
            tests: HashMap::new(),
            role_editor: None,
            binding_editor: None,
            yaml: None,
            api: None,
            api_loading: false,
            context: String::new(),
            next_id: 0,
            cache: None,
            drawer_scroll: ScrollHandle::new(),
            slide: Default::default(),
            _subs: subs,
        }
    }

    pub fn has_overlay(&self) -> bool {
        self.menu.is_some() || self.role_editor.is_some() || self.binding_editor.is_some() || self.yaml.is_some() || self.selected.is_some()
    }

    /// Escape: the top-most thing closes first.
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        let closed = self.menu.take().is_some() || self.yaml.take().is_some() || self.role_editor.take().is_some() || self.binding_editor.take().is_some();
        if !closed && self.view == View::Subjects {
            self.selected = None;
        }
        cx.notify();
    }

    fn data(&mut self, store: &Store, ns: Option<&String>, cx: &Context<Self>) -> Rc<Data> {
        let key: CacheKey = (store.generation, ns.cloned(), self.scope, self.search.read(cx).text().to_string());
        if let Some((k, d)) = &self.cache {
            if *k == key {
                return d.clone();
            }
        }
        let d = Rc::new(build(store, ns.map(String::as_str), self.scope, &key.3));
        self.cache = Some((key, d.clone()));
        d
    }

    fn set_view(&mut self, v: View, cx: &mut Context<Self>) {
        self.view = v;
        self.menu = None;
        let p = if v == View::Subjects { SUBJECTS_PLACEHOLDER } else { "Search role" };
        self.search.update(cx, |i, _| i.set_placeholder(p));
        cx.notify();
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    // ── background reads ───────────────────────────────────────────────────

    fn run_test(&mut self, key: String, subject: SubjectRef, checks: Vec<Check>, cx: &mut Context<Self>) {
        self.tests.insert(key.clone(), Test { loading: true, ..Default::default() });
        let ctx = self.context.clone();
        let task = cx.background_spawn(async move {
            rb::run_can_i(&subject, &checks, |args| {
                let a: Vec<&str> = args.iter().map(String::as_str).collect();
                crate::rightsizing::kubectl(&ctx, &a).output
            })
        });
        cx.spawn(async move |this, cx| {
            let (results, note) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.tests.insert(key, Test { loading: false, results: Some(results), note });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// API resources for the rule editor's suggestions, once per context.
    fn ensure_api_resources(&mut self, cx: &mut Context<Self>) {
        if self.api_loading || self.api.as_ref().is_some_and(|(c, _)| *c == self.context) {
            return;
        }
        self.api_loading = true;
        let ctx = self.context.clone();
        let task = cx.background_spawn({
            let ctx = ctx.clone();
            async move {
                let r = crate::rightsizing::kubectl(&ctx, &rb::API_RESOURCES_ARGS);
                if r.ok { rb::parse_api_resources(&r.output) } else { ApiResources::default() }
            }
        });
        cx.spawn(async move |this, cx| {
            let api = task.await;
            let _ = this.update(cx, |this, cx| {
                this.api_loading = false;
                this.api = Some((ctx, api));
                cx.notify();
            });
        })
        .detach();
    }

    fn open_yaml(&mut self, kind: &str, name: &str, namespace: Option<&str>, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| {
            let mut i = TextInput::new("", cx);
            i.set_multiline(28, 28);
            i.set_enter_newline(true);
            i
        });
        let subs = vec![cx.subscribe(&editor, |_: &mut Self, _, _: &InputEvent, cx| cx.notify())];
        let ns = namespace.filter(|n| !n.is_empty()).map(str::to_string);
        self.yaml = Some(YamlDialog { kind: kind.into(), name: name.into(), namespace: ns.clone(), state: YamlState::Loading, editing: false, editor, copied: false, _subs: subs });
        let mut args = vec!["get".to_string(), kind.into(), name.into(), "-o".into(), "yaml".into(), "--show-managed-fields=false".into()];
        if let Some(n) = &ns {
            args.extend(["-n".into(), n.clone()]);
        }
        let ctx = self.context.clone();
        let task = cx.background_spawn(async move {
            let a: Vec<&str> = args.iter().map(String::as_str).collect();
            let r = crate::rightsizing::kubectl(&ctx, &a);
            if r.ok { YamlState::Ready(rb::strip_status_block(&r.output)) } else { YamlState::Failed(r.output) }
        });
        let (k, n) = (kind.to_string(), name.to_string());
        cx.spawn(async move |this, cx| {
            let state = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(y) = this.yaml.as_mut().filter(|y| y.kind == k && y.name == n) {
                    y.state = state;
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ── editors ────────────────────────────────────────────────────────────

    fn new_rule(&mut self, rule: Rule, subs: &mut Vec<Subscription>, cx: &mut Context<Self>) -> RuleDraft {
        let id = self.id();
        let make = |col: usize, subs: &mut Vec<Subscription>, cx: &mut Context<Self>| {
            let e = cx.new(|cx| TextInput::new(if col == 0 { "core" } else { "add" }, cx));
            subs.push(cx.subscribe(&e, move |this: &mut Self, e, ev: &InputEvent, cx| match ev {
                InputEvent::Submit => this.commit_token(id, col, None, cx),
                InputEvent::Changed => {
                    if e.read(cx).text().contains(',') {
                        this.commit_token(id, col, None, cx);
                    }
                    cx.notify();
                }
                _ => {}
            }));
            e
        };
        let inputs = [make(0, subs, cx), make(1, subs, cx), make(2, subs, cx)];
        RuleDraft { id, rule, inputs }
    }

    fn open_role_editor(&mut self, target: Option<(&'static str, &Role)>, cx: &mut Context<Self>) {
        let mut subs = Vec::new();
        let name = cx.new(|cx| TextInput::new("e.g. pod-reader", cx));
        subs.push(cx.subscribe(&name, |_: &mut Self, _, _: &InputEvent, cx| cx.notify()));
        let (kind, title_name, namespace, rules, labels, annotations) = match target {
            Some((k, r)) => (k, r.meta.name.clone(), if r.meta.namespace.is_empty() { "default".into() } else { r.meta.namespace.clone() }, r.rules.clone(), r.meta.labels.clone(), r.meta.annotations.clone()),
            None => ("Role", String::new(), "default".to_string(), Vec::new(), Default::default(), Default::default()),
        };
        let rules = if rules.is_empty() { vec![Rule::default()] } else { rules };
        let drafts = rules.into_iter().map(|r| self.new_rule(r, &mut subs, cx)).collect();
        self.role_editor = Some(RoleEditor { edit: !title_name.is_empty(), title_name, kind, name, namespace, rules: drafts, preset: None, labels, annotations, _subs: subs });
        self.menu = None;
        self.ensure_api_resources(cx);
        cx.notify();
    }

    fn new_subject_draft(&mut self, s: &SubjectRef, subs: &mut Vec<Subscription>, cx: &mut Context<Self>) -> SubjectDraft {
        let name = cx.new(|cx| {
            let mut i = TextInput::new("name", cx);
            i.set_text(s.name.clone(), cx);
            i
        });
        subs.push(cx.subscribe(&name, |_: &mut Self, _, _: &InputEvent, cx| cx.notify()));
        SubjectDraft { kind: if s.kind.is_empty() { "ServiceAccount".into() } else { s.kind.clone() }, name, namespace: s.namespace.clone() }
    }

    fn open_binding_editor(&mut self, target: Option<(BindingKind, &Binding)>, cx: &mut Context<Self>) {
        let mut subs = Vec::new();
        let name = cx.new(|cx| TextInput::new("e.g. read-pods", cx));
        let role_input = cx.new(|cx| TextInput::new("role name", cx));
        subs.push(cx.subscribe(&name, |_: &mut Self, _, _: &InputEvent, cx| cx.notify()));
        subs.push(cx.subscribe(&role_input, |this: &mut Self, e, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                let text = e.read(cx).text().to_string();
                if let Some(b) = this.binding_editor.as_mut() {
                    b.role_name = text;
                }
                cx.notify();
            }
        }));
        let editor = match target {
            Some((kind, b)) => {
                let subjects = b.subjects.iter().map(|s| self.new_subject_draft(s, &mut subs, cx)).collect();
                BindingEditor {
                    edit: true,
                    title_name: b.meta.name.clone(),
                    kind,
                    name,
                    namespace: if b.meta.namespace.is_empty() { "default".into() } else { b.meta.namespace.clone() },
                    role_kind: b.role_ref.kind.clone(),
                    role_name: b.role_ref.name.clone(),
                    role_input,
                    subjects,
                    labels: b.meta.labels.clone(),
                    annotations: b.meta.annotations.clone(),
                    suggested: None,
                    _subs: subs,
                }
            }
            None => BindingEditor {
                edit: false,
                title_name: String::new(),
                kind: BindingKind::RoleBinding,
                name,
                namespace: "default".into(),
                role_kind: "Role".into(),
                role_name: String::new(),
                role_input,
                subjects: Vec::new(),
                labels: Default::default(),
                annotations: Default::default(),
                suggested: None,
                _subs: subs,
            },
        };
        let rn = editor.role_name.clone();
        editor.role_input.update(cx, |i, cx| i.set_text(rn, cx));
        self.binding_editor = Some(editor);
        self.menu = None;
        cx.notify();
    }

    /// GrantRoleButton: a new ClusterRoleBinding for the assistant's
    /// ServiceAccount, named after the role picked.
    pub fn open_grant(&mut self, ns: &str, cx: &mut Context<Self>) {
        self.open_binding_editor(None, cx);
        let mut subs = Vec::new();
        let sa = self.new_subject_draft(&SubjectRef { kind: "ServiceAccount".into(), name: "rigel-assistant".into(), namespace: Some(ns.to_string()) }, &mut subs, cx);
        if let Some(e) = self.binding_editor.as_mut() {
            e.kind = BindingKind::ClusterRoleBinding;
            e.role_kind = "ClusterRole".into();
            e.subjects.push(sa);
            e._subs.extend(subs);
            e.suggested = Some(String::new());
        }
        cx.notify();
    }

    /// The binding editor (and its dropdown scrim) drawn over another page.
    pub fn render_binding_overlay(&mut self, store: &Store, context: String, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.binding_editor.as_ref()?;
        if self.context != context {
            self.tests.clear();
            self.context = context;
        }
        let data = self.data(store, None, cx);
        let editor = self.render_binding_editor(&data, store, cx)?;
        Some(div().absolute().inset_0().child(editor).children(self.menu_scrim(window, cx)).into_any_element())
    }

    /// Clicking anywhere outside an open dropdown closes it.
    fn menu_scrim(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.menu.as_ref()?;
        let size = window.viewport_size();
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div().id("rbac-scrim").w(size.width).h(size.height).occlude().on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.menu = None;
                            cx.notify();
                        }),
                    ),
                ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    fn open_binding_for_grant(&mut self, data: &Data, g: &Grant, cx: &mut Context<Self>) {
        let found = match g.binding_kind {
            BindingKind::RoleBinding => data.rbac.role_bindings.iter().find(|b| b.meta.name == g.binding_name && Some(b.meta.namespace.as_str()) == g.namespace()),
            BindingKind::ClusterRoleBinding => data.rbac.cluster_role_bindings.iter().find(|b| b.meta.name == g.binding_name),
        };
        // Like Electron: the binding's own roleRef and subjects when it's still there.
        let b = found.cloned().unwrap_or_else(|| Binding {
            meta: rb::Meta { name: g.binding_name.clone(), namespace: g.namespace().unwrap_or("").to_string(), ..Default::default() },
            role_ref: g.role_ref.clone(),
            subjects: Vec::new(),
        });
        self.open_binding_editor(Some((g.binding_kind, &b)), cx);
    }

    /// Add the typed token (or `value`, a picked suggestion) to a rule column.
    fn commit_token(&mut self, rule_id: u64, col: usize, value: Option<String>, cx: &mut Context<Self>) {
        let Some(ed) = self.role_editor.as_mut() else { return };
        let Some(r) = ed.rules.iter_mut().find(|r| r.id == rule_id) else { return };
        let input = r.inputs[col].clone();
        let typed = input.read(cx).text().to_string();
        let raw = value.unwrap_or_else(|| typed.split(',').next().unwrap_or_default().to_string());
        let v = raw.trim().to_string();
        let stored = if col == 0 && v == "core" { String::new() } else { v.clone() };
        let list = match col {
            0 => &mut r.rule.api_groups,
            1 => &mut r.rule.resources,
            _ => &mut r.rule.verbs,
        };
        if !v.is_empty() && !list.contains(&stored) {
            list.push(stored);
            ed.preset = None;
        }
        input.update(cx, |i, cx| i.set_text("", cx));
        cx.notify();
    }

    fn apply_role(&mut self, cx: &mut Context<Self>) {
        // Typed-but-not-added tokens count, as the web field adds them on blur.
        let pending: Vec<(u64, usize)> = self
            .role_editor
            .iter()
            .flat_map(|e| e.rules.iter())
            .flat_map(|r| (0..3).filter(|c| !r.inputs[*c].read(cx).text().trim().is_empty()).map(move |c| (r.id, c)))
            .collect();
        for (id, col) in pending {
            self.commit_token(id, col, None, cx);
        }
        let Some(ed) = self.role_editor.as_ref() else { return };
        let name = if ed.edit { ed.title_name.clone() } else { ed.name.read(cx).text().trim().to_string() };
        if name.is_empty() {
            return;
        }
        let meta = rb::ManifestMeta {
            kind: ed.kind.into(),
            name: name.clone(),
            namespace: (ed.kind == "Role").then(|| ed.namespace.trim().to_string()),
            labels: ed.labels.clone(),
            annotations: ed.annotations.clone(),
        };
        let rules: Vec<Rule> = ed.rules.iter().map(|r| r.rule.clone()).collect();
        let action = rb::apply_action(format!("Apply {} {name}", ed.kind), rb::build_role_yaml(&meta, &rules));
        self.role_editor = None;
        cx.emit(RbacEvent::Confirm(action));
        cx.notify();
    }

    fn apply_binding(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.binding_editor.as_ref() else { return };
        let name = if ed.edit { ed.title_name.clone() } else { ed.name.read(cx).text().trim().to_string() };
        if name.is_empty() || ed.role_name.trim().is_empty() {
            return;
        }
        let meta = rb::ManifestMeta {
            kind: ed.kind.as_str().into(),
            name: name.clone(),
            namespace: (ed.kind == BindingKind::RoleBinding).then(|| ed.namespace.trim().to_string()),
            labels: ed.labels.clone(),
            annotations: ed.annotations.clone(),
        };
        let role_ref = rb::RoleRef { kind: ed.role_kind.clone(), name: ed.role_name.clone() };
        let subjects: Vec<SubjectRef> = ed.subjects.iter().map(|s| SubjectRef { kind: s.kind.clone(), name: s.name.read(cx).text().to_string(), namespace: s.namespace.clone() }).collect();
        let action = rb::apply_action(format!("Apply {} {name}", ed.kind.as_str()), rb::build_binding_yaml(&meta, &role_ref, &subjects));
        self.binding_editor = None;
        cx.emit(RbacEvent::Confirm(action));
        cx.notify();
    }

    fn pick(&mut self, menu: &Menu, value: String, cx: &mut Context<Self>) {
        match menu {
            Menu::RoleNamespace => {
                if let Some(e) = self.role_editor.as_mut() {
                    e.namespace = value;
                }
            }
            Menu::BindingNamespace => {
                if let Some(e) = self.binding_editor.as_mut() {
                    e.namespace = value;
                }
            }
            Menu::RoleRefName => {
                if let Some(e) = self.binding_editor.as_mut() {
                    e.role_name = value.clone();
                    e.role_input.update(cx, |i, cx| i.set_text(value.clone(), cx));
                    let current = e.name.read(cx).text().to_string();
                    if let Some(prev) = e.suggested.as_mut()
                        && *prev == current
                    {
                        *prev = crate::assistant_permissions::grant_name_suggestion(&value);
                        let next = prev.clone();
                        e.name.update(cx, |i, cx| i.set_text(next, cx));
                    }
                }
            }
            Menu::SubjectKind(i) => {
                if let Some(s) = self.binding_editor.as_mut().and_then(|e| e.subjects.get_mut(*i)) {
                    s.kind = value;
                }
            }
            Menu::SubjectNamespace(i) => {
                if let Some(s) = self.binding_editor.as_mut().and_then(|e| e.subjects.get_mut(*i)) {
                    s.namespace = Some(value);
                }
            }
            Menu::View => self.set_view(if value == "roles" { View::Roles } else { View::Subjects }, cx),
            Menu::Sort => self.sort = if value == "name" { Sort::Name } else { Sort::Power },
            Menu::New => match value.as_str() {
                "Role" | "ClusterRole" => {
                    let kind = if value == "Role" { "Role" } else { "ClusterRole" };
                    self.open_role_editor(None, cx);
                    if let Some(e) = self.role_editor.as_mut() {
                        e.kind = kind;
                    }
                }
                _ => {
                    self.open_binding_editor(None, cx);
                    if value == "ClusterRoleBinding" {
                        if let Some(e) = self.binding_editor.as_mut() {
                            e.kind = BindingKind::ClusterRoleBinding;
                            e.role_kind = "ClusterRole".into();
                        }
                    }
                }
            },
        }
        self.menu = None;
        cx.notify();
    }

    // ── render ─────────────────────────────────────────────────────────────

    #[allow(clippy::too_many_arguments)]
    pub fn render_page(&mut self, store: &Store, ns: Option<String>, context: String, demo: bool, header: gpui::Div, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.context != context {
            self.tests.clear();
        }
        self.context = context;
        let data = self.data(store, ns.as_ref(), cx);
        let loading = !demo && ["roles", "rolebindings", "clusterroles", "clusterrolebindings"].iter().any(|k| !store.raw.contains_key(k) && !store.status.contains_key(k));
        let errors: Vec<String> = ["roles", "rolebindings", "clusterroles", "clusterrolebindings"]
            .iter()
            .filter_map(|k| store.status.get(k).filter(|s| s.as_str() != "live").map(|s| format!("{k}: {s}")))
            .collect();

        // Selection follows the list: subjects drop a vanished key, roles default to the first.
        match self.view {
            View::Subjects => {
                if self.selected.as_ref().is_some_and(|k| !data.subjects.iter().any(|a| &a.s.key == k)) {
                    self.selected = None;
                }
            }
            View::Roles => {
                if !self.selected.as_ref().is_some_and(|k| data.roles.iter().any(|r| &r.key == k)) {
                    self.selected = data.roles.first().map(|r| r.key.clone());
                }
            }
        }

        let order = self.sorted(&data);
        let shown = order.iter().filter(|i| self.filter.is_none_or(|f| data.subjects[**i].summary.group == f)).count();
        let header = self.render_header(header, (self.view == View::Subjects).then_some(shown), cx);
        let body = match self.view {
            View::Subjects => self.render_subjects(&data, &order, loading, cx),
            View::Roles => self.render_roles(&data, cx),
        };
        let mut page = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .children((!errors.is_empty()).then(|| mono(11.).flex_none().px(px(16.)).py(px(8.)).bg(t::bad().alpha(0.1)).text_color(t::bad()).child(errors.join("\n"))))
            .child(body);
        // The subject drawer slides over the page instead of squeezing the list.
        let drawer = (self.view == View::Subjects)
            .then(|| self.selected.as_ref().and_then(|k| data.subjects.iter().find(|a| &a.s.key == k)).map(|a| self.render_drawer(&data, a, cx)))
            .flatten();
        page = page.children(self.slide.wrap("rbac", drawer));
        if let Some(o) = self.render_role_editor(&data, store, window, cx) {
            page = page.child(o);
        }
        if let Some(o) = self.render_binding_editor(&data, store, cx) {
            page = page.child(o);
        }
        if let Some(o) = self.render_yaml(cx) {
            page = page.child(o);
        }
        page.children(self.menu_scrim(window, cx)).into_any_element()
    }

    fn sorted(&self, data: &Data) -> Vec<usize> {
        let mut order: Vec<usize> = (0..data.subjects.len()).collect();
        order.sort_by(|&a, &b| {
            let (x, y) = (&data.subjects[a], &data.subjects[b]);
            let o = match self.sort {
                Sort::Power => x.summary.group.rank().cmp(&y.summary.group.rank()).then(y.grants.len().cmp(&x.grants.len())),
                Sort::Name => x.s.subject.name.to_lowercase().cmp(&y.s.subject.name.to_lowercase()).then(x.s.subject.name.cmp(&y.s.subject.name)),
            };
            if self.desc { o.reverse() } else { o }
        });
        order
    }

    fn render_header(&self, header: gpui::Div, count: Option<usize>, cx: &mut Context<Self>) -> gpui::Div {
        let search = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_shrink(1.)
            .min_w(px(120.))
            .w(px(224.))
            .h(px(36.))
            .px(px(12.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(icon("search", 16., t::fg2()))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_size(px(12.)).child(self.search.clone()));
        let view_label = if self.view == View::Subjects { "Show: Who has access" } else { "Show: Roles" };
        let view = self.dropdown(
            Menu::View,
            ui::select("rbac-view", view_label, 176., 36.),
            vec![("subjects".into(), "Show: Who has access".into()), ("roles".into(), "Show: Roles".into())],
            Some(if self.view == View::Subjects { "subjects" } else { "roles" }),
            176.,
            cx,
        );
        let mut h = header.children(count.map(ui::count_pill)).child(div().flex_1()).child(search).child(view);
        if self.view == View::Subjects {
            let sort_label = if self.sort == Sort::Power { "Sort: Most access" } else { "Sort: Name" };
            h = h
                .child(self.dropdown(
                    Menu::Sort,
                    ui::select("rbac-sort", sort_label, 160., 36.),
                    vec![("power".into(), "Most access".into()), ("name".into(), "Name".into())],
                    Some(if self.sort == Sort::Power { "power" } else { "name" }),
                    160.,
                    cx,
                ))
                .child(
                    div()
                        .id("rbac-dir")
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(36.))
                        .rounded(px(6.))
                        .bg(t::sunken())
                        .border_1()
                        .border_color(t::border())
                        .cursor_pointer()
                        .child(icon(if self.desc { "arrow-down" } else { "arrow-up" }, 16., t::fg()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.desc = !this.desc;
                            cx.notify();
                        })),
                );
        }
        let new_btn = ui::button("rbac-new", Some("plus"), "New").h(px(36.)).px(px(12.)).rounded(px(6.));
        let kinds = ["Role", "ClusterRole", "RoleBinding", "ClusterRoleBinding"].map(|k| (k.to_string(), k.to_string())).to_vec();
        h.child(self.dropdown(Menu::New, new_btn, kinds, None, 200., cx))
    }

    /// A trigger that opens a list of (value, label) options below it.
    fn dropdown(&self, menu: Menu, trigger: gpui::Stateful<gpui::Div>, options: Vec<(String, String)>, current: Option<&str>, min_w: f32, cx: &mut Context<Self>) -> gpui::Div {
        let open = self.menu.as_ref() == Some(&menu);
        let m = menu.clone();
        let trigger = trigger.on_click(cx.listener(move |this, _, _, cx| {
            this.menu = if this.menu.as_ref() == Some(&m) { None } else { Some(m.clone()) };
            cx.notify();
        }));
        let mut wrap = div().relative().flex_none().child(trigger);
        if open {
            let mut list = div()
                .id("rbac-menu")
                .occlude()
                .min_w(px(min_w))
                .max_h(px(280.))
                .overflow_y_scroll()
                .p(px(4.))
                .rounded(px(8.))
                .bg(t::elevated())
                .border_1()
                .border_color(t::border_strong())
                .shadow_lg()
                .flex()
                .flex_col();
            for (i, (value, label)) in options.into_iter().enumerate() {
                let on = current == Some(value.as_str());
                let m = menu.clone();
                list = list.child(
                    div()
                        .id(("rbac-opt", i))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::hover()))
                        .child(sans(12.).flex_1().whitespace_nowrap().text_color(if on { t::fg() } else { t::fg2() }).child(label))
                        .when(on, |d| d.child(icon("check", 13., t::accent())))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.pick(&m, value.clone(), cx);
                        })),
                );
            }
            wrap = wrap.child(div().absolute().top(relative(1.)).left_0().child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(div().pt(px(4.)).child(list))).with_priority(2)));
        }
        wrap
    }

    // ── who has access ─────────────────────────────────────────────────────

    fn render_subjects(&self, data: &Rc<Data>, order: &[usize], loading: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut counts = [0usize; 4];
        for a in &data.subjects {
            counts[a.summary.group.rank()] += 1;
        }
        let tab = |id: usize, label: &'static str, count: Option<usize>, active: bool| {
            div()
                .id(("rbac-tab", id))
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(26.))
                .px(px(10.))
                .rounded(px(4.8))
                .cursor_pointer()
                .border_1()
                .border_color(if active { t::border_strong() } else { t::transparent() })
                .when(active, |d| d.bg(t::elevated()))
                .hover(|s| s.bg(t::hover()))
                .child(sans(12.).font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).text_color(if active { t::fg() } else { t::fg2() }).child(label))
                .children(count.map(|n| mono(11.).text_color(t::fg3()).child(n.to_string())))
        };
        let mut tabs = div().flex().flex_none().items_center().gap(px(6.)).h(px(46.)).px(px(20.)).border_b_1().border_color(t::border());
        tabs = tabs.child(tab(99, "All", None, self.filter.is_none()).on_click(cx.listener(|this, _, _, cx| {
            this.filter = None;
            cx.notify();
        })));
        for (i, (p, label)) in rb::POWER_GROUPS.iter().enumerate() {
            let p = *p;
            tabs = tabs.child(tab(i, label, Some(counts[i]), self.filter == Some(p)).on_click(cx.listener(move |this, _, _, cx| {
                this.filter = if this.filter == Some(p) { None } else { Some(p) };
                cx.notify();
            })));
        }

        let narrow = self.selected.is_some();
        let mut list = div().id("rbac-list").flex_1().min_w(px(0.)).overflow_y_scroll().flex().flex_col().pb(px(20.));
        let shown: Vec<usize> = order.iter().copied().filter(|i| self.filter.is_none_or(|f| data.subjects[*i].summary.group == f)).collect();
        if data.subjects.is_empty() {
            let text = if loading { "Loading…" } else { "No one has been granted access yet." };
            list = list.child(div().px(px(20.)).py(px(16.)).child(sans(12.).text_color(t::fg2()).child(text)));
        } else if shown.is_empty() {
            list = list.child(div().px(px(20.)).py(px(16.)).child(sans(12.).text_color(t::fg2()).child("No one matches your filters")));
        }
        for (gi, (p, label)) in rb::POWER_GROUPS.iter().enumerate() {
            let rows: Vec<usize> = shown.iter().copied().filter(|i| data.subjects[*i].summary.group == *p).collect();
            if rows.is_empty() {
                continue;
            }
            let p = *p;
            let collapsed = self.collapsed.contains(&p);
            let mut sec = div().mx(px(20.)).mt(px(12.)).flex().flex_col().child(
                div()
                    .id(("rbac-sec", gi))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(36.))
                    .px(px(14.))
                    .bg(if collapsed { t::white_a(0x0f) } else { t::elevated() })
                    .border_1()
                    .border_color(t::border())
                    .map(|d| if collapsed { d.rounded(px(8.4)) } else { d.rounded_t(px(8.4)) })
                    .cursor_pointer()
                    .child(icon(if collapsed { "chevron-right" } else { "chevron-down" }, 12., t::fg2()))
                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(*label))
                    .child(mono(11.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(rows.len().to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&p) {
                            this.collapsed.insert(p);
                        }
                        cx.notify();
                    })),
            );
            if !collapsed {
                let mut body = div().flex().flex_col().px(px(7.)).py(px(4.)).border_x_1().border_b_1().border_color(t::border()).rounded_b(px(8.4));
                for i in rows {
                    body = body.child(self.render_subject_row(&data.subjects[i], narrow, cx));
                }
                sec = sec.child(body);
            }
            list = list.child(sec);
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(tabs)
            .child(div().flex().flex_1().min_h(px(0.)).child(list))
            .into_any_element()
    }

    fn render_subject_row(&self, a: &Analyzed, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let key = a.s.key.clone();
        let selected = self.selected.as_ref() == Some(&key);
        let s = &a.s.subject;
        let tone = a.summary.tone;
        let (scope, scope_ns) = rb::scope_text(&a.grants);
        let prompt = rb::ask_prompt(s);
        let n = a.grants.len();
        div()
            .id(gpui::SharedString::from(format!("rbac-row-{key}")))
            .group("rbac-row")
            .flex()
            .items_center()
            .gap(px(12.))
            .h(px(46.))
            .px(px(12.))
            .overflow_hidden()
            .rounded(px(6.))
            .border_1()
            .border_color(if selected { t::accent() } else { t::transparent() })
            .when(selected, |d| d.bg(t::accent_dim()))
            .hover(|s| s.bg(t::hover()))
            .cursor_pointer()
            .child(ui::dot(tone.color(), tone == Tone::Inactive))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .flex_basis(px(0.))
                    .min_w(px(160.))
                    .overflow_hidden()
                    .child(mono(12.).font_weight(FontWeight::SEMIBOLD).truncate().child(s.name.clone()))
                    .children(a.summary.reason.clone().map(|r| sans(11.).truncate().text_color(tone.color()).child(r))),
            )
            .when(a.summary.group == Power::Anything, |d| {
                d.child(
                    ui::icon_button(gpui::SharedString::from(format!("rbac-ask-{key}")), "sparkles", 24., t::fg2())
                        .opacity(0.)
                        .group_hover("rbac-row", |s| s.opacity(1.))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(RbacEvent::AskRigel(prompt.clone()));
                        })),
                )
            })
            .when(!narrow, |d| {
                d.child(sans(12.).w(px(112.)).flex_none().truncate().text_color(t::fg2()).child(rb::kind_label(&s.kind).to_string()))
                    .child(mono(11.).w(px(160.)).flex_none().truncate().text_color(t::fg2()).child(rb::strongest_grant(&a.grants).map_or("—".to_string(), |g| g.role_ref.name.clone())))
                    .child(sans(12.).w(px(80.)).flex_none().text_color(t::fg2()).child(format!("{n} {}", if n == 1 { "binding" } else { "bindings" })))
            })
            .child(div().w(px(112.)).flex_none().overflow_hidden().child(match scope_ns {
                Some(ns) => ns_pill(ns).into_any_element(),
                None => sans(12.).text_color(t::fg2()).child(scope).into_any_element(),
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = if this.selected.as_ref() == Some(&key) { None } else { Some(key.clone()) };
                this.checking = false;
                this.drawer_scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            }))
    }

    fn render_drawer(&self, data: &Rc<Data>, a: &Analyzed, cx: &mut Context<Self>) -> AnyElement {
        let s = a.s.subject.clone();
        let tone = a.summary.tone;
        let (scope, _) = rb::scope_text(&a.grants);
        let top = rb::strongest_grant(&a.grants).map_or("nothing".to_string(), |g| g.role_ref.name.clone());
        let subtitle = format!("{}, bound to {top}{}", rb::kind_label(&s.kind), if scope == "Cluster-wide" { " across the whole cluster".to_string() } else { format!(" in {scope}") });
        let chip_ns = s.namespace.clone().unwrap_or_else(|| if s.kind == "Group" { "group".into() } else { "user".into() });
        let prompt = rb::ask_prompt(&s);
        let p1 = prompt.clone();
        let toolbar = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(ui::button("rbac-ask", Some("sparkles"), "Ask Rigel").on_click(cx.listener(move |_, _, _, cx| cx.emit(RbacEvent::AskRigel(p1.clone())))))
            .child(
                ui::button("rbac-check", Some("shield-check"), "Check a permission")
                    .when(self.checking, |d| d.bg(t::accent_dim()).border_color(t::accent_line()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.checking = !this.checking;
                        cx.notify();
                    })),
            );

        let mut body = div().flex().flex_col();
        if let Some((headline, detail)) = a.summary.problem.clone() {
            let p2 = prompt.clone();
            body = body.child(
                div().px(px(18.)).py(px(14.)).border_b_1().border_color(t::border()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(14.))
                        .rounded(px(8.))
                        .bg(t::bad().alpha(0.1))
                        .border_1()
                        .border_color(t::bad().alpha(0.25))
                        .child(div().flex().items_center().gap(px(8.)).child(icon("circle-alert", 14., t::bad())).child(sans(14.).font_weight(FontWeight::BOLD).child(headline)))
                        .child(sans(12.).text_color(t::fg2()).child(detail))
                        .child(div().flex().child(primary("rbac-ask-why", Some("sparkles"), "Ask Rigel why").on_click(cx.listener(move |_, _, _, cx| cx.emit(RbacEvent::AskRigel(p2.clone())))))),
                ),
            );
        }
        if self.checking {
            let rules: Vec<Rule> = a.grants.iter().flat_map(|g| g.rules.clone()).collect();
            let checks = rb::rules_to_checks(&rules, None, rb::CHECK_CAP);
            body = body.child(section("Check a permission").child(self.access_test("drawer", &s, checks, "not currently allowed", cx)));
        }
        let caps = rb::capabilities(&a.grants);
        body = body.child(section("What it can do").child(if caps.is_empty() {
            sans(12.).text_color(t::fg2()).child("Its roles don't grant anything.")
        } else {
            let mut l = list_box();
            for (i, c) in caps.iter().enumerate() {
                l = l.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(10.))
                        .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                        .child(div().size(px(6.)).flex_none().rounded_full().bg(c.severity.tone().color()))
                        .child(sans(11.).w(px(112.)).flex_none().font_weight(FontWeight::SEMIBOLD).child(c.area))
                        .child(sans(11.).flex_1().min_w(px(0.)).text_color(t::fg2()).child(c.text.clone())),
                );
            }
            l
        }));
        let mut why = list_box();
        for (i, g) in a.grants.iter().enumerate() {
            let where_ = match &g.scope {
                Scope::Cluster => "Cluster binding".to_string(),
                Scope::Namespaced(ns) => format!("Binding in {ns}"),
            };
            let (ge, gy, gd) = (g.clone(), g.clone(), g.clone());
            let d1 = data.clone();
            why = why.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(6.))
                    .when(i > 0, |d| d.border_t_1().border_color(t::border_strong()))
                    .child(mono(11.).w(px(144.)).flex_none().truncate().font_weight(FontWeight::SEMIBOLD).child(g.binding_name.clone()))
                    .child(sans(11.).flex_1().min_w(px(0.)).truncate().text_color(t::fg2()).child(format!("{where_} to {}", g.role_ref.name)))
                    .child(ui::icon_button(("rbac-edit-b", i), "pencil", 24., t::fg2()).on_click(cx.listener(move |this, _, _, cx| this.open_binding_for_grant(&d1, &ge, cx))))
                    .child(ui::icon_button(("rbac-yaml-b", i), "code", 24., t::fg2()).on_click(cx.listener(move |this, _, _, cx| {
                        this.open_yaml(gy.binding_kind.resource(), &gy.binding_name, gy.namespace(), cx)
                    })))
                    .child(ui::icon_button(("rbac-del-b", i), "trash-2", 24., t::fg2()).on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(RbacEvent::Confirm(rb::delete_action(gd.binding_kind.resource(), &gd.binding_name, gd.namespace())));
                    }))),
            );
        }
        body = body.child(section("Why").child(why));
        if !a.used_by.is_empty() {
            let ns = s.namespace.clone().unwrap_or_default();
            let mut pills = div().flex().flex_wrap().gap(px(6.));
            for (i, (kind, name)) in a.used_by.iter().enumerate() {
                let target = workload_target(kind, &ns, name);
                pills = pills.child(
                    div()
                        .id(("rbac-used", i))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t::border())
                        .bg(t::white_a(0x08))
                        .when(target.is_some(), |d| d.cursor_pointer().hover(|d| d.border_color(t::accent_line())))
                        .child(icon("box", 12., t::accent()))
                        .child(mono(12.).font_weight(FontWeight::MEDIUM).child(name.clone()))
                        .when_some(target, |d, (p, id)| d.on_click(cx.listener(move |_, _, _, cx| cx.emit(RbacEvent::Open(p, id.clone()))))),
                );
            }
            body = body.child(section("Details").child(div().flex().items_start().gap(px(12.)).child(sans(12.).w(px(110.)).flex_none().text_color(t::fg2()).child("Used by")).child(pills)));
        }

        div()
            .flex()
            .flex_col()
            .w(px(480.))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(t::border())
            .bg(t::surface())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(18.))
                    .pt(px(16.))
                    .pb(px(14.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(ui::dot(tone.color(), tone == Tone::Inactive))
                            .child(mono(15.).font_weight(FontWeight::BOLD).truncate().child(s.name.clone()))
                            .child(ns_pill(chip_ns))
                            .children(a.summary.status.clone().map(|st| chip(st, tone.color())))
                            .child(div().flex_1())
                            .child(ui::icon_button("rbac-close", "x", 24., t::fg2()).on_click(cx.listener(|this, _, _, cx| {
                                this.selected = None;
                                cx.notify();
                            }))),
                    )
                    .child(sans(12.).text_color(t::fg2()).child(subtitle))
                    .child(div().pt(px(6.)).child(toolbar)),
            )
            .child(div().id("rbac-drawer-scroll").flex_1().overflow_y_scroll().track_scroll(&self.drawer_scroll).child(body.pb(px(20.))))
            .into_any_element()
    }

    /// AccessTest.tsx: a subject line, "Test access", and ✓ / ✗ / ? per check.
    fn access_test(&self, slot: &str, s: &SubjectRef, checks: Vec<Check>, denied: &'static str, cx: &mut Context<Self>) -> gpui::Div {
        let key = format!("{slot}|{}", s.key());
        let test = self.tests.get(&key);
        let loading = test.is_some_and(|t| t.loading);
        let disabled = loading || checks.is_empty() || s.name.trim().is_empty();
        let label = match (&s.namespace, s.kind.as_str()) {
            (Some(ns), "ServiceAccount") => format!("{ns}:{}", s.name),
            _ => s.name.clone(),
        };
        let kind = if s.kind.is_empty() { "ServiceAccount" } else { &s.kind };
        let subject = s.clone();
        let k2 = key.clone();
        let mut out = div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(mono(12.).flex_1().min_w(px(0.)).text_color(t::fg2()).child(format!("{kind} · {}", if label.is_empty() { "—" } else { &label })))
                    .child(
                        div()
                            .id(gpui::SharedString::from(format!("rbac-test-{key}")))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(6.))
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(t::border_strong())
                            .child(icon(if loading { "loader-circle" } else { "shield-check" }, 13., t::fg()))
                            .child(sans(12.).font_weight(FontWeight::MEDIUM).child("Test access"))
                            .map(|d| {
                                if disabled {
                                    d.opacity(0.4)
                                } else {
                                    d.cursor_pointer().hover(|s| s.bg(t::white_a(0x0f))).on_click(cx.listener(move |this, _, _, cx| {
                                        this.run_test(k2.clone(), subject.clone(), checks.clone(), cx);
                                    }))
                                }
                            }),
                    ),
            );
        if let Some(note) = test.and_then(|t| t.note.clone()) {
            out = out.child(sans(11.).text_color(t::fg3()).child(note));
        }
        if let Some(results) = test.and_then(|t| t.results.as_ref()) {
            if results.is_empty() {
                out = out.child(sans(11.).text_color(t::fg3()).child("This role grants no testable rules."));
            } else {
                let mut l = div().flex().flex_col().gap(px(3.));
                for r in results {
                    let (ic, c, word) = match r.allowed {
                        Some(true) => ("check", t::ok(), "already allowed"),
                        Some(false) => ("x", t::fg3(), denied),
                        None => ("circle-help", t::fg3(), "unknown"),
                    };
                    let group = if r.check.api_group.is_empty() { String::new() } else { format!(".{}", r.check.api_group) };
                    l = l.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon(ic, 13., c))
                            .child(mono(11.).text_color(t::fg2()).child(format!("{} {}{group}", r.check.verb, r.check.resource)))
                            .child(mono(11.).text_color(t::fg3()).child(word)),
                    );
                }
                out = out.child(l);
            }
        }
        out
    }

    // ── roles ──────────────────────────────────────────────────────────────

    fn render_roles(&self, data: &Rc<Data>, cx: &mut Context<Self>) -> AnyElement {
        let c = data.counts;
        let stat = |label: &'static str, v: usize, danger: bool| {
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(mono(11.).text_color(t::fg3()).child(label))
                .child(mono(16.).font_weight(FontWeight::SEMIBOLD).text_color(if danger { t::bad() } else { t::fg() }).child(v.to_string()))
        };
        let mut scopes = tab_bar();
        for (i, (sc, label)) in [(ScopeFilter::All, "All"), (ScopeFilter::Namespaced, "Namespaced"), (ScopeFilter::Cluster, "Cluster")].into_iter().enumerate() {
            scopes = scopes.child(tab_item(("rbac-scope", i), label, self.scope == sc).on_click(cx.listener(move |this, _, _, cx| {
                this.scope = sc;
                cx.notify();
            })));
        }
        let strip = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .px(px(18.))
            .py(px(13.))
            .rounded(px(6.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .child(div().flex().items_center().gap(px(20.)).child(stat("SUBJECTS", c.subjects, false)).child(stat("ROLES", c.roles, false)).child(stat("BINDINGS", c.bindings, false)).child(stat("DANGEROUS", c.dangerous, true)))
            .child(scopes);

        let mut views = tab_bar();
        views = views
            .child(tab_item("rbac-v-subjects", "Subjects", false).on_click(cx.listener(|this, _, _, cx| this.set_view(View::Subjects, cx))))
            .child(tab_item("rbac-v-roles", "Roles", true));
        let mut rows = div().id("rbac-roles").flex().flex_col().gap(px(3.)).overflow_y_scroll().p(px(8.));
        for (i, r) in data.roles.iter().enumerate() {
            let selected = self.selected.as_ref() == Some(&r.key);
            let key = r.key.clone();
            rows = rows.child(
                div()
                    .id(("rbac-role", i))
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .px(px(11.))
                    .py(px(10.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if selected { t::accent().alpha(0.35) } else { t::transparent() })
                    .when(selected, |d| d.bg(t::accent_dim()))
                    .when(!selected, |d| d.hover(|s| s.bg(t::hover())))
                    .cursor_pointer()
                    .child(icon("file-badge", 15., t::fg3()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .child(mono(12.).font_weight(FontWeight::MEDIUM).truncate().child(r.name.clone()))
                            .child(sans(11.).truncate().text_color(t::fg3()).child(if r.kind == "Role" { format!("Role · {}", r.namespace.clone().unwrap_or_default()) } else { "ClusterRole".into() })),
                    )
                    .child(div().flex_1())
                    .when(r.dangerous, |d| d.child(div().size(px(7.)).flex_none().rounded_full().bg(t::bad())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(key.clone());
                        cx.notify();
                    })),
            );
        }
        let list = div()
            .flex()
            .flex_col()
            .w(px(452.))
            .flex_none()
            .overflow_hidden()
            .rounded(px(8.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px(px(14.))
                    .py(px(13.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(div().flex().items_center().gap(px(8.)).child(mono(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child("ROLES")).child(mono(11.).text_color(t::fg3()).child(data.roles.len().to_string())))
                    .child(views),
            )
            .child(rows);
        let detail: AnyElement = if data.roles.is_empty() {
            sans(13.).text_color(t::fg3()).child("No roles found.").into_any_element()
        } else if let Some(r) = self.selected.as_ref().and_then(|k| data.roles.iter().find(|r| &r.key == k)) {
            self.render_role_detail(data, r, cx)
        } else {
            div().into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .gap(px(16.))
            .p(px(16.))
            .child(strip)
            .child(div().flex().flex_1().min_h(px(0.)).gap(px(24.)).child(list).child(div().id("rbac-detail").flex().flex_1().min_w(px(0.)).overflow_y_scroll().child(detail)))
            .into_any_element()
    }

    fn render_role_detail(&self, data: &Rc<Data>, r: &RoleItem, cx: &mut Context<Self>) -> AnyElement {
        let obj = if r.kind == "ClusterRole" {
            data.rbac.cluster_roles.iter().find(|x| x.meta.name == r.name)
        } else {
            data.rbac.roles.iter().find(|x| x.meta.name == r.name && Some(&x.meta.namespace) == r.namespace.as_ref())
        };
        let rules = rb::resolve_role_rules(&rb::RoleRef { kind: r.kind.into(), name: r.name.clone() }, r.namespace.as_deref(), &data.rbac.roles, &data.rbac.cluster_roles);
        let bound = rb::subjects_for_role(r.kind, &r.name, r.namespace.as_deref(), &data.rb, &data.crb);
        // The assistant's own ClusterRole is driven by a stored policy: edits here would be reverted.
        let managed = r.kind == "ClusterRole" && obj.is_some_and(|o| assistant_managed(&o.meta.labels));
        let resource = if r.kind == "ClusterRole" { "clusterrole" } else { "role" };

        let mut buttons = div().flex().flex_none().items_center().gap(px(6.));
        if managed {
            buttons = buttons.child(
                div()
                    .id("rbac-manage-assistant")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t::accent().alpha(0.4))
                    .bg(t::accent_dim())
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .child(icon("shield-half", 13., t::accent()))
                    .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child("Manage in Assistant"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(RbacEvent::ManageAssistant))),
            );
        } else {
            let (role, kind) = (obj.cloned(), r.kind);
            let item = r.clone();
            let item2 = r.clone();
            buttons = buttons
                .child(
                    ui::button("rbac-role-edit", Some("pencil"), "Edit").bg(t::sunken()).on_click(cx.listener(move |this, _, _, cx| {
                        let fallback = Role { meta: rb::Meta { name: item.name.clone(), namespace: item.namespace.clone().unwrap_or_default(), ..Default::default() }, rules: Vec::new() };
                        this.open_role_editor(Some((kind, role.as_ref().unwrap_or(&fallback))), cx);
                    })),
                )
                .child(square_button("rbac-role-yaml", "code", t::fg2(), t::border_strong(), t::sunken()).on_click(cx.listener(move |this, _, _, cx| {
                    this.open_yaml(resource, &item2.name, item2.namespace.as_deref(), cx);
                })))
                .child({
                    let a = rb::delete_action(resource, &r.name, r.namespace.as_deref());
                    square_button("rbac-role-del", "trash-2", t::bad(), t::bad().alpha(0.4), t::bad().alpha(0.1)).on_click(cx.listener(move |_, _, _, cx| cx.emit(RbacEvent::Confirm(a.clone()))))
                });
        }
        let mut col = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .gap(px(16.))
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
                            .flex_wrap()
                            .items_end()
                            .gap(px(14.))
                            .child(mono(18.).font_weight(FontWeight::SEMIBOLD).child(r.name.clone()))
                            .child(sans(12.).text_color(t::fg3()).child(if r.kind == "Role" { format!("Role · {}", r.namespace.clone().unwrap_or_default()) } else { "ClusterRole".into() })),
                    )
                    .child(buttons),
            );
        if managed {
            col = col.child(
                sans(12.)
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(t::elevated())
                    .border_1()
                    .border_color(t::border())
                    .text_color(t::fg3())
                    .child("Rigel manages this role from a saved policy. Edit it under Assistant → Permissions so your changes persist — edits made here are reverted to the saved policy."),
            );
        }
        col = col.child(div().flex().flex_col().gap(px(3.)).child(mono(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child("BOUND TO")).child(sans(12.).text_color(t::fg3()).child("Subjects that receive this role")));
        if bound.is_empty() {
            col = col.child(sans(12.).text_color(t::fg3()).child("No subjects are bound to this role."));
        } else {
            let mut l = div().flex().flex_col().gap(px(3.)).p(px(8.)).rounded(px(8.)).bg(t::elevated()).border_1().border_color(t::border());
            for (i, b) in bound.iter().enumerate() {
                let ns = match &b.scope {
                    Scope::Namespaced(n) => Some(n.as_str()),
                    Scope::Cluster => None,
                };
                let checks = rb::rules_to_checks(&rules, ns, rb::CHECK_CAP);
                let sub = format!("{}{} · via {}", b.subject.kind, b.subject.namespace.as_ref().map(|n| format!(" · {n}")).unwrap_or_default(), b.binding_name);
                l = l.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(11.))
                        .px(px(11.))
                        .py(px(9.))
                        .child(icon(subject_icon(&b.subject.kind), 15., t::fg3()))
                        .child(mono(12.).child(b.subject.name.clone()))
                        .child(sans(11.).text_color(t::fg3()).child(sub))
                        .child(div().w_full().child(self.access_test(&format!("role:{}:{i}", r.key), &b.subject, checks, "not currently allowed", cx))),
                );
            }
            col = col.child(l);
        }
        col = col.child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(mono(10.).text_color(t::fg3()).child("RULES"))
                .child(mono(10.).text_color(t::fg3()).child(rules.len().to_string()))
                .child(div().h(px(1.)).flex_1().bg(t::border())),
        );
        let mut rl = div().flex().flex_col().gap(px(8.));
        for rule in &rules {
            rl = rl.child(rule_row(rule));
        }
        col.child(rl).into_any_element()
    }

    // ── editors ────────────────────────────────────────────────────────────

    fn namespaces(store: &Store) -> Vec<String> {
        let mut v: Vec<String> = store.of("namespaces").keys().map(|k| k.1.clone()).collect();
        v.sort();
        v
    }

    /// NamespaceField: a dropdown of the cluster's namespaces.
    fn ns_field(&self, menu: Menu, id: impl Into<gpui::ElementId>, value: &str, disabled: bool, w: Option<f32>, store: &Store, cx: &mut Context<Self>) -> gpui::Div {
        let mut opts = Self::namespaces(store);
        if opts.is_empty() && !value.is_empty() {
            opts.push(value.to_string());
        }
        let trigger = field_select(id, value.to_string(), None);
        if disabled {
            return div().when_some(w, |d, w| d.w(px(w))).when(w.is_none(), |d| d.flex_1()).opacity(0.4).child(trigger);
        }
        let options = opts.into_iter().map(|n| (n.clone(), n)).collect();
        self.dropdown(menu, trigger, options, Some(value), w.unwrap_or(200.), cx).when_some(w, |d, w| d.w(px(w))).when(w.is_none(), |d| d.flex_1())
    }

    fn render_role_editor(&self, data: &Rc<Data>, store: &Store, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ed = self.role_editor.as_ref()?;
        let (title, desc) = if ed.edit {
            (format!("Edit role · {}", ed.title_name), if ed.kind == "ClusterRole" { "ClusterRole · cluster-scoped".to_string() } else { format!("Role · namespace {}", ed.namespace) })
        } else {
            ("New role".to_string(), "Define what this role can do.".to_string())
        };
        let _ = data;
        let mut body = div().flex().flex_col().gap(px(18.)).p(px(24.));
        if !ed.edit {
            body = body.child(labeled("Name", field_box(ed.name.clone())));
            let mut row = div().flex().items_center().gap(px(14.)).child(segmented(
                "rbac-role-kind",
                &["Role", "ClusterRole"],
                ed.kind,
                false,
                |this: &mut Self, v| {
                    if let Some(e) = this.role_editor.as_mut() {
                        e.kind = if v == "Role" { "Role" } else { "ClusterRole" };
                    }
                },
                cx,
            ));
            if ed.kind == "Role" {
                row = row.child(self.ns_field(Menu::RoleNamespace, "rbac-role-ns", &ed.namespace, false, None, store, cx));
            }
            body = body.child(row);
            let mut presets = div().flex().flex_wrap().gap(px(7.));
            for (i, (id, label, rules)) in rb::role_presets().into_iter().enumerate() {
                let on = ed.preset == Some(id);
                presets = presets.child(
                    div()
                        .id(("rbac-preset", i))
                        .px(px(12.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if on { t::accent() } else { t::border() })
                        .bg(if on { t::accent().alpha(0.08) } else { t::white_a(0x05) })
                        .cursor_pointer()
                        .child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(if on { t::accent() } else { t::fg2() }).child(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut subs = Vec::new();
                            let drafts: Vec<RuleDraft> = rules.iter().map(|r| this.new_rule(r.clone(), &mut subs, cx)).collect();
                            if let Some(e) = this.role_editor.as_mut() {
                                e.preset = Some(id);
                                e.rules = drafts;
                                e._subs.extend(subs);
                            }
                            cx.notify();
                        })),
                );
            }
            body = body.child(div().flex().flex_col().gap(px(8.)).child(mono(10.5).text_color(t::fg3()).child("PRESET")).child(presets));
        }
        body = body.child(section_header("RULES", Some(ed.rules.len())));
        let api = self.api.as_ref().filter(|(c, _)| *c == self.context).map(|(_, a)| a.clone()).unwrap_or_default();
        let mut groups = api.groups.clone();
        groups.push("*".into());
        groups.dedup();
        let mut resources = api.resources.clone();
        resources.push("*".into());
        for (i, r) in ed.rules.iter().enumerate() {
            let dangerous = rb::rule_risk(&r.rule) == Some(rb::Risk::Dangerous);
            let rid = r.id;
            let display_groups: Vec<String> = r.rule.api_groups.iter().map(|g| if g.is_empty() { "core".into() } else { g.clone() }).collect();
            let verbs = rb::verb_suggestions(&r.rule.resources, &api.verbs_by_resource);
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .p(px(16.))
                    .rounded(px(8.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(if dangerous { t::bad().alpha(0.25) } else { t::border() })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(format!("Rule {}", i + 1)))
                            .child(ui::icon_button(("rbac-rule-del", rid as usize), "trash-2", 24., t::fg3()).on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(e) = this.role_editor.as_mut() {
                                    e.preset = None;
                                    e.rules.retain(|r| r.id != rid);
                                }
                                cx.notify();
                            }))),
                    )
                    .child(self.token_input("API GROUPS", rid, 0, &display_groups, &groups, |_| false, window, cx))
                    .child(self.token_input("RESOURCES", rid, 1, &r.rule.resources, &resources, |t| t == "secrets" || t == "*", window, cx))
                    .child(self.token_input("VERBS", rid, 2, &r.rule.verbs, &verbs, |t| ["*", "escalate", "bind", "impersonate"].contains(&t), window, cx)),
            );
        }
        body = body.child(wide_button("rbac-add-rule", "Add rule").on_click(cx.listener(|this, _, _, cx| {
            let mut subs = Vec::new();
            let d = this.new_rule(Rule::default(), &mut subs, cx);
            if let Some(e) = this.role_editor.as_mut() {
                e.preset = None;
                e.rules.push(d);
                e._subs.extend(subs);
            }
            cx.notify();
        })));
        let valid = ed.edit || !ed.name.read(cx).text().trim().is_empty();
        let yaml_target = ed.edit.then(|| (if ed.kind == "ClusterRole" { "clusterrole" } else { "role" }, ed.title_name.clone(), (ed.kind == "Role").then(|| ed.namespace.clone())));
        let footer = self.footer(yaml_target, valid, |this, cx| this.apply_role(cx), |this| this.role_editor = None, cx);
        Some(dialog("shield-check", title, desc, body, footer, cx))
    }

    #[allow(clippy::too_many_arguments)]
    fn token_input(&self, label: &'static str, rule_id: u64, col: usize, tokens: &[String], suggestions: &[String], danger: fn(&str) -> bool, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let ed = self.role_editor.as_ref().expect("role editor");
        let Some(draft) = ed.rules.iter().find(|r| r.id == rule_id) else { return div() };
        let input = draft.inputs[col].clone();
        let focused = input.focus_handle(cx).is_focused(window);
        let typed = input.read(cx).text().trim().to_lowercase();
        let mut chips = div().flex().flex_1().flex_wrap().items_center().gap(px(7.));
        for (i, tok) in tokens.iter().enumerate() {
            let bad = danger(tok);
            let raw = if col == 0 && tok == "core" { String::new() } else { tok.clone() };
            chips = chips.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .bg(if bad { t::bad().alpha(0.1) } else { t::white_a(0x0d) })
                    .child(mono(12.).text_color(if bad { t::bad() } else { rgb_d4() }).child(tok.clone()))
                    .child(
                        div()
                            .id(gpui::SharedString::from(format!("rbac-tok-{rule_id}-{col}-{i}")))
                            .cursor_pointer()
                            .child(icon("x", 11., if bad { t::bad() } else { t::fg3() }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(r) = this.role_editor.as_mut().and_then(|e| {
                                    e.preset = None;
                                    e.rules.iter_mut().find(|r| r.id == rule_id)
                                }) {
                                    let list = match col {
                                        0 => &mut r.rule.api_groups,
                                        1 => &mut r.rule.resources,
                                        _ => &mut r.rule.verbs,
                                    };
                                    list.retain(|x| *x != raw);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        let mut add = div()
            .relative()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(5.))
            .border_1()
            .border_color(if focused { t::accent_line() } else { t::border() })
            .child(icon("plus", 11., t::fg3()))
            .child(div().w(px(88.)).font_family(t::MONO).text_size(px(12.)).child(input.clone()));
        let filtered: Vec<String> = suggestions.iter().filter(|s| !tokens.contains(s)).filter(|s| typed.is_empty() || s.to_lowercase().contains(&typed)).take(8).cloned().collect();
        if focused && !filtered.is_empty() {
            let mut list = div().id("rbac-suggest").occlude().min_w(px(160.)).max_h(px(180.)).overflow_y_scroll().py(px(4.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border()).shadow_lg().flex().flex_col();
            for (i, s) in filtered.into_iter().enumerate() {
                let fh = input.focus_handle(cx);
                list = list.child(
                    div()
                        .id(("rbac-sug", i))
                        .px(px(10.))
                        .py(px(5.))
                        .cursor_pointer()
                        .hover(|d| d.bg(t::white_a(0x0f)))
                        .child(mono(12.).whitespace_nowrap().text_color(rgb_d4()).child(s.clone()))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.commit_token(rule_id, col, Some(s.clone()), cx);
                            window.focus(&fh, cx);
                        })),
                );
            }
            add = add.child(div().absolute().top(relative(1.)).left_0().child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(div().pt(px(4.)).child(list))).with_priority(2)));
        }
        div()
            .flex()
            .w_full()
            .items_start()
            .gap(px(7.))
            .child(mono(10.5).w(px(96.)).flex_none().pt(px(5.)).text_color(t::fg3()).child(label))
            .child(chips.child(add))
    }

    fn render_binding_editor(&self, data: &Rc<Data>, store: &Store, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ed = self.binding_editor.as_ref()?;
        let (title, desc) = if ed.edit {
            (
                format!("Edit binding · {}", ed.title_name),
                if ed.kind == BindingKind::ClusterRoleBinding { "ClusterRoleBinding · cluster-scoped".to_string() } else { format!("RoleBinding · namespace {}", ed.namespace) },
            )
        } else {
            ("New binding".to_string(), "Grant a role to users, groups, or service accounts.".to_string())
        };
        let mut body = div().flex().flex_col().gap(px(18.)).p(px(24.));
        if !ed.edit {
            body = body.child(
                div().flex().items_end().gap(px(14.)).child(labeled("Name", field_box(ed.name.clone())).flex_1()).child(segmented(
                    "rbac-bind-kind",
                    &["RoleBinding", "ClusterRoleBinding"],
                    ed.kind.as_str(),
                    false,
                    |this: &mut Self, v| {
                        if let Some(e) = this.binding_editor.as_mut() {
                            if v == "ClusterRoleBinding" {
                                e.kind = BindingKind::ClusterRoleBinding;
                                e.role_kind = "ClusterRole".into();
                            } else {
                                e.kind = BindingKind::RoleBinding;
                            }
                        }
                    },
                    cx,
                )),
            );
            if ed.kind == BindingKind::RoleBinding {
                body = body.child(self.ns_field(Menu::BindingNamespace, "rbac-bind-ns", &ed.namespace, false, None, store, cx));
            }
        }
        body = body.child(section_header("GRANTS ROLE", None));
        let role_kind = if ed.role_kind.is_empty() { "Role" } else { ed.role_kind.as_str() };
        let mut opts: Vec<String> = if role_kind == "ClusterRole" {
            data.rbac.cluster_roles.iter().map(|r| r.meta.name.clone()).collect()
        } else {
            data.rbac.roles.iter().filter(|r| r.meta.namespace == ed.namespace).map(|r| r.meta.name.clone()).collect()
        };
        opts.sort_by_key(|a| a.to_lowercase());
        opts.dedup();
        if !ed.role_name.is_empty() && !opts.contains(&ed.role_name) {
            opts.insert(0, ed.role_name.clone());
        }
        let role_field = if opts.is_empty() {
            field_box(ed.role_input.clone()).flex_1()
        } else {
            let label = if ed.role_name.is_empty() { "Select role…".to_string() } else { ed.role_name.clone() };
            let trigger = field_select("rbac-roleref", label, None).when(ed.role_name.is_empty(), |d| d.text_color(t::fg3()));
            self.dropdown(Menu::RoleRefName, trigger, opts.into_iter().map(|n| (n.clone(), n)).collect(), Some(&ed.role_name), 240., cx).flex_1()
        };
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(14.))
                .child(segmented(
                    "rbac-roleref-kind",
                    &["Role", "ClusterRole"],
                    role_kind,
                    ed.kind == BindingKind::ClusterRoleBinding,
                    |this: &mut Self, v| {
                        if let Some(e) = this.binding_editor.as_mut() {
                            e.role_kind = v.into();
                            e.role_name.clear();
                        }
                    },
                    cx,
                ))
                .child(role_field),
        );
        body = body.child(section_header("SUBJECTS", Some(ed.subjects.len())));
        for (i, s) in ed.subjects.iter().enumerate() {
            let is_sa = s.kind == "ServiceAccount";
            let kind_trigger = field_select(("rbac-subj-kind", i), s.kind.clone(), Some("user"));
            let kinds = ["ServiceAccount", "User", "Group"].map(|k| (k.to_string(), k.to_string())).to_vec();
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.))
                    .child(self.dropdown(Menu::SubjectKind(i), kind_trigger, kinds, Some(&s.kind), 170., cx).w(px(170.)))
                    .child(field_box(s.name.clone()).flex_1().min_w(px(120.)))
                    .child(self.ns_field(Menu::SubjectNamespace(i), ("rbac-subj-ns", i), s.namespace.as_deref().unwrap_or("default"), !is_sa, Some(150.), store, cx))
                    .child(square_button(("rbac-subj-del", i), "trash-2", t::fg3(), t::border(), t::transparent()).on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(e) = this.binding_editor.as_mut() {
                            if i < e.subjects.len() {
                                e.subjects.remove(i);
                            }
                        }
                        this.menu = None;
                        cx.notify();
                    }))),
            );
        }
        body = body.child(wide_button("rbac-add-subject", "Add subject").on_click(cx.listener(|this, _, _, cx| {
            let mut subs = Vec::new();
            let d = this.new_subject_draft(&SubjectRef { kind: "ServiceAccount".into(), name: String::new(), namespace: Some("default".into()) }, &mut subs, cx);
            if let Some(e) = this.binding_editor.as_mut() {
                e.subjects.push(d);
                e._subs.extend(subs);
            }
            cx.notify();
        })));
        let named: Vec<SubjectRef> = ed
            .subjects
            .iter()
            .map(|s| SubjectRef { kind: s.kind.clone(), name: s.name.read(cx).text().to_string(), namespace: s.namespace.clone() })
            .filter(|s| !s.name.trim().is_empty())
            .collect();
        if !ed.role_name.trim().is_empty() && !named.is_empty() {
            let rules = rb::resolve_role_rules(&rb::RoleRef { kind: role_kind.into(), name: ed.role_name.clone() }, Some(&ed.namespace), &data.rbac.roles, &data.rbac.cluster_roles);
            let checks = rb::rules_to_checks(&rules, (ed.kind == BindingKind::RoleBinding).then_some(ed.namespace.as_str()), rb::CHECK_CAP);
            body = body.child(section_header("TEST ACCESS", None)).child(sans(12.).text_color(t::fg3()).child("Impersonates each subject to check what the granted role adds."));
            for s in &named {
                body = body.child(self.access_test("bind", s, checks.clone(), "→ granted by this binding", cx));
            }
        }
        let valid = (ed.edit || !ed.name.read(cx).text().trim().is_empty()) && !ed.role_name.trim().is_empty();
        let yaml_target = ed.edit.then(|| (ed.kind.resource(), ed.title_name.clone(), (ed.kind == BindingKind::RoleBinding).then(|| ed.namespace.clone())));
        let footer = self.footer(yaml_target, valid, |this, cx| this.apply_binding(cx), |this| this.binding_editor = None, cx);
        Some(dialog("link", title, desc, body, footer, cx))
    }

    /// Edit YAML (edit mode only), Cancel, Apply.
    fn footer(&self, yaml: Option<(&'static str, String, Option<String>)>, valid: bool, apply: fn(&mut Self, &mut Context<Self>), close: fn(&mut Self), cx: &mut Context<Self>) -> gpui::Div {
        let mut f = div().flex().flex_none().items_center().gap(px(8.)).px(px(24.)).py(px(16.)).border_t_1().border_color(t::border());
        if let Some((kind, name, ns)) = yaml {
            f = f.child(ui::button("rbac-ed-yaml", Some("code"), "Edit YAML").on_click(cx.listener(move |this, _, _, cx| {
                close(this);
                this.open_yaml(kind, &name, ns.as_deref(), cx);
            })));
        }
        f.child(div().flex_1())
            .child(ui::button("rbac-ed-cancel", None, "Cancel").on_click(cx.listener(move |this, _, _, cx| {
                close(this);
                this.menu = None;
                cx.notify();
            })))
            .child(primary("rbac-ed-apply", None, "Apply").when(!valid, |d| d.opacity(0.5)).when(valid, |d| d.on_click(cx.listener(move |this, _, _, cx| apply(this, cx)))))
    }

    // ── YAML ───────────────────────────────────────────────────────────────

    fn render_yaml(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let y = self.yaml.as_ref()?;
        let title = y.title();
        let sub = format!("{}{}", y.namespace.as_ref().map_or("cluster-scoped".to_string(), |n| format!("namespace: {n}")), if y.editing { " · editing" } else { "" });
        let ready = match &y.state {
            YamlState::Ready(s) => Some(s.clone()),
            _ => None,
        };
        let mut actions = div().flex().items_center().gap(px(8.));
        if !y.editing {
            if let Some(text) = ready.clone() {
                let t2 = text.clone();
                actions = actions
                    .child(ui::button("rbac-y-edit", Some("pencil"), "Edit").on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(y) = this.yaml.as_mut() {
                            y.editing = true;
                            let ed = y.editor.clone();
                            let text = t2.clone();
                            ed.update(cx, |i, cx| i.set_text(text, cx));
                            window.focus(&ed.focus_handle(cx), cx);
                        }
                        cx.notify();
                    })))
                    .child(ui::button("rbac-y-copy", Some(if y.copied { "check" } else { "copy" }), if y.copied { "Copied" } else { "Copy" }).on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        if let Some(y) = this.yaml.as_mut() {
                            y.copied = true;
                        }
                        cx.notify();
                    })));
            }
        } else {
            let draft = y.editor.read(cx).text().to_string();
            let empty = draft.trim().is_empty();
            let label = format!("Apply {title}");
            actions = actions.child(primary("rbac-y-apply", Some("play"), "Apply…").when(empty, |d| d.opacity(0.5)).when(!empty, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    let text = this.yaml.as_ref().map(|y| y.editor.read(cx).text().to_string()).unwrap_or_default();
                    cx.emit(RbacEvent::Confirm(rb::apply_action(label.clone(), text)));
                }))
            }));
        }
        actions = actions.child(ui::icon_button("rbac-y-close", "x", 28., t::fg2()).on_click(cx.listener(|this, _, _, cx| {
            this.yaml = None;
            cx.notify();
        })));
        let content: AnyElement = match (&y.state, y.editing) {
            (YamlState::Loading, _) => div().py(px(40.)).flex().justify_center().child(sans(13.).text_color(t::fg2()).child("Loading…")).into_any_element(),
            (YamlState::Failed(e), _) => mono(11.).p(px(12.)).rounded(px(8.)).bg(t::bad().alpha(0.1)).text_color(t::bad()).child(e.clone()).into_any_element(),
            (YamlState::Ready(_), true) => div()
                .id("rbac-y-editor")
                .h(px(520.))
                .p(px(12.))
                .rounded(px(8.))
                .bg(t::sunken())
                .border_1()
                .border_color(t::border())
                .font_family(t::MONO)
                .text_size(px(12.))
                .child(y.editor.clone())
                .into_any_element(),
            (YamlState::Ready(text), false) => {
                let mut l = div().id("rbac-y-view").h(px(520.)).overflow_y_scroll().p(px(12.)).rounded(px(8.)).bg(t::sunken()).border_1().border_color(t::border()).flex().flex_col();
                for line in text.lines() {
                    l = l.child(mono(12.).text_color(t::fg2()).whitespace_nowrap().child(if line.is_empty() { " ".to_string() } else { line.to_string() }));
                }
                l.into_any_element()
            }
        };
        let card = div()
            .w(px(896.))
            .max_w(relative(0.94))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(20.))
                    .py(px(14.))
                    .border_b_1()
                    .border_color(t::border())
                    .child(icon("code", 18., t::accent()))
                    .child(mono(15.).flex_1().min_w(px(0.)).truncate().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                    .child(actions),
            )
            .child(div().flex().flex_col().gap(px(12.)).p(px(20.)).child(sans(12.).text_color(t::fg3()).child(sub)).child(content));
        Some(backdrop("rbac-y", card, cx))
    }
}

// ── small pieces ────────────────────────────────────────────────────────────

fn rgb_d4() -> Rgba {
    gpui::rgb(0xd4d4d8)
}

fn chip(text: String, c: Rgba) -> gpui::Div {
    sans(10.).font_weight(FontWeight::MEDIUM).text_color(c).px(px(6.)).py(px(1.)).rounded(px(3.)).bg(c.alpha(0.1)).border_1().border_color(c.alpha(0.25)).child(text)
}

fn section(title: &'static str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .px(px(18.))
        .pt(px(18.))
        .child(sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg3()).child(title.to_uppercase()))
}

fn list_box() -> gpui::Div {
    div().flex().flex_col().overflow_hidden().rounded(px(8.)).border_1().border_color(t::border_strong()).bg(t::white_a(0x08))
}

fn primary(id: impl Into<gpui::ElementId>, ic: Option<&'static str>, label: &'static str) -> gpui::Stateful<gpui::Div> {
    sans(12.8)
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(12.))
        .rounded(px(4.8))
        .bg(t::accent())
        .text_color(t::inverse())
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .children(ic.map(|n| icon(n, 13., t::inverse())))
        .child(label)
}

fn square_button(id: impl Into<gpui::ElementId>, ic: &'static str, fg: Rgba, border: Rgba, bg: Rgba) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(32.))
        .rounded(px(6.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .child(icon(ic, 14., fg))
}

fn tab_bar() -> gpui::Div {
    div().flex().flex_none().items_center().gap(px(2.)).p(px(3.)).rounded(px(7.)).bg(t::sunken()).border_1().border_color(t::border())
}

fn tab_item(id: impl Into<gpui::ElementId>, label: &'static str, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(26.))
        .px(px(10.))
        .rounded(px(5.))
        .cursor_pointer()
        .when(active, |d| d.bg(t::elevated()))
        .child(sans(12.).text_color(if active { t::fg() } else { t::fg2() }).child(label))
}

/// Segmented control (Role | ClusterRole …).
fn segmented(id: &'static str, options: &[&'static str], value: &str, disabled: bool, on: fn(&mut RbacPage, &'static str), cx: &mut Context<RbacPage>) -> gpui::Div {
    let mut bar = tab_bar().when(disabled, |d| d.opacity(0.5));
    for (i, o) in options.iter().copied().enumerate() {
        let item = tab_item((id, i), o, o == value).h(px(30.)).px(px(14.));
        bar = bar.child(if disabled {
            item
        } else {
            item.on_click(cx.listener(move |this, _, _, cx| {
                on(this, o);
                cx.notify();
            }))
        });
    }
    bar
}

fn section_header(label: &'static str, count: Option<usize>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(mono(11.).font_weight(FontWeight::MEDIUM).text_color(t::fg3()).child(label))
        .children(count.map(|n| mono(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child(n.to_string())))
        .child(div().h(px(1.)).flex_1().bg(t::border()))
}

fn field_box(input: Entity<TextInput>) -> gpui::Div {
    div().flex().items_center().h(px(40.)).px(px(14.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border()).text_size(px(14.)).child(input)
}

/// A select-looking field: value, optional leading icon, chevron.
fn field_select(id: impl Into<gpui::ElementId>, value: String, lead: Option<&'static str>) -> gpui::Stateful<gpui::Div> {
    sans(13.)
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(40.))
        .px(px(12.))
        .rounded(px(6.))
        .bg(t::sunken())
        .border_1()
        .border_color(t::border())
        .w_full()
        .cursor_pointer()
        .hover(|s| s.border_color(t::border_strong()))
        .children(lead.map(|l| icon(l, 14., t::fg3())))
        .child(div().flex_1().min_w(px(0.)).truncate().child(value))
        .child(icon("chevron-down", 14., t::fg3()))
}

fn labeled(label: &'static str, field: gpui::Div) -> gpui::Div {
    div().flex().flex_col().gap(px(7.)).child(sans(13.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child(label)).child(field)
}

fn wide_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .w_full()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .px(px(14.))
        .py(px(12.))
        .rounded(px(6.))
        .bg(t::white_a(0x05))
        .border_1()
        .border_color(t::border())
        .cursor_pointer()
        .hover(|s| s.bg(t::white_a(0x0a)))
        .child(icon("plus", 15., t::fg2()))
        .child(sans(13.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child(label))
}

fn rule_row(rule: &Rule) -> gpui::Div {
    let dangerous = rb::rule_risk(rule) == Some(rb::Risk::Dangerous);
    let groups = if rule.api_groups.is_empty() { "core".to_string() } else { rule.api_groups.iter().map(|g| if g.is_empty() { "core" } else { g.as_str() }).collect::<Vec<_>>().join(", ") };
    let cell = |label: &'static str, items: Vec<String>, fixed: bool| {
        let mut vals = div().flex().flex_wrap().items_center().gap(px(6.));
        for it in items {
            vals = vals.child(mono(11.).text_color(t::fg2()).child(it));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .min_w(px(0.))
            .map(|d| if fixed { d.w(px(110.)).flex_none() } else { d.min_w(px(130.)).flex_1() })
            .child(mono(9.5).text_color(t::fg3()).child(label))
            .child(vals)
    };
    div()
        .flex()
        .flex_wrap()
        .gap(px(16.))
        .px(px(13.))
        .py(px(11.))
        .rounded(px(6.))
        .bg(t::sunken())
        .border_1()
        .border_color(if dangerous { t::bad().alpha(0.15) } else { t::border() })
        .child(cell("API GROUP", vec![groups], true))
        .child(cell("RESOURCES", rule.resources.clone(), false))
        .child(cell("VERBS", rule.verbs.clone(), false))
}

/// A modal editor: icon, title and description, a scrolling body, a footer.
fn dialog(ic: &'static str, title: String, desc: String, body: gpui::Div, footer: gpui::Div, cx: &mut Context<RbacPage>) -> AnyElement {
    let card = div()
        .w(px(720.))
        .max_w(relative(0.94))
        .min_h(px(0.))
        .flex()
        .flex_col()
        .rounded(px(12.))
        .bg(t::elevated())
        .border_1()
        .border_color(t::border_strong())
        .shadow_lg()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(12.))
                .px(px(24.))
                .py(px(18.))
                .border_b_1()
                .border_color(t::border())
                .child(div().size(px(36.)).flex_none().flex().items_center().justify_center().rounded(px(9.)).bg(t::accent().alpha(0.15)).child(icon(ic, 18., t::accent())))
                .child(div().flex().flex_col().gap(px(3.)).min_w(px(0.)).child(sans(20.).font_weight(FontWeight::BOLD).truncate().child(title)).child(sans(13.).text_color(t::fg3()).child(desc))),
        )
        .child(div().id("rbac-dialog-body").min_h(px(0.)).overflow_y_scroll().child(body))
        .child(footer);
    backdrop("rbac-dialog", card, cx)
}

fn backdrop(id: &'static str, card: gpui::Div, cx: &mut Context<RbacPage>) -> AnyElement {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::rgba(0x00000099))
        .occlude()
        .child(div().id((id, 1usize)).flex().flex_col().max_h(relative(0.86)).occlude().on_click(cx.listener(|_, _, _, cx| cx.stop_propagation())).child(card))
        .into_any_element()
}
