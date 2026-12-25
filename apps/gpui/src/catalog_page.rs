//! Apps page: the bundled app catalog. Port of CatalogPanel, CatalogDetailSheet,
//! NodeFitPanel, CatalogInstallWizard and its steps, plus the pure logic from
//! packages/catalog (placeholder, substitute, randomSecret, detection) and
//! wizardLogic / nodeFit. Every install shows its exact command(s) on the
//! Review step before it runs.

use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::OnceLock,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, ClipboardItem, Context, Entity, EventEmitter, FontWeight, MouseButton, Rgba, Subscription, canvas, div,
    prelude::*, px,
};
use serde::{Deserialize, Serialize};

use crate::{
    actions::{self, Action, RunResult, shell_quote},
    catalog_updates::{self as cu, Kind, Likeness, Target, UpdateResult, Via, Wl},
    catalog_upgrade::Plan,
    upgrade_handoff::{Single, Upgrading},
    helm_page::{Source, install_commands},
    input::{InputEvent, TextInput},
    model::PodState,
    source::{cpu_milli, mem_mi},
    store::Store,
    theme as t,
    ui::{self, icon, mono, sans},
};

// ── catalog data (packages/catalog/catalog.json) ────────────────────────────

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CatalogApp {
    pub id: String,
    #[serde(default)]
    pub match_images: Vec<String>,
    pub name: String,
    pub tagline: String,
    #[serde(default)]
    pub description: String,
    pub category: String,
    #[serde(default)]
    pub icon_system_name: String,
    #[serde(rename = "docsURL", default)]
    pub docs_url: Option<String>,
    #[serde(rename = "repoURL", default)]
    pub repo_url: Option<String>,
    #[serde(rename = "homepageURL", default)]
    pub homepage_url: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub requirements: Requirements,
    #[serde(default)]
    pub persistence: bool,
    #[serde(default)]
    pub exposes_ingress: bool,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub install: Option<Install>,
    /// Best-practice check ids this app trips by design (posture.rs).
    #[serde(default)]
    pub posture: Option<Posture>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Posture {
    #[serde(default)]
    pub allow: Vec<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Requirements {
    pub cpu_request: String,
    #[serde(default)]
    pub cpu_limit: Option<String>,
    pub memory_request: String,
    #[serde(default)]
    pub memory_limit: Option<String>,
    #[serde(rename = "storageGiB", default)]
    pub storage_gib: Option<f64>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Install {
    pub mode: String,
    #[serde(default)]
    pub manifest: Option<String>,
    #[serde(default)]
    pub values: Option<String>,
    #[serde(default)]
    pub repo_name: Option<String>,
    #[serde(rename = "repoURL", default)]
    pub repo_url: Option<String>,
    #[serde(default)]
    pub chart: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub secrets: Option<Vec<SecretSpec>>,
    /// How this app upgrades (packages/catalog/src/types.ts `AppUpgrade`).
    #[serde(default)]
    pub upgrade: Option<crate::catalog_upgrade::Upgrade>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct SecretSpec {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub length: Option<usize>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub required: Option<bool>,
}

impl CatalogApp {
    pub fn is_helm(&self) -> bool {
        self.install.as_ref().is_some_and(|i| i.mode == "helm")
    }
}

pub fn catalog() -> &'static [CatalogApp] {
    static C: OnceLock<Vec<CatalogApp>> = OnceLock::new();
    C.get_or_init(|| serde_json::from_str(include_str!("../../../packages/catalog/catalog.json")).unwrap_or_default())
}

/// Pill order (APP_CATEGORIES) and display names.
pub const CATEGORIES: &[(&str, &str)] = &[
    ("database", "Database"),
    ("observability", "Observability"),
    ("productivity", "Productivity"),
    ("dev-tools", "Dev Tools"),
    ("media", "Media"),
    ("network", "Network"),
    ("other", "Other"),
];

pub fn category_name(c: &str) -> &'static str {
    CATEGORIES.iter().find(|(k, _)| *k == c).map(|(_, n)| *n).unwrap_or("Other")
}

/// SF Symbol name (what catalog.json carries) to the closest Lucide icon.
pub fn icon_for(sf: &str) -> &'static str {
    match sf {
        "arrow.triangle.branch" => "git-branch",
        "chart.bar.fill" | "chart.bar.xaxis" => "chart-column",
        "chevron.left.forwardslash.chevron.right" => "code",
        "lock.shield.fill" | "checkmark.shield.fill" => "shield-check",
        "bolt.horizontal.fill" => "zap",
        "cloud.fill" => "cloud",
        "waveform.path.ecg" => "activity",
        "bookmark.fill" => "bookmark",
        "note.text" => "notebook-pen",
        "dot.radiowaves.up.forward" => "radio",
        "paintpalette.fill" => "palette",
        "exclamationmark.octagon.fill" => "octagon-alert",
        "chart.line.uptrend.xyaxis" | "chart.xyaxis.line" => "chart-line",
        "person.crop.rectangle.stack.fill" => "contact",
        "scribble.variable" => "pen-tool",
        "person.crop.rectangle.fill" => "id-card",
        "megaphone.fill" => "megaphone",
        "film.fill" | "play.rectangle.fill" => "film",
        "photo.stack.fill" | "photo.fill" => "images",
        "headphones" => "headphones",
        "music.note" => "music",
        "doc.text.magnifyingglass" => "file-search",
        "doc.on.doc.fill" => "files",
        "checklist" => "list-checks",
        "newspaper.fill" => "newspaper",
        "ellipsis.message.fill" | "message.fill" | "bubble.left.fill" => "message-circle-more",
        "square.grid.3x3.square" => "grid-3x3",
        "wrench.and.screwdriver.fill" => "wrench",
        "bell.badge.fill" | "bell.fill" => "bell-dot",
        "externaldrive.fill.badge.person.crop" | "externaldrive.fill" | "internaldrive.fill" => "hard-drive",
        "person.badge.key.fill" | "key.fill" | "key.horizontal.fill" => "key-round",
        "rectangle.3.group.fill" => "layout-dashboard",
        "doc.text.fill" | "doc.richtext.fill" => "file-text",
        "book.closed.fill" => "book",
        "macwindow.on.rectangle" => "app-window",
        "shippingbox.fill" => "package",
        "archivebox.fill" => "archive",
        "shippingbox.and.arrow.backward.fill" => "package-open",
        "tablecells.fill" | "tablecells" => "table",
        "cylinder.split.1x2.fill" | "database.fill" => "database",
        "paperplane.fill" => "send",
        "list.bullet.clipboard.fill" => "clipboard-list",
        "lock.rectangle.stack.fill" | "lock.fill" | "lock.circle.fill" => "lock",
        "wind" => "wind",
        "tray.full.fill" => "inbox",
        "hammer.fill" => "hammer",
        "ticket.fill" => "ticket",
        "books.vertical.fill" => "library",
        "pencil.and.outline" => "pencil",
        "curlybraces" => "braces",
        "flag.fill" | "flag.2.crossed.fill" => "flag",
        "globe" => "globe",
        "gauge" | "gauge.medium" | "speedometer" => "gauge",
        "server.rack" => "server",
        "network" => "network",
        "terminal.fill" => "terminal",
        "sparkles" => "sparkles",
        "calendar" => "calendar",
        _ => "package",
    }
}

// ── filtering (catalogDisplay.ts) ───────────────────────────────────────────

pub fn matches_search(app: &CatalogApp, q: &str) -> bool {
    let q = q.trim().to_lowercase();
    q.is_empty()
        || app.name.to_lowercase().contains(&q)
        || app.tagline.to_lowercase().contains(&q)
        || app.description.to_lowercase().contains(&q)
        || app.tags.iter().any(|t| t.to_lowercase().contains(&q))
}

// ── substitution and placeholders (substitute.ts, placeholder.ts) ──────────

pub const MARKER: &str = "<FILL_ME_IN>";

pub fn substitute(text: &str, vars: &[(&str, String)]) -> String {
    let mut out = text.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{{{k}}}}}"), v);
    }
    out
}

struct PlaceholderLine {
    index: usize,
    key: String,
    marker: bool,
}

fn leading_spaces(l: &str) -> usize {
    l.len() - l.trim_start_matches(' ').len()
}

fn key_of(trimmed: &str) -> Option<String> {
    let (k, _) = trimmed.split_once(':')?;
    let k = k.trim();
    (!k.is_empty()).then(|| k.to_string())
}

fn dequote(s: &str) -> &str {
    let b = s.as_bytes();
    let v = if s.len() >= 2 && ((b[0] == b'"' && b[s.len() - 1] == b'"') || (b[0] == b'\'' && b[s.len() - 1] == b'\'')) {
        &s[1..s.len() - 1]
    } else {
        s
    };
    v.trim()
}

fn placeholder_lines(lines: &[&str]) -> Vec<PlaceholderLine> {
    let mut out = Vec::new();
    let mut in_secret = false;
    let mut data_indent: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        let indent = leading_spaces(line);
        let trimmed = line.trim();
        if trimmed == "---" {
            in_secret = false;
            data_indent = None;
        } else if let Some(k) = trimmed.strip_prefix("kind:") {
            in_secret = k.trim() == "Secret";
            data_indent = None;
        }
        if line.contains(MARKER) {
            if let Some(key) = key_of(trimmed) {
                out.push(PlaceholderLine { index: i, key, marker: true });
            }
            continue;
        }
        if in_secret && (trimmed == "data:" || trimmed == "stringData:") {
            data_indent = Some(indent);
            continue;
        }
        if in_secret && let Some(d) = data_indent {
            if indent > d {
                if let Some((k, v)) = trimmed.split_once(':') {
                    let k = k.trim();
                    if !k.is_empty() && dequote(v.trim()).is_empty() {
                        out.push(PlaceholderLine { index: i, key: k.to_string(), marker: false });
                    }
                }
            } else if !trimmed.is_empty() {
                data_indent = None;
            }
        }
    }
    out
}

/// `<FILL_ME_IN>` markers and empty Secret data values, deduplicated by key.
pub fn scan_placeholders(yaml: &str) -> Vec<String> {
    let lines: Vec<&str> = yaml.split('\n').collect();
    let mut seen = Vec::new();
    for p in placeholder_lines(&lines) {
        if !seen.contains(&p.key) {
            seen.push(p.key);
        }
    }
    seen
}

pub fn substitute_placeholders(yaml: &str, values: &HashMap<String, String>) -> String {
    let mut lines: Vec<String> = yaml.split('\n').map(str::to_string).collect();
    let refs: Vec<&str> = yaml.split('\n').collect();
    for p in placeholder_lines(&refs) {
        let Some(v) = values.get(&p.key).filter(|v| !v.is_empty()) else { continue };
        if p.marker {
            lines[p.index] = lines[p.index].replace(MARKER, v);
        } else {
            let indent = " ".repeat(leading_spaces(&lines[p.index]));
            lines[p.index] = format!("{indent}{}: '{}'", p.key, v.replace('\'', "''"));
        }
    }
    lines.join("\n")
}

fn is_top_level_key(line: &str, key: &str) -> bool {
    !line.is_empty() && !line.starts_with(char::is_whitespace) && (line == key || line.starts_with(&format!("{key}:")))
}

/// Electron leaves `{{imagePullSecret}}` unsubstituted, which kubectl rejects
/// ("invalid map key"). With no secret given, drop the entry (and an
/// `imagePullSecrets:` key left empty); with one, use it.
pub fn apply_pull_secret(yaml: &str, secret: &str) -> String {
    const TOKEN: &str = "{{imagePullSecret}}";
    if !secret.is_empty() {
        return yaml.replace(TOKEN, secret);
    }
    let lines: Vec<&str> = yaml.split('\n').collect();
    let mut out: Vec<&str> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if l.contains(TOKEN) {
            continue;
        }
        if l.trim() == "imagePullSecrets:" {
            let ind = leading_spaces(l);
            let rest_has_item = lines[i + 1..]
                .iter()
                .take_while(|n| n.trim().is_empty() || leading_spaces(n) > ind || (leading_spaces(n) == ind && n.trim_start().starts_with("- ")))
                .any(|n| n.trim_start().starts_with("- ") && !n.contains(TOKEN));
            if !rest_has_item {
                continue;
            }
        }
        out.push(l);
    }
    out.join("\n")
}

/// ManifestShape.validationError: every document needs top-level apiVersion and kind.
pub fn validate_manifest_shape(yaml: &str) -> Option<String> {
    let mut docs: Vec<Vec<&str>> = vec![Vec::new()];
    for line in yaml.split('\n') {
        if line.trim() == "---" {
            docs.push(Vec::new());
        } else {
            docs.last_mut().unwrap().push(line);
        }
    }
    let n = docs.len();
    for (i, d) in docs.iter().enumerate() {
        let meaningful: Vec<&&str> = d.iter().filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#')).collect();
        if meaningful.is_empty() {
            continue;
        }
        let api = meaningful.iter().any(|l| is_top_level_key(l, "apiVersion"));
        let kind = meaningful.iter().any(|l| is_top_level_key(l, "kind"));
        if !api || !kind {
            let mut missing = Vec::new();
            if !api {
                missing.push("apiVersion");
            }
            if !kind {
                missing.push("kind");
            }
            let snippet: String = meaningful[0].trim().chars().take(60).collect();
            let position = if n > 1 { format!("document {}", i + 1) } else { "the manifest".to_string() };
            return Some(format!("{position} is missing top-level {} (near \"{snippet}\")", missing.join(" and ")));
        }
    }
    None
}

/// resourceSummary: "Kind × count" in first-seen order.
pub fn summarize_resources(yaml: &str) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for line in yaml.split('\n') {
        if let Some(k) = line.strip_prefix("kind:") {
            let k = k.trim().to_string();
            if k.is_empty() {
                continue;
            }
            match out.iter_mut().find(|(n, _)| *n == k) {
                Some(e) => e.1 += 1,
                None => out.push((k, 1)),
            }
        }
    }
    out
}

