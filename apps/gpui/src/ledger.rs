//! The apply-batch ledger and the Overview "Recent deployments" card.
//!
//! Ported from packages/k8s/src/{applyBatch,applyLedger,recentDeploys}.ts,
//! apps/server/src/{install,recentDeploys}.ts and
//! apps/web/src/panels/overview/RecentDeploysCard.tsx. Each apply from
//! Apply YAML, a Compose migration or a catalog install records what it
//! created in one labelled ConfigMap; the card lists the last 14 days and
//! Undo deletes exactly those resources (after the batch confirm sheet).

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, AppContext, Context, EventEmitter, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, StatefulInteractiveElement, Styled, div, px};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use yaml_rust2::{Yaml, YamlLoader};

use crate::actions::{self, Action};
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

pub const LABEL_KEY: &str = "rigel.dev/ledger";
pub const LABEL_VALUE: &str = "apply-batch";
pub const NAME_PREFIX: &str = "rigel-apply-";
pub const DATA_KEY: &str = "batch.json";
pub const DEFAULT_NAMESPACE: &str = "default";
pub const SOURCES: [&str; 4] = ["compose-migration", "catalog-install", "apply-yaml", "timeline-restore"];
const WINDOW_SECS: i64 = 14 * 24 * 60 * 60;

pub fn ledger_name(batch_id: &str) -> String {
    format!("{NAME_PREFIX}{batch_id}")
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Resource {
    pub kind: String,
    pub name: String,
    pub namespace: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    pub batch_id: String,
    pub source: String,
    pub applied_at: chrono::DateTime<chrono::Utc>,
    /// The namespace the ledger ConfigMap itself lives in.
    pub ledger_namespace: String,
    pub resources: Vec<Resource>,
}

// ── recording ──────────────────────────────────────────────────────────────

/// parseAppliedResources: (kind, name, namespace) of each manifest document.
pub fn applied_resources(manifest: &str) -> Vec<(String, String, Option<String>)> {
    let docs = YamlLoader::load_from_str(manifest).unwrap_or_default();
    let mut out = Vec::new();
    for d in docs {
        let items: Vec<&Yaml> = match d["kind"].as_str() {
            // A List carries its documents under items.
            Some("List") => d["items"].as_vec().map(|v| v.iter().collect()).unwrap_or_default(),
            _ => vec![&d],
        };
        for o in items {
            let (Some(kind), Some(name)) = (o["kind"].as_str(), o["metadata"]["name"].as_str()) else { continue };
            if name.is_empty() {
                continue;
            }
            out.push((kind.to_string(), name.to_string(), o["metadata"]["namespace"].as_str().map(String::from)));
        }
    }
    out
}

/// parseCreatedResources: `deployment.apps/web created` → ("deployment", "web").
pub fn created_resources(stdout: &str) -> Vec<(String, String)> {
    stdout
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            let rest = l.strip_suffix(" created")?.trim_end();
            let (kind, name) = rest.split_once('/')?;
            if kind.is_empty() || name.is_empty() || name.contains(char::is_whitespace) || kind.contains(char::is_whitespace) {
                return None;
            }
            Some((kind.split('.').next().unwrap_or(kind).to_lowercase(), name.to_string()))
        })
        .collect()
}

/// resolveCreatedResources: keep the manifest's kind, default the namespace.
pub fn resolve(created: &[(String, String)], applied: &[(String, String, Option<String>)]) -> Vec<Resource> {
    created
        .iter()
        .filter_map(|(k, n)| {
            let m = applied.iter().rev().find(|(ak, an, _)| ak.to_lowercase() == *k && an == n)?;
            Some(Resource { kind: m.0.clone(), name: m.1.clone(), namespace: m.2.clone().unwrap_or_else(|| DEFAULT_NAMESPACE.into()) })
        })
        .collect()
}

