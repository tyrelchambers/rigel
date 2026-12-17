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
    input::{InputEvent, TextInput},
    theme as t,
    ui::{self, icon, mono, sans},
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
                this.debounce_search(cx);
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
            _subs: subs,
        }
    }

    pub fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == Tab::Browse && matches!(self.browse, Browse::Loading) && self.browse_gen == 0 {
            self.search(false, cx);
        }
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

    // ── rendering ──────────────────────────────────────────────────────────

    pub fn render_tab(&mut self, context: String, demo: bool, cx: &mut Context<Self>) -> AnyElement {
        match self.tab {
            Tab::Browse => self.render_browse(cx),
            _ => self.render_install(context, demo, cx),
        }
    }

    fn input_box(e: &Entity<TextInput>, mono_font: bool) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .min_h(px(32.))
            .px(px(10.))
            .rounded(px(6.))
            .bg(t::sunken())
            .border_1()
            .border_color(t::border_strong())
            .font_family(if mono_font { t::MONO } else { t::SANS })
            .text_size(px(12.5))
            .line_height(px(18.))
            .cursor_text()
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(e.clone()))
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

    fn render_browse(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let controls = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(Self::input_box(&self.query, false).flex_1().min_w(px(220.)))
            .child(Self::toggle("hb-official", "circle-check", "Official", self.official).on_click(cx.listener(|this, _, _, cx| {
                this.official = !this.official;
                this.search(false, cx);
            })))
            .child(Self::toggle("hb-verified", "shield-check", "Verified", self.verified).on_click(cx.listener(|this, _, _, cx| {
                this.verified = !this.verified;
                this.search(false, cx);
            })));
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
            .child(results)
            .into_any_element()
    }

    fn field(label: &'static str, e: &Entity<TextInput>) -> gpui::Div {
        div().flex().flex_col().gap(px(5.)).flex_1().min_w(px(0.)).child(sans(11.).text_color(t::fg2()).child(label)).child(Self::input_box(e, false))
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
                .child(row().child(Self::field("Repo name", &self.repo_name)).child(Self::field("Repo URL", &self.repo_url)))
                .child(row().child(Self::field("Chart", &self.chart)).child(Self::field("Version (optional)", &self.version))),
            Mode::Oci => row().child(Self::field("OCI ref (oci://…)", &self.oci_ref)).child(Self::field("Version (optional)", &self.version)),
            Mode::Local => row().child(Self::field("Chart path (.tgz or folder)", &self.local_path)),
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
                    .child(row().child(Self::field("Release name", &self.release)).child(Self::field("Namespace", &self.namespace)))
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
                    .child(icon("play", 16., t::accent()))
                    .child(sans(15.).font_weight(FontWeight::BOLD).child(format!("Install {}?", s.release))),
            )
            .child(sans(12.).text_color(t::fg2()).child(if s.context.is_empty() {
                "Runs against the current kubeconfig context. These exact commands will run, in order:".to_string()
            } else {
                format!("Runs against context {}. These exact commands will run, in order:", s.context)
            }));
        let mut cmd_box = div().id("helm-cmds").flex().flex_col().gap(px(6.)).p(px(12.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
        for c in &cmds {
            cmd_box = cmd_box.child(mono(12.).text_color(t::fg()).child(shell_quote(c)));
        }
        body = body.child(cmd_box).child(sans(11.).text_color(t::fg3()).child(format!(
            "{} holds the values below; it is removed when the install finishes.",
            s.values_file
        )));
        body = body.child(
            div()
                .id("helm-values-preview")
                .p(px(12.))
                .rounded(px(6.))
                .bg(t::sunken())
                .border_1()
                .border_color(t::border())
                .max_h(px(160.))
                .overflow_y_scroll()
                .child(mono(11.).text_color(t::fg2()).child(if s.values.trim().is_empty() { "# empty".to_string() } else { s.values.clone() })),
        );
        if s.demo {
            body = body.child(sans(12.).text_color(t::warn()).child("Demo mode: there is no cluster, so nothing will run."));
        }
        if let SheetState::Done(r) = &s.state {
            let c = if r.ok { t::ok() } else { t::bad() };
            body = body
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon(if r.ok { "circle-check" } else { "circle-alert" }, 14., c))
                        .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(c).child(if r.ok { "Installed" } else { "Failed" })),
                )
                .child(
                    div()
                        .id("helm-out")
                        .p(px(12.))
                        .rounded(px(6.))
                        .bg(t::sunken())
                        .border_1()
                        .border_color(t::border())
                        .max_h(px(200.))
                        .overflow_y_scroll()
                        .child(mono(11.).text_color(t::fg2()).child(r.output.clone())),
                );
        }
        let run_btn = div()
            .id("helm-run")
            .flex()
            .items_center()
            .h(px(30.))
            .px(px(14.))
            .rounded(px(4.8))
            .bg(if can_run { t::accent() } else { t::white_a(0x0d) })
            .text_color(if can_run { t::inverse() } else { t::fg3() })
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(12.8))
            .when(can_run, |d| d.cursor_pointer())
            .child(if running { "Running…" } else { "Run" })
            .on_click(cx.listener(|this, _, _, cx| this.run(cx)));
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(18.))
            .py(px(12.))
            .border_t_1()
            .border_color(t::border())
            .child(ui::kbd("esc"))
            .child(sans(11.).text_color(t::fg3()).child(if done { "close" } else { "cancel" }))
            .child(div().flex_1())
            .child(ui::button("helm-cancel", None, if done { "Close" } else { "Cancel" }).on_click(cx.listener(|this, _, _, cx| this.close_sheet(cx))))
            .when(!done, |d| d.child(run_btn));
        Some(
            div()
                .id("helm-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(crate::theme::black_a(0x99))
                .flex()
                .justify_center()
                .items_start()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_sheet(cx)))
                .child(
                    div()
                        .id("helm-sheet")
                        .mt(px(100.))
                        .w(px(680.))
                        .rounded(px(10.8))
                        .bg(t::elevated())
                        .border_1()
                        .border_color(t::border_strong())
                        .shadow(crate::theme::popover_shadow())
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

/// Tab bar for the Helm header (Releases / Browse charts / Install chart).
pub fn tab_label(tab: Tab) -> (&'static str, &'static str) {
    match tab {
        Tab::Releases => ("list-checks", "Releases"),
        Tab::Browse => ("package", "Browse charts"),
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
