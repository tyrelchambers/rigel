//! Propose a fix as a pull request: clone the GitOps source, write the new
//! file, show the git diff, then on confirm branch, commit, push and open the
//! PR, label it and record it in the PR ledger. Ported from
//! packages/k8s/src/repoFix.ts, gitSources.ts, pullRequestLedger.ts and the
//! /api/git/propose-fix route in apps/server/src/index.ts.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, MouseButton, Window, div, px};
use serde_json::{Value, json};

use crate::actions::{Action, RunResult, execute, find_program};
use crate::app::RigelApp;
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

pub const GIT_SOURCES_CONFIGMAP: &str = "rigel-git-sources";
pub const GITHUB_SECRET: &str = "rigel-github";
pub const PULL_REQUESTS_CONFIGMAP: &str = "rigel-pull-requests";
pub const PULL_REQUESTS_DATA_KEY: &str = "pull-requests.json";

pub fn state_namespace() -> String {
    std::env::var("HELMSMAN_NAMESPACE").unwrap_or_else(|_| "default".into())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub name: String,
    pub repo_url: String,
    pub branch: String,
    pub path: String,
}

/// The repo and deployment a provenance id (rigel.dev/source-repo) names.
pub fn find_target(sources_json: &str, source: &str) -> Option<(String, Target)> {
    let sources = crate::gitops::parse_sources(sources_json);
    let (repo, dep) = crate::gitops::find_by_deployment(&sources, source)?;
    Some((repo.name.clone(), Target { name: dep.name.clone(), repo_url: repo.repo_url.clone(), branch: repo.branch.clone(), path: dep.path.clone() }))
}

pub fn parse_repo_slug(url: &str) -> Option<(String, String)> {
    let c = url.trim().trim_end_matches(".git");
    let i = c.find("github.com")?;
    let rest = &c[i + "github.com".len()..];
    let rest = rest.strip_prefix('/').or_else(|| rest.strip_prefix(':'))?;
    let (owner, repo) = rest.split_once('/')?;
    (!owner.is_empty() && !repo.is_empty() && !repo.contains('/')).then(|| (owner.to_string(), repo.to_string()))
}

pub fn authed_url(url: &str, token: Option<&str>) -> String {
    let u = url.trim();
    match token {
        Some(tok) if u.starts_with("https://") => u.replacen("https://", &format!("https://x-access-token:{tok}@"), 1),
        _ => u.to_string(),
    }
}

