//! Helm page's "Browse charts" and "Install chart" tabs, and the install
//! confirm sheet: the port of BrowseChartsView, InstallChartView,
//! installPrefill, server/artifactHub.ts and installHelm (install.ts).
//! Like Electron, every install shows its exact helm commands before it runs.

use std::time::Duration;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FontWeight, MouseButton, Subscription, Window, div, prelude::*, px,
};
use serde_json::Value;

use crate::{
    actions::{self, RunResult, shell_quote},
    code_editor::CodeEditor,
    helm::{Release, dns1123},
    helm_repos::{self, Repo as HelmRepo, RepoChart},
    input::{InputEvent, TextInput},
    theme as t,
    ui::{self, icon, sans},
};

// ── chart sources and commands (packages/k8s/src/helm.ts) ─────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Repo { repo_name: String, repo_url: String, chart: String, version: Option<String> },
    Oci { reference: String, version: Option<String> },
    Local { path: String },
}

impl Source {
    fn chart_ref(&self) -> String {
        match self {
            Source::Repo { repo_name, chart, .. } => format!("{repo_name}/{chart}"),
            Source::Oci { reference, .. } => reference.clone(),
            Source::Local { path } => path.clone(),
        }
    }
    fn version(&self) -> Option<&str> {
        match self {
            Source::Repo { version, .. } | Source::Oci { version, .. } => version.as_deref().filter(|v| !v.is_empty()),
            Source::Local { .. } => None,
        }
    }
}

fn safe_arg(v: &str) -> bool {
    !v.is_empty() && !v.starts_with('-')
}

fn http_url(v: &str) -> bool {
    (v.starts_with("https://") || v.starts_with("http://")) && v.len() > "https://".len() && !v.contains(char::is_whitespace)
}

/// validateHelmInstall: every field that lands in a helm argv.
pub fn validate(src: &Source, release: &str, namespace: &str) -> Result<(), String> {
    if !dns1123(release) {
        return Err("release name must be a valid DNS-1123 name".into());
    }
    if !dns1123(namespace) {
        return Err("namespace must be a valid DNS-1123 name".into());
    }
    if let Some(v) = src.version() {
        if !safe_arg(v) {
            return Err("chart version is invalid".into());
        }
    }
    match src {
        Source::Repo { repo_name, repo_url, chart, .. } => {
            if !safe_arg(repo_name) {
                return Err("repo name is invalid".into());
            }
            if !safe_arg(chart) {
                return Err("chart name is invalid".into());
            }
            if !http_url(repo_url) {
                return Err("repo URL must be an http(s) URL".into());
            }
        }
        Source::Oci { reference, .. } => {
            if !reference.starts_with("oci://") {
                return Err("OCI ref must start with oci://".into());
            }
        }
        Source::Local { path } => {
            if !safe_arg(path) {
                return Err("chart path is invalid".into());
            }
        }
    }
    Ok(())
}

/// buildHelmInstallCommands (values-file form), each with the leading `helm`.
pub fn install_commands(src: &Source, release: &str, namespace: &str, values_file: &str, context: &str) -> Vec<Vec<String>> {
    let s = |x: &str| x.to_string();
    let mut upgrade = vec![s("helm"), s("upgrade"), s("--install")];
    if let Some(v) = src.version() {
        upgrade.extend([s("--version"), s(v)]);
    }
    upgrade.extend([s("-n"), s(namespace), s("--create-namespace"), s("-f"), s(values_file)]);
    if !context.is_empty() {
        upgrade.extend([s("--kube-context"), s(context)]);
    }
    upgrade.extend([s("--"), s(release), src.chart_ref()]);
    match src {
        Source::Repo { repo_name, repo_url, .. } => vec![
            vec![s("helm"), s("repo"), s("add"), s("--"), repo_name.clone(), repo_url.clone()],
            vec![s("helm"), s("repo"), s("update"), s("--"), repo_name.clone()],
            upgrade,
        ],
        _ => vec![upgrade],
    }
}

// ── Artifact Hub (server/src/artifactHub.ts) ──────────────────────────────

#[derive(Clone, Debug)]
pub struct Chart {
    pub name: String,
    pub display_name: String,
    pub version: String,
    pub description: String,
    pub repo_name: String,
    pub stars: i64,
    /// Artifact Hub's package id, for its values endpoint.
    pub package_id: String,
    pub official: bool,
    pub verified: bool,
    pub source: Source,
}

const BROWSE_LIMIT: usize = 24;

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

pub fn search_url(query: &str, official: bool, verified: bool, offset: usize) -> String {
    let q = query.trim();
    let sort = if q.is_empty() { "stars" } else { "relevance" };
    let mut url = format!("https://artifacthub.io/api/v1/packages/search?kind=0&facets=false&limit={BROWSE_LIMIT}&offset={offset}&sort={sort}");
    if !q.is_empty() {
        url.push_str(&format!("&ts_query_web={}", enc(q)));
    }
    if official {
        url.push_str("&official=true");
    }
    if verified {
        url.push_str("&verified_publisher=true");
    }
    url
}

pub fn parse_results(v: &Value) -> Vec<Chart> {
    let Some(pkgs) = v["packages"].as_array() else { return Vec::new() };
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    pkgs.iter()
        .filter_map(|p| {
            let name = p["name"].as_str()?.to_string();
            let url = p["repository"]["url"].as_str()?.to_string();
            let version = s(&p["version"]);
            let repo_name = p["repository"]["name"].as_str().unwrap_or("repo").to_string();
            let ver = (!version.is_empty()).then(|| version.clone());
            let source = if url.starts_with("oci://") {
                Source::Oci { reference: format!("{}/{name}", url.trim_end_matches('/')), version: ver }
            } else {
                Source::Repo { repo_name: repo_name.clone(), repo_url: url, chart: name.clone(), version: ver }
            };
            Some(Chart {
                display_name: p["display_name"].as_str().map(str::to_string).unwrap_or_else(|| name.clone()),
                name,
                version,
                description: s(&p["description"]),
                repo_name,
                stars: p["stars"].as_i64().unwrap_or(0),
                package_id: s(&p["package_id"]),
                official: p["official"].as_bool().unwrap_or(false) || p["repository"]["official"].as_bool().unwrap_or(false),
                verified: p["repository"]["verified_publisher"].as_bool().unwrap_or(false),
                source,
            })
        })
        .collect()
}