/// RandomSecret.generate: alphanumeric or hex only, safe in YAML and shell.
pub fn generate_secret(len: usize, hex: bool) -> String {
    use rand::Rng;
    let chars: &[u8] = if hex { b"0123456789abcdef" } else { b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789" };
    let mut rng = rand::rng();
    (0..len.max(1)).map(|_| chars[rng.random_range(0..chars.len())] as char).collect()
}

pub fn resolve_secret_specs(app: &CatalogApp, artifact: &str) -> Vec<SecretSpec> {
    if let Some(s) = app.install.as_ref().and_then(|i| i.secrets.clone()).filter(|s| !s.is_empty()) {
        return s;
    }
    scan_placeholders(artifact)
        .into_iter()
        .map(|key| SecretSpec { label: key.clone(), key, description: None, kind: "user".into(), length: None, format: None, required: Some(true) })
        .collect()
}

pub fn initial_secret(s: &SecretSpec) -> String {
    if s.kind == "random" { generate_secret(s.length.unwrap_or(32), s.format.as_deref() == Some("hex")) } else { String::new() }
}

// ── installed detection (detection.ts) ─────────────────────────────────────

pub fn image_repo_path(image: &str) -> String {
    let s = image.split('@').next().unwrap_or(image);
    match s.rfind('/') {
        Some(slash) => match s[slash + 1..].find(':') {
            Some(c) => s[..slash + 1 + c].to_string(),
            None => s.to_string(),
        },
        None => s.split(':').next().unwrap_or(s).to_string(),
    }
}

fn canonical_repo_path(p: &str) -> &str {
    let mut p = p;
    if let Some((first, rest)) = p.split_once('/')
        && (first == "localhost" || first.contains('.') || first.contains(':'))
    {
        p = rest;
    }
    p.strip_prefix("library/").unwrap_or(p)
}

pub fn repo_paths_match(running: &str, candidate: &str) -> bool {
    canonical_repo_path(running) == canonical_repo_path(candidate)
}

/// A workload an app is running as.
#[derive(Clone, Debug, PartialEq)]
pub struct Workload {
    pub kind: &'static str,
    pub namespace: String,
    pub name: String,
    pub images: Vec<String>,
    pub bound: String,
}

pub fn workloads(store: &Store) -> Vec<Workload> {
    let mut out: Vec<Workload> = store
        .deployments
        .values()
        .map(|d| Workload { kind: "deployment", namespace: d.namespace.clone(), name: d.name.clone(), images: d.images.clone(), bound: d.catalog_app.clone() })
        .collect();
    for (kind, label) in [("statefulsets", "statefulset"), ("daemonsets", "daemonset")] {
        for v in store.raw.get(kind).into_iter().flat_map(|m| m.values()) {
            out.push(Workload {
                kind: label,
                namespace: v["metadata"]["namespace"].as_str().unwrap_or_default().to_string(),
                name: v["metadata"]["name"].as_str().unwrap_or_default().to_string(),
                images: v["spec"]["template"]["spec"]["containers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["image"].as_str().map(str::to_string))
                    .collect(),
                bound: v["metadata"]["annotations"]["rigel.dev/catalog-app"].as_str().unwrap_or_default().to_string(),
            });
        }
    }
    out
}

/// installedAppIDs, keeping the workload each app was found in (annotation
/// first, then image match on workloads, then image match on bare pods).
pub fn installed(apps: &[CatalogApp], wls: &[Workload], pod_images: &[String]) -> HashMap<String, Option<Workload>> {
    let mut out: HashMap<String, Option<Workload>> = HashMap::new();
    for w in wls {
        if !w.bound.is_empty() {
            out.entry(w.bound.clone()).or_insert_with(|| Some(w.clone()));
        }
    }
    for app in apps {
        if out.contains_key(&app.id) {
            continue;
        }
        let cands: Vec<String> = app.match_images.iter().map(|m| image_repo_path(m)).collect();
        let hit = |img: &str| {
            let r = image_repo_path(img);
            cands.iter().any(|c| repo_paths_match(&r, c))
        };
        if let Some(w) = wls.iter().find(|w| w.images.iter().any(|i| hit(i))) {
            out.insert(app.id.clone(), Some(w.clone()));
        } else if pod_images.iter().any(|i| hit(i)) {
            out.insert(app.id.clone(), None);
        }
    }
    out
}

// ── node fit (nodeFit.ts) ──────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct NodeFit {
    pub name: String,
    pub free_cpu: f32,
    pub alloc_cpu: f32,
    pub free_mem: f32,
    pub alloc_mem: f32,
    pub can_host: bool,
    pub tainted: bool,
    pub cordoned: bool,
    pub eligible: bool,
    pub score: f32,
}

pub fn node_fit(app: &CatalogApp, store: &Store) -> Vec<NodeFit> {
    let app_cpu = cpu_milli(&app.requirements.cpu_request);
    let app_mem = mem_mi(&app.requirements.memory_request);
    let app_disk = app.requirements.storage_gib.filter(|g| *g > 0.).map(|g| g as f32 * 1024.).unwrap_or(0.);
    let mut used: HashMap<&str, (f32, f32)> = HashMap::new();
    for p in store.pods.values() {
        if p.node.is_empty() || matches!(p.phase, PodState::Succeeded | PodState::Failed) {
            continue;
        }
        let e = used.entry(p.node.as_str()).or_default();
        e.0 += p.requests.0;
        e.1 += p.requests.1;
    }
    let mut fits: Vec<NodeFit> = store
        .nodes
        .values()
        .map(|n| {
            let (alloc_cpu, alloc_mem) = (cpu_milli(&n.cpu), mem_mi(&n.memory));
            let (uc, um) = used.get(n.name.as_str()).copied().unwrap_or_default();
            let (free_cpu, free_mem) = ((alloc_cpu - uc).max(0.), (alloc_mem - um).max(0.));
            let disk = mem_mi(&n.disk);
            let disk_fits = disk <= 0. || app_disk <= 0. || disk >= app_disk;
            let can_host = free_cpu >= app_cpu && free_mem >= app_mem && disk_fits && n.ready;
            let eligible = can_host && !n.tainted && !n.unschedulable;
            let mut ratios = Vec::new();
            if alloc_cpu > 0. {
                ratios.push(free_cpu / alloc_cpu);
            }
            if alloc_mem > 0. {
                ratios.push(free_mem / alloc_mem);
            }
            let score = if ratios.is_empty() { 0. } else { ratios.iter().sum::<f32>() / ratios.len() as f32 };
            NodeFit { name: n.name.clone(), free_cpu, alloc_cpu, free_mem, alloc_mem, can_host, tainted: n.tainted, cordoned: n.unschedulable, eligible, score }
        })
        .collect();
    fits.sort_by(|a, b| b.eligible.cmp(&a.eligible).then(if a.eligible { b.score.total_cmp(&a.score) } else { a.name.cmp(&b.name) }));
    fits
}

// ── verifying (wizardLogic.podReadiness) ───────────────────────────────────

#[derive(Debug, PartialEq)]
pub enum Readiness {
    Creating,
    Starting,
    Ready,
    Failed,
}

pub fn pod_readiness(store: &Store, namespace: &str, instance: &str) -> (Readiness, usize, usize, i64) {
    let pods: Vec<_> = store
        .pods
        .values()
        .filter(|p| p.namespace == namespace && p.labels.iter().any(|(k, v)| k == "app.kubernetes.io/instance" && v == instance))
        .collect();
    if pods.is_empty() {
        return (Readiness::Creating, 0, 0, 0);
    }
    let ready = pods.iter().filter(|p| p.phase == PodState::Running && !p.containers.is_empty() && p.containers.iter().all(|c| c.ready)).count();
    let failed = pods.iter().any(|p| {
        p.phase == PodState::Failed || p.containers.iter().any(|c| matches!(c.state.as_str(), "CrashLoopBackOff" | "ImagePullBackOff" | "ErrImagePull"))
    });
    let restarts = pods.iter().flat_map(|p| p.containers.iter().map(|c| c.restarts)).max().unwrap_or(0);
    let state = if failed {
        Readiness::Failed
    } else if ready == pods.len() {
        Readiness::Ready
    } else {
        Readiness::Starting
    };
    (state, ready, pods.len(), restarts)
}

const SOFT_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const HARD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const MAX_RESTARTS: i64 = 3;

// ── install commands ───────────────────────────────────────────────────────

/// buildApplyArgs: `kubectl [--context X] apply -f -` with the manifest on stdin.
pub fn apply_argv(context: &str) -> Vec<String> {
    let mut v = vec!["kubectl".to_string()];
    if !context.is_empty() {
        v.extend(["--context".to_string(), context.to_string()]);
    }
    v.extend(["apply", "-f", "-"].map(String::from));
    v
}

pub fn helm_source(app: &CatalogApp) -> Option<Source> {
    let i = app.install.as_ref()?;
    Some(Source::Repo {
        repo_name: i.repo_name.clone()?,
        repo_url: i.repo_url.clone()?,
        chart: i.chart.clone()?,
        version: i.version.clone().filter(|v| !v.is_empty()),
    })
}

// ── the view ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    Configure,
    Secrets,
    Review,
    Applying,
    Verifying,
    Done,
    Failed,
}

impl Step {
    fn label(self) -> &'static str {
        match self {
            Step::Configure => "Configure",
            Step::Secrets => "Secrets",
            Step::Review => "Review",
            Step::Applying => "Apply",
            Step::Verifying => "Verify",
            Step::Done => "Done",
            Step::Failed => "Failed",
        }
    }
}

struct SecretField {
    spec: SecretSpec,
    input: Entity<TextInput>,
}

pub struct Wizard {
    app: CatalogApp,
    pub step: Step,
    farthest: usize,
    instance: Entity<TextInput>,
    namespace: Entity<TextInput>,
    hostname: Entity<TextInput>,
    storage: Entity<TextInput>,
    issuer: Entity<TextInput>,
    notes: Entity<TextInput>,
    pull_secret: Entity<TextInput>,
    /// App defaults' redirect middleware; empty means `<instance>-redirect`.
    redirect: String,
    node_pin: Option<String>,
    artifact: String,
    secrets: Vec<SecretField>,
    values_file: String,
    context: String,
    demo: bool,
    fail: String,
    log: String,
    verify_start: Option<Instant>,
    /// Esc in any field closes the wizard (InputEvent::Cancel).
    _subs: Vec<Subscription>,
}

impl Wizard {
    fn order(&self, cx: &gpui::App) -> Vec<Step> {
        let mut o = vec![Step::Configure];
        if !self.secrets.is_empty() || self.needs_secrets(cx) {
            o.push(Step::Secrets);
        }
        o.extend([Step::Review, Step::Applying, Step::Verifying, Step::Done]);
        o
    }

    fn needs_secrets(&self, cx: &gpui::App) -> bool {
        self.raw_artifact(cx).is_some_and(|a| !scan_placeholders(&a).is_empty())
    }

    fn text(e: &Entity<TextInput>, cx: &gpui::App) -> String {
        e.read(cx).text().trim().to_string()
    }

    fn instance(&self, cx: &gpui::App) -> String {
        Self::text(&self.instance, cx)
    }

    fn ns(&self, cx: &gpui::App) -> String {
        Self::text(&self.namespace, cx)
    }

    fn storage_gib(&self, cx: &gpui::App) -> f64 {
        Self::text(&self.storage, cx).parse().unwrap_or(0.)
    }

    /// templateVars.
    fn vars(&self, cx: &gpui::App) -> Vec<(&'static str, String)> {
        let instance = self.instance(cx);
        let storage = self.storage_gib(cx);
        vec![
            ("redirectMiddleware", if self.redirect.is_empty() { format!("{instance}-redirect") } else { self.redirect.clone() }),
            ("instance", instance),
            ("namespace", self.ns(cx)),
            ("hostname", Self::text(&self.hostname, cx)),
            ("nodeName", self.node_pin.clone().unwrap_or_default()),
            ("storage", if storage.fract() == 0. { format!("{}", storage as i64) } else { storage.to_string() }),
            ("clusterIssuer", Self::text(&self.issuer, cx)),
            ("notes", Self::text(&self.notes, cx)),
        ]
    }

    fn raw_artifact(&self, cx: &gpui::App) -> Option<String> {
        let i = self.app.install.as_ref()?;
        let raw = i.manifest.as_ref().or(i.values.as_ref())?;
        Some(apply_pull_secret(&substitute(raw, &self.vars(cx)), &Self::text(&self.pull_secret, cx)))
    }

    /// canAdvanceFromConfigure.
    fn can_advance(&self, cx: &gpui::App) -> bool {
        !self.instance(cx).is_empty()
            && !self.ns(cx).is_empty()
            && (!self.app.exposes_ingress || !Self::text(&self.hostname, cx).is_empty())
            && (!self.app.persistence || self.storage_gib(cx) > 0.)
    }

    fn secret_values(&self, cx: &gpui::App) -> HashMap<String, String> {
        self.secrets.iter().map(|s| (s.spec.key.clone(), s.input.read(cx).text().to_string())).collect()
    }

    fn secrets_complete(&self, cx: &gpui::App) -> bool {
        self.secrets.iter().all(|s| !s.spec.required.unwrap_or(true) || !s.input.read(cx).text().trim().is_empty())
    }

    fn shape_error(&self) -> Option<String> {
        if self.app.is_helm() {
            return None;
        }
        if self.artifact.contains(MARKER) {
            return Some("The manifest still has unfilled <FILL_ME_IN> placeholders.".into());
        }
        validate_manifest_shape(&self.artifact)
    }

    fn commands(&self, cx: &gpui::App) -> Vec<Vec<String>> {
        if self.app.is_helm() {
            helm_source(&self.app).map(|s| install_commands(&s, &self.instance(cx), &self.ns(cx), &self.values_file, &self.context)).unwrap_or_default()
        } else {
            vec![apply_argv(&self.context)]
        }
    }

    fn handoff_prompt(&self, reason: &str, cx: &gpui::App) -> String {
        let (name, instance, ns) = (&self.app.name, self.instance(cx), self.ns(cx));
        if self.app.is_helm() {
            format!("Continue installing {name} (helm release \"{instance}\" in namespace \"{ns}\"). {reason}. Check the release status and pod health, and fix any issues.")
        } else {
            format!(
                "Continue installing {name} (instance \"{instance}\" in namespace \"{ns}\"). {reason}. Check the pods labeled app.kubernetes.io/instance={instance} and fix any issues.\n\nManifest:\n\n```yaml\n{}\n```",
                self.artifact
            )
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    All,
    Installed,
}

/// The app handles every page's events in one place (`app/pages.rs`).
pub type CatalogEvent = crate::app::PageEvent;

/// (kind, namespace, name) of a workload.
type WlKey = (&'static str, String, String);

fn wl_key(w: &Wl) -> WlKey {
    (w.kind, w.namespace.clone(), w.name.clone())
}

/// Pick the workloads an app runs as: one or several, with the container to
/// follow where a workload has more than one.
pub struct LinkPicker {
    app_id: String,
    search: Entity<TextInput>,
    /// The links as they were when the picker opened.
    linked: BTreeMap<WlKey, Option<String>>,
    picked: BTreeMap<WlKey, Option<String>>,
}

/// One saved update check.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Check {
    /// Unix seconds.
    at: i64,
    result: UpdateResult,
    /// Upstream releases between the running and target version.
    #[serde(default)]
    notes: Option<crate::catalog_upgrade::ReleaseNotes>,
    /// A required stop short of the newest tag (stepped apps).
    #[serde(default)]
    stop: Option<String>,
}

/// Check results kept between launches, so opening the page never has to ask
/// the registries. Keys start with the context.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    checks: HashMap<String, Check>,
    /// "Might be installed" suggestions the user turned down.
    dismissed: HashSet<String>,
}

/// A saved check's time.
fn when(at: i64) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::from_timestamp(at, 0)
}

const SAVED_FILE: &str = "gpui-catalog-checks.json";
/// Checks running at once.
const CHECKS_AT_ONCE: usize = 4;

pub struct Catalog {
    search: Entity<TextInput>,
    scope: Scope,
    category: Option<&'static str>,
    pub detail: Option<String>,
    detail_node: Option<String>,
    pub wizard: Option<Wizard>,
    grid_w: Rc<Cell<f32>>,
    tick: bool,
    saved: Saved,
    /// Checks waiting to start (saved key, context, target), and those not done yet.
    queue: VecDeque<(String, String, Target)>,
    checking: HashSet<String>,
    /// (done, total) of the run "Check for updates" started.
    progress: (usize, usize),
    /// app id → its target key when the user updated or linked it. Once the
    /// key changes, that one app is checked again.
    recheck: HashMap<String, String>,
    targets: Option<(u64, Vec<Target>)>,
    /// The scanned workloads and context behind `targets`, for lockstep images
    /// and migrate Jobs an update moves too.
    wls: Vec<Wl>,
    context: String,
    /// Unlinked workloads that look like an app that isn't detected, for the
    /// store generation they were worked out at.
    maybe: Option<(u64, Vec<(&'static CatalogApp, Vec<Wl>)>)>,
    pub link: Option<LinkPicker>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<CatalogEvent> for Catalog {}

const CARD_MIN: f32 = 290.;
const GAP: f32 = 14.;

impl Catalog {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search apps, tags…", cx));
        let subs = vec![cx.subscribe(&search, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                cx.notify();
            }
        })];
        Self {
            search,
            scope: Scope::All,
            category: None,
            detail: None,
            detail_node: None,
            wizard: None,
            grid_w: Rc::new(Cell::new(0.)),
            tick: false,
            saved: crate::prefs::load_json(SAVED_FILE).unwrap_or_default(),
            queue: VecDeque::new(),
            checking: HashSet::new(),
            progress: (0, 0),
            recheck: HashMap::new(),
            targets: None,
            wls: Vec::new(),
            context: String::new(),
            maybe: None,
            link: None,
            _subs: subs,
        }
    }

    pub fn has_overlay(&self) -> bool {
        self.detail.is_some() || self.wizard.is_some() || self.link.is_some()
    }