/// `https://user:secret@host` → `https://user:***@host`, everywhere in `s`.
pub fn redact(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("://") {
        out.push_str(&rest[..i + 3]);
        rest = &rest[i + 3..];
        let end = rest.find('/').unwrap_or(rest.len());
        let host = &rest[..end];
        if let (Some(c), Some(at)) = (host.find(':'), host.rfind('@')) {
            if c < at {
                out.push_str(&host[..=c]);
                out.push_str("***");
                out.push_str(&host[at..]);
                rest = &rest[end..];
                continue;
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn safe_file_path(p: &str) -> Result<String, String> {
    let t = p.trim().trim_start_matches('/').trim_end_matches('/');
    if t.is_empty() {
        return Err("file path is required".into());
    }
    if t.split('/').any(|s| s == ".." || s.is_empty()) {
        return Err(format!("invalid file path: {p}"));
    }
    Ok(t.to_string())
}

pub fn branch_name(title: &str, suffix: &str) -> String {
    let mut slug = String::new();
    for c in title.trim().to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(40).collect();
    let slug = slug.trim_end_matches('-');
    format!("rigel/fix-{}-{suffix}", if slug.is_empty() { "change" } else { slug })
}

fn random_suffix() -> String {
    use rand::Rng;
    let mut r = rand::thread_rng();
    (0..6).map(|_| char::from_digit(r.gen_range(0..36), 36).unwrap()).collect()
}

pub fn kubectl(context: &str, args: &[&str]) -> RunResult {
    let mut v = vec!["kubectl".to_string()];
    if !context.is_empty() {
        v.extend(["--context".into(), context.into()]);
    }
    v.extend(args.iter().map(|s| s.to_string()));
    execute(&v, None)
}

pub fn load_sources(context: &str) -> String {
    let r = kubectl(context, &["get", "configmap", GIT_SOURCES_CONFIGMAP, "-n", &state_namespace(), "-o", "json"]);
    if !r.ok {
        return "[]".into();
    }
    let v: Value = serde_json::from_str(&r.output).unwrap_or_default();
    v["data"]["sources.json"].as_str().unwrap_or("[]").to_string()
}

pub fn load_token(context: &str) -> Option<String> {
    use base64::Engine;
    let r = kubectl(context, &["get", "secret", GITHUB_SECRET, "-n", &state_namespace(), "-o", "json"]);
    if !r.ok {
        return None;
    }
    let v: Value = serde_json::from_str(&r.output).ok()?;
    let b = base64::engine::general_purpose::STANDARD.decode(v["data"]["token"].as_str()?).ok()?;
    String::from_utf8(b).ok().filter(|t| !t.is_empty())
}

fn repo_dir(name: &str) -> PathBuf {
    std::env::temp_dir().join("rigel-repos").join(name)
}

pub fn git(args: &[&str]) -> RunResult {
    let mut v = vec!["git".to_string()];
    v.extend(args.iter().map(|s| s.to_string()));
    execute(&v, None)
}

pub fn checkout(t: &Target, token: Option<&str>, shallow: bool) -> Result<PathBuf, String> {
    let dir = repo_dir(&t.name);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(dir.parent().unwrap());
    let d = dir.to_string_lossy().to_string();
    let authed = authed_url(&t.repo_url, token);
    let mut args = vec!["clone"];
    if shallow {
        args.extend(["--depth", "1"]);
    }
    args.extend(["--single-branch", "--branch", &t.branch, &authed, &d]);
    let r = git(&args);
    if !r.ok {
        return Err(redact(if r.output.is_empty() { "git clone failed" } else { &r.output }));
    }
    git(&["-C", &d, "remote", "set-url", "origin", &t.repo_url]);
    Ok(dir)
}

fn write_file(dir: &Path, rel: &str, content: &str) -> Result<(), String> {
    let abs = dir.join(rel);
    if let Some(p) = abs.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    std::fs::write(&abs, content).map_err(|e| e.to_string())
}

pub enum Change {
    /// The chat shape: the complete new file.
    File { file: String, content: String },
    /// The intent shape: find the workload's manifest and apply a typed edit.
    Edit { kind: String, name: String, namespace: String, edit: Value },
    /// adoptWorkload: export the live workload and what it uses (crate::adopt).
    Adopt { kind: String, name: String, namespace: String },
}

pub struct Fix {
    pub source: String,
    pub change: Change,
    pub title: String,
    pub body: String,
}

impl Fix {
    pub fn from_action(a: &Action) -> Result<Fix, String> {
        let source = a.source.clone().filter(|s| !s.is_empty()).ok_or("missing source")?;
        let title = a.title.clone().filter(|s| !s.is_empty()).ok_or("missing title")?;
        let body = a.body.clone().unwrap_or_default();
        let workload = |name: &String| {
            (
                a.resource_kind.clone().filter(|k| !k.is_empty()).unwrap_or_else(|| "deployment".into()),
                name.clone(),
                a.namespace.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| "default".into()),
            )
        };
        if a.kind == "adoptWorkload" {
            let name = a.name.clone().filter(|n| !n.is_empty()).ok_or("missing name")?;
            let (kind, name, namespace) = workload(&name);
            return Ok(Fix { source, change: Change::Adopt { kind, name, namespace }, title, body });
        }
        let change = match (&a.file_path, &a.content, &a.name, &a.edit) {
            (Some(file), Some(content), _, None) => Change::File { file: safe_file_path(file)?, content: content.clone() },
            (None, _, Some(name), Some(edit)) if !name.is_empty() && edit.is_object() => Change::Edit {
                kind: a.resource_kind.clone().filter(|k| !k.is_empty()).unwrap_or_else(|| "Deployment".into()),
                name: name.clone(),
                namespace: a.namespace.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| "default".into()),
                edit: edit.clone(),
            },
            _ => return Err("a fix carries exactly one of: filePath with content, or name with edit".into()),
        };
        Ok(Fix { source, change, title, body })
    }

    /// What the intro names before the diff is known.
    pub fn describe(&self) -> String {
        match &self.change {
            Change::File { file, .. } => file.clone(),
            Change::Edit { kind, name, .. } => format!("the {} {name} manifest", kind.to_lowercase()),
            Change::Adopt { kind, name, .. } => format!("{} {name} and what it uses, exported from the cluster", kind.to_lowercase()),
        }
    }

    /// The files to write and their content, planned against a checkout (an
    /// adoption reads the cluster for them instead).
    fn plan(&self, context: &str, dir: &Path, target: &Target) -> Result<Vec<(String, String)>, String> {
        match &self.change {
            Change::File { file, content } => Ok(vec![(file.clone(), content.clone())]),
            Change::Edit { kind, name, namespace, edit } => {
                let files = crate::manifest_edit::read_tree(dir, &target.path);
                let t = crate::manifest_edit::Target { kind, name, namespace, dir: &target.path };
                crate::manifest_edit::plan(&files, &t, edit).map(|f| vec![f])
            }
            Change::Adopt { kind, name, namespace } => crate::adopt::plan(context, kind, name, namespace, &crate::gitops::normalize_manifest_path(&target.path)?),
        }
    }
}

/// Blocking: the file the PR changes and the git diff it would make.
pub fn preview(context: &str, fix: &Fix) -> Result<(String, String), String> {
    let (_, target) = find_target(&load_sources(context), &fix.source).ok_or("unknown source")?;
    let token = load_token(context);
    let dir = checkout(&target, token.as_deref(), true)?;
    let d = dir.to_string_lossy().to_string();
    let files = fix.plan(context, &dir, &target)?;
    let mut paths = Vec::new();
    for (file, content) in &files {
        write_file(&dir, file, content)?;
        git(&["-C", &d, "add", "--intent-to-add", file]);
        paths.push(file.as_str());
    }
    let mut args = vec!["-C", d.as_str(), "diff", "--"];
    args.extend(paths.iter().copied());
    let diff = git(&args);
    Ok((paths.join(", "), if diff.output.is_empty() { "(new file — no prior version)".into() } else { diff.output }))
}

pub struct Opened {
    pub url: String,
    pub number: u64,
    pub branch: String,
}

/// The curl argv for one GitHub API call. The token and headers go in on
/// stdin (`-H @-`), never argv, so this is also what a confirm sheet shows.
pub fn github_argv(method: &str, path: &str, body: Option<&Value>) -> Vec<String> {
    let mut v: Vec<String> = ["curl", "-sS", "-X", method, "-H", "@-", "-w", "\\n%{http_code}"].iter().map(|s| s.to_string()).collect();
    if let Some(b) = body {
        v.extend(["--data-binary".into(), b.to_string()]);
    }
    v.push(format!("https://api.github.com{path}"));
    v
}

/// Call the GitHub API with curl. The token goes in on stdin, never argv.
pub fn github(token: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    let argv = github_argv(method, path, body);
    let mut child = Command::new(find_program("curl"))
        .args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start curl: {e}"))?;
    if let Some(mut si) = child.stdin.take() {
        let _ = write!(si, "Authorization: Bearer {token}\nAccept: application/vnd.github+json\nContent-Type: application/json\nUser-Agent: rigel\nX-GitHub-Api-Version: 2022-11-28\n");
    }
    let o = child.wait_with_output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&o.stdout);
    let (json, code) = text.rsplit_once('\n').unwrap_or((&text, "0"));
    let v: Value = serde_json::from_str(json).unwrap_or_default();
    if code.trim().starts_with('2') {
        Ok(v)
    } else {
        Err(v["message"].as_str().map(String::from).unwrap_or_else(|| format!("GitHub {} {}", code.trim(), String::from_utf8_lossy(&o.stderr)).trim().to_string()))
    }
}

/// `owner`, `repo` and number of a GitHub pull-request URL (`PR_URL_RE`).
pub fn pr_parts(url: &str) -> Option<(String, String, u64)> {
    static RE: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| regex_lite::Regex::new(r"github\.com/([^/\s]+)/([^/\s]+)/pull/(\d+)").unwrap());
    let c = RE.captures(url)?;
    Some((c[1].to_string(), c[2].to_string(), c[3].parse().ok()?))
}