/// GET the search page with curl (no HTTP client in the app); returns (charts, total).
fn fetch(url: &str) -> Result<(Vec<Chart>, usize), String> {
    let out = std::process::Command::new(actions::find_program("curl"))
        .args(["-sS", "--max-time", "20", "-D", "-", "-H", "Accept: application/json", "-A", "rigel", url])
        .output()
        .map_err(|e| format!("could not start curl: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", &text));
    if !head.lines().next().is_some_and(|l| l.contains(" 200")) {
        return Err("Artifact Hub answered with an error".into());
    }
    let total = head
        .lines()
        .find_map(|l| l.to_ascii_lowercase().strip_prefix("pagination-total-count:").map(|v| v.trim().parse().unwrap_or(0)))
        .unwrap_or(0);
    let v: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    Ok((parse_results(&v), total))
}

/// A YAML values file, not an HTML page (a wrong Artifact Hub route serves its SPA).
fn looks_like_values(body: &str) -> bool {
    let t = body.trim_start();
    !t.is_empty() && !t.starts_with('<') && !t.to_ascii_lowercase().contains("<!doctype html")
}

/// GET a text body (Artifact Hub's values endpoint).
fn curl_text(url: &str) -> RunResult {
    match std::process::Command::new(actions::find_program("curl")).args(["-sSf", "--max-time", "20", "-A", "rigel", url]).output() {
        Ok(o) => RunResult { ok: o.status.success(), output: String::from_utf8_lossy(if o.status.success() { &o.stdout } else { &o.stderr }).to_string() },
        Err(e) => RunResult { ok: false, output: e.to_string() },
    }
}

/// Run argv, killing it after `limit`.
fn execute_timeout(argv: &[String], limit: Duration) -> RunResult {
    use std::process::{Command, Stdio};
    let mut child = match Command::new(actions::find_program(&argv[0])).args(&argv[1..]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => return RunResult { ok: false, output: format!("{}: {e}", argv[0]) },
    };
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let (mut o, mut e) = (String::new(), String::new());
        let t = std::thread::spawn(move || {
            let _ = err.read_to_string(&mut e);
            e
        });
        let _ = out.read_to_string(&mut o);
        (o, t.join().unwrap_or_default())
    });
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let (o, e) = reader.join().unwrap_or_default();
                return RunResult { ok: status.success(), output: if status.success() { o } else { format!("{o}{e}").trim().to_string() } };
            }
            Ok(None) if start.elapsed() >= limit => {
                let _ = child.kill();
                let _ = child.wait();
                return RunResult { ok: false, output: format!("helm didn't answer in {}s (the chart repo's index may be huge or unreachable)", limit.as_secs()) };
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return RunResult { ok: false, output: e.to_string() },
        }
    }
}

// ── the view ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Releases,
    Browse,
    Install,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Repo,
    Oci,
    Local,
}

/// Where the chart catalog lists charts from.
#[derive(Clone, Copy, PartialEq)]
enum CatalogSource {
    /// The repositories configured on this computer (`helm repo add`).
    Repos,
    ArtifactHub,
}

enum Repos {
    NotLoaded,
    Loading,
    Loaded(Vec<HelmRepo>),
}

enum Browse {
    Loading,
    Failed,
    /// `fetched` counts rows Artifact Hub returned (before de-duplication), for paging.
    Loaded { items: Vec<Chart>, total: usize, more: bool, fetched: usize },
}

pub enum SheetState {
    Ready,
    Running,
    Done(RunResult),
}

pub struct Sheet {
    pub release: String,
    namespace: String,
    source: Source,
    values: String,
    values_file: String,
    context: String,
    demo: bool,
    pub state: SheetState,
}

impl Sheet {
    fn commands(&self) -> Vec<Vec<String>> {
        install_commands(&self.source, &self.release, &self.namespace, &self.values_file, &self.context)
    }
}

/// The app handles every page's events in one place (`app/pages.rs`).
pub type HelmEvent = crate::app::PageEvent;