    /// Escape: close the wizard (unless it is running), else the detail sheet.
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if let Some(w) = &self.wizard {
            if w.step != Step::Applying {
                self.wizard = None;
            }
        } else if self.link.is_some() {
            self.link = None;
        } else {
            self.detail = None;
        }
        cx.notify();
    }

    fn app(id: &str) -> Option<&'static CatalogApp> {
        catalog().iter().find(|a| a.id == id)
    }

    /// The app's upgrade rules.
    fn rules(id: &str) -> Option<&'static crate::catalog_upgrade::Upgrade> {
        Self::app(id)?.install.as_ref()?.upgrade.as_ref()
    }

    fn open_wizard(&mut self, app: CatalogApp, store: &Store, context: String, demo: bool, cx: &mut Context<Self>) {
        let field = |cx: &mut Context<Self>, ph: &str, v: &str| {
            cx.new(|cx| {
                let mut i = TextInput::new(ph.to_string(), cx);
                i.set_text(v.to_string(), cx);
                i
            })
        };
        let issuer = store.raw.get("clusterissuers").and_then(|m| m.values().next()).and_then(|v| v["metadata"]["name"].as_str()).unwrap_or_default().to_string();
        let storage = app.requirements.storage_gib.map(|g| if g.fract() == 0. { format!("{}", g as i64) } else { g.to_string() }).unwrap_or_else(|| "0".into());
        // Settings > App defaults, per context.
        let d = crate::settings_page::load_defaults(&context);
        let host = if d.ingress_domain.is_empty() { String::new() } else { format!("{}.{}", app.id, d.ingress_domain) };
        let w = Wizard {
            instance: field(cx, &app.id, &app.id),
            namespace: field(cx, "default", "default"),
            hostname: field(cx, &format!("{}.example.com", app.id), &host),
            storage: field(cx, "10", &storage),
            issuer: field(cx, "letsencrypt-prod", &issuer),
            notes: field(cx, "Anything the install should know", ""),
            pull_secret: field(cx, "none", &d.image_pull_secret),
            redirect: d.redirect_middleware.clone(),
            node_pin: self.detail_node.clone(),
            step: Step::Configure,
            farthest: 0,
            artifact: String::new(),
            secrets: Vec::new(),
            values_file: std::env::temp_dir().join(format!("rigel-values-{}-{}-{}.yaml", app.id, std::process::id(), rand::random::<u32>() % 1_000_000)).to_string_lossy().into_owned(),
            context,
            demo,
            fail: String::new(),
            log: String::new(),
            verify_start: None,
            _subs: Vec::new(),
            app,
        };
        let mut w = w;
        let inputs = [w.instance.clone(), w.namespace.clone(), w.hostname.clone(), w.storage.clone(), w.issuer.clone(), w.notes.clone(), w.pull_secret.clone()];
        w._subs = inputs.iter().map(|i| Self::esc_closes(i, cx)).collect();
        self.detail = None;
        self.wizard = Some(w);
        cx.notify();
    }

    fn esc_closes(i: &Entity<TextInput>, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe(i, |this: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Cancel) {
                this.escape(cx);
            }
        })
    }

    fn set_step(&mut self, step: Step, cx: &mut Context<Self>) {
        if let Some(w) = self.wizard.as_mut() {
            w.step = step;
            let order = w.order(cx);
            if let Some(i) = order.iter().position(|s| *s == step) {
                w.farthest = w.farthest.max(i);
            }
        }
        cx.notify();
    }

    fn advance_from_configure(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.wizard.as_mut() else { return };
        if !w.can_advance(cx) {
            return;
        }
        let Some(rendered) = w.raw_artifact(cx) else { return };
        w.artifact = rendered.clone();
        if scan_placeholders(&rendered).is_empty() {
            w.secrets.clear();
            self.set_step(Step::Review, cx);
            return;
        }
        // Keep what the user already typed when they come back to Secrets.
        let old: HashMap<String, String> = w.secrets.iter().map(|s| (s.spec.key.clone(), s.input.read(cx).text().to_string())).collect();
        let specs = resolve_secret_specs(&w.app, &rendered);
        w.secrets = specs
            .into_iter()
            .map(|spec| {
                let v = old.get(&spec.key).cloned().unwrap_or_else(|| initial_secret(&spec));
                let input = cx.new(|cx| {
                    let mut i = TextInput::new(if spec.kind == "random" { "generated" } else { "required" }, cx);
                    i.set_text(v, cx);
                    i
                });
                SecretField { spec, input }
            })
            .collect();
        let subs: Vec<Subscription> = w.secrets.iter().map(|f| f.input.clone()).collect::<Vec<_>>().iter().map(|i| Self::esc_closes(i, cx)).collect();
        if let Some(w) = self.wizard.as_mut() {
            w._subs.extend(subs);
        }
        self.set_step(Step::Secrets, cx);
    }

    fn continue_from_secrets(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.wizard.as_mut() else { return };
        if !w.secrets_complete(cx) {
            return;
        }
        let Some(raw) = w.raw_artifact(cx) else { return };
        w.artifact = substitute_placeholders(&raw, &w.secret_values(cx));
        self.set_step(Step::Review, cx);
    }

    /// handleInstall: the commands shown on Review, run in order.
    fn install(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.wizard.as_mut() else { return };
        if w.demo || w.shape_error().is_some() {
            return;
        }
        let cmds = w.commands(cx);
        let helm = w.app.is_helm();
        let (artifact, file) = (w.artifact.clone(), w.values_file.clone());
        let ctx = w.context.clone();
        let summary = if helm { format!("helm upgrade --install {} ({})", w.instance(cx), w.app.name) } else { format!("kubectl apply ({} catalog install)", w.app.name) };
        w.log.clear();
        self.set_step(Step::Applying, cx);
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    if !helm {
                        let argv = &cmds[0];
                        let r = actions::execute(argv, Some(&artifact));
                        if r.ok {
                            crate::ledger::record(&ctx, "catalog-install", &artifact, &r.output);
                        }
                        return RunResult { ok: r.ok, output: format!("$ {}\n{}", shell_quote(argv), r.output) };
                    }
                    if let Err(e) = std::fs::write(&file, &artifact) {
                        return RunResult { ok: false, output: format!("couldn't write the values file: {e}") };
                    }
                    let mut out = String::new();
                    let mut ok = true;
                    for argv in &cmds {
                        let r = actions::execute(argv, None);
                        out.push_str(&format!("$ {}\n{}\n", shell_quote(argv), r.output));
                        let repo_add = argv.get(1).map(String::as_str) == Some("repo") && argv.get(2).map(String::as_str) == Some("add");
                        if !r.ok && !(repo_add && r.output.to_lowercase().contains("already exists")) {
                            ok = false;
                            break;
                        }
                    }
                    let _ = std::fs::remove_file(&file);
                    RunResult { ok, output: out.trim_end().to_string() }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                cx.emit(CatalogEvent::Finished(summary, r.ok, r.output.clone()));
                let Some(w) = this.wizard.as_mut() else { return };
                w.log = r.output.clone();
                if r.ok {
                    w.verify_start = Some(Instant::now());
                    this.set_step(Step::Verifying, cx);
                    this.start_ticker(cx);
                } else {
                    w.fail = r.output;
                    this.set_step(Step::Failed, cx);
                }
            });
        })
        .detach();
    }

    /// Re-check readiness every 1.5s while verifying (VerifyingStep's POLL_MS).
    fn start_ticker(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(1500)).await;
                let live = this
                    .update(cx, |this, cx| {
                        this.tick = !this.tick;
                        cx.notify();
                        this.wizard.as_ref().is_some_and(|w| w.step == Step::Verifying)
                    })
                    .unwrap_or(false);
                if !live {
                    break;
                }
            }
        })
        .detach();
    }

    fn handoff(&mut self, reason: &str, cx: &mut Context<Self>) {
        if let Some(w) = self.wizard.take() {
            cx.emit(CatalogEvent::AskRigel(w.handoff_prompt(reason, cx)));
        }
        cx.notify();
    }

    /// Advance or hand off from Verifying, based on the live pods.
    fn check_verify(&mut self, store: &Store, cx: &mut Context<Self>) {
        let Some(w) = self.wizard.as_ref() else { return };
        if w.step != Step::Verifying {
            return;
        }
        let (state, _, _, restarts) = pod_readiness(store, &w.ns(cx), &w.instance(cx));
        let elapsed = w.verify_start.map(|s| s.elapsed()).unwrap_or_default();
        if state == Readiness::Ready {
            self.set_step(Step::Done, cx);
        } else if state == Readiness::Failed {
            self.handoff("A pod failed to start", cx);
        } else if restarts >= MAX_RESTARTS {
            self.handoff("A pod is crash-looping", cx);
        } else if elapsed >= HARD_TIMEOUT {
            self.handoff("Verification timed out", cx);
        }
    }

    // ── page ───────────────────────────────────────────────────────────────

    pub fn render_page(&mut self, store: &Store, header: gpui::Div, cx: &mut Context<Self>) -> AnyElement {
        self.check_verify(store, cx);
        let apps = catalog();
        let wls = workloads(store);
        let pod_images: Vec<String> = store.pods.values().flat_map(|p| p.containers.iter().map(|c| c.image.clone())).collect();
        let inst = installed(apps, &wls, &pod_images);
        self.sync_updates(store, cx);
        let q = self.search.read(cx).text().to_string();
        let mut list: Vec<&CatalogApp> = apps
            .iter()
            .filter(|a| self.scope == Scope::All || inst.contains_key(&a.id))
            .filter(|a| self.category.is_none_or(|c| a.category == c))
            .filter(|a| matches_search(a, &q))
            .collect();
        // Installed: apps with an update first, once a run is over.
        let has_update = |a: &CatalogApp| self.scope == Scope::Installed && self.checking.is_empty() && self.target(&a.id).and_then(|t| self.check_for(&t)).is_some_and(|c| c.result.update_available);
        list.sort_by_key(|a| (!has_update(a), a.name.to_lowercase()));
        let maybe = if self.scope == Scope::Installed { self.maybe_installed(store, &inst) } else { vec![] };
        let maybe: Vec<_> = maybe.into_iter().filter(|(a, _)| self.category.is_none_or(|c| a.category == c) && matches_search(a, &q)).collect();
        let strip = (self.scope == Scope::Installed && !inst.is_empty()).then(|| self.check_strip(cx));

        let search = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w(px(240.))
            .h(px(36.))
            .px(px(12.))
            .rounded(px(6.))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .child(icon("search", 14., t::fg3()))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_size(px(13.)).child(self.search.clone()));
        let seg = |id: &'static str, label: &'static str, s: Scope, badge: Option<usize>, cur: Scope| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(28.))
                .px(px(12.))
                .rounded(px(4.8))
                .cursor_pointer()
                .bg(if s == cur { t::white_a(0x14) } else { t::transparent() })
                .child(sans(13.).font_weight(FontWeight::MEDIUM).text_color(if s == cur { t::fg() } else { t::fg2() }).child(label))
                .children(badge.map(|n| mono(10.).text_color(t::fg2()).px(px(5.)).rounded(px(3.6)).bg(t::white_a(0x0d)).child(n.to_string())))
        };
        let cur = self.scope;
        let scope = div()
            .flex()
            .p(px(3.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(seg("cat-all", "All", Scope::All, None, cur).on_click(cx.listener(|this, _, _, cx| {
                this.scope = Scope::All;
                cx.notify();
            })))
            .child(seg("cat-inst", "Installed", Scope::Installed, Some(inst.len()), cur).on_click(cx.listener(|this, _, _, cx| {
                this.scope = Scope::Installed;
                cx.notify();
            })));
        let header = header.child(search).child(scope);

        let pill = |id: String, label: &'static str, active: bool| {
            div()
                .id(gpui::ElementId::Name(id.into()))
                .flex_none()
                .px(px(12.))
                .py(px(4.))
                .rounded_full()
                .border_1()
                .cursor_pointer()
                .border_color(if active { crate::theme::accent_a(0x59) } else { t::transparent() })
                .bg(if active { crate::theme::accent_a(0x1f) } else { t::elevated() })
                .child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(if active { t::accent() } else { t::fg3() }).child(label))
        };
        let mut rail = div().flex().gap(px(6.)).px(px(20.)).pb(px(12.)).child(pill("cat-pill-all".into(), "All", self.category.is_none()).on_click(cx.listener(|this, _, _, cx| {
            this.category = None;
            cx.notify();
        })));
        for (key, label) in CATEGORIES.iter().filter(|(k, _)| apps.iter().any(|a| a.category == *k)) {
            let key: &'static str = key;
            rail = rail.child(pill(format!("cat-pill-{key}"), label, self.category == Some(key)).on_click(cx.listener(move |this, _, _, cx| {
                this.category = if this.category == Some(key) { None } else { Some(key) };
                cx.notify();
            })));
        }

        let w = self.grid_w.get();
        let cols = (((w + GAP) / (CARD_MIN + GAP)).floor() as u16).max(1);
        let body: AnyElement = if list.is_empty() {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .pt(px(80.))
                .child(icon("package", 22., t::fg3()))
                .child(sans(13.).text_color(t::fg2()).child(if !q.trim().is_empty() {
                    format!("No apps match \u{201c}{}\u{201d}", q.trim())
                } else if self.scope == Scope::Installed {
                    "No catalog apps are installed yet.".to_string()
                } else {
                    "No apps in this category.".to_string()
                }))
                .into_any_element()
        } else {
            let mut grid = div().grid().grid_cols(cols).gap(px(GAP));
            for a in &list {
                grid = grid.child(self.card(a, inst.contains_key(&a.id), cx));
            }
            grid.into_any_element()
        };
        let gw = self.grid_w.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let nw = f32::from(bounds.size.width);
                if (nw - gw.get()).abs() > 0.5 {
                    gw.set(nw);
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(1.));
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(div().flex().flex_col().flex_none().border_b_1().border_color(t::border()).child(header).child(rail))
            .child(
                div()
                    .id("catalog-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(
                        div().relative().p(px(20.)).child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .gap(px(16.))
                                .child(measure)
                                .children(strip)
                                .child(body)
                                .when(!maybe.is_empty(), |d| d.child(self.maybe_section(maybe, cx))),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn card(&self, a: &CatalogApp, is_installed: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = a.id.clone();
        let update_row = if is_installed { self.target(&a.id).map(|t| self.update_row(&t, cx)) } else { None };
        let link_id = a.id.clone();
        let link_row = (!is_installed).then(|| {
            div()
                .id(gpui::ElementId::Name(format!("cat-linkit-{id}").into()))
                .flex()
                .justify_center()
                .mt(px(-6.))
                .py(px(2.))
                .cursor_pointer()
                .text_color(t::fg3())
                .hover(|s| s.text_color(t::accent()))
                .child(sans(11.).font_weight(FontWeight::MEDIUM).child("Already installed? Link it…"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_link(&link_id, window, cx);
                }))
        });
        let req = &a.requirements;
        let chip = |ic: Option<&'static str>, text: String| {
            div()
                .flex()
                .items_center()
                .gap(px(3.))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(6.))
                .bg(t::white_a(0x08))
                .border_1()
                .border_color(t::border())
                .children(ic.map(|i| icon(i, 10., t::fg3())))
                .child(mono(10.).text_color(t::fg2()).child(text))
        };
        let mut chips = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(
                div()
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(t::accent_faint())
                    .border_1()
                    .border_color(t::accent_line())
                    .child(sans(10.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child(category_name(&a.category))),
            )
            .child(chip(Some("cpu"), req.cpu_request.clone()))
            .child(chip(Some("memory-stick"), req.memory_request.clone()));
        if let Some(g) = req.storage_gib {
            chips = chips.child(chip(Some("hard-drive"), format!("{g}Gi")));
        }
        let open = id.clone();
        let footer = div()
            .id(gpui::ElementId::Name(format!("cat-btn-{id}").into()))
            .flex()
            .items_center()
            .justify_center()
            .h(px(32.))
            .rounded(px(6.))
            .border_1()
            .cursor_pointer()
            .map(|d| {
                if is_installed {
                    d.border_color(t::border_strong()).hover(|s| s.bg(t::white_a(0x0a))).child(sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg2()).child("Manage"))
                } else {
                    // Neutral like Manage: a grid of accent buttons flattens the
                    // page; the accent appears on hover instead.
                    d.bg(t::white_a(0x0d))
                        .border_color(t::border_strong())
                        .hover(|s| s.border_color(t::accent_line()).bg(t::accent_faint()))
                        .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg()).child("Install"))
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.detail = Some(open.clone());
                this.detail_node = None;
                cx.notify();
            }));
        let open2 = id.clone();
        div()
            .id(gpui::ElementId::Name(format!("cat-card-{id}").into()))
            .flex()
            .flex_col()
            .gap(px(12.))
            .min_w(px(0.))
            .p(px(16.))
            .rounded(px(10.8))
            .bg(t::elevated())
            .border_1()
            .border_color(t::border_strong())
            .cursor_pointer()
            .hover(|s| s.border_color(crate::theme::border_strong()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.detail = Some(open2.clone());
                this.detail_node = None;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(
                        div()
                            .size(px(48.))
                            .flex_none()
                            .rounded(px(10.8))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(t::border())
                            .border_1()
                            .border_color(t::border_strong())
                            .child(icon(icon_for(&a.icon_system_name), 22., t::fg2())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(sans(14.).font_weight(FontWeight::SEMIBOLD).truncate().child(a.name.clone()))
                                    .when(is_installed, |d| d.child(installed_badge())),
                            )
                            .child(sans(12.).text_color(t::fg3()).line_height(px(17.)).line_clamp(2).child(a.tagline.clone())),
                    ),
            )
            .child(chips)
            .children(update_row)
            .child(div().flex_1())
            .children(link_row)
            .child(footer)
            .into_any_element()
    }

    // ── update checks and linking ──────────────────────────────────────────

    fn target(&self, app_id: &str) -> Option<Target> {
        self.targets.as_ref()?.1.iter().find(|t| t.app_id == app_id).cloned()
    }

    fn saved_key(&self, t: &Target) -> String {
        format!("{}\n{}", self.context, t.key())
    }

    fn check_for(&self, t: &Target) -> Option<&Check> {
        self.saved.checks.get(&self.saved_key(t))
    }

    fn is_checking(&self, t: &Target) -> bool {
        self.checking.contains(&self.saved_key(t))
    }

    fn save(&mut self) {
        // The demo cluster's results aren't worth keeping.
        if self.context == "demo" {
            return;
        }
        let cutoff = chrono::Utc::now().timestamp() - 60 * 86400;
        self.saved.checks.retain(|_, c| c.at > cutoff);
        crate::prefs::save_json(SAVED_FILE, &self.saved);
    }

    /// Recompute targets when the cluster changes, and check again the apps the
    /// user just updated or linked. Nothing else is checked without asking.
    fn sync_updates(&mut self, store: &Store, cx: &mut Context<Self>) {
        if self.targets.as_ref().is_none_or(|(g, _)| *g != store.generation) || self.context != store.context {
            let wls = cu::scan(store);
            let mut t = cu::targets(catalog(), &wls, &cu::pod_digests(store));
            for t in &mut t {
                if let Via::Helm(h) = &mut t.via {
                    h.deployed = crate::helm::deployed_chart(store, &h.namespace, &h.release);
                }
            }
            self.targets = Some((store.generation, t));
            self.wls = wls;
        }
        self.context = store.context.clone();
        if self.recheck.is_empty() {
            return;
        }
        let changed: Vec<Target> = self.targets.iter().flat_map(|(_, t)| t).filter(|t| self.recheck.get(&t.app_id).is_some_and(|old| *old != t.key())).cloned().collect();
        if changed.is_empty() {
            return;
        }
        for t in &changed {
            self.recheck.remove(&t.app_id);
        }
        self.start_checks(changed, cx);
    }

    /// Check for updates: every installed app, a few at a time.
    fn check_all(&mut self, cx: &mut Context<Self>) {
        let all = self.targets.as_ref().map(|t| t.1.clone()).unwrap_or_default();
        self.start_checks(all, cx);
    }

    fn start_checks(&mut self, targets: Vec<Target>, cx: &mut Context<Self>) {
        if self.checking.is_empty() {
            self.progress = (0, 0);
        }
        let running = self.checking.len() - self.queue.len();
        for t in targets {
            let key = self.saved_key(&t);
            if self.checking.insert(key.clone()) {
                self.progress.1 += 1;
                self.queue.push_back((key, self.context.clone(), t));
            }
        }
        for _ in running..CHECKS_AT_ONCE.min(running + self.queue.len()) {
            self.next_check(cx);
        }
        cx.notify();
    }

    /// Run the next queued check, then the one after it.
    fn next_check(&mut self, cx: &mut Context<Self>) {
        let Some((key, context, t)) = self.queue.pop_front() else { return };
        let task = cx.background_spawn(async move {
            let app = Self::app(&t.app_id);
            let result = match &t.via {
                Via::Helm(h) => cu::check_chart(h, &context),
                _ => cu::check_image(&t.image, t.running_digest.as_deref(), app),
            };
            let by_version = !matches!(t.via, Via::Helm(_)) && result.update_available && result.kind == Kind::Version;
            // An app that must stop on the way: the furthest tag allowed now.
            let versions = || match &t.via {
                Via::Helm(h) => cu::repo_chart_versions(&h.repo_url, &h.chart).ok(),
                _ => cu::image_tags(&t.image),
            };
            let stop = match &result.current_tag {
                Some(cur) if result.update_available && result.kind == Kind::Version && !result.upstream => Self::rules(&t.app_id)
                    .filter(|u| u.steps.is_some())
                    .and_then(|u| crate::catalog_upgrade::next_stop(u, cur, &versions()?)),
                _ => None,
            };
            // The releases between running and target, for the confirm sheet.
            // Image updates only: a chart's version isn't the app's release tag.
            let notes = match (&result.current_tag, stop.as_ref().or(result.latest.as_ref())) {
                (Some(cur), Some(to)) if by_version => app.and_then(|a| a.repo_url.as_deref()).and_then(|url| crate::catalog_upgrade::fetch_release_notes(url, cur, to)),
                _ => None,
            };
            Check { at: chrono::Utc::now().timestamp(), result, notes, stop }
        });
        cx.spawn(async move |this, cx| {
            let check = task.await;
            let _ = this.update(cx, |this, cx| {
                this.checking.remove(&key);
                this.progress.0 += 1;
                this.saved.checks.insert(key, check);
                if this.checking.is_empty() {
                    this.save();
                }
                this.next_check(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The line above the Installed grid: what the last check found, and the
    /// button that checks every installed app.
    fn check_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let targets = self.targets.as_ref().map(|t| t.1.as_slice()).unwrap_or_default();
        let checks: Vec<&Check> = targets.iter().filter_map(|t| self.check_for(t)).collect();
        let busy = !self.checking.is_empty();
        let summary = if busy {
            let (done, total) = self.progress;
            div().flex().items_center().gap(px(8.)).child(crate::rigel_mark::rigel_loader(13., t::fg2())).child(sans(12.5).text_color(t::fg2()).child(format!("Checking {} of {total}…", (done + 1).min(total))))
        } else if checks.is_empty() {
            div().child(sans(12.5).text_color(t::fg3()).child("Not checked for updates yet."))
        } else {
            let updates = checks.iter().filter(|c| c.result.update_available).count();
            let unknown = checks.iter().filter(|c| c.result.is_unknown()).count();
            let unchecked = targets.len() - checks.len();
            let mut rest = Vec::new();
            if unknown > 0 {
                rest.push(format!("{unknown} couldn\u{2019}t be checked"));
            }
            if unchecked > 0 {
                rest.push(format!("{unchecked} not checked yet"));
            }
            rest.push(format!("checked {}", ui::ago(checks.iter().map(|c| c.at).min().and_then(when))));
            let (text, color) = match updates {
                0 if unknown + unchecked == 0 => ("Everything is up to date".to_string(), t::ok()),
                0 => ("No updates found".to_string(), t::fg()),
                1 => ("1 update available".to_string(), t::warn()),
                n => (format!("{n} updates available"), t::warn()),
            };
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(sans(12.5).font_weight(FontWeight::MEDIUM).text_color(color).child(text))
                .child(sans(12.5).text_color(t::fg3()).child(rest.join(" · ")))
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(summary.flex_1().min_w_0())
            .child(ui::button("cat-check-all", Some("refresh-cw"), "Check for updates").flex_none().when(busy, |d| d.opacity(0.5)).on_click(cx.listener(|this, _, _, cx| {
                if this.checking.is_empty() {
                    this.check_all(cx);
                }
            })))
            .into_any_element()
    }

    // ── apps that look installed but aren't detected ───────────────────────

    /// Apps with no match whose image or labels show up on unlinked workloads.
    fn maybe_installed(&mut self, store: &Store, inst: &HashMap<String, Option<Workload>>) -> Vec<(&'static CatalogApp, Vec<Wl>)> {
        if self.maybe.as_ref().is_none_or(|(g, _)| *g != store.generation) {
            // A workload already counted for one app isn't offered for another.
            let taken: HashSet<(&str, &str, &str)> = self.targets.iter().flat_map(|(_, t)| t).map(|t| (t.workload_kind, t.namespace.as_str(), t.workload_name.as_str())).collect();
            let found = catalog()
                .iter()
                .filter(|a| !inst.contains_key(&a.id))
                .filter_map(|a| {
                    let ws: Vec<Wl> = cu::suggest(a, &self.wls)
                        .into_iter()
                        .filter(|(w, l)| *l == Likeness::Strong && !taken.contains(&(w.kind, w.namespace.as_str(), w.name.as_str())))
                        .map(|(w, _)| w.clone())
                        .collect();
                    (!ws.is_empty()).then_some((a, ws))
                })
                .collect();
            self.maybe = Some((store.generation, found));
        }
        let list = self.maybe.as_ref().map(|m| m.1.as_slice()).unwrap_or_default();
        list.iter().filter(|(a, _)| !self.saved.dismissed.contains(&self.dismiss_key(&a.id))).cloned().collect()
    }

    fn dismiss_key(&self, app_id: &str) -> String {
        format!("{}\n{app_id}", self.context)
    }

    fn maybe_section(&self, list: Vec<(&'static CatalogApp, Vec<Wl>)>, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div().flex().flex_col().rounded(px(10.8)).bg(t::elevated()).border_1().border_color(t::border_strong()).overflow_hidden();
        for (i, (app, ws)) in list.into_iter().enumerate() {
            let names: Vec<String> = ws.iter().take(3).map(|w| format!("{}/{}", w.namespace, w.name)).collect();
            let more = if ws.len() > 3 { format!(" and {} more", ws.len() - 3) } else { String::new() };
            let id = app.id.as_str();
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(10.))
                    .when(i > 0, |d| d.border_t_1().border_color(t::border()))
                    .child(icon(icon_for(&app.icon_system_name), 18., t::fg2()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(sans(13.).font_weight(FontWeight::MEDIUM).child(app.name.clone()))
                            .child(mono(11.).text_color(t::fg3()).truncate().child(format!("{}{more}", names.join(", ")))),
                    )
                    .child(ui::button(gpui::ElementId::Name(format!("cat-notit-{id}").into()), None, format!("Not {}", app.name)).flex_none().on_click(cx.listener(move |this, _, _, cx| {
                        let key = this.dismiss_key(id);
                        this.saved.dismissed.insert(key);
                        this.save();
                        cx.notify();
                    })))
                    .child(ui::button(gpui::ElementId::Name(format!("cat-review-{id}").into()), Some("link"), "Review and link").flex_none().on_click(cx.listener(move |this, _, window, cx| this.open_link(id, window, cx)))),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pt(px(8.))
            .child(ui::section_title("Might be installed"))
            .child(sans(12.5).text_color(t::fg3()).child("These workloads look like catalog apps, but their images don\u{2019}t match. Link them to track their versions."))
            .child(rows)
            .into_any_element()
    }

    /// onUpdate: a chart upgrade for Helm installs, else a setImage; both
    /// through the confirm sheet with the exact command.
    ///
    /// An upgrade that takes several steps is offered to the agent instead
    /// (`upgrade_handoff.rs`), unless `direct` asks for the one step.
    fn start_update(&mut self, t: &Target, latest: &str, direct: bool, cx: &mut Context<Self>) {
        let check = self.check_for(t).cloned();
        let current = check.as_ref().and_then(|c| c.result.current_tag.clone());
        // The app's own upgrade rules replace the generic major-version warning.
        let upgrade = Self::rules(&t.app_id).cloned();
        let notes = check.as_ref().and_then(|c| c.notes.clone());
        // A stepped app goes to its next required stop, not straight to the newest tag.
        let stop = check.and_then(|c| c.stop);
        let to = stop.clone().unwrap_or_else(|| latest.to_string());
        let known = Some((Self::app(&t.app_id), upgrade.as_ref())).filter(|_| !direct && !matches!(t.via, Via::Blocked(_)));
        if let Some((Some(app), Some(u))) = known
            && crate::catalog_upgrade::multi_step(u, current.as_deref(), latest)
        {
            self.recheck.insert(t.app_id.clone(), t.key());
            let single = crate::catalog_upgrade::direct_ok(u, current.as_deref(), &to).then(|| {
                let label = if to == latest { "Update without the agent".to_string() } else { format!("Only update to {to}") };
                (label, Single::App { app_id: t.app_id.clone(), latest: latest.to_string() })
            });
            let up = Upgrading { name: &app.name, rules: u, current: current.as_deref(), latest, running: self.running(t, current.as_deref(), u) };
            cx.emit(CatalogEvent::Confirm(crate::upgrade_handoff::action(&up, single)));
            return;
        }
        let mut plan = Plan { then_latest: stop.map(|_| latest.to_string()), ..Plan::default() };
        self.recheck.insert(t.app_id.clone(), t.key());
        let action = match &t.via {
            Via::Helm(h) => {
                let rules = upgrade.as_ref().map(|u| crate::catalog_upgrade::notes(u, current.as_deref(), &to, None, notes.as_ref(), &plan));
                Action {
                    label: Some(format!("Upgrade {} chart to {to}", t.app_id)),
                    name: Some(h.release.clone()),
                    namespace: Some(h.namespace.clone()),
                    helm_chart: Some((h.repo_url.clone(), h.chart.clone(), to.clone())),
                    notice: current.as_ref().filter(|_| rules.is_none()).and_then(|c| cu::major_upgrade_warning(&format!("chart:{c}"), &to)),
                    upgrade: rules,
                    ..Action::new("ui:helmUpgrade")
                }
            }
            // A newer build of the same tag: setting the same image changes nothing, a restart pulls it.
            Via::Image if current.as_deref() == Some(to.as_str()) => Action {
                label: Some(format!("Restart {} to pull the newer {to}", t.app_id)),
                name: Some(t.workload_name.clone()),
                namespace: Some(t.namespace.clone()),
                resource_kind: Some(t.workload_kind.to_string()),
                notice: Some(format!("There's a newer build of the {to} tag. Restarting pulls it if the container's imagePullPolicy is Always.")),
                ..Action::new("restart")
            },
            Via::Image => {
                let image = cu::with_tag(&t.image, &to);
                let main = Action {
                    label: Some(format!("Update {} to {to}", t.app_id)),
                    name: Some(t.workload_name.clone()),
                    namespace: Some(t.namespace.clone()),
                    resource_kind: Some(t.workload_kind.to_string()),
                    container: Some(t.container.clone()),
                    image: Some(image),
                    ..Action::new("setImage")
                };
                let Some(u) = upgrade else {
                    let notice = cu::major_upgrade_warning(&t.image, &to);
                    cx.emit(CatalogEvent::Confirm(Action { notice, ..main }));
                    return;
                };
                let moves = cu::companions(t, &u.lockstep, &self.wls);
                let in_lockstep = |img: &str| u.lockstep.iter().any(|l| repo_paths_match(&image_repo_path(img), &image_repo_path(l)));
                plan.lockstep_moved = moves.iter().any(|(_, _, img)| in_lockstep(img));
                plan.also_moved = moves.iter().filter(|(_, _, img)| !in_lockstep(img)).map(|(w, _, _)| w.name.clone()).collect();
                plan.also_moved.dedup();
                let lockstep = companion_actions(&moves, &to);
                if u.jobs.is_empty() {
                    let upgrade = Some(crate::catalog_upgrade::notes(&u, current.as_deref(), &to, Some(&t.container), notes.as_ref(), &plan));
                    let mut list = vec![Action { upgrade, ..main }];
                    if lockstep.is_empty() {
                        cx.emit(CatalogEvent::Confirm(list.remove(0)));
                    } else {
                        list.extend(lockstep);
                        cx.emit(CatalogEvent::Batch(list));
                    }
                    return;
                }
                // Migrate Jobs: read the live ones, then review everything in one batch.
                let instance = self.wls.iter().find(|w| w.name == t.workload_name && w.namespace == t.namespace).and_then(|w| w.labels["app.kubernetes.io/instance"].as_str().map(str::to_string));
                let (context, t2) = (self.context.clone(), t.clone());
                let comps: Vec<String> = u.jobs.iter().map(|j| j.component.clone()).collect();
                let task = cx.background_spawn(async move { live_jobs(&context, &t2.namespace, instance.as_deref(), &comps) });
                let t = t.clone();
                cx.spawn(async move |this, cx| {
                    let found = task.await;
                    let _ = this.update(cx, |_, cx| {
                        let mut repos = vec![t.image.clone()];
                        repos.extend(u.lockstep.iter().cloned());
                        let mut before = Vec::new();
                        let mut after = Vec::new();
                        for j in &u.jobs {
                            let Some(live) = found.iter().find(|(c, _)| c == &j.component).map(|(_, v)| v) else { continue };
                            let Some(steps) = job_rerun_actions(live, &repos, &to) else { continue };
                            plan.jobs_rerun.push(j.component.clone());
                            if j.when == "after" { after.extend(steps) } else { before.extend(steps) }
                        }
                        let upgrade = Some(crate::catalog_upgrade::notes(&u, current.as_deref(), &to, Some(&t.container), notes.as_ref(), &plan));
                        let mut list = before;
                        list.push(Action { upgrade, ..main });
                        list.extend(lockstep);
                        if !after.is_empty() {
                            list.push(Action {
                                label: Some(format!("Wait for {} to roll out", t.workload_name)),
                                args: Some(vec!["rollout".into(), "status".into(), format!("{}/{}", t.workload_kind, t.workload_name), "-n".into(), t.namespace.clone(), "--timeout=10m".into()]),
                                ..Action::new("command")
                            });
                            list.extend(after);
                        }
                        cx.emit(CatalogEvent::Batch(list));
                    });
                })
                .detach();
                return;
            }
            Via::Blocked(_) => return,
        };
        cx.emit(CatalogEvent::Confirm(action));
    }

    /// The sheet's "without the agent" button: this app's one-step update.
    pub fn update_directly(&mut self, app_id: &str, latest: &str, cx: &mut Context<Self>) {
        if let Some(t) = self.target(app_id) {
            self.start_update(&t, latest, true, cx);
        }
    }

    /// What `t` runs as, one line each, for the agent.
    fn running(&self, t: &Target, current: Option<&str>, u: &crate::catalog_upgrade::Upgrade) -> Vec<String> {
        if let Via::Helm(h) = &t.via {
            return vec![crate::chart_fix::running_chart(&h.release, &h.namespace, &h.chart, current.unwrap_or("(unknown version)"), &h.repo_url)];
        }
        let line = |kind: &str, ns: &str, name: &str, container: &str, image: &str| format!("{kind} {ns}/{name}, container {container}: {image}");
        let mut out = vec![line(t.workload_kind, &t.namespace, &t.workload_name, &t.container, &t.image)];
        out.extend(cu::companions(t, &u.lockstep, &self.wls).into_iter().map(|(w, c, img)| line(w.kind, &w.namespace, &w.name, c, img)));
        out
    }

    /// What the Update button says: the version it goes to in one step.
    fn update_label(app_id: &str, r: &UpdateResult, latest: &str, stop: Option<&str>) -> String {
        let several = Self::rules(app_id).is_some_and(|u| crate::catalog_upgrade::multi_step(u, r.current_tag.as_deref(), latest));
        match stop.filter(|_| !several) {
            Some(s) => format!("Update to {s}"),
            None => "Update".into(),
        }
    }

    fn update_row(&self, t: &Target, cx: &mut Context<Self>) -> AnyElement {
        let check = self.check_for(t);
        let result = check.map(|c| &c.result);
        let recheck = |label: &'static str| {
            let tt = t.clone();
            div()
                .id(gpui::ElementId::Name(format!("cat-chk-{}", t.app_id).into()))
                .flex_none()
                .cursor_pointer()
                .text_color(t::fg2())
                .hover(|s| s.text_color(t::accent()))
                .child(sans(11.).font_weight(FontWeight::MEDIUM).child(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.start_checks(vec![tt.clone()], cx);
                }))
        };
        let version = |r: &UpdateResult| r.current_tag.clone().unwrap_or_else(|| "?".into());
        let chip = |fg: Rgba, bg: Rgba, border: Rgba, ic: &'static str, text: String| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .min_w(px(0.))
                .px(px(9.))
                .py(px(2.))
                .rounded_full()
                .bg(bg)
                .border_1()
                .border_color(border)
                .child(icon(ic, 11., fg))
                .child(mono(10.).truncate().text_color(fg).child(text))
        };
        let row = div().flex().items_center().justify_between().gap(px(6.)).min_h(px(22.));
        let el = match result {
            _ if self.is_checking(t) => row.justify_start().child(crate::rigel_mark::rigel_loader(11., t::fg2())).child(sans(11.).text_color(t::fg2()).child("Checking for updates…")),
            None => row.child(sans(11.).text_color(t::fg3()).child("Not checked")).child(recheck("Check")),
            Some(r) if r.update_available && r.latest.is_some() => {
                let latest = r.latest.clone().unwrap_or_default();
                let row = row.child(chip(t::warn(), t::warn().alpha(0.1), t::warn().alpha(0.3), "arrow-up", r.change_label(&latest)));
                if matches!(t.via, Via::Blocked(_)) || r.upstream {
                    // Newer, but not a tag this card can swap in. The sheet says why.
                    return row.child(sans(11.).flex_none().text_color(t::fg3()).child(if r.upstream { "Upstream" } else { "Update with Helm" })).into_any_element();
                }
                let stop = check.and_then(|c| c.stop.clone());
                let tt = t.clone();
                row.child(
                    div()
                        .id(gpui::ElementId::Name(format!("cat-upd-{}", t.app_id).into()))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(4.))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(4.8))
                        .border_1()
                        .border_color(t::warn().alpha(0.3))
                        .bg(t::warn().alpha(0.06))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::warn().alpha(0.12)).border_color(t::warn().alpha(0.5)))
                        .child(icon("rotate-cw", 11., t::warn()))
                        .child(sans(10.).font_weight(FontWeight::MEDIUM).text_color(t::warn()).child(Self::update_label(&t.app_id, r, &latest, stop.as_deref())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.start_update(&tt, &latest, false, cx);
                        })),
                )
            }
            Some(r) if r.is_unknown() => row.child(chip(t::fg3(), t::elevated(), t::border_strong(), "circle-question-mark", format!("{} · couldn\u{2019}t check", version(r)))).child(recheck("Try again")),
            Some(r) => row.child(chip(t::ok(), t::ok().alpha(0.1), t::ok().alpha(0.3), "check", format!("{} · up to date", version(r)))),
        };
        el.into_any_element()
    }

    fn open_link(&mut self, app_id: &str, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let search = cx.new(|cx| TextInput::new("Search workloads or namespaces…", cx));
        let sub = cx.subscribe(&search, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                cx.notify();
            }
        });
        self._subs.push(sub);
        let f = gpui::Focusable::focus_handle(&search, cx);
        window.focus(&f, cx);
        let linked: BTreeMap<WlKey, Option<String>> = self.wls.iter().filter(|w| w.bound() == Some(app_id)).map(|w| (wl_key(w), w.bound_container().map(str::to_string))).collect();
        // Nothing linked yet: tick the workloads that clearly look like it.
        let picked = match Self::app(app_id).filter(|_| linked.is_empty()) {
            Some(app) => cu::suggest(app, &self.wls).into_iter().filter(|(_, l)| *l == Likeness::Strong).map(|(w, _)| (wl_key(w), default_container(app, w))).collect(),
            None => linked.clone(),
        };
        self.link = Some(LinkPicker { app_id: app_id.to_string(), search, linked, picked });
        self.detail = None;
        cx.notify();
    }

    fn toggle_link(&mut self, w: &Wl, cx: &mut Context<Self>) {
        let Some(l) = self.link.as_mut() else { return };
        let key = wl_key(w);
        if l.picked.remove(&key).is_none() {
            let container = Self::app(&l.app_id).and_then(|a| default_container(a, w));
            l.picked.insert(key, container);
        }
        cx.notify();
    }

    /// The picker's changes, reviewed as exact commands before they run.
    fn apply_links(&mut self, cx: &mut Context<Self>) {
        let Some(l) = self.link.take() else { return };
        let mut list = link_actions(&l.app_id, &l.linked, &l.picked);
        if list.is_empty() {
            return;
        }
        // Check the app once its links are in place.
        self.recheck.insert(l.app_id.clone(), self.target(&l.app_id).map(|t| t.key()).unwrap_or_default());
        cx.emit(if list.len() == 1 { CatalogEvent::Confirm(list.remove(0)) } else { CatalogEvent::Batch(list) });
        cx.notify();
    }

    fn render_link(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.link.as_ref().expect("link picker open");
        let Some(app) = Self::app(&l.app_id) else { return div().into_any_element() };
        let q = l.search.read(cx).text().trim().to_lowercase();
        let shown = |w: &Wl| !w.name.is_empty() && (q.is_empty() || w.name.to_lowercase().contains(&q) || w.namespace.to_lowercase().contains(&q) || w.containers.iter().any(|(_, i)| i.to_lowercase().contains(&q)));
        let likely: Vec<WlKey> = cu::suggest(app, &self.wls).iter().map(|(w, _)| wl_key(w)).collect();
        // Linked and likely workloads first, then the rest by namespace.
        let is_top = |w: &Wl| l.linked.contains_key(&wl_key(w)) || likely.contains(&wl_key(w));
        let mut groups: Vec<(String, Vec<&Wl>)> = Vec::new();
        let top: Vec<&Wl> = self.wls.iter().filter(|w| shown(w) && is_top(w)).collect();
        if !top.is_empty() {
            groups.push((if l.linked.is_empty() { format!("Looks like {}", app.name) } else { "Linked and likely".into() }, top));
        }
        let has_top = !groups.is_empty();
        let mut by_ns: BTreeMap<String, Vec<&Wl>> = BTreeMap::new();
        for w in self.wls.iter().filter(|w| shown(w) && !is_top(w)) {
            by_ns.entry(w.namespace.clone()).or_default().push(w);
        }
        groups.extend(by_ns);

        let search = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(34.))
            .px(px(10.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border_strong())
            .child(icon("search", 13., t::fg3()))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_size(px(13.)).child(l.search.clone()));
        let mut list = div().flex().flex_col().gap(px(12.));
        if self.wls.is_empty() {
            list = list.child(sans(13.).text_color(t::fg3()).py(px(12.)).child("No workloads"));
        } else if groups.is_empty() {
            list = list.child(sans(13.).text_color(t::fg3()).py(px(12.)).child("No matches."));
        }
        for (gi, (title, mut ws)) in groups.into_iter().enumerate() {
            ws.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
            let mut g = div().flex().flex_col().rounded(px(6.)).border_1().border_color(t::border()).overflow_hidden();
            for (i, w) in ws.into_iter().enumerate() {
                let picked = l.picked.get(&wl_key(w));
                let on = picked.is_some();
                let other = w.bound().filter(|b| *b != app.id).map(|b| format!("linked to {}", Self::app(b).map_or(b, |a| a.name.as_str())));
                let image = w.containers.iter().map(|(_, i)| i.as_str()).collect::<Vec<_>>().join(", ");
                let ww = w.clone();
                let mut col = div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(mono(12.).truncate().child(if has_top && gi == 0 { format!("{}/{}", w.namespace, w.name) } else { w.name.clone() }))
                            .child(mono(10.).flex_none().text_color(t::fg3()).child(w.kind))
                            .child(div().flex_1())
                            .children(other.map(|o| sans(11.).flex_none().text_color(t::fg3()).child(o))),
                    )
                    .child(mono(10.5).truncate().text_color(t::fg3()).child(image));
                // Which container's version to follow, when there is a choice.
                if let Some(chosen) = picked.filter(|_| w.containers.len() > 1) {
                    let mut chips = div().flex().flex_wrap().items_center().gap(px(6.)).pt(px(3.)).child(sans(11.).text_color(t::fg3()).child("Follow"));
                    for (ci, (name, _)) in w.containers.iter().enumerate() {
                        let active = chosen.as_deref() == Some(name.as_str());
                        let (key, name2) = (wl_key(w), name.clone());
                        chips = chips.child(
                            div()
                                .id(gpui::ElementId::Name(format!("link-ctr-{}-{}-{}-{ci}", w.kind, w.namespace, w.name).into()))
                                .px(px(7.))
                                .py(px(2.))
                                .rounded(px(4.8))
                                .border_1()
                                .cursor_pointer()
                                .border_color(if active { t::accent_line() } else { t::border_strong() })
                                .bg(if active { t::accent_faint() } else { t::transparent() })
                                .child(mono(10.5).text_color(if active { t::accent() } else { t::fg2() }).child(name.clone()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(l) = this.link.as_mut() {
                                        l.picked.insert(key.clone(), Some(name2.clone()));
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    col = col.child(chips);
                }
                g = g.child(
                    div()
                        .id(gpui::ElementId::Name(format!("link-wl-{}-{}-{}", w.kind, w.namespace, w.name).into()))
                        .flex()
                        .items_start()
                        .gap(px(10.))
                        .px(px(10.))
                        .py(px(8.))
                        .when(i > 0, |d| d.border_t_1().border_color(t::border()))
                        .cursor_pointer()
                        .hover(|s| s.bg(t::hover()))
                        .child(
                            div()
                                .flex_none()
                                .mt(px(1.))
                                .size(px(15.))
                                .rounded(px(4.))
                                .border_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .border_color(if on { t::accent() } else { t::border_strong() })
                                .bg(if on { t::accent() } else { t::transparent() })
                                .when(on, |d| d.child(icon("check", 11., t::inverse()))),
                        )
                        .child(col)
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_link(&ww, cx))),
                );
            }
            list = list.child(div().flex().flex_col().gap(px(6.)).child(sans(11.5).font_weight(FontWeight::MEDIUM).text_color(t::fg3()).px(px(2.)).child(title)).child(g));
        }

        let changes = link_actions(&l.app_id, &l.linked, &l.picked);
        let n = l.picked.len();
        let label = match (changes.len(), l.linked.is_empty(), n) {
            (_, true, 0 | 1) => "Link workload".to_string(),
            (_, true, n) => format!("Link {n} workloads"),
            (_, false, 0) => "Unlink".to_string(),
            _ => "Save links".to_string(),
        };
        let kind = crate::modal::Kind::Run;
        let app_id = app.id.clone();
        let footer = crate::modal::footer(false)
            .child(ui::button("link-ask", Some("rigel"), "Ask Rigel to find it").on_click(cx.listener(move |this, _, _, cx| {
                this.link = None;
                if let Some(app) = Self::app(&app_id) {
                    // Links proposed in the chat count as linked here too.
                    this.recheck.insert(app.id.clone(), this.target(&app.id).map(|t| t.key()).unwrap_or_default());
                    cx.emit(CatalogEvent::Ask(find_prompt(app), Some(format!("Find the workloads that run {} so I can link them.", app.name))));
                }
                cx.notify();
            })))
            .child(ui::button("link-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.link = None;
                cx.notify();
            })))
            .child(crate::modal::action_button("link-apply", None, label, kind, !changes.is_empty()).when(!changes.is_empty(), |d| d.on_click(cx.listener(|this, _, _, cx| this.apply_links(cx)))));
        let content = div()
            .flex()
            .flex_col()
            .child(crate::modal::header(
                "link",
                format!("Link workloads to {}", app.name),
                None,
                Some("Tick every workload that is part of this app. You\u{2019}ll see the exact commands before anything changes.".into()),
                kind,
            ))
            .child(crate::modal::body().child(search).child(div().id("link-body").max_h(px(440.)).overflow_y_scroll().child(list)))
            .child(footer);
        modal("cat-link", 672., cx, content, |this, cx| {
            this.link = None;
            cx.notify();
        })
    }

    // ── overlays ───────────────────────────────────────────────────────────

    pub fn render_overlay(&mut self, store: &Store, context: String, demo: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.wizard.is_some() {
            return Some(self.render_wizard(store, cx));
        }
        if self.link.is_some() {
            return Some(self.render_link(cx));
        }
        let id = self.detail.clone()?;
        let app = Self::app(&id)?;
        Some(self.render_detail(app, store, context, demo, cx))
    }

    fn render_detail(&mut self, app: &'static CatalogApp, store: &Store, context: String, demo: bool, cx: &mut Context<Self>) -> AnyElement {
        let wls = workloads(store);
        let pod_images: Vec<String> = store.pods.values().flat_map(|p| p.containers.iter().map(|c| c.image.clone())).collect();
        let inst = installed(std::slice::from_ref(app), &wls, &pod_images);
        let is_installed = inst.contains_key(&app.id);
        let workload = inst.get(&app.id).cloned().flatten();
        let req = &app.requirements;

        let section = |title: &'static str| div().flex().flex_col().gap(px(8.)).child(ui::section_title(title));
        let mut left = div().flex().flex_col().gap(px(18.)).flex_1().min_w(px(0.));
        let target = self.target(&app.id);
        let checking = target.as_ref().is_some_and(|t| self.is_checking(t));
        let check = target.as_ref().and_then(|t| self.check_for(t)).cloned();
        let result = check.as_ref().map(|c| c.result.clone());
        let latest = result.as_ref().filter(|r| r.update_available).and_then(|r| r.latest.clone());
        let blocked = target.as_ref().and_then(|t| if let Via::Blocked(why) = &t.via { Some(why.clone()) } else { None });
        if is_installed {
            // InstalledStatusLine.
            let status = match (&result, &latest) {
                _ if checking => div().flex().items_center().gap(px(5.)).child(crate::rigel_mark::rigel_loader(12., t::fg2())).child(mono(12.).text_color(t::fg2()).child("checking…")),
                (Some(r), Some(l)) => div().flex().items_center().gap(px(5.)).child(icon("circle-arrow-up", 12., t::warn())).child(mono(12.).text_color(t::warn()).child(r.change_label(l))),
                (Some(r), None) if r.is_unknown() => div().flex().items_center().gap(px(5.)).child(icon("circle-question-mark", 12., t::fg3())).child(mono(12.).text_color(t::fg3()).child("couldn\u{2019}t check")),
                (Some(_), None) => div().flex().items_center().gap(px(5.)).child(icon("circle-check", 12., t::ok())).child(mono(12.).text_color(t::ok()).child("up to date")),
                (None, _) => div().child(mono(12.).text_color(t::fg3()).child("not checked")),
            };
            let fallback_image = workload.as_ref().and_then(|w| w.images.first().cloned());
            let (image_label, image) = match (&result, &target) {
                (Some(r), _) if r.chart.is_some() => ("Helm release", format!("{} · chart {}", r.image, r.chart.clone().unwrap_or_default())),
                (Some(r), _) => ("Image", r.image.clone()),
                (None, Some(t)) => ("Image", t.image.clone()),
                (None, None) => ("Image", fallback_image.unwrap_or_else(|| "—".into())),
            };
            // Why there is no answer, or no one-click update.
            let reason = match &result {
                Some(r) if r.is_unknown() => r.reason.clone(),
                Some(r) if r.update_available && r.upstream => Some("This workload runs its own copy of the image. The newer version is the app\u{2019}s upstream release, so publish it to that registry first, or switch the image.".to_string()),
                Some(r) if r.update_available => blocked,
                _ => None,
            };
            let current = result.as_ref().and_then(|r| r.current_tag.clone()).or_else(|| target.as_ref().and_then(|t| cu::parse_image_ref(&t.image)).and_then(|r| r.tag));
            let check_btn = target.clone().map(|t| {
                ui::button("cat-check-one", Some("refresh-cw"), "Check now").flex_none().when(checking, |d| d.opacity(0.5)).on_click(cx.listener(move |this, _, _, cx| this.start_checks(vec![t.clone()], cx)))
            });
            left = left.child(
                section("Installed").child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(12.))
                        .rounded(px(8.4))
                        .bg(t::sunken())
                        .border_1()
                        .border_color(t::border())
                        .child(
                            div()
                                .flex()
                                .gap(px(24.))
                                .child(kv("Version", mono(12.).child(current.unwrap_or_else(|| "—".into()))))
                                .child(kv("Status", status))
                                .when_some(check.as_ref().map(|c| c.at), |d, at| d.child(kv("Checked", sans(12.).text_color(t::fg2()).child(ui::ago(when(at))))))
                                .child(div().flex_1())
                                .children(check_btn),
                        )
                        .child(kv(image_label, mono(11.).text_color(t::fg2()).child(image)))
                        .children(reason.map(|r| sans(12.).text_color(t::fg3()).line_height(px(17.)).child(r))),
                ),
            );
        }
        left = left.child(sans(13.).text_color(t::fg2()).line_height(px(20.)).child(app.description.clone()));
        let links: Vec<(&'static str, String)> = [("Docs", &app.docs_url), ("Repo", &app.repo_url), ("Homepage", &app.homepage_url)]
            .into_iter()
            .filter_map(|(l, u)| u.clone().filter(|u| !u.is_empty()).map(|u| (l, u)))
            .collect();
        if !links.is_empty() {
            let mut row = div().flex().gap(px(8.));
            for (label, url) in links {
                row = row.child(
                    ui::button(gpui::ElementId::Name(format!("cat-link-{label}").into()), None, label)
                        .child(icon("external-link", 12., t::fg2()))
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                );
            }
            left = left.child(section("Links").child(row));
        }
        if !app.tags.is_empty() {
            let mut row = div().flex().flex_wrap().gap(px(6.));
            for tag in &app.tags {
                row = row.child(mono(11.).text_color(t::fg2()).px(px(7.)).py(px(2.)).rounded(px(4.8)).bg(t::white_a(0x0a)).child(tag.clone()));
            }
            left = left.child(section("Tags").child(row));
        }
        if let Some(n) = app.notes.as_ref().filter(|n| !n.is_empty()) {
            left = left.child(section("Notes").child(sans(13.).text_color(t::fg2()).line_height(px(19.)).child(n.clone())));
        }
        // Workload links: every app, one or several.
        let links: Vec<&Wl> = self.wls.iter().filter(|w| w.bound() == Some(app.id.as_str()) && !w.name.is_empty()).collect();
        let app_id = app.id.clone();
        let edit = ui::button("cat-link", Some("link"), if links.is_empty() { "Link workloads…" } else { "Edit links…" }).on_click(cx.listener(move |this, _, window, cx| this.open_link(&app_id, window, cx)));
        let mut link_sec = div().flex().flex_col().gap(px(8.)).items_start();
        if links.is_empty() {
            link_sec = link_sec.child(sans(12.).text_color(t::fg2()).line_height(px(18.)).child("Link the workloads that run this app when Rigel can\u{2019}t match their images (a mirror, a private registry or a fork)."));
        }
        for w in links {
            let container = w.bound_container().map(|c| format!(" · {c}")).unwrap_or_default();
            link_sec = link_sec.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("link", 11., t::fg3()))
                    .child(mono(12.).child(format!("{}/{}{container}", w.namespace, w.name)))
                    .child(mono(10.).text_color(t::fg3()).child(w.kind)),
            );
        }
        let link_sec = link_sec.child(edit);
        left = left.child(section("Linked workloads").child(link_sec));
        let cell = |ic: &'static str, label: &'static str, value: String| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .flex_1()
                .p(px(10.))
                .rounded(px(8.4))
                .bg(t::sunken())
                .border_1()
                .border_color(t::border())
                .child(div().flex().items_center().gap(px(5.)).child(icon(ic, 11., t::fg3())).child(sans(11.).text_color(t::fg3()).child(label)))
                .child(mono(12.).child(value))
        };
        let with_limit = |r: &str, l: &Option<String>| match l {
            Some(l) if !l.is_empty() => format!("{r} / {l}"),
            _ => r.to_string(),
        };
        left = left.child(
            section("Requirements").child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(cell("cpu", "CPU", with_limit(&req.cpu_request, &req.cpu_limit)))
                    .child(cell("memory-stick", "Memory", with_limit(&req.memory_request, &req.memory_limit)))
                    .child(cell("hard-drive", "Storage", req.storage_gib.map(|g| format!("{g} GiB")).unwrap_or_else(|| "—".into())))
                    .child(cell("network", "Ingress", if app.exposes_ingress { "Yes".into() } else { "—".into() })),
            ),
        );

        let mut cols = div().flex().gap(px(20.)).p(px(20.)).child(left);
        if !is_installed {
            cols = cols.child(self.render_node_fit(app, store, cx));
        }

        let mut footer = div().flex().items_center().gap(px(8.)).px(px(20.)).py(px(12.)).border_t_1().border_color(t::border()).child(ui::kbd("esc")).child(sans(11.).text_color(t::fg3()).child("close")).child(div().flex_1());
        if is_installed {
            let one_click = target.clone().filter(|t| !matches!(t.via, Via::Blocked(_)) && result.as_ref().is_some_and(|r| !r.upstream));
            if let (Some(l), Some(t)) = (latest.clone(), one_click) {
                let several = Self::rules(&app.id).is_some_and(|u| crate::catalog_upgrade::multi_step(u, result.as_ref().and_then(|r| r.current_tag.as_deref()), &l));
                let to = check.as_ref().and_then(|c| c.stop.clone()).filter(|_| !several).unwrap_or_else(|| l.clone());
                footer = footer.child(primary("cat-update", format!("Update to {to}"), true).child(icon("rotate-cw", 13., t::inverse())).flex_row_reverse().on_click(cx.listener(move |this, _, _, cx| {
                    this.detail = None;
                    this.start_update(&t, &l, false, cx);
                    cx.notify();
                })));
            }
            let target = workload.clone();
            footer = footer
                .child(
                    ui::danger_button("cat-uninstall", Some("trash-2"), "Uninstall")
                        .when(target.is_none(), |d| d.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(w) = &target {
                                this.detail = None;
                                // Uninstall: the typed-name purge sheet for this workload.
                                cx.emit(CatalogEvent::Confirm(purge_action(&w.namespace, &w.name)));
                                cx.notify();
                            }
                        })),
                )
                .child(ui::button("cat-close", None, "Close").on_click(cx.listener(|this, _, _, cx| {
                    this.detail = None;
                    cx.notify();
                })));
        } else {
            let label = match &self.detail_node {
                Some(n) => format!("Install on {n}"),
                None => "Install on cluster".to_string(),
            };
            let store_ns = store.raw.get("clusterissuers").cloned();
            footer = footer
                .child(ui::button("cat-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                    this.detail = None;
                    cx.notify();
                })))
                .child(primary("cat-install", label, true).on_click(cx.listener(move |this, _, _, cx| {
                    let mut s = Store::default();
                    if let Some(m) = &store_ns {
                        s.raw.insert("clusterissuers", m.clone());
                    }
                    this.open_wizard(app.clone(), &s, context.clone(), demo, cx);
                })));
        }

        let title = div()
            .flex()
            .items_center()
            .gap(px(14.))
            .px(px(20.))
            .pt(px(18.))
            .child(
                div()
                    .size(px(52.))
                    .flex_none()
                    .rounded(px(10.8))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(t::border())
                    .border_1()
                    .border_color(t::border_strong())
                    .child(icon(icon_for(&app.icon_system_name), 24., t::fg2())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().flex().items_center().gap(px(8.)).child(sans(18.).font_weight(FontWeight::SEMIBOLD).child(app.name.clone())).when(is_installed, |d| d.child(installed_badge())))
                    .child(sans(13.).text_color(t::fg3()).child(app.tagline.clone())),
            )
            .child(div().flex_1())
            .child(
                div()
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(crate::theme::accent_a(0x14))
                    .border_1()
                    .border_color(crate::theme::accent_a(0x33))
                    .child(sans(10.).font_weight(FontWeight::MEDIUM).text_color(t::accent()).child(category_name(&app.category))),
            );
        modal("cat-detail", if is_installed { 640. } else { 900. }, cx, div().flex().flex_col().child(title).child(div().id("cat-detail-body").max_h(px(560.)).overflow_y_scroll().child(cols)).child(footer), |this, cx| {
            this.detail = None;
            cx.notify();
        })
    }

    fn render_node_fit(&self, app: &CatalogApp, store: &Store, cx: &mut Context<Self>) -> AnyElement {
        let fits = node_fit(app, store);
        let rec = fits.iter().find(|f| f.eligible);
        let dot = match rec {
            None => t::bad(),
            Some(r) if r.score >= 0.5 => t::ok(),
            Some(_) => t::warn(),
        };
        let summary = match rec {
            Some(r) => format!("Fits on {} of {} nodes. {} has the most room.", fits.iter().filter(|f| f.eligible).count(), fits.len(), r.name),
            None if fits.is_empty() => "No nodes reported yet.".to_string(),
            None => "No node has room for its requests.".to_string(),
        };
        let selected = self.detail_node.clone();
        let row = |id: String, name: String, detail: Option<(String, String)>, badge: Option<(&'static str, Rgba)>, active: bool, enabled: bool| {
            div()
                .id(gpui::ElementId::Name(id.into()))
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(10.))
                .rounded(px(8.4))
                .border_1()
                .border_color(if active { crate::theme::accent_a(0x66) } else { t::border() })
                .bg(if active { crate::theme::accent_a(0x14) } else { t::sunken() })
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.border_color(t::border_strong())))
                .when(!enabled, |d| d.opacity(0.55))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(mono(12.).font_weight(FontWeight::MEDIUM).flex_1().truncate().child(name))
                        .children(badge.map(|(l, c)| sans(10.).font_weight(FontWeight::SEMIBOLD).text_color(c).child(l))),
                )
                .children(detail.map(|(c, m)| div().flex().gap(px(10.)).child(mono(11.).text_color(t::fg3()).child(c)).child(mono(11.).text_color(t::fg3()).child(m))))
        };
        let mut list = div().flex().flex_col().gap(px(6.)).child(
            row("nf-any".into(), "Any node".into(), Some(("the scheduler decides".into(), String::new())), None, selected.is_none(), true).on_click(cx.listener(|this, _, _, cx| {
                this.detail_node = None;
                cx.notify();
            })),
        );
        let best = rec.map(|r| r.name.clone());
        for f in fits.iter() {
            let badge = if Some(&f.name) == best.as_ref() {
                Some(("Recommended", t::ok()))
            } else if f.cordoned {
                Some(("Cordoned", t::warn()))
            } else if f.tainted {
                Some(("Tainted", t::warn()))
            } else if !f.can_host {
                Some(("Won't fit", t::bad()))
            } else {
                None
            };
            let detail = (format!("cpu {:.0}m / {:.0}m free", f.free_cpu, f.alloc_cpu), format!("mem {} / {} free", fmt_mi(f.free_mem), fmt_mi(f.alloc_mem)));
            let name = f.name.clone();
            let enabled = f.eligible;
            list = list.child(row(format!("nf-{}", f.name), f.name.clone(), Some(detail), badge, selected.as_ref() == Some(&f.name), enabled).on_click(cx.listener(move |this, _, _, cx| {
                if enabled {
                    this.detail_node = Some(name.clone());
                    cx.notify();
                }
            })));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .w(px(320.))
            .flex_none()
            .child(div().flex().items_center().gap(px(8.)).child(ui::section_title("Node fit")).child(ui::dot(dot, false)))
            .child(sans(12.).text_color(t::fg2()).child(summary))
            .child(list)
            .into_any_element()
    }

    fn render_wizard(&mut self, store: &Store, cx: &mut Context<Self>) -> AnyElement {
        let w = self.wizard.as_ref().unwrap();
        let order = w.order(cx);
        let step = w.step;
        let family = if step == Step::Failed { Step::Applying } else { step };
        let cur_i = order.iter().position(|s| *s == family).unwrap_or(0);
        let pre = matches!(family, Step::Configure | Step::Secrets | Step::Review);
        let mut crumbs = div().flex().items_center().gap(px(6.));
        if step != Step::Failed {
            for (i, s) in order.iter().enumerate() {
                let s = *s;
                let current = i == cur_i;
                let visited = i <= w.farthest;
                let clickable = pre && visited && i < cur_i;
                crumbs = crumbs.child(
                    div()
                        .id(gpui::ElementId::Name(format!("crumb-{i}").into()))
                        .when(clickable, |d| d.cursor_pointer())
                        .child(
                            mono(11.)
                                .text_color(if current { t::accent() } else if visited { t::fg2() } else { t::fg3() })
                                .font_weight(if current { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                .child(s.label().to_lowercase()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if clickable {
                                this.set_step(s, cx);
                            }
                        })),
                );
                if i + 1 < order.len() {
                    crumbs = crumbs.child(sans(11.).text_color(t::fg3()).child("›"));
                }
            }
        }
        let header = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .px(px(20.))
            .pt(px(18.))
            .pb(px(14.))
            .border_b_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .size(px(40.))
                            .rounded(px(10.8))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(t::border())
                            .border_1()
                            .border_color(t::border_strong())
                            .child(icon(icon_for(&w.app.icon_system_name), 18., t::fg2())),
                    )
                    .child(div().flex().flex_col().gap(px(2.)).child(sans(16.).font_weight(FontWeight::SEMIBOLD).child(format!("Install {}", w.app.name))).child(sans(12.).text_color(t::fg3()).child(step.label()))),
            )
            .child(crumbs);
        let body = match step {
            Step::Configure => self.step_configure(store, cx),
            Step::Secrets => self.step_secrets(cx),
            Step::Review => self.step_review(cx),
            Step::Applying => div()
                .flex()
                .items_center()
                .gap(px(8.))
                .p(px(20.))
                .child(icon("refresh-cw", 14., t::accent()))
                .child(sans(13.).child(if self.wizard.as_ref().unwrap().app.is_helm() { "Running helm…" } else { "Applying the manifest…" }))
                .into_any_element(),
            Step::Verifying => self.step_verifying(store, cx),
            Step::Done => self.step_done(cx),
            Step::Failed => self.step_failed(cx),
        };
        modal("cat-wizard", 860., cx, div().flex().flex_col().child(header).child(body), |this, cx| {
            if this.wizard.as_ref().is_some_and(|w| w.step != Step::Applying) {
                this.wizard = None;
                cx.notify();
            }
        })
    }

    fn step_configure(&mut self, store: &Store, cx: &mut Context<Self>) -> AnyElement {
        let w = self.wizard.as_ref().unwrap();
        let can = w.can_advance(cx);
        let row = || div().flex().gap(px(12.));
        let mut form = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(20.))
            .child(row().child(field("Instance name", &w.instance, true, cx)).child(field("Namespace", &w.namespace, true, cx)));
        if w.app.exposes_ingress || w.app.persistence {
            let mut r = row();
            if w.app.exposes_ingress {
                r = r.child(field("Ingress hostname", &w.hostname, true, cx));
            }
            if w.app.persistence {
                r = r.child(div().w(px(160.)).flex_none().child(field("Storage (GiB)", &w.storage, true, cx)));
            }
            form = form.child(r);
        }
        // Node pin: Any, or one of the cluster's nodes.
        let pin = w.node_pin.clone();
        let mut pins = div().flex().flex_wrap().gap(px(6.));
        let pin_chip = |id: String, label: String, active: bool| {
            div()
                .id(gpui::ElementId::Name(id.into()))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(4.8))
                .cursor_pointer()
                .border_1()
                .border_color(if active { crate::theme::accent_a(0x66) } else { t::border_strong() })
                .bg(if active { crate::theme::accent_a(0x1a) } else { t::sunken() })
                .child(mono(12.).text_color(if active { t::accent() } else { t::fg2() }).child(label))
        };
        pins = pins.child(pin_chip("pin-any".into(), "Any".into(), pin.is_none()).on_click(cx.listener(|this, _, _, cx| {
            if let Some(w) = this.wizard.as_mut() {
                w.node_pin = None;
            }
            cx.notify();
        })));
        for n in store.nodes.values() {
            let name = n.name.clone();
            pins = pins.child(pin_chip(format!("pin-{name}"), name.clone(), pin.as_ref() == Some(&name)).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(w) = this.wizard.as_mut() {
                    w.node_pin = Some(name.clone());
                }
                cx.notify();
            })));
        }
        form = form.child(div().flex().flex_col().gap(px(6.)).child(sans(11.).text_color(t::fg2()).child("Node pin (optional)")).child(pins));
        if w.app.exposes_ingress {
            form = form.child(row().child(field("ClusterIssuer", &w.issuer, true, cx)));
        }
        if w.app.install.as_ref().is_some_and(|i| i.manifest.iter().chain(i.values.iter()).any(|t| t.contains("{{imagePullSecret}}"))) {
            form = form.child(field("Image pull secret (optional)", &w.pull_secret, true, cx));
        }
        form = form.child(field("Notes (optional)", &w.notes, false, cx));
        let footer = wiz_footer()
            .child(div().flex_1())
            .child(ui::button("wz-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.wizard = None;
                cx.notify();
            })))
            .child(primary("wz-next", "Continue".into(), can).on_click(cx.listener(|this, _, _, cx| this.advance_from_configure(cx))));
        div().flex().flex_col().child(form).child(footer).into_any_element()
    }

    fn step_secrets(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let w = self.wizard.as_ref().unwrap();
        let mut list = div()
            .id("wz-secrets")
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(20.))
            .max_h(px(460.))
            .overflow_y_scroll()
            .child(sans(12.).text_color(t::fg2()).child("These values go into the install. Random ones are generated here and never leave this machine except in the install itself."));
        for (i, s) in w.secrets.iter().enumerate() {
            let required = s.spec.required.unwrap_or(true);
            let random = s.spec.kind == "random";
            let input = s.input.clone();
            let mut controls = div().flex().items_center().gap(px(6.)).child(div().flex_1().min_w(px(0.)).child(crate::ui::input_box(&s.input, true, cx)));
            if random {
                let spec = s.spec.clone();
                let inp = s.input.clone();
                controls = controls.child(ui::icon_button(gpui::ElementId::Name(format!("wz-regen-{i}").into()), "refresh-cw", 14., t::fg2()).on_click(move |_, _, cx| {
                    let v = initial_secret(&spec);
                    inp.update(cx, |i, cx| i.set_text(v, cx));
                }));
            }
            controls = controls.child(ui::icon_button(gpui::ElementId::Name(format!("wz-copy-{i}").into()), "copy", 14., t::fg2()).on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(input.read(cx).text().to_string()));
            }));
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(sans(12.).font_weight(FontWeight::MEDIUM).child(s.spec.label.clone()))
                            .child(mono(11.).text_color(t::fg3()).child(s.spec.key.clone()))
                            .when(random, |d| d.child(sans(10.).text_color(t::accent()).child("generated")))
                            .when(!required, |d| d.child(sans(10.).text_color(t::fg3()).child("optional"))),
                    )
                    .children(s.spec.description.clone().map(|d| sans(12.).text_color(t::fg3()).line_height(px(17.)).child(d)))
                    .child(controls),
            );
        }
        let can = w.secrets_complete(cx);
        let footer = wiz_footer()
            .child(ui::button("wz-back", None, "Back").on_click(cx.listener(|this, _, _, cx| this.set_step(Step::Configure, cx))))
            .child(div().flex_1())
            .child(ui::button("wz-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.wizard = None;
                cx.notify();
            })))
            .child(primary("wz-next", "Continue".into(), can).on_click(cx.listener(|this, _, _, cx| this.continue_from_secrets(cx))));
        div().flex().flex_col().child(list).child(footer).into_any_element()
    }

    fn step_review(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let w = self.wizard.as_ref().unwrap();
        let helm = w.app.is_helm();
        let mut rows: Vec<(&str, String)> = vec![("Instance", w.instance(cx)), ("Namespace", w.ns(cx))];
        if w.app.exposes_ingress {
            let h = Wizard::text(&w.hostname, cx);
            rows.push(("Hostname", if h.is_empty() { "—".into() } else { h }));
        }
        if w.app.persistence {
            rows.push(("Storage", format!("{} GiB", w.storage_gib(cx))));
        }
        if let Some(n) = &w.node_pin {
            rows.push(("Node", n.clone()));
        }
        rows.push(("Mode", if helm { "helm".into() } else { "manifest".into() }));
        let mut summary = div().flex().flex_col().gap(px(6.)).p(px(12.)).rounded(px(8.4)).bg(t::sunken()).border_1().border_color(t::border());
        for (k, v) in rows {
            summary = summary.child(div().flex().gap(px(12.)).child(sans(12.).text_color(t::fg3()).w(px(90.)).child(k)).child(mono(12.).child(v)));
        }
        let mut body = div().id("wz-review").flex().flex_col().gap(px(14.)).p(px(20.)).max_h(px(520.)).overflow_y_scroll().child(summary);
        if !helm {
            let res = summarize_resources(&w.artifact);
            if !res.is_empty() {
                let mut chips = div().flex().flex_wrap().gap(px(6.));
                for (k, n) in res {
                    chips = chips.child(mono(11.).text_color(t::fg2()).px(px(8.)).py(px(3.)).rounded(px(4.8)).bg(t::white_a(0x0a)).border_1().border_color(t::border()).child(format!("{k} × {n}")));
                }
                body = body.child(div().flex().flex_col().gap(px(8.)).child(ui::section_title("Resources")).child(chips));
            }
        }
        // The repo rule: show the exact command(s) before anything runs.
        let mut cmd_box = div().flex().flex_col().gap(px(6.)).p(px(12.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for c in w.commands(cx) {
            cmd_box = cmd_box.child(mono(12.).text_color(t::fg()).child(shell_quote(&c)));
        }
        let ctx_line = if w.context.is_empty() { "the current kubeconfig context".to_string() } else { format!("context {}", w.context) };
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(ui::section_title("Command"))
                .child(sans(12.).text_color(t::fg2()).child(if helm {
                    format!("Runs against {ctx_line}. These exact commands will run, in order. {} holds the values below and is removed afterwards.", w.values_file)
                } else {
                    format!("Runs against {ctx_line}. This exact command runs, with the manifest below on stdin.")
                }))
                .child(cmd_box),
        );
        let lines = w.artifact.lines().count();
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(div().flex().items_center().justify_between().child(ui::section_title(if helm { "values.yaml" } else { "Manifest" })).child(mono(11.).text_color(t::fg3()).child(format!("{lines} lines"))))
                .child(div().id("wz-artifact").p(px(12.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border()).max_h(px(260.)).overflow_y_scroll().child(mono(11.).text_color(t::fg2()).child(w.artifact.clone()))),
        );
        let err = w.shape_error();
        if let Some(e) = &err {
            body = body.child(mono(12.).text_color(t::bad()).p(px(10.)).rounded(px(6.)).bg(crate::theme::bad_a(0x1a)).child(e.clone()));
        }
        if w.demo {
            body = body.child(sans(12.).text_color(t::warn()).child("Demo mode: there is no cluster, so nothing will run."));
        }
        let can = err.is_none() && !w.demo;
        let back = if w.secrets.is_empty() { Step::Configure } else { Step::Secrets };
        let footer = wiz_footer()
            .child(ui::button("wz-back", None, "Back").on_click(cx.listener(move |this, _, _, cx| this.set_step(back, cx))))
            .child(div().flex_1())
            .child(ui::button("wz-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.wizard = None;
                cx.notify();
            })))
            .child(primary("wz-install", "Install".into(), can).on_click(cx.listener(|this, _, _, cx| this.install(cx))));
        div().flex().flex_col().child(body).child(footer).into_any_element()
    }

    fn step_verifying(&mut self, store: &Store, cx: &mut Context<Self>) -> AnyElement {
        let w = self.wizard.as_ref().unwrap();
        let (state, ready, total, _) = pod_readiness(store, &w.ns(cx), &w.instance(cx));
        let over_soft = w.verify_start.is_some_and(|s| s.elapsed() >= SOFT_TIMEOUT);
        let line = |ic: AnyElement, label: &'static str, detail: String| {
            div().flex().items_center().gap(px(8.)).child(ic).child(sans(13.).child(label)).child(div().flex_1()).child(mono(12.).text_color(t::fg3()).child(detail))
        };
        let pods = match state {
            Readiness::Failed => line(icon("circle-alert", 15., t::bad()).into_any_element(), "Pods", format!("{ready}/{total} ready")),
            _ if total == 0 => line(crate::rigel_mark::rigel_loader(15., t::fg3()).into_any_element(), "Pods", "creating…".into()),
            _ => line(crate::rigel_mark::rigel_loader(15., t::fg3()).into_any_element(), "Pods", format!("{ready}/{total} ready")),
        };
        let applied = if w.app.is_helm() { "Chart installed" } else { "Manifest applied" };
        let mut body = div().flex().flex_col().gap(px(10.)).p(px(20.)).child(line(icon("check", 15., t::ok()).into_any_element(), applied, String::new())).child(pods);
        if over_soft {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .p(px(12.))
                    .rounded(px(6.))
                    .bg(crate::theme::warn_a(0x1a))
                    .border_1()
                    .border_color(crate::theme::warn_a(0x66))
                    .child(sans(13.).flex_1().child("This is taking a while."))
                    .child(ui::button("wz-handoff", Some("rigel"), "Hand off to chat").on_click(cx.listener(|this, _, _, cx| this.handoff("Taking a while — handed off to chat", cx)))),
            );
        }
        div().flex().flex_col().child(body).child(wiz_footer().child(sans(11.).text_color(t::fg3()).child("Watching pods labeled app.kubernetes.io/instance…"))).into_any_element()
    }

    fn step_done(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let w = self.wizard.as_ref().unwrap();
        let mut grid = div().flex().flex_col().gap(px(4.));
        let mut rows = vec![("Instance", w.instance(cx)), ("Namespace", w.ns(cx))];
        let host = Wizard::text(&w.hostname, cx);
        if w.app.exposes_ingress && !host.is_empty() {
            rows.push(("Hostname", host));
        }
        for (k, v) in rows {
            grid = grid.child(div().flex().gap(px(12.)).child(sans(13.).text_color(t::fg3()).w(px(90.)).child(k)).child(mono(13.).child(v)));
        }
        let body = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(20.))
            .child(div().flex().items_center().gap(px(8.)).child(icon("circle-check", 18., t::ok())).child(sans(14.).font_weight(FontWeight::SEMIBOLD).child(format!("{} installed", w.app.name))))
            .child(grid);
        let footer = wiz_footer().child(div().flex_1()).child(primary("wz-close", "Close".into(), true).on_click(cx.listener(|this, _, _, cx| {
            this.wizard = None;
            cx.notify();
        })));
        div().flex().flex_col().child(body).child(footer).into_any_element()
    }

    fn step_failed(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let w = self.wizard.as_ref().unwrap();
        let msg = if w.fail.trim().is_empty() { "Unknown error".to_string() } else { w.fail.clone() };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(20.))
            .child(div().flex().items_center().gap(px(8.)).child(icon("circle-alert", 18., t::bad())).child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("Installation failed")))
            .child(div().id("wz-fail").max_h(px(240.)).overflow_y_scroll().p(px(10.)).rounded(px(6.)).bg(crate::theme::bad_a(0x1a)).child(mono(12.).text_color(t::bad()).child(msg)));
        let footer = wiz_footer()
            .child(ui::button("wz-back", None, "Back").on_click(cx.listener(|this, _, _, cx| this.set_step(Step::Review, cx))))
            .child(div().flex_1())
            .child(ui::button("wz-retry", None, "Retry").on_click(cx.listener(|this, _, _, cx| this.install(cx))))
            .child(primary("wz-handoff", "Hand off to chat".into(), true).on_click(cx.listener(|this, _, cx2, cx| {
                let _ = cx2;
                this.handoff("The install command failed", cx);
            })));
        div().flex().flex_col().child(body).child(footer).into_any_element()
    }
}