/// `derivePrState`: merged wins over closed.
pub fn pr_state(pr: &Value) -> &'static str {
    if pr["merged_at"].as_str().is_some_and(|s| !s.is_empty()) {
        "merged"
    } else if pr["state"] == "closed" {
        "closed"
    } else {
        "open"
    }
}

/// Blocking: one PR's number and state (`githubPrStatus`), or None.
pub fn pr_status(context: &str, url: &str) -> Option<(u64, &'static str)> {
    let (owner, repo, n) = pr_parts(url)?;
    let token = load_token(context)?;
    let pr = github(&token, "GET", &format!("/repos/{owner}/{repo}/pulls/{n}"), None).ok()?;
    Some((n, pr_state(&pr)))
}

/// The merge request `mergePullRequest` makes: a squash merge.
pub fn merge_request(url: &str) -> Result<(String, Value), String> {
    let (owner, repo, n) = pr_parts(url).ok_or_else(|| format!("not a pull request URL: {url}"))?;
    Ok((format!("/repos/{owner}/{repo}/pulls/{n}/merge"), json!({"merge_method": "squash"})))
}

/// Blocking: merge one pull request (`mergePullRequest` in apps/server/src/git.ts).
/// GitHub's own refusal (failing check, required review, conflict) is passed through.
pub fn merge(context: &str, url: &str) -> Result<String, String> {
    let (path, body) = merge_request(url)?;
    let token = load_token(context).ok_or("GitHub is not connected in Rigel")?;
    let v = github(&token, "PUT", &path, Some(&body))?;
    Ok(v["message"].as_str().unwrap_or("merged").to_string())
}