/// ledgerNamespaceFor: the one namespace every resource shares, else default.
pub fn ledger_namespace_for(resources: &[Resource]) -> String {
    let first = resources.first().map(|r| r.namespace.as_str());
    match first {
        Some(ns) if resources.iter().all(|r| r.namespace == ns) => ns.to_string(),
        _ => DEFAULT_NAMESPACE.into(),
    }
}

/// buildLedgerManifest, as the JSON fed to `kubectl apply -f -`.
pub fn ledger_manifest(batch_id: &str, applied_at: &str, source: &str, resources: &[Resource], namespace: &str) -> String {
    let data = json!({"batchId": batch_id, "appliedAt": applied_at, "source": source, "resources": resources});
    json!({
        "apiVersion": "v1",
        "kind": "ConfigMap",
        "metadata": {"name": ledger_name(batch_id), "namespace": namespace, "labels": {LABEL_KEY: LABEL_VALUE}},
        "data": {DATA_KEY: data.to_string()},
    })
    .to_string()
}

fn uuid_v4() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// The ledger ConfigMap for a finished apply, if it created anything and the
/// source is one Rigel records. Pure, so the server's rules are testable.
pub fn ledger_for(source: &str, manifest: &str, apply_output: &str, batch_id: &str, applied_at: &str) -> Option<String> {
    if !SOURCES.contains(&source) {
        return None;
    }
    let resources = resolve(&created_resources(apply_output), &applied_resources(manifest));
    if resources.is_empty() {
        return None;
    }
    Some(ledger_manifest(batch_id, applied_at, source, &resources, &ledger_namespace_for(&resources)))
}

/// After a successful apply: record what it created. Best-effort, like the
/// server: a ledger failure never fails the apply. Blocking.
pub fn record(context: &str, source: &str, manifest: &str, apply_output: &str) {
    let at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let Some(cm) = ledger_for(source, manifest, apply_output, &uuid_v4(), &at) else { return };
    let r = actions::execute(&kubectl(context, &["apply", "-f", "-"]), Some(&cm));
    if !r.ok {
        eprintln!("rigel: could not record the apply in the ledger: {}", r.output);
    }
}

fn kubectl(context: &str, args: &[&str]) -> Vec<String> {
    let mut v = vec!["kubectl".to_string()];
    if !context.is_empty() {
        v.extend(["--context".to_string(), context.to_string()]);
    }
    v.extend(args.iter().map(|s| s.to_string()));
    v
}

// ── discovery ──────────────────────────────────────────────────────────────

fn applied_at_of(item: &Value) -> Option<(Value, chrono::DateTime<chrono::Utc>)> {
    let raw = item["data"][DATA_KEY].as_str()?;
    let batch: Value = serde_json::from_str(raw).ok()?;
    let at = chrono::DateTime::parse_from_rfc3339(batch["appliedAt"].as_str()?).ok()?.with_timezone(&chrono::Utc);
    Some((batch, at))
}

/// parseLedgerBatches: windowed, newest first.
pub fn parse_batches(items: &[Value], now: chrono::DateTime<chrono::Utc>) -> Vec<Batch> {
    let mut out: Vec<Batch> = items
        .iter()
        .filter_map(|it| {
            let (b, at) = applied_at_of(it)?;
            let id = b["batchId"].as_str().filter(|s| !s.is_empty())?;
            if (now - at).num_seconds() > WINDOW_SECS {
                return None;
            }
            Some(Batch {
                batch_id: id.to_string(),
                source: b["source"].as_str().unwrap_or("").to_string(),
                applied_at: at,
                ledger_namespace: it["metadata"]["namespace"].as_str().unwrap_or(DEFAULT_NAMESPACE).to_string(),
                resources: serde_json::from_value(b["resources"].clone()).unwrap_or_default(),
            })
        })
        .collect();
    out.sort_by(|a, b| b.applied_at.cmp(&a.applied_at));
    out
}