/// Pass a purge request on as the action the app's sheet understands.
pub fn purge_action(ns: &str, name: &str) -> Action {
    Action::named("purge", ns, name)
}

// ── small pieces ───────────────────────────────────────────────────────────

fn fmt_mi(mi: f32) -> String {
    if mi >= 1024. { format!("{:.1}Gi", mi / 1024.) } else { format!("{mi:.0}Mi") }
}

fn installed_badge() -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .pl(px(5.))
        .pr(px(7.))
        .py(px(1.))
        .rounded_full()
        .bg(crate::theme::ok_a(0x1a))
        .border_1()
        .border_color(crate::theme::ok_a(0x40))
        .child(div().size(px(6.)).rounded_full().bg(t::ok()))
        .child(sans(10.).font_weight(FontWeight::SEMIBOLD).text_color(t::ok()).child("Installed"))
}

fn kv(label: &'static str, value: gpui::Div) -> gpui::Div {
    div().flex().flex_col().gap(px(3.)).min_w(px(0.)).child(sans(11.).text_color(t::fg3()).child(label)).child(value)
}


pub(crate) fn field(label: &'static str, e: &Entity<TextInput>, mono_font: bool, cx: &gpui::App) -> gpui::Div {
    div().flex().flex_col().gap(px(5.)).flex_1().min_w(px(0.)).child(sans(11.).text_color(t::fg2()).child(label)).child(crate::ui::input_box(e, mono_font, cx))
}