/// Blocking: branch, commit, push, open the PR, label it, record it.
pub fn propose(context: &str, fix: &Fix) -> Result<Opened, String> {
    let (repo_name, target) = find_target(&load_sources(context), &fix.source).ok_or("unknown source")?;
    let (owner, repo) = parse_repo_slug(&target.repo_url).ok_or("could not parse owner/repo from the source repoURL")?;
    let token = load_token(context).ok_or("a token with repo + pull-request scope is required to open a PR")?;
    let dir = checkout(&target, Some(&token), false)?;
    let d = dir.to_string_lossy().to_string();
    let branch = branch_name(&fix.title, &random_suffix());
    let r = git(&["-C", &d, "checkout", "-b", &branch]);
    if !r.ok {
        return Err(if r.output.is_empty() { "failed to create branch".into() } else { r.output });
    }
    let files = fix.plan(context, &dir, &target)?;
    for (file, content) in &files {
        write_file(&dir, file, content)?;
        git(&["-C", &d, "add", file]);
    }
    let file = files.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(", ");
    let c = git(&["-C", &d, "-c", "user.email=rigel@users.noreply.github.com", "-c", "user.name=Rigel", "commit", "-m", &fix.title]);
    if !c.ok {
        return Err(if c.output.is_empty() { "nothing to commit (file unchanged?)".into() } else { c.output });
    }
    let authed = authed_url(&target.repo_url, Some(&token));
    let p = git(&["-C", &d, "push", &authed, &format!("{branch}:{branch}")]);
    if !p.ok {
        return Err(redact(if p.output.is_empty() { "git push failed" } else { &p.output }));
    }
    let pr = match github(&token, "POST", &format!("/repos/{owner}/{repo}/pulls"), Some(&json!({"title": fix.title, "head": branch, "base": target.branch, "body": fix.body}))) {
        Ok(v) => v,
        Err(e) => {
            git(&["-C", &d, "push", &authed, "--delete", &branch]);
            return Err(format!("GitHub PR creation failed: {e}"));
        }
    };
    let url = pr["html_url"].as_str().unwrap_or_default().to_string();
    let number = pr["number"].as_u64().unwrap_or(0);
    // Labels are best-effort, like labelPullRequest.
    if number > 0 {
        for (name, color, desc) in [("rigel", "38BDF8", "Opened by Rigel"), ("rigel:chat", "22D3EE", "Opened by Rigel from chat")] {
            let _ = github(&token, "POST", &format!("/repos/{owner}/{repo}/labels"), Some(&json!({"name": name, "color": color, "description": desc})));
        }
        let _ = github(&token, "POST", &format!("/repos/{owner}/{repo}/issues/{number}/labels"), Some(&json!({"labels": ["rigel", "rigel:chat"]})));
    }
    record(context, &json!({
        "id": uuid_like(),
        "prUrl": url,
        "number": number,
        "repoSlug": format!("{owner}/{repo}"),
        "repoName": repo_name,
        "source": fix.source,
        "title": fix.title,
        "branch": branch,
        "filePath": file,
        "createdAt": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "origin": "chat",
    }));
    Ok(Opened { url, number, branch })
}

fn uuid_like() -> String {
    use rand::Rng;
    let b: [u8; 16] = rand::thread_rng().r#gen();
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-4{}-a{}-{}", &h[0..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
}