/// expiredLedgers: (name, namespace) of ledgers past the window.
pub fn expired(items: &[Value], now: chrono::DateTime<chrono::Utc>) -> Vec<(String, String)> {
    items
        .iter()
        .filter_map(|it| {
            let name = it["metadata"]["name"].as_str()?;
            let (_, at) = applied_at_of(it)?;
            ((now - at).num_seconds() > WINDOW_SECS).then(|| (name.to_string(), it["metadata"]["namespace"].as_str().unwrap_or(DEFAULT_NAMESPACE).to_string()))
        })
        .collect()
}

/// discoverRecent: list ledgers everywhere, GC the expired ones. Blocking.
fn discover(context: &str) -> Vec<Batch> {
    let r = actions::execute(&kubectl(context, &["get", "configmap", "--all-namespaces", "-l", &format!("{LABEL_KEY}={LABEL_VALUE}"), "-o", "json"]), None);
    if !r.ok {
        return Vec::new();
    }
    let items: Vec<Value> = serde_json::from_str::<Value>(&r.output).ok().and_then(|v| v["items"].as_array().cloned()).unwrap_or_default();
    let now = chrono::Utc::now();
    // Rigel's own bookkeeping (the server does the same on every fetch): keeps
    // the 14-day promise for batches that are never undone.
    for (name, ns) in expired(&items, now) {
        let _ = actions::execute(&kubectl(context, &["delete", "configmap", &name, "-n", &ns, "--ignore-not-found"]), None);
    }
    parse_batches(&items, now)
}

/// The commands Undo runs: each recorded resource, then the ledger itself.
pub fn undo_actions(b: &Batch) -> Vec<Action> {
    let mut v: Vec<Action> = b
        .resources
        .iter()
        .map(|r| Action {
            kind: "ui:deleteIfPresent".into(),
            label: Some(format!("Delete {}/{}", r.kind, r.name)),
            resource_kind: Some(r.kind.clone()),
            name: Some(r.name.clone()),
            namespace: Some(r.namespace.clone()),
            ..Default::default()
        })
        .collect();
    v.push(Action {
        kind: "ui:deleteIfPresent".into(),
        label: Some("Remove the ledger entry".into()),
        resource_kind: Some("configmap".into()),
        name: Some(ledger_name(&b.batch_id)),
        namespace: Some(b.ledger_namespace.clone()),
        ..Default::default()
    });
    v
}

/// date-fns formatDistanceToNow(.., { addSuffix: true }).
pub fn distance_to_now(t: chrono::DateTime<chrono::Utc>, now: chrono::DateTime<chrono::Utc>) -> String {
    let s = (now - t).num_seconds().max(0);
    let m = (s as f64 / 60.).round() as i64;
    let words = match m {
        0 => "less than a minute".to_string(),
        1 => "1 minute".to_string(),
        2..45 => format!("{m} minutes"),
        45..90 => "about 1 hour".to_string(),
        90..1440 => format!("about {} hours", (m as f64 / 60.).round() as i64),
        1440..2520 => "1 day".to_string(),
        2520..43200 => format!("{} days", (m as f64 / 1440.).round() as i64),
        43200..86400 => format!("about {} month{}", (m as f64 / 43200.).round() as i64, if (m as f64 / 43200.).round() as i64 == 1 { "" } else { "s" }),
        _ => format!("{} months", (m as f64 / 43200.).round() as i64),
    };
    format!("{words} ago")
}

fn source_meta(source: &str) -> (String, &'static str, Rgba) {
    match source {
        "compose-migration" => ("Compose migration".into(), "boxes", t::accent()),
        "catalog-install" => ("Catalog install".into(), "package", crate::theme::violet()),
        "apply-yaml" => ("Apply YAML".into(), "file-code", crate::theme::fg2()),
        "timeline-restore" => ("Restored from history".into(), "history", t::accent()),
        other => (other.to_string(), "layers", t::fg2()),
    }
}

fn batch_namespaces(b: &Batch) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for r in &b.resources {
        if !r.namespace.is_empty() && !seen.contains(&r.namespace.as_str()) {
            seen.push(&r.namespace);
        }
    }
    if seen.is_empty() { "—".into() } else { seen.join(", ") }
}

// ── the card ───────────────────────────────────────────────────────────────