pub(crate) fn primary(id: &'static str, label: String, enabled: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(14.))
        .rounded(px(4.8))
        .bg(if enabled { t::accent() } else { t::white_a(0x0d) })
        .text_color(if enabled { t::inverse() } else { t::fg3() })
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.8))
        .when(enabled, |d| d.cursor_pointer())
        .child(label)
}

pub(crate) fn wiz_footer() -> gpui::Div {
    div().flex().items_center().gap(px(8.)).px(px(20.)).py(px(12.)).border_t_1().border_color(t::border())
}

pub(crate) fn modal<V: 'static>(id: &'static str, width: f32, cx: &mut Context<V>, content: gpui::Div, on_close: impl Fn(&mut V, &mut Context<V>) + 'static) -> AnyElement {
    crate::modal::backdrop(gpui::ElementId::Name(format!("{id}-backdrop").into()))
        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| on_close(this, cx)))
        .child(crate::modal::card(id, width, crate::modal::Kind::Run).child(content))
        .into_any_element()
}

#[allow(dead_code)]
fn group_by<T, K: Ord, F: Fn(&T) -> K>(v: Vec<T>, f: F) -> BTreeMap<K, Vec<T>> {
    let mut m = BTreeMap::new();
    for x in v {
        m.entry(f(&x)).or_insert_with(Vec::new).push(x);
    }
    m
}