/// Newest first, deduped by URL, dropped after 30 days, at most 50.
pub fn add_record(list: Vec<Value>, rec: Value, now: chrono::DateTime<chrono::Utc>) -> Vec<Value> {
    let cutoff = now - chrono::Duration::days(30);
    let url = rec["prUrl"].clone();
    std::iter::once(rec)
        .chain(list.into_iter().filter(|r| r["prUrl"] != url))
        .filter(|r| r["createdAt"].as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).is_some_and(|d| d >= cutoff))
        .take(50)
        .collect()
}

/// Best-effort append to the rigel-pull-requests ConfigMap (the Pending PRs card).
fn record(context: &str, rec: &Value) {
    let ns = state_namespace();
    let r = kubectl(context, &["get", "configmap", PULL_REQUESTS_CONFIGMAP, "-n", &ns, "-o", "json"]);
    let list: Vec<Value> = if r.ok {
        let v: Value = serde_json::from_str(&r.output).unwrap_or_default();
        v["data"][PULL_REQUESTS_DATA_KEY].as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
    } else {
        Vec::new()
    };
    let next = add_record(list, rec.clone(), chrono::Utc::now());
    let cm = json!({
        "apiVersion": "v1", "kind": "ConfigMap",
        "metadata": {"name": PULL_REQUESTS_CONFIGMAP, "namespace": ns, "labels": {"app.kubernetes.io/managed-by": "rigel"}},
        "data": {PULL_REQUESTS_DATA_KEY: serde_json::to_string(&next).unwrap()},
    });
    let mut argv = vec!["kubectl".to_string()];
    if !context.is_empty() {
        argv.extend(["--context".into(), context.into()]);
    }
    argv.extend(["apply".into(), "-f".into(), "-".into()]);
    let res = execute(&argv, Some(&cm.to_string()));
    if !res.ok {
        eprintln!("rigel: could not record PR {} in the ledger: {}", rec["prUrl"], res.output);
    }
}

// ── sheet ──────────────────────────────────────────────────────────────────

pub enum Phase {
    Diffing,
    Preview(String),
    Opening(String),
    Done(Result<Opened, String>, String),
    Invalid(String),
}

pub struct FixSheet {
    pub action: Action,
    pub context: String,
    pub demo: bool,
    pub phase: Phase,
    /// The file the PR changes, once the preview has located it.
    pub file: Option<String>,
}