pub struct HelmTools {
    pub tab: Tab,
    query: Entity<TextInput>,
    official: bool,
    verified: bool,
    browse: Browse,
    browse_gen: u64,
    mode: Mode,
    repo_name: Entity<TextInput>,
    repo_url: Entity<TextInput>,
    chart: Entity<TextInput>,
    version: Entity<TextInput>,
    oci_ref: Entity<TextInput>,
    local_path: Entity<TextInput>,
    release: Entity<TextInput>,
    namespace: Entity<TextInput>,
    values: CodeEditor,
    defaults_note: Option<String>,
    /// The Artifact Hub package (package id, name, version) the form was filled from, for its values endpoint.
    hub_pick: Option<(String, String, String)>,
    form_error: Option<String>,
    pub sheet: Option<Sheet>,
    source_kind: CatalogSource,
    repos: Repos,
    /// The repository picked in the catalog's list; None = all of them.
    repo_filter: Option<String>,
    /// The repository being updated ("" = all), while `helm repo update` runs.
    repo_busy: Option<String>,
    /// The last repo command's outcome: (ok, message).
    repo_note: Option<(bool, String)>,
    add_open: bool,
    add_name: Entity<TextInput>,
    add_url: Entity<TextInput>,
    demo: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<HelmEvent> for HelmTools {}

impl HelmTools {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |cx: &mut Context<Self>, ph: &str| cx.new(|cx| TextInput::new(ph.to_string(), cx));
        let query = field(cx, "Search charts…");
        let values = CodeEditor::yaml("# values\n", window, cx);
        let namespace = field(cx, "default");
        namespace.update(cx, |i, cx| i.set_text("default", cx));
        let subs = vec![cx.subscribe(&query, |this: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Changed) {
                if this.source_kind == CatalogSource::ArtifactHub {
                    this.debounce_search(cx);
                } else {
                    cx.notify();
                }
            }
        })];
        Self {
            tab: Tab::Releases,
            query,
            official: false,
            verified: false,
            browse: Browse::Loading,
            browse_gen: 0,
            mode: Mode::Repo,
            repo_name: field(cx, "bitnami"),
            repo_url: field(cx, "https://charts.bitnami.com/bitnami"),
            chart: field(cx, "redis"),
            version: field(cx, "latest"),
            oci_ref: field(cx, "oci://registry-1.docker.io/bitnamicharts/redis"),
            local_path: field(cx, "/path/to/chart.tgz"),
            release: field(cx, "my-release"),
            namespace,
            values,
            defaults_note: None,
            hub_pick: None,
            form_error: None,
            sheet: None,
            source_kind: CatalogSource::Repos,
            repos: Repos::NotLoaded,
            repo_filter: None,
            repo_busy: None,
            repo_note: None,
            add_open: false,
            add_name: field(cx, "jetstack"),
            add_url: field(cx, "https://charts.jetstack.io"),
            demo: false,
            _subs: subs,
        }
    }

    pub fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    fn text(&self, e: &Entity<TextInput>, cx: &Context<Self>) -> String {
        e.read(cx).text().trim().to_string()
    }

    fn set(e: &Entity<TextInput>, v: &str, cx: &mut Context<Self>) {
        e.update(cx, |i, cx| i.set_text(v.to_string(), cx));
    }

    /// The drawer's Upgrade: seed the form from a release (Electron prefills
    /// the name, namespace and chart).
    pub fn prefill_release(&mut self, r: &Release, cx: &mut Context<Self>) {
        self.mode = Mode::Repo;
        Self::set(&self.release, &r.name, cx);
        Self::set(&self.namespace, &r.namespace, cx);
        Self::set(&self.chart, &r.chart_name, cx);
        self.tab = Tab::Install;
        cx.notify();
    }

    /// chartPrefillToFields: a chart picked in Browse.
    fn prefill_chart(&mut self, c: &Chart, cx: &mut Context<Self>) {
        for e in [&self.repo_name, &self.repo_url, &self.chart, &self.oci_ref, &self.local_path] {
            Self::set(e, "", cx);
        }
        match &c.source {
            Source::Repo { repo_name, repo_url, chart, .. } => {
                self.mode = Mode::Repo;
                Self::set(&self.repo_name, repo_name, cx);
                Self::set(&self.repo_url, repo_url, cx);
                Self::set(&self.chart, chart, cx);
            }
            Source::Oci { reference, .. } => {
                self.mode = Mode::Oci;
                Self::set(&self.oci_ref, reference, cx);
            }
            Source::Local { path } => {
                self.mode = Mode::Local;
                Self::set(&self.local_path, path, cx);
            }
        }
        Self::set(&self.version, &c.version, cx);
        self.hub_pick = (!c.package_id.is_empty()).then(|| (c.package_id.clone(), c.name.clone(), c.version.clone()));
        if self.text(&self.release, cx).is_empty() {
            Self::set(&self.release, &c.name, cx);
        }
        self.defaults_note = None;
        self.tab = Tab::Install;
        cx.notify();
    }

    fn source(&self, cx: &Context<Self>) -> Option<Source> {
        let version = Some(self.text(&self.version, cx)).filter(|v| !v.is_empty());
        match self.mode {
            Mode::Repo => {
                let (n, u, c) = (self.text(&self.repo_name, cx), self.text(&self.repo_url, cx), self.text(&self.chart, cx));
                (!n.is_empty() && !u.is_empty() && !c.is_empty()).then_some(Source::Repo { repo_name: n, repo_url: u, chart: c, version })
            }
            Mode::Oci => Some(self.text(&self.oci_ref, cx)).filter(|r| !r.is_empty()).map(|reference| Source::Oci { reference, version }),
            Mode::Local => Some(self.text(&self.local_path, cx)).filter(|p| !p.is_empty()).map(|path| Source::Local { path }),
        }
    }

    fn debounce_search(&mut self, cx: &mut Context<Self>) {
        self.browse_gen += 1;
        let generation = self.browse_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                if this.browse_gen == generation {
                    this.search(false, cx);
                }
            });
        })
        .detach();
    }

    /// Load the first page, or the next one with `more`.
    fn search(&mut self, more: bool, cx: &mut Context<Self>) {
        self.browse_gen += 1;
        let generation = self.browse_gen;
        let offset = match (&self.browse, more) {
            (Browse::Loaded { fetched, .. }, true) => *fetched,
            _ => {
                self.browse = Browse::Loading;
                0
            }
        };
        let url = search_url(&self.query.read(cx).text().to_string(), self.official, self.verified, offset);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx.background_spawn(async move { fetch(&url) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.browse_gen != generation {
                    return;
                }
                this.browse = match (res, std::mem::replace(&mut this.browse, Browse::Loading)) {
                    (Err(_), Browse::Loaded { items, total, fetched, .. }) if more => Browse::Loaded { items, total, more: true, fetched },
                    (Err(_), _) => Browse::Failed,
                    (Ok((new, total)), prev) => {
                        let (mut items, mut fetched) = match prev {
                            Browse::Loaded { items, fetched, .. } if more => (items, fetched),
                            _ => (Vec::new(), 0),
                        };
                        let got = new.len();
                        fetched += got;
                        // Artifact Hub can repeat a chart across repos and pages.
                        for c in new {
                            if !items.iter().any(|x| x.repo_name == c.repo_name && x.name == c.name && x.version == c.version) {
                                items.push(c);
                            }
                        }
                        let more = got > 0 && fetched < total;
                        Browse::Loaded { items, total, more, fetched }
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// "Load defaults": `helm show values` for the chart, into the editor.
    fn load_defaults(&mut self, cx: &mut Context<Self>) {
        let version = self.text(&self.version, cx);
        let mut argv = vec!["helm".to_string(), "show".into(), "values".into()];
        let reference = match self.mode {
            Mode::Repo => {
                let url = self.text(&self.repo_url, cx);
                if !http_url(&url) {
                    self.defaults_note = Some("Set an http(s) repo URL first.".into());
                    cx.notify();
                    return;
                }
                argv.extend(["--repo".into(), url]);
                self.text(&self.chart, cx)
            }
            Mode::Oci => self.text(&self.oci_ref, cx),
            Mode::Local => return,
        };
        if !safe_arg(&reference) || (!version.is_empty() && !safe_arg(&version)) {
            self.defaults_note = Some("The chart or version is invalid.".into());
            cx.notify();
            return;
        }
        if !version.is_empty() {
            argv.extend(["--version".into(), version]);
        }
        argv.extend(["--".into(), reference]);
        // A chart picked in Browse: Artifact Hub serves its default values directly,
        // which is much faster than helm downloading a large repo index.
        let hub_url = self.hub_pick.as_ref().and_then(|(id, name, ver)| {
            let (chart, v) = (self.text(&self.chart, cx), self.text(&self.version, cx));
            (self.mode == Mode::Repo && chart == *name && (v.is_empty() || v == *ver))
                .then(|| format!("https://artifacthub.io/api/v1/packages/{}/{}/values", enc(id), enc(ver)))
        });
        self.defaults_note = Some("Loading defaults…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            // `helm show values` can stall on a huge repo index (charts.bitnami.com):
            // give up after 30s with an error instead of spinning forever.
            let r = cx
                .background_spawn(async move {
                    if let Some(url) = &hub_url {
                        let r = curl_text(url);
                        if r.ok && looks_like_values(&r.output) {
                            return r;
                        }
                    }
                    execute_timeout(&argv, Duration::from_secs(30))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if r.ok {
                    this.values.set_text(r.output, cx);
                    this.defaults_note = None;
                } else {
                    this.defaults_note = Some(format!("Couldn't load defaults: {}", r.output.lines().last().unwrap_or("")));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Install: validate, then show the exact commands in the sheet.
    pub fn open_sheet(&mut self, context: String, demo: bool, cx: &mut Context<Self>) {
        let Some(source) = self.source(cx) else { return };
        let (release, namespace) = (self.text(&self.release, cx), self.text(&self.namespace, cx));
        if let Err(e) = validate(&source, &release, &namespace) {
            self.form_error = Some(e);
            cx.notify();
            return;
        }
        self.form_error = None;
        let dir = std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into());
        let values_file = format!("{}/rigel-values-{release}-{}-{}.yaml", dir.trim_end_matches('/'), std::process::id(), rand::random::<u32>() % 1_000_000);
        self.sheet = Some(Sheet {
            release,
            namespace,
            source,
            values: self.values.text(cx),
            values_file,
            context,
            demo,
            state: SheetState::Ready,
        });
        cx.notify();
    }

    pub fn close_sheet(&mut self, cx: &mut Context<Self>) {
        if self.sheet.as_ref().is_some_and(|s| matches!(s.state, SheetState::Running)) {
            return;
        }
        self.sheet = None;
        cx.notify();
    }

    /// installHelm: write the values file, run each command in order (repo
    /// add may already exist), stop at the first failure, remove the file.
    fn run(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.sheet.as_mut() else { return };
        if s.demo || !matches!(s.state, SheetState::Ready) {
            return;
        }
        s.state = SheetState::Running;
        let cmds = s.commands();
        let (values, file) = (s.values.clone(), s.values_file.clone());
        let summary = format!("helm upgrade --install {} ({})", s.release, s.source.chart_ref());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    if let Err(e) = std::fs::write(&file, values) {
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
                cx.emit(HelmEvent::Finished(summary, r.ok, r.output.clone()));
                if let Some(s) = this.sheet.as_mut() {
                    s.state = SheetState::Done(r);
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── local repositories ────────────────────────────────────────────────

    /// Read the configured repositories and their cached indexes, off the UI thread.
    fn load_repos(&mut self, cx: &mut Context<Self>) {
        if matches!(self.repos, Repos::Loading) {
            return;
        }
        let first = matches!(self.repos, Repos::NotLoaded);
        if first {
            self.repos = Repos::Loading;
        }
        let demo = self.demo;
        cx.spawn(async move |this, cx| {
            let repos = cx.background_spawn(async move { if demo { helm_repos::demo() } else { helm_repos::load() } }).await;
            let _ = this.update(cx, |this, cx| {
                if this.repo_filter.as_ref().is_some_and(|f| !repos.iter().any(|r| &r.name == f)) {
                    this.repo_filter = None;
                }
                this.repos = Repos::Loaded(repos);
                cx.notify();
            });
        })
        .detach();
    }

    /// Run a `helm repo …` command, then re-read the repositories.
    fn run_repo_cmd(&mut self, argv: Vec<String>, busy: String, done: String, cx: &mut Context<Self>) {
        if self.repo_busy.is_some() {
            return;
        }
        self.repo_note = None;
        if self.demo {
            self.repo_note = Some((true, format!("Demo cluster: would run `{}`", shell_quote(&argv))));
            cx.notify();
            return;
        }
        self.repo_busy = Some(busy);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { execute_timeout(&argv, Duration::from_secs(120)) }).await;
            let _ = this.update(cx, |this, cx| {
                this.repo_busy = None;
                this.repo_note = Some(if r.ok {
                    (true, done)
                } else {
                    (false, r.output.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("helm failed").trim().to_string())
                });
                if r.ok {
                    this.add_open = false;
                }
                this.load_repos(cx);
            });
        })
        .detach();
    }

    fn update_repo(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let done = match &name {
            Some(n) => format!("Updated {n}."),
            None => "Updated every repository.".into(),
        };
        self.run_repo_cmd(helm_repos::update_argv(name.as_deref()), name.unwrap_or_default(), done, cx);
    }

    fn add_repo(&mut self, cx: &mut Context<Self>) {
        let (name, url) = (self.text(&self.add_name, cx).trim().to_string(), self.text(&self.add_url, cx).trim().to_string());
        match helm_repos::add_argv(&name, &url) {
            Err(e) => {
                self.repo_note = Some((false, e));
                cx.notify();
            }
            Ok(add) => {
                // `helm repo add` downloads the index too, so its charts list straight away.
                self.run_repo_cmd(add, "+".into(), format!("Added {name}."), cx);
                self.repo_filter = Some(name);
            }
        }
    }

    /// A chart from a local repository: fill the install form with it.
    fn pick_repo_chart(&mut self, repo: &HelmRepo, c: &RepoChart, cx: &mut Context<Self>) {
        let chart = Chart {
            name: c.name.clone(),
            display_name: c.name.clone(),
            version: c.version.clone(),
            description: c.description.clone(),
            repo_name: repo.name.clone(),
            stars: 0,
            package_id: String::new(),
            official: false,
            verified: false,
            source: Source::Repo { repo_name: repo.name.clone(), repo_url: repo.url.clone(), chart: c.name.clone(), version: Some(c.version.clone()) },
        };
        self.prefill_chart(&chart, cx);
    }

    // ── rendering ──────────────────────────────────────────────────────────

    pub fn render_tab(&mut self, context: String, demo: bool, cx: &mut Context<Self>) -> AnyElement {
        if self.demo != demo {
            self.demo = demo;
            self.repos = Repos::NotLoaded;
        }
        match self.tab {
            Tab::Browse => self.render_browse(cx),
            _ => self.render_install(context, demo, cx),
        }
    }


    fn toggle(id: &'static str, ic: &'static str, label: &'static str, active: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(32.))
            .px(px(10.))
            .rounded(px(6.))
            .border_1()
            .border_color(t::border_strong())
            .bg(if active { t::white_a(0x1a) } else { t::transparent() })
            .cursor_pointer()
            .child(icon(ic, 13., if active { t::fg() } else { t::fg2() }))
            .child(sans(12.).text_color(if active { t::fg() } else { t::fg2() }).child(label))
    }

    fn source_tab(id: &'static str, ic: &'static str, label: &'static str, active: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .px(px(10.))
            .rounded(px(4.8))
            .cursor_pointer()
            .when(active, |d| d.bg(t::elevated()))
            .child(icon(ic, 13., if active { t::fg() } else { t::fg2() }))
            .child(sans(12.).text_color(if active { t::fg() } else { t::fg2() }).child(label))
    }

    fn set_source(&mut self, src: CatalogSource, cx: &mut Context<Self>) {
        self.source_kind = src;
        if src == CatalogSource::ArtifactHub && self.browse_gen == 0 {
            self.search(false, cx);
        }
        cx.notify();
    }

    fn render_browse(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let src = self.source_kind;
        if src == CatalogSource::Repos && matches!(self.repos, Repos::NotLoaded) {
            self.load_repos(cx);
        }
        let switch = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border())
            .child(
                Self::source_tab("hc-repos", "database", "My repositories", src == CatalogSource::Repos)
                    .on_click(cx.listener(|this, _, _, cx| this.set_source(CatalogSource::Repos, cx))),
            )
            .child(
                Self::source_tab("hc-hub", "globe", "Artifact Hub", src == CatalogSource::ArtifactHub)
                    .on_click(cx.listener(|this, _, _, cx| this.set_source(CatalogSource::ArtifactHub, cx))),
            );
        let mut controls = div().flex().items_center().gap(px(8.)).child(switch).child(crate::ui::input_box(&self.query, false, cx).flex_1().min_w(px(220.)));
        controls = match src {
            CatalogSource::ArtifactHub => controls
                .child(Self::toggle("hb-official", "circle-check", "Official", self.official).on_click(cx.listener(|this, _, _, cx| {
                    this.official = !this.official;
                    this.search(false, cx);
                })))
                .child(Self::toggle("hb-verified", "shield-check", "Verified", self.verified).on_click(cx.listener(|this, _, _, cx| {
                    this.verified = !this.verified;
                    this.search(false, cx);
                }))),
            CatalogSource::Repos => {
                let busy_all = self.repo_busy.as_deref() == Some("");
                controls
                    .child(
                        ui::button("hc-update-all", Some(if busy_all { "loader-circle" } else { "refresh-cw" }), if busy_all { "Updating…" } else { "Update all" })
                            .on_click(cx.listener(|this, _, _, cx| this.update_repo(None, cx))),
                    )
                    .child(ui::button("hc-add", Some("plus"), "Add repository").on_click(cx.listener(|this, _, _, cx| {
                        this.add_open = !this.add_open;
                        this.repo_note = None;
                        cx.notify();
                    })))
            }
        };
        let body = match src {
            CatalogSource::ArtifactHub => self.render_hub_results(cx),
            CatalogSource::Repos => self.render_repo_catalog(cx),
        };
        div()
            .id("helm-browse")
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(20.))
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(controls)
            .when(src == CatalogSource::Repos && self.add_open, |d| d.child(self.render_add_form(cx)))
            .when_some(self.repo_note.clone().filter(|_| src == CatalogSource::Repos), |d, (ok, msg)| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(icon(if ok { "circle-check" } else { "circle-alert" }, 13., if ok { t::ok() } else { t::bad() }))
                        .child(sans(12.).text_color(if ok { t::fg2() } else { t::bad() }).child(msg)),
                )
            })
            .child(body)
            .into_any_element()
    }

    fn render_add_form(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.repo_busy.as_deref() == Some("+");
        let (name, url) = (self.text(&self.add_name, cx), self.text(&self.add_url, cx));
        let cmd = format!("helm repo add -- {} {}", if name.is_empty() { "<name>" } else { &name }, if url.is_empty() { "<url>" } else { &url });
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(12.))
            .rounded(px(8.))
            .bg(t::surface())
            .border_1()
            .border_color(t::border())
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(Self::field("Name", &self.add_name, cx).flex_none().w(px(200.)))
                    .child(Self::field("Repository URL", &self.add_url, cx))
                    .child(
                        ui::primary_button("hc-add-run", Some(if busy { "loader-circle" } else { "plus" }), if busy { "Adding…" } else { "Add" })
                            .on_click(cx.listener(|this, _, _, cx| this.add_repo(cx))),
                    )
                    .child(ui::button("hc-add-cancel", None, "Cancel").on_click(cx.listener(|this, _, _, cx| {
                        this.add_open = false;
                        cx.notify();
                    }))),
            )
            .child(div().flex().items_center().gap(px(6.)).child(icon("terminal", 12., t::faint())).child(crate::ui::mono(11.).text_color(t::fg2()).child(cmd)))
            .into_any_element()
    }

    fn render_repo_catalog(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let note = |s: &'static str| sans(12.).text_color(t::fg2()).child(s).into_any_element();
        let repos = match &self.repos {
            Repos::NotLoaded | Repos::Loading => return note("Reading your Helm repositories…"),
            Repos::Loaded(r) => r.clone(),
        };
        if repos.is_empty() {
            return div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.))
                .py(px(48.))
                .child(icon("database", 28., t::fg2()))
                .child(sans(14.).font_weight(FontWeight::SEMIBOLD).child("No Helm repositories on this computer yet"))
                .child(sans(12.).text_color(t::fg2()).child("Add one to browse its charts here, or search public charts on Artifact Hub."))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(ui::primary_button("hc-empty-add", Some("plus"), "Add repository").on_click(cx.listener(|this, _, _, cx| {
                            this.add_open = true;
                            cx.notify();
                        })))
                        .child(
                            ui::button("hc-empty-hub", Some("globe"), "Browse Artifact Hub")
                                .on_click(cx.listener(|this, _, _, cx| this.set_source(CatalogSource::ArtifactHub, cx))),
                        ),
                )
                .into_any_element();
        }
        let q = self.query.read(cx).text().to_string().trim().to_lowercase();
        let matches = |c: &RepoChart| q.is_empty() || c.name.to_lowercase().contains(&q) || c.description.to_lowercase().contains(&q);
        let total: usize = repos.iter().map(|r| r.charts.len()).sum();

        // Repository list.
        let filter = self.repo_filter.clone();
        let item = |id: gpui::ElementId, active: bool| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(active, |d| d.bg(t::selected()))
                .when(!active, |d| d.hover(|s| s.bg(t::hover())))
        };
        let mut list = div().flex().flex_col().flex_none().w(px(260.)).gap(px(2.)).child(
            item("hc-all".into(), filter.is_none())
                .child(icon("layers", 14., t::fg2()))
                .child(sans(12.5).flex_1().font_weight(FontWeight::SEMIBOLD).child("All repositories"))
                .child(sans(11.).text_color(t::fg2()).child(total.to_string()))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.repo_filter = None;
                    cx.notify();
                })),
        );
        for (i, r) in repos.iter().enumerate() {
            let busy = self.repo_busy.as_deref() == Some(r.name.as_str()) || self.repo_busy.as_deref() == Some("");
            let sub = match (&r.error, r.updated) {
                (Some(_), _) => "Not updated yet".to_string(),
                (None, t) => format!("{} charts · updated {}", r.charts.len(), ui::ago(t)),
            };
            let (pick, upd) = (r.name.clone(), r.name.clone());
            list = list.child(
                item(("hc-repo", i).into(), filter.as_deref() == Some(r.name.as_str()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(sans(12.5).font_weight(FontWeight::SEMIBOLD).truncate().child(r.name.clone()))
                            .child(sans(11.).text_color(t::fg2()).truncate().child(r.url.clone()))
                            .child(sans(11.).text_color(if r.error.is_some() { t::warn() } else { t::fg2() }).child(sub)),
                    )
                    .child(
                        div()
                            .id(("hc-repo-upd", i))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(26.))
                            .rounded(px(5.))
                            .hover(|s| s.bg(t::white_a(0x14)))
                            .child(icon(if busy { "loader-circle" } else { "refresh-cw" }, 13., t::fg2()))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.update_repo(Some(upd.clone()), cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.repo_filter = Some(pick.clone());
                        cx.notify();
                    })),
            );
        }

        // Charts, grouped by repository.
        let mut charts = div().flex().flex_col().flex_1().min_w_0().gap(px(16.));
        let mut shown = 0usize;
        const CAP: usize = 400;
        for r in repos.iter().filter(|r| filter.as_ref().is_none_or(|f| f == &r.name)) {
            let hits: Vec<&RepoChart> = r.charts.iter().filter(|c| matches(c)).collect();
            if let Some(err) = &r.error {
                if filter.is_some() {
                    charts = charts.child(
                        div()
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap(px(8.))
                            .child(sans(12.).text_color(t::fg2()).child(err.clone()))
                            .child({
                                let n = r.name.clone();
                                ui::button("hc-err-upd", Some("refresh-cw"), format!("Update {}", r.name))
                                    .on_click(cx.listener(move |this, _, _, cx| this.update_repo(Some(n.clone()), cx)))
                            }),
                    );
                }
                continue;
            }
            if hits.is_empty() || shown >= CAP {
                continue;
            }
            let mut grid = div().grid().grid_cols(3).gap(px(8.));
            for c in hits.iter().take(CAP - shown) {
                shown += 1;
                let (repo, chart) = (r.clone(), (*c).clone());
                grid = grid.child(
                    div()
                        .id(gpui::ElementId::Name(format!("hc-{}-{}", r.name, c.name).into()))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .min_w_0()
                        .p(px(12.))
                        .rounded(px(8.4))
                        .border_1()
                        .border_color(t::border_strong())
                        .cursor_pointer()
                        .hover(|s| s.bg(t::white_a(0x0a)))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(icon("package", 18., t::fg2()))
                                .child(sans(13.).font_weight(FontWeight::SEMIBOLD).truncate().flex_1().child(c.name.clone()))
                                .child(crate::ui::mono(11.).text_color(t::fg2()).flex_none().child(c.version.clone())),
                        )
                        .when(!c.app_version.is_empty(), |d| d.child(sans(11.).text_color(t::fg2()).child(format!("App {}", c.app_version))))
                        .child(sans(11.).text_color(t::fg2()).line_height(px(16.)).max_h(px(32.)).overflow_hidden().child(c.description.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| this.pick_repo_chart(&repo, &chart, cx))),
                );
            }
            charts = charts.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .when(filter.is_none(), |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(t::fg2()).child(r.name.clone()))
                                .child(sans(11.).text_color(t::faint()).child(hits.len().to_string())),
                        )
                    })
                    .child(grid),
            );
        }
        if shown == 0 && (filter.is_none() || repos.iter().any(|r| Some(&r.name) == filter.as_ref() && r.error.is_none())) {
            charts = charts.child(note("No charts match your search."));
        } else if shown >= CAP {
            charts = charts.child(sans(11.).text_color(t::fg2()).child(format!("Showing the first {CAP}. Search or pick a repository to narrow it.")));
        }
        div().flex().items_start().gap(px(16.)).child(list).child(charts).into_any_element()
    }

    fn render_hub_results(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let note = |s: &'static str| sans(12.).text_color(t::fg2()).child(s).into_any_element();
        let results = match &self.browse {
            Browse::Loading => note("Loading charts…"),
            Browse::Failed => note("Couldn't reach Artifact Hub."),
            Browse::Loaded { items, .. } if items.is_empty() => note("No charts found."),
            Browse::Loaded { items, total, more, .. } => {
                let mut grid = div().flex().flex_wrap().gap(px(8.));
                for (i, c) in items.iter().enumerate() {
                    let chart = c.clone();
                    grid = grid.child(
                        div()
                            .id(("chart", i))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .w(px(300.))
                            .flex_grow(1.)
                            .p(px(12.))
                            .rounded(px(8.4))
                            .border_1()
                            .border_color(t::border_strong())
                            .cursor_pointer()
                            .hover(|s| s.bg(t::white_a(0x0a)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(icon("package", 20., t::fg2()))
                                    .child(sans(13.).font_weight(FontWeight::SEMIBOLD).truncate().child(c.display_name.clone()))
                                    .when(c.official, |d| d.child(icon("circle-check", 13., t::accent())))
                                    .when(c.verified && !c.official, |d| d.child(icon("shield-check", 13., t::ok()))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(sans(11.).text_color(t::fg2()).truncate().flex_1().child(format!("{} · {}", c.repo_name, c.version)))
                                    .child(sans(11.).text_color(t::fg2()).flex_none().child(format!("★ {}", c.stars))),
                            )
                            .child(sans(11.).text_color(t::fg2()).line_height(px(16.)).max_h(px(32.)).overflow_hidden().child(c.description.clone()))
                            .on_click(cx.listener(move |this, _, _, cx| this.prefill_chart(&chart, cx))),
                    );
                }
                let more = *more;
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(grid)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(sans(11.).text_color(t::fg2()).child(format!(
                                "Showing {}{}",
                                items.len(),
                                if *total > 0 { format!(" of {total}") } else { String::new() }
                            )))
                            .when(more, |d| {
                                d.child(ui::button("hb-more", None, "Load more").on_click(cx.listener(|this, _, _, cx| this.search(true, cx))))
                            }),
                    )
                    .into_any_element()
            }
        };
        results
    }

    fn field(label: &'static str, e: &Entity<TextInput>, cx: &gpui::App) -> gpui::Div {
        div().flex().flex_col().gap(px(5.)).flex_1().min_w(px(0.)).child(sans(11.).text_color(t::fg2()).child(label)).child(crate::ui::input_box(e, false, cx))
    }

    fn render_install(&mut self, context: String, demo: bool, cx: &mut Context<Self>) -> AnyElement {
        let mode_btn = |id: &'static str, label: &'static str, m: Mode, cur: Mode| {
            div()
                .id(id)
                .px(px(10.))
                .h(px(30.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .bg(if m == cur { t::white_a(0x14) } else { t::transparent() })
                .child(sans(13.).text_color(if m == cur { t::fg() } else { t::fg2() }).child(label))
        };
        let cur = self.mode;
        let modes = div()
            .flex()
            .gap(px(6.))
            .child(mode_btn("hm-repo", "Repo + chart", Mode::Repo, cur).on_click(cx.listener(|this, _, _, cx| {
                this.mode = Mode::Repo;
                cx.notify();
            })))
            .child(mode_btn("hm-oci", "OCI ref", Mode::Oci, cur).on_click(cx.listener(|this, _, _, cx| {
                this.mode = Mode::Oci;
                cx.notify();
            })))
            .child(mode_btn("hm-local", "Local file", Mode::Local, cur).on_click(cx.listener(|this, _, _, cx| {
                this.mode = Mode::Local;
                cx.notify();
            })));
        let row = || div().flex().gap(px(8.));
        let source_fields = match self.mode {
            Mode::Repo => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(row().child(Self::field("Repo name", &self.repo_name, cx)).child(Self::field("Repo URL", &self.repo_url, cx)))
                .child(row().child(Self::field("Chart", &self.chart, cx)).child(Self::field("Version (optional)", &self.version, cx))),
            Mode::Oci => row().child(Self::field("OCI ref (oci://…)", &self.oci_ref, cx)).child(Self::field("Version (optional)", &self.version, cx)),
            Mode::Local => row().child(Self::field("Chart path (.tgz or folder)", &self.local_path, cx)),
        };
        let has_source = self.source(cx).is_some();
        let ready = has_source && !self.text(&self.release, cx).is_empty() && !self.text(&self.namespace, cx).is_empty();
        let values_head = div()
            .flex()
            .items_center()
            .justify_between()
            .child(ui::section_title("Values"))
            .when(self.mode != Mode::Local, |d| {
                d.child(
                    div()
                        .id("hv-defaults")
                        .cursor_pointer()
                        .child(sans(11.).text_color(t::fg2()).hover(|s| s.text_color(t::fg())).child("Load defaults"))
                        .on_click(cx.listener(|this, _, _, cx| this.load_defaults(cx))),
                )
            });
        let install_btn = div()
            .id("helm-install-btn")
            .flex()
            .items_center()
            .h(px(32.))
            .px(px(16.))
            .rounded(px(6.))
            .bg(if ready { t::accent() } else { t::white_a(0x0d) })
            .text_color(if ready { t::inverse() } else { t::fg3() })
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(12.8))
            .when(ready, |d| d.cursor_pointer())
            .child("Install")
            .on_click(cx.listener(move |this, _, _, cx| {
                if ready {
                    this.open_sheet(context.clone(), demo, cx);
                }
            }));
        div()
            .id("helm-install")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .p(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .max_w(px(680.))
                    .child(modes)
                    .child(source_fields)
                    .child(row().child(Self::field("Release name", &self.release, cx)).child(Self::field("Namespace", &self.namespace, cx)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(values_head)
                            .child(
                                div()
                                    .h(px(340.))
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(t::border_strong())
                                    .overflow_hidden()
                                    .child(self.values.view().h_full()),
                            )
                            .children(self.defaults_note.clone().map(|n| sans(11.).text_color(t::fg2()).child(n))),
                    )
                    .children(self.form_error.clone().map(|e| sans(12.).text_color(t::bad()).child(e)))
                    .child(div().flex().justify_end().child(install_btn)),
            )
            .into_any_element()
    }

    /// The install confirm sheet (HelmConfirmModal), rendered over the window.
    pub fn render_sheet(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.sheet.as_ref()?;
        let cmds = s.commands();
        let running = matches!(s.state, SheetState::Running);
        let done = matches!(s.state, SheetState::Done(_));
        let can_run = !s.demo && matches!(s.state, SheetState::Ready);
        use crate::modal::{self, Kind};
        let ctx_line = if s.context.is_empty() { "the current kubeconfig context".to_string() } else { format!("context {}", s.context) };
        let mut body = modal::body();
        let cmd_text = cmds.iter().map(|c| shell_quote(c)).collect::<Vec<_>>().join("\n");
        body = body
            .child(modal::command_block("helm-cmds", &cmd_text, Kind::Run, 180., None))
            .child(modal::label(format!("{} holds these values; it is removed when the install finishes.", s.values_file)))
            .child(modal::yaml_block("helm-values-preview", &s.values, 180.));
        if s.demo {
            body = body.child(modal::demo_line());
        }
        if let SheetState::Done(r) = &s.state {
            body = body.child(modal::result_line(r.ok, if r.ok { "Installed" } else { "Failed" })).child(modal::output_block("helm-out", r.output.clone(), r.ok, 200.));
        }
        let run_btn = modal::action_button("helm-run", Some("play"), if running { "Installing…" } else { "Install" }, Kind::Run, can_run).on_click(cx.listener(|this, _, _, cx| this.run(cx)));
        let footer = modal::footer(done)
            .child(ui::button("helm-cancel", None, if done { "Close" } else { "Cancel" }).on_click(cx.listener(|this, _, _, cx| this.close_sheet(cx))))
            .when(!done, |d| d.child(run_btn));
        Some(
            modal::backdrop("helm-backdrop")
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_sheet(cx)))
                .child(
                    modal::card("helm-sheet", modal::EDITOR - 40., Kind::Run)
                        .child(modal::header("package", format!("Install {}", s.release), None, Some(format!("These exact commands run against {ctx_line}, in order.").into()), Kind::Run))
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}

/// Tab bar for the Helm header (Releases / Browse charts / Install chart).
pub fn tab_label(tab: Tab) -> (&'static str, &'static str) {
    match tab {
        Tab::Releases => ("list-checks", "Releases"),
        Tab::Browse => ("package", "Chart catalog"),
        Tab::Install => ("plus", "Install chart"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> Source {
        Source::Repo { repo_name: "bitnami".into(), repo_url: "https://charts.bitnami.com/bitnami".into(), chart: "redis".into(), version: Some("19.0.1".into()) }
    }

    #[test]
    fn commands_match_build_helm_install_commands() {
        let c = install_commands(&repo(), "cache", "data", "/tmp/v.yaml", "prod");
        let s: Vec<String> = c.iter().map(|a| a.join(" ")).collect();
        assert_eq!(s[0], "helm repo add -- bitnami https://charts.bitnami.com/bitnami");
        assert_eq!(s[1], "helm repo update -- bitnami");
        assert_eq!(s[2], "helm upgrade --install --version 19.0.1 -n data --create-namespace -f /tmp/v.yaml --kube-context prod -- cache bitnami/redis");
        let oci = Source::Oci { reference: "oci://r/x".into(), version: None };
        assert_eq!(install_commands(&oci, "x", "d", "v.yaml", "").len(), 1);
    }

    #[test]
    fn validation() {
        assert!(validate(&repo(), "cache", "data").is_ok());
        assert!(validate(&repo(), "-x", "data").is_err());
        let bad_url = Source::Repo { repo_name: "r".into(), repo_url: "file:///etc".into(), chart: "c".into(), version: None };
        assert!(validate(&bad_url, "a", "b").is_err());
        let bad_ver = Source::Repo { repo_name: "r".into(), repo_url: "https://x.io".into(), chart: "c".into(), version: Some("--post-renderer".into()) };
        assert!(validate(&bad_ver, "a", "b").is_err());
        assert!(validate(&Source::Oci { reference: "docker.io/x".into(), version: None }, "a", "b").is_err());
    }

    #[test]
    fn artifact_hub_parsing() {
        let v: Value = serde_json::json!({"packages":[
            {"name":"redis","version":"19.0.1","repository":{"name":"bitnami","url":"https://charts.bitnami.com/bitnami","verified_publisher":true},"stars":900},
            {"name":"x","repository":{"name":"r","url":"oci://reg/charts/"}},
            {"name":"nourl","repository":{}}
        ]});
        let r = parse_results(&v);
        assert_eq!(r.len(), 2);
        assert!(r[0].verified && !r[0].official);
        assert_eq!(r[1].source, Source::Oci { reference: "oci://reg/charts/x".into(), version: None });
        assert!(search_url("my db", false, true, 24).contains("ts_query_web=my%20db"));
        assert!(search_url("", false, false, 0).contains("sort=stars"));
    }
}