/// setImage for the other containers that move with an update.
fn companion_actions(moves: &[(&Wl, &str, &str)], tag: &str) -> Vec<Action> {
    moves
        .iter()
        .map(|(w, c, img)| Action {
            label: Some(format!("Move {}/{c} to {tag}", w.name)),
            name: Some(w.name.clone()),
            namespace: Some(w.namespace.clone()),
            resource_kind: Some(w.kind.to_string()),
            container: Some(c.to_string()),
            image: Some(cu::with_tag(img, tag)),
            ..Action::new("setImage")
        })
        .collect()
}

/// The container whose version stands for the app: its own image, else one
/// that looks like it, else the first. None when there is only one.
fn default_container(app: &CatalogApp, w: &Wl) -> Option<String> {
    if w.containers.len() < 2 {
        return None;
    }
    let own = |i: &str| app.match_images.iter().any(|m| repo_paths_match(&image_repo_path(i), &image_repo_path(m)));
    let like = |i: &str| i.to_lowercase().contains(&app.id);
    w.containers.iter().find(|(_, i)| own(i)).or_else(|| w.containers.iter().find(|(_, i)| like(i))).or_else(|| w.containers.first()).map(|(n, _)| n.clone())
}

/// What the picker changed: links to add (or move to another container), and
/// links to remove.
fn link_actions(app_id: &str, before: &BTreeMap<WlKey, Option<String>>, after: &BTreeMap<WlKey, Option<String>>) -> Vec<Action> {
    let act = |kind: &str, verb: String, (k, ns, name): &WlKey| Action { label: Some(verb), name: Some(name.clone()), namespace: Some(ns.clone()), resource_kind: Some(k.to_string()), ..Action::new(kind) };
    let added = after.iter().filter(|(k, c)| before.get(*k) != Some(*c)).map(|(k, c)| Action { app_id: Some(app_id.to_string()), container: c.clone(), ..act("linkCatalogApp", format!("Link {}/{} to {app_id}", k.0, k.2), k) });
    let removed = before.keys().filter(|k| !after.contains_key(*k)).map(|k| act("unlinkCatalogApp", format!("Unlink {}/{} from {app_id}", k.0, k.2), k));
    added.chain(removed).collect()
}