pub fn open(app: &mut RigelApp, action: Action, window: &mut Window, cx: &mut Context<RigelApp>) {
    let context = app.kube_context();
    let demo = app.is_demo();
    let fix = Fix::from_action(&action);
    app.fix = Some(FixSheet { action, context: context.clone(), demo, phase: Phase::Diffing, file: None });
    window.focus(&app.focus_handle(), cx);
    let fix = match fix {
        Ok(f) if !demo => f,
        Ok(_) => {
            app.fix.as_mut().unwrap().phase = Phase::Invalid("Demo mode: there is no cluster or repository.".into());
            cx.notify();
            return;
        }
        Err(e) => {
            app.fix.as_mut().unwrap().phase = Phase::Invalid(e);
            cx.notify();
            return;
        }
    };
    let task = cx.background_spawn(async move { preview(&context, &fix) });
    cx.spawn(async move |this, cx| {
        let res = task.await;
        let _ = this.update(cx, |app, cx| {
            if let Some(f) = app.fix.as_mut() {
                f.phase = match res {
                    Ok((file, diff)) => {
                        f.file = Some(file);
                        Phase::Preview(diff)
                    }
                    Err(e) => Phase::Invalid(e),
                };
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

pub fn close(app: &mut RigelApp, window: &mut Window, cx: &mut Context<RigelApp>) {
    if matches!(app.fix.as_ref().map(|f| &f.phase), Some(Phase::Opening(_))) {
        return;
    }
    app.fix = None;
    app.chat_action = None;
    window.focus(&app.focus_handle(), cx);
    cx.notify();
}

fn start(app: &mut RigelApp, cx: &mut Context<RigelApp>) {
    let Some(f) = app.fix.as_mut() else { return };
    let Phase::Preview(diff) = &f.phase else { return };
    let diff = diff.clone();
    let Ok(fix) = Fix::from_action(&f.action) else { return };
    let context = f.context.clone();
    f.phase = Phase::Opening(diff.clone());
    let task = cx.background_spawn(async move { propose(&context, &fix) });
    cx.spawn(async move |this, cx| {
        let res = task.await;
        let _ = this.update(cx, |app, cx| {
            let label = app.fix.as_ref().map(|f| f.action.title()).unwrap_or_default();
            match &res {
                Ok(o) => app.action_finished(&label, true, &format!("Opened pull request: {}", o.url), cx),
                Err(e) => app.action_finished(&label, false, e, cx),
            }
            if let Some(f) = app.fix.as_mut() {
                f.phase = Phase::Done(res, diff);
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

fn diff_view(diff: &str) -> AnyElement {
    let mut col = div().id("fix-diff").flex().flex_col().max_h(px(360.)).overflow_y_scroll().p(px(10.)).rounded(px(6.)).bg(t::sunken()).border_1().border_color(t::border());
    for line in diff.lines().take(2000) {
        let color = if line.starts_with("+++") || line.starts_with("---") {
            t::fg3()
        } else if line.starts_with('+') {
            t::ok()
        } else if line.starts_with('-') {
            t::bad()
        } else if line.starts_with("@@") {
            t::accent()
        } else {
            t::fg2()
        };
        col = col.child(mono(11.).whitespace_nowrap().text_color(color).child(if line.is_empty() { " ".to_string() } else { line.to_string() }));
    }
    col.into_any_element()
}

/// When the repository can't take the change (no plain manifest for the
/// workload), a resources edit can still go straight to the cluster.
fn cluster_fallback(a: &Action) -> Option<Action> {
    let edit = a.edit.as_ref()?;
    if a.kind != "proposeRepoFix" || edit["op"] != "setResources" {
        return None;
    }
    let flags = |group: &str| {
        let v: Vec<String> = ["cpu", "memory"].iter().filter_map(|k| edit[group][*k].as_str().map(|q| format!("{k}={q}"))).collect();
        (!v.is_empty()).then(|| v.join(","))
    };
    let name = a.name.clone()?;
    Some(Action {
        kind: "setResources".into(),
        name: Some(name.clone()),
        namespace: a.namespace.clone(),
        container: edit["container"].as_str().map(String::from),
        resource_kind: a.resource_kind.clone(),
        requests: flags("requests"),
        limits: flags("limits"),
        label: Some(format!("Right-size {name} on the cluster")),
        notice: Some(format!(
            "Every pod in {name} restarts with the new settings. {} has no manifest Rigel can edit, so this changes the cluster only. If its deploy re-applies resources, the next deploy undoes this.",
            a.source.clone().unwrap_or_else(|| "The linked repository".into())
        )),
        ..Default::default()
    })
}

fn apply_instead(app: &mut RigelApp, window: &mut Window, cx: &mut Context<RigelApp>) {
    let Some(action) = app.fix.as_ref().and_then(|f| cluster_fallback(&f.action)) else { return };
    app.fix = None;
    crate::actions::open_confirm(app, action, window, cx);
}

pub fn render(f: &FixSheet, cx: &mut Context<RigelApp>) -> AnyElement {
    let a = &f.action;
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .px(px(20.))
        .pt(px(16.))
        .pb(px(18.))
        .child(sans(12.).text_color(t::fg2()).child(format!(
            "Opens a pull request on {} changing {}. Review the change below; nothing is applied to the cluster until you merge and sync.",
            a.source.clone().unwrap_or_default(),
            f.file.clone().or_else(|| Fix::from_action(a).ok().map(|x| x.describe())).or_else(|| a.file_path.clone()).unwrap_or_else(|| "its manifest".into())
        )));
    let mut can_open = false;
    match &f.phase {
        Phase::Diffing => body = body.child(sans(12.).text_color(t::fg2()).child("Cloning repo and computing diff…")),
        Phase::Invalid(e) => body = body.child(sans(12.).text_color(t::bad()).child(e.clone())),
        Phase::Preview(d) => {
            body = body.child(diff_view(d));
            can_open = true;
        }
        Phase::Opening(d) => body = body.child(diff_view(d)),
        Phase::Done(r, d) => {
            body = body.child(diff_view(d));
            body = body.child(match r {
                Ok(o) => {
                    let url = o.url.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon("circle-check", 14., t::ok()))
                        .child(sans(12.).text_color(t::ok()).child(format!("Opened pull request #{} on {}", o.number, o.branch)))
                        .child(ui::button("fix-open-pr", Some("globe"), "Open").on_click(move |_, _, cx| cx.open_url(&url)))
                }
                Err(e) => div().flex().items_center().gap(px(8.)).child(icon("circle-alert", 14., t::bad())).child(sans(12.).text_color(t::bad()).child(e.clone())),
            });
        }
    }
    let done = matches!(f.phase, Phase::Done(..) | Phase::Invalid(_));
    let opening = matches!(f.phase, Phase::Opening(_));
    let btn = div()
        .id("fix-run")
        .flex()
        .items_center()
        .h(px(30.))
        .px(px(14.))
        .rounded(px(4.8))
        .bg(if can_open { t::accent() } else { t::white_a(0x0d) })
        .text_color(if can_open { t::inverse() } else { t::fg3() })
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.8))
        .when(can_open, |d| d.cursor_pointer())
        .child(if opening { "Opening PR…" } else { "Open PR" })
        .on_click(cx.listener(|this, _, _, cx| start(this, cx)));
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
        .child(ui::button("fix-cancel", None, if done { "Close" } else { "Cancel" }).on_click(cx.listener(|this, _, window, cx| close(this, window, cx))))
        .when(!done, |d| d.child(btn))
        .when(matches!(f.phase, Phase::Invalid(_)) && !f.demo && cluster_fallback(a).is_some(), |d| {
            d.child(
                ui::button("fix-apply-instead", Some("check"), "Apply to cluster instead")
                    .on_click(cx.listener(|this, _, window, cx| apply_instead(this, window, cx))),
            )
        });
    div()
        .id("fix-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .bg(crate::theme::black_a(0x99))
        .flex()
        .justify_center()
        .items_start()
        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| close(this, window, cx)))
        .child(
            div()
                .id("fix")
                .mt(px(80.))
                .w(px(720.))
                .rounded(px(10.8))
                .bg(t::elevated())
                .border_1()
                .border_color(t::accent().alpha(0.25))
                .shadow(crate::theme::popover_shadow())
                .flex()
                .flex_col()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(crate::actions::sheet_header("git-pull-request", a.title(), "PULL REQUEST", false, t::accent()))
                .child(body)
                .child(footer),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_match_gitsources() {
        assert_eq!(parse_repo_slug("https://github.com/acme/app.git"), Some(("acme".into(), "app".into())));
        assert_eq!(parse_repo_slug("git@github.com:acme/app"), Some(("acme".into(), "app".into())));
        assert_eq!(parse_repo_slug("https://gitlab.com/acme/app"), None);
        assert_eq!(authed_url("https://github.com/a/b", Some("tok")), "https://x-access-token:tok@github.com/a/b");
        assert_eq!(authed_url("git@github.com:a/b", Some("tok")), "git@github.com:a/b");
        assert_eq!(redact("fatal: https://x-access-token:tok@github.com/a/b not found"), "fatal: https://x-access-token:***@github.com/a/b not found");
        assert_eq!(branch_name("Bump api memory to 512Mi!", "abc123"), "rigel/fix-bump-api-memory-to-512mi-abc123");
        assert_eq!(branch_name("!!!", "x"), "rigel/fix-change-x");
        assert!(safe_file_path("../etc/passwd").is_err());
        assert_eq!(safe_file_path("/k8s/api.yaml/").unwrap(), "k8s/api.yaml");
    }

    #[test]
    fn finds_targets_in_both_shapes() {
        let s = r#"[{"name":"repo","repoURL":"https://github.com/a/b","branch":"dev","deployments":[{"name":"api","path":"k8s"}]},
                   {"name":"legacy","repoURL":"https://github.com/a/c","path":"deploy"}]"#;
        let (repo, t) = find_target(s, "api").unwrap();
        assert_eq!((repo.as_str(), t.branch.as_str(), t.path.as_str()), ("repo", "dev", "k8s"));
        let (_, t) = find_target(s, "legacy").unwrap();
        assert_eq!((t.branch.as_str(), t.path.as_str()), ("main", "deploy"));
        assert!(find_target(s, "nope").is_none());
    }

    #[test]
    fn ledger_dedupes_and_expires() {
        let now = chrono::Utc::now();
        let old = (now - chrono::Duration::days(40)).to_rfc3339();
        let list = vec![json!({"prUrl":"u1","createdAt": now.to_rfc3339()}), json!({"prUrl":"u2","createdAt": old})];
        let out = add_record(list, json!({"prUrl":"u1","createdAt": now.to_rfc3339(), "title":"new"}), now);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["title"], "new");
    }
}