pub enum RecentEvent {
    /// Undo was confirmed in the dialog: open the batch sheet with these.
    Undo(Vec<Action>),
}

pub struct RecentDeploys {
    context: Option<String>,
    batches: Vec<Batch>,
    fetched: Option<Instant>,
    loading: bool,
    undo: Option<Batch>,
}

impl EventEmitter<RecentEvent> for RecentDeploys {}

const STALE: Duration = Duration::from_secs(30);
const BORDER: u32 = 0x2a2b30;

impl RecentDeploys {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self { context: None, batches: Vec::new(), fetched: None, loading: false, undo: None }
    }

    /// Refetch on a new context, after 30 s, or once marked stale.
    pub fn sync(&mut self, context: &str, demo: bool, cx: &mut Context<Self>) {
        if demo {
            return;
        }
        if self.context.as_deref() != Some(context) {
            self.context = Some(context.to_string());
            self.batches.clear();
            self.fetched = None;
        }
        if self.loading || self.fetched.is_some_and(|f| f.elapsed() < STALE) {
            return;
        }
        self.loading = true;
        let ctx = context.to_string();
        cx.spawn(async move |this, cx| {
            let c2 = ctx.clone();
            let batches = cx.background_spawn(async move { discover(&c2) }).await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                if this.context.as_deref() == Some(ctx.as_str()) {
                    this.batches = batches;
                    this.fetched = Some(Instant::now());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Something was applied or undone: refetch on the next render.
    pub fn mark_stale(&mut self, cx: &mut Context<Self>) {
        self.fetched = None;
        cx.notify();
    }

    pub fn has_overlay(&self) -> bool {
        self.undo.is_some()
    }

    pub fn escape(&mut self, cx: &mut Context<Self>) {
        self.undo = None;
        cx.notify();
    }

    pub fn render_card(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let border = gpui::rgb(BORDER);
        let n = self.batches.len();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .px(px(16.))
            .py(px(14.))
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .child(div().flex().items_center().justify_center().size(px(30.)).rounded(px(8.4)).bg(t::white_a(0x14)).child(icon("layers", 16., t::fg())))
                    .child(sans(14.).font_weight(FontWeight::BOLD).child("Recent deployments")),
            )
            .child(mono(11.).text_color(t::fg3()).child(format!("{n} in the last 14 days")));
        let mut card = div().flex().flex_col().rounded(px(8.4)).bg(t::elevated()).border_1().border_color(border).overflow_hidden().child(header);
        if self.batches.is_empty() {
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .p(px(34.))
                    .child(div().flex().items_center().justify_center().size(px(46.)).rounded_full().bg(crate::theme::accent_a(0x26)).child(icon("history", 22., t::accent())))
                    .child(sans(15.).font_weight(FontWeight::SEMIBOLD).child("Nothing applied recently"))
                    .child(
                        sans(13.)
                            .max_w(px(320.))
                            .text_center()
                            .line_height(px(18.))
                            .text_color(t::fg2())
                            .child("Migrations, catalog installs, and Apply YAML you run through Rigel show up here, ready to undo."),
                    )
                    .child(mono(11.).text_color(t::fg3()).child("Undo stays available for 14 days")),
            );
            return card.into_any_element();
        }
        let now = chrono::Utc::now();
        for (i, b) in self.batches.iter().enumerate() {
            let (label, ic, tint) = source_meta(&b.source);
            let sub = format!("{} resources · namespace {} · {}", b.resources.len(), batch_namespaces(b), distance_to_now(b.applied_at, now));
            let batch = b.clone();
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(14.))
                    .py(px(13.))
                    .when(i + 1 < n, |d| d.border_b_1().border_color(border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(11.))
                            .min_w(px(0.))
                            .child(div().flex_none().child(icon(ic, 16., tint)))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.))
                                    .min_w(px(0.))
                                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(label))
                                    .child(mono(11.).text_color(t::fg3()).truncate().child(sub)),
                            ),
                    )
                    .child(
                        div()
                            .id(("undo-batch", i))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(6.))
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .bg(t::sunken())
                            .border_1()
                            .border_color(border)
                            .cursor_pointer()
                            .hover(|s| s.bg(t::white_a(0x0d)))
                            .child(icon("rotate-ccw", 13., t::fg2()))
                            .child(sans(12.).text_color(t::fg2()).child("Undo"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.undo = Some(batch.clone());
                                cx.notify();
                            })),
                    ),
            );
        }
        card.into_any_element()
    }

    /// UndoConfirm: the red "Undo this deployment?" dialog.
    pub fn render_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let b = self.undo.as_ref()?;
        let border = gpui::rgb(BORDER);
        let (label, _, _) = source_meta(&b.source);
        let count = b.resources.len();
        let age = distance_to_now(b.applied_at, chrono::Utc::now());
        let mut list = div().id("undo-list").flex().flex_col().max_h(px(280.)).overflow_y_scroll().rounded(px(6.)).bg(t::sunken()).border_1().border_color(border);
        for (i, r) in b.resources.iter().enumerate() {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .py(px(8.))
                    .when(i + 1 < count, |d| d.border_b_1().border_color(border))
                    .child(mono(12.).child(format!("{}/{}", r.kind, r.name)))
                    .child(mono(11.).text_color(t::fg3()).child(r.namespace.clone())),
            );
        }
        let card = div()
            .id("undo-card")
            .w(px(512.))
            .flex()
            .flex_col()
            .gap(px(16.))
            .p(px(22.))
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(t::bad().alpha(0.25))
            .shadow(crate::theme::popover_shadow())
            .occlude()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(30.))
                            .rounded_full()
                            .bg(t::bad().alpha(0.12))
                            .border_1()
                            .border_color(t::bad().alpha(0.27))
                            .child(icon("rotate-ccw", 16., t::bad())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(sans(16.).font_weight(FontWeight::BOLD).child("Undo this deployment?"))
                            .child(mono(11.).text_color(t::fg3()).child(format!("{label} · {age}"))),
                    ),
            )
            .child(sans(12.).line_height(px(19.)).text_color(t::fg2()).child(format!(
                "This permanently deletes the {count} resources this apply created. Resources you changed since will be removed too."
            )))
            .child(list)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .pt(px(6.))
                    .child(ui::button("undo-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                        this.undo = None;
                        cx.notify();
                    })))
                    .child(
                        ui::button_unhovered("undo-go", None, format!("Delete {count} resources"))
                            .bg(t::bad())
                            .border_color(t::bad())
                            .text_color(t::fg())
                            .hover(|s| s.bg(t::bad()).opacity(0.9))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let Some(b) = this.undo.take() else { return };
                                cx.emit(RecentEvent::Undo(undo_actions(&b)));
                                cx.notify();
                            })),
                    ),
            );
        Some(
            div()
                .id("undo-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(crate::theme::black_a(0x99))
                .occlude()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.undo = None;
                    cx.notify();
                }))
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = "apiVersion: v1\nkind: Namespace\nmetadata:\n  name: shop\n---\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\n  namespace: shop\n---\napiVersion: v1\nkind: Service\nmetadata:\n  name: web\n  namespace: shop\n---\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cfg\n";

    #[test]
    fn created_lines() {
        let out = "namespace/shop created\ndeployment.apps/web created\nservice/web unchanged\nconfigmap/cfg configured\nWarning: something\n";
        assert_eq!(created_resources(out), vec![("namespace".to_string(), "shop".to_string()), ("deployment".into(), "web".into())]);
    }

    #[test]
    fn resolves_against_the_manifest() {
        let created = created_resources("namespace/shop created\ndeployment.apps/web created\nconfigmap/cfg created\npod/stray created");
        let r = resolve(&created, &applied_resources(MANIFEST));
        assert_eq!(
            r,
            vec![
                Resource { kind: "Namespace".into(), name: "shop".into(), namespace: "default".into() },
                Resource { kind: "Deployment".into(), name: "web".into(), namespace: "shop".into() },
                Resource { kind: "ConfigMap".into(), name: "cfg".into(), namespace: "default".into() },
            ]
        );
        assert_eq!(ledger_namespace_for(&r), "default");
        assert_eq!(ledger_namespace_for(&r[1..2]), "shop");
    }

    #[test]
    fn ledger_only_for_known_sources_that_created_something() {
        assert!(ledger_for("chat", MANIFEST, "deployment.apps/web created", "id", "t").is_none());
        assert!(ledger_for("apply-yaml", MANIFEST, "deployment.apps/web unchanged", "id", "t").is_none());
        let cm: Value = serde_json::from_str(&ledger_for("apply-yaml", MANIFEST, "deployment.apps/web created\nservice/web created", "abc", "2026-01-01T00:00:00.000Z").unwrap()).unwrap();
        assert_eq!(cm["metadata"]["name"], "rigel-apply-abc");
        assert_eq!(cm["metadata"]["namespace"], "shop");
        assert_eq!(cm["metadata"]["labels"][LABEL_KEY], LABEL_VALUE);
        let data: Value = serde_json::from_str(cm["data"][DATA_KEY].as_str().unwrap()).unwrap();
        assert_eq!(data["source"], "apply-yaml");
        assert_eq!(data["resources"][1], json!({"kind":"Service","name":"web","namespace":"shop"}));
    }

    #[test]
    fn batches_windowed_newest_first() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-03-20T00:00:00Z").unwrap().with_timezone(&chrono::Utc);
        let item = |id: &str, at: &str, ns: &str| {
            json!({"metadata": {"name": ledger_name(id), "namespace": ns}, "data": {DATA_KEY: json!({"batchId": id, "appliedAt": at, "source": "apply-yaml", "resources": [{"kind":"Deployment","name":"a","namespace":ns}]}).to_string()}})
        };
        let items = vec![
            item("old", "2026-03-01T00:00:00.000Z", "a"),
            item("mid", "2026-03-18T00:00:00.000Z", "b"),
            item("new", "2026-03-19T12:00:00.000Z", "c"),
            json!({"metadata": {"name": "rigel-apply-bad", "namespace": "x"}, "data": {DATA_KEY: "{not json"}}),
        ];
        let b = parse_batches(&items, now);
        assert_eq!(b.iter().map(|b| b.batch_id.as_str()).collect::<Vec<_>>(), vec!["new", "mid"]);
        assert_eq!(b[0].ledger_namespace, "c");
        assert_eq!(expired(&items, now), vec![("rigel-apply-old".to_string(), "a".to_string())]);
    }

    #[test]
    fn undo_commands() {
        let b = Batch {
            batch_id: "abc".into(),
            source: "apply-yaml".into(),
            applied_at: chrono::Utc::now(),
            ledger_namespace: "shop".into(),
            resources: vec![Resource { kind: "Deployment".into(), name: "web".into(), namespace: "shop".into() }],
        };
        let argv: Vec<String> = undo_actions(&b).iter().map(|a| actions::shell_quote(&actions::full_argv(a, "kind-x").unwrap())).collect();
        assert_eq!(
            argv,
            vec![
                "kubectl --context kind-x delete Deployment web -n shop --ignore-not-found",
                "kubectl --context kind-x delete configmap rigel-apply-abc -n shop --ignore-not-found",
            ]
        );
        assert!(undo_actions(&b).iter().all(|a| a.destructive() && actions::is_batchable(a)));
    }

    #[test]
    fn distance_words() {
        let now = chrono::Utc::now();
        let ago = |s: i64| distance_to_now(now - chrono::Duration::seconds(s), now);
        assert_eq!(ago(10), "less than a minute ago");
        assert_eq!(ago(300), "5 minutes ago");
        assert_eq!(ago(2 * 3600), "about 2 hours ago");
        assert_eq!(ago(30 * 3600), "1 day ago");
        assert_eq!(ago(5 * 86400), "5 days ago");
    }
}