/// Ask Rigel to find an app's workloads. It proposes the links; the user confirms.
fn find_prompt(app: &CatalogApp) -> String {
    format!(
        "Find which workloads in this cluster run {name} (catalog id `{id}`, usual images: {images}). Rigel couldn\u{2019}t match them, so they may use a mirror, a fork, or separate images for each part of the app.\n\n\
         Look at every Deployment, StatefulSet and DaemonSet in all namespaces: images, labels, environment variable names, ports, and which Services and Ingresses point at them. Only read; change nothing.\n\n\
         Then list each workload you think is part of {name} with a short reason and how sure you are. Leave out databases, caches and other shared services. For each match, add one action button of kind `linkCatalogApp` with `resourceKind` (deployment, statefulset or daemonset), `name`, `namespace`, `appId` set to `{id}`, and `container` when the workload has more than one, so I can confirm which ones to link. If nothing matches, say so.",
        name = app.name,
        id = app.id,
        images = app.match_images.join(", "),
    )
}

/// Delete the finished Job, apply it again with the new tag, and wait for it.
fn job_rerun_actions(live: &serde_json::Value, repos: &[String], tag: &str) -> Option<Vec<Action>> {
    let job = crate::catalog_upgrade::rerun_job(live, repos, tag)?;
    let name = job["metadata"]["name"].as_str()?.to_string();
    let ns = job["metadata"]["namespace"].as_str()?.to_string();
    Some(vec![
        Action { label: Some(format!("Remove the finished {name} Job")), resource_kind: Some("job".into()), ..Action::named("ui:deleteIfPresent", &ns, &name) },
        Action {
            label: Some(format!("Run {name} with {tag}")),
            namespace: Some(ns.clone()),
            manifest: Some(serde_json::to_string_pretty(&job).ok()?),
            apply_source: Some(actions::CATALOG_UPDATE.into()),
            ..Action::new("applyManifest")
        },
        Action {
            label: Some(format!("Wait for {name} to finish")),
            args: Some(vec!["wait".into(), "--for=condition=complete".into(), format!("job/{name}"), "-n".into(), ns, "--timeout=15m".into()]),
            ..Action::new("command")
        },
    ])
}

/// The app's Jobs by component label (`app.kubernetes.io/component`), read
/// live. Blocking: call from a background task.
fn live_jobs(context: &str, ns: &str, instance: Option<&str>, components: &[String]) -> Vec<(String, serde_json::Value)> {
    let mut sel = format!("app.kubernetes.io/component in ({})", components.join(","));
    if let Some(i) = instance {
        sel.push_str(&format!(",app.kubernetes.io/instance={i}"));
    }
    let mut cmd = actions::command("kubectl");
    if !context.is_empty() {
        cmd.args(["--context", context]);
    }
    let Ok(out) = cmd.args(["get", "jobs", "-n", ns, "-l", &sel, "-o", "json"]).output() else { return vec![] };
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|j| j["metadata"]["ownerReferences"].as_array().is_none_or(|o| o.is_empty()))
        .filter_map(|j| Some((j["metadata"]["labels"]["app.kubernetes.io/component"].as_str()?.to_string(), j.clone())))
        .collect()
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_loads() {
        let c = catalog();
        assert!(c.len() >= 50, "catalog has {} apps", c.len());
        assert!(c.iter().all(|a| a.install.is_some()));
        assert!(c.iter().filter(|a| a.is_helm()).all(|a| helm_source(a).is_some()));
        assert!(c.iter().all(|a| CATEGORIES.iter().any(|(k, _)| *k == a.category)));
    }

    #[test]
    fn image_paths() {
        assert_eq!(image_repo_path("docker.io/vaultwarden/server:latest"), "docker.io/vaultwarden/server");
        assert_eq!(image_repo_path("ghcr.io/plausible/community-edition:v2.1.4"), "ghcr.io/plausible/community-edition");
        assert_eq!(image_repo_path("nextcloud:29-apache"), "nextcloud");
        assert_eq!(image_repo_path("localhost:5000/x/y@sha256:abc"), "localhost:5000/x/y");
        assert!(repo_paths_match("docker.io/library/nextcloud", "nextcloud"));
        assert!(repo_paths_match("docker.io/vaultwarden/server", "vaultwarden/server"));
        assert!(!repo_paths_match("docker.io/other/server", "vaultwarden/server"));
    }

    #[test]
    fn placeholders_scan_and_fill() {
        let y = "apiVersion: v1\nkind: Secret\nmetadata:\n  name: x\nstringData:\n  A: <FILL_ME_IN>\n  B: \"\"\n  C: set\n---\napiVersion: v1\nkind: ConfigMap\ndata:\n  D: \"\"\n";
        assert_eq!(scan_placeholders(y), vec!["A".to_string(), "B".to_string()]);
        let mut v = HashMap::new();
        v.insert("A".to_string(), "aa".to_string());
        v.insert("B".to_string(), "it's".to_string());
        let out = substitute_placeholders(y, &v);
        assert!(out.contains("  A: aa\n"));
        assert!(out.contains("  B: 'it''s'\n"));
        assert!(out.contains("  D: \"\"\n"), "ConfigMap values are not placeholders");
        assert!(scan_placeholders(&out).is_empty());
    }

    #[test]
    fn manifest_shape() {
        assert_eq!(validate_manifest_shape("apiVersion: v1\nkind: X\n---\n# c\n"), None);
        let e = validate_manifest_shape("apiVersion: v1\nkind: X\n---\nmetadata:\n  name: y\n").unwrap();
        assert!(e.starts_with("document 2 is missing top-level apiVersion and kind"), "{e}");
    }

    #[test]
    fn vars_and_secrets() {
        assert_eq!(substitute("{{instance}}-{{instance}} {{x}}", &[("instance", "a".into())]), "a-a {{x}}");
        let s = generate_secret(24, true);
        assert_eq!(s.len(), 24);
        assert!(s.chars().all(|c| c.is_ascii_hexdigit()));
        let vw = catalog().iter().find(|a| a.id == "vaultwarden").unwrap();
        let specs = resolve_secret_specs(vw, "");
        assert_eq!(specs[0].key, "ADMIN_TOKEN");
    }

    #[test]
    fn detection_prefers_annotation() {
        let apps = catalog();
        let wl = |name: &str, img: &str, bound: &str| Workload { kind: "deployment", namespace: "a".into(), name: name.into(), images: vec![img.into()], bound: bound.into() };
        let wls = vec![wl("pw", "docker.io/vaultwarden/server:1.36.0", ""), wl("custom", "registry.local/mirror/thing:1", "vaultwarden")];
        let inst = installed(apps, &wls, &[]);
        assert_eq!(inst.get("vaultwarden").cloned().flatten().unwrap().name, "custom");
        assert!(!inst.contains_key("sentry"));
    }

    #[test]
    fn pull_secret() {
        let y = "spec:\n  imagePullSecrets:\n    - name: {{imagePullSecret}}\n  containers:\n    - name: a\n";
        assert_eq!(apply_pull_secret(y, ""), "spec:\n  containers:\n    - name: a\n");
        assert!(apply_pull_secret(y, "regcred").contains("- name: regcred"));
        let keep = "spec:\n  imagePullSecrets:\n    - name: {{imagePullSecret}}\n    - name: other\n";
        assert_eq!(apply_pull_secret(keep, ""), "spec:\n  imagePullSecrets:\n    - name: other\n");
        for a in catalog() {
            let i = a.install.as_ref().unwrap();
            for t in i.manifest.iter().chain(i.values.iter()) {
                assert!(!apply_pull_secret(t, "").contains("imagePullSecret}}"), "{}", a.id);
            }
        }
    }

    #[test]
    fn resources_summary() {
        let r = summarize_resources("kind: Secret\n---\nkind: Service\n---\nkind: Service\n  kind: nested\n");
        assert_eq!(r, vec![("Secret".to_string(), 1), ("Service".to_string(), 2)]);
    }

    #[test]
    fn lockstep_moves_the_other_images_of_the_same_instance() {
        let wl = |name: &str, inst: &str, img: &str| Wl {
            kind: "deployment",
            name: name.into(),
            namespace: "media".into(),
            labels: serde_json::json!({"app.kubernetes.io/instance": inst}),
            annotations: serde_json::Value::Null,
            containers: vec![("main".into(), img.into())],
        };
        let wls = vec![
            wl("photos", "photos", "ghcr.io/immich-app/immich-server:v2.7.5"),
            wl("photos-ml", "photos", "ghcr.io/immich-app/immich-machine-learning:v2.7.5"),
            wl("other-ml", "other", "ghcr.io/immich-app/immich-machine-learning:v2.7.5"),
            wl("photos-redis", "photos", "redis:7-alpine"),
        ];
        let t = Target {
            app_id: "immich".into(),
            image: "ghcr.io/immich-app/immich-server:v2.7.5".into(),
            workload_name: "photos".into(),
            workload_kind: "deployment",
            namespace: "media".into(),
            container: "main".into(),
            running_digest: None,
            chart_label: None,
            via: Via::Image,
        };
        let u = catalog().iter().find(|a| a.id == "immich").and_then(|a| a.install.as_ref()?.upgrade.clone()).unwrap();
        let acts = companion_actions(&cu::companions(&t, &u.lockstep, &wls), "v2.8.0");
        assert_eq!(acts.len(), 1);
        assert_eq!(acts[0].name.as_deref(), Some("photos-ml"));
        assert_eq!(acts[0].image.as_deref(), Some("ghcr.io/immich-app/immich-machine-learning:v2.8.0"));
    }

    #[test]
    fn link_changes_become_actions() {
        let k = |n: &str| ("deployment", "tables".to_string(), n.to_string());
        let before = BTreeMap::from([(k("api"), None), (k("old"), None)]);
        let after = BTreeMap::from([(k("api"), None), (k("web"), Some("app".to_string()))]);
        let acts = link_actions("baserow", &before, &after);
        let seen: Vec<_> = acts.iter().map(|a| (a.kind.as_str(), a.name.as_deref().unwrap(), a.app_id.as_deref(), a.container.as_deref())).collect();
        assert_eq!(seen, [("linkCatalogApp", "web", Some("baserow"), Some("app")), ("unlinkCatalogApp", "old", None, None)]);
        assert!(link_actions("baserow", &before, &before).is_empty());
    }
}
