//! GitOps: deploy manifests from a GitHub repo. A source is one repo with a
//! branch and a list of independently syncable folders ("deployments"). The
//! source list lives in the `rigel-git-sources` ConfigMap and the GitHub token
//! in the `rigel-github` Secret, both read live from the store. Ported from
//! packages/k8s/src/gitSources.ts, the /api/git/* routes in
//! apps/server/src/index.ts + git.ts, and panels/gitops/gitopsHealth.ts and
//! gitopsLogic.ts. Every write is handed back as an Action or shown in the
//! sync sheet with its exact command; nothing here writes on its own except
//! `sync_apply`, which the sync sheet runs after the user confirms.

use std::process::{Command, Stdio};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::actions::{Action, find_program};
use crate::repo_fix::{self, GIT_SOURCES_CONFIGMAP, GITHUB_SECRET, Target};
use crate::store::Store;

pub const SOURCE_REPO_ANNOTATION: &str = "rigel.dev/source-repo";
pub const SOURCE_PATH_ANNOTATION: &str = "rigel.dev/source-path";
/// Classic PAT with the `repo` scope (clone, push and opening PRs).
pub const TOKEN_URL: &str = "https://github.com/settings/tokens/new?description=Rigel&scopes=repo";
pub const GROUPS: [&str; 4] = ["Sync failed", "Never synced", "Synced", "Not linked to a repo"];
pub const FAILED: usize = 0;
pub const NEVER: usize = 1;
pub const SYNCED: usize = 2;
pub const UNLINKED: usize = 3;

/// One independently syncable manifest folder within a repo.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitDeployment {
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GitSource {
    pub name: String,
    #[serde(rename = "repoURL")]
    pub repo_url: String,
    pub branch: String,
    pub deployments: Vec<GitDeployment>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GithubRepo {
    pub full_name: String,
    pub default_branch: String,
    pub private: bool,
    pub clone_url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RepoEntry {
    pub name: String,
    pub path: String,
    pub dir: bool,
}

// ── parsing the stored state ───────────────────────────────────────────────

fn dep_of(o: &Value) -> Option<GitDeployment> {
    let s = |k: &str| o[k].as_str().map(String::from);
    Some(GitDeployment {
        name: o["name"].as_str()?.to_string(),
        path: s("path").unwrap_or_else(|| ".".into()),
        last_synced_sha: s("lastSyncedSha"),
        last_synced_at: s("lastSyncedAt"),
        last_status: s("lastStatus").filter(|x| x == "ok" || x == "error"),
        last_message: s("lastMessage"),
    })
}

/// Decode `sources.json`, tolerating junk and migrating the legacy flat shape
/// (one path per source) to a single deployment named after the source.
pub fn parse_sources(json: &str) -> Vec<GitSource> {
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    list.iter()
        .filter_map(|o| {
            let (name, url) = (o["name"].as_str()?, o["repoURL"].as_str()?);
            let deployments = match o["deployments"].as_array() {
                Some(d) => d.iter().filter_map(dep_of).collect(),
                None => dep_of(o).into_iter().collect(),
            };
            Some(GitSource { name: name.into(), repo_url: url.into(), branch: o["branch"].as_str().unwrap_or("main").into(), deployments })
        })
        .collect()
}

/// The source list from the store's ConfigMap: None until configmaps are loaded.
pub fn sources(store: &Store) -> Option<Vec<GitSource>> {
    let cm = store.of("configmaps").get(&(repo_fix::state_namespace(), GIT_SOURCES_CONFIGMAP.to_string()));
    match cm {
        Some(v) => Some(parse_sources(v["data"]["sources.json"].as_str().unwrap_or("[]"))),
        None if store.status.get("configmaps").is_some_and(|s| s == "live") => Some(Vec::new()),
        None => None,
    }
}

/// GitHub connection from the store's Secret: None while secrets load, then
/// Some(login) when a token is stored (login may be empty), else Some(None).
pub fn account(store: &Store) -> Option<Option<String>> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let dec = |v: &Value| v.as_str().and_then(|s| b64.decode(s).ok()).and_then(|b| String::from_utf8(b).ok()).filter(|s| !s.is_empty());
    match store.of("secrets").get(&(repo_fix::state_namespace(), GITHUB_SECRET.to_string())) {
        Some(s) => Some(dec(&s["data"]["token"]).map(|_| dec(&s["data"]["login"]).unwrap_or_default())),
        None if store.status.get("secrets").is_some_and(|s| s == "live") => Some(None),
        None => None,
    }
}

// ── pure helpers (gitSources.ts / gitopsLogic.ts / gitopsHealth.ts) ────────

/// DNS-1123-ish slug: lowercase, runs of anything else become one dash.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.trim().to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

pub fn normalize_manifest_path(path: &str) -> Result<String, String> {
    let t = path.trim().trim_matches('/');
    if t.is_empty() || t == "." {
        return Ok(".".into());
    }
    if t.split('/').any(|s| s == "..") {
        return Err(format!("manifest path may not contain \"..\": {path}"));
    }
    Ok(t.to_string())
}

/// Add a deployment, or change only the path of one with that name (its sync
/// history stays).
pub fn upsert_deployment(list: &[GitDeployment], name: &str, path: &str) -> Vec<GitDeployment> {
    let mut next = list.to_vec();
    match next.iter_mut().find(|d| d.name == name) {
        Some(d) => d.path = path.into(),
        None => next.push(GitDeployment { name: name.into(), path: path.into(), ..Default::default() }),
    }
    next
}

pub fn find_by_deployment<'a>(sources: &'a [GitSource], name: &str) -> Option<(&'a GitSource, &'a GitDeployment)> {
    sources.iter().find_map(|r| r.deployments.iter().find(|d| d.name == name).map(|d| (r, d)))
}

/// POST /api/git/sources: add or update a repo and merge in its folders.
pub fn save_source(sources: &[GitSource], name: &str, repo_url: &str, branch: &str, deployments: &[(String, String)]) -> Result<Vec<GitSource>, String> {
    if name.trim().is_empty() || repo_url.trim().is_empty() {
        return Err("missing name or repoURL".into());
    }
    let name = slug(name);
    if name.is_empty() {
        return Err("invalid name".into());
    }
    let mut incoming = Vec::new();
    for (n, p) in deployments {
        let dn = slug(n);
        if dn.is_empty() {
            return Err("invalid deployment name".into());
        }
        incoming.push((dn, normalize_manifest_path(p)?));
    }
    for (i, (n, _)) in incoming.iter().enumerate() {
        if incoming.iter().position(|x| &x.0 == n) != Some(i) {
            return Err(format!("duplicate deployment name: {n}"));
        }
    }
    for (n, _) in &incoming {
        if let Some((owner, _)) = find_by_deployment(sources, n).filter(|(o, _)| o.name != name) {
            return Err(format!("deployment \"{n}\" is already used by repo \"{}\"", owner.name));
        }
    }
    let existing = sources.iter().find(|s| s.name == name);
    let deps = incoming.iter().fold(existing.map(|e| e.deployments.clone()).unwrap_or_default(), |acc, (n, p)| upsert_deployment(&acc, n, p));
    let branch = Some(branch.trim()).filter(|b| !b.is_empty()).map(String::from).or_else(|| existing.map(|e| e.branch.clone())).unwrap_or_else(|| "main".into());
    let next = GitSource { name: name.clone(), repo_url: repo_url.trim().into(), branch, deployments: deps };
    Ok(if existing.is_some() { sources.iter().map(|s| if s.name == name { next.clone() } else { s.clone() }).collect() } else { sources.iter().cloned().chain([next]).collect() })
}

/// POST /api/git/sources/deployment: add or update one folder under a repo.
pub fn save_deployment(sources: &[GitSource], repo: &str, name: &str, path: &str) -> Result<Vec<GitSource>, String> {
    let dn = slug(name);
    if dn.is_empty() {
        return Err("invalid name".into());
    }
    let path = normalize_manifest_path(path)?;
    let r = sources.iter().find(|s| s.name == repo).ok_or("unknown repo")?;
    if let Some((owner, _)) = find_by_deployment(sources, &dn).filter(|(o, _)| o.name != r.name) {
        return Err(format!("deployment \"{dn}\" is already used by repo \"{}\"", owner.name));
    }
    Ok(sources.iter().map(|s| if s.name == repo { GitSource { deployments: upsert_deployment(&s.deployments, &dn, &path), ..s.clone() } } else { s.clone() }).collect())
}

pub fn remove_deployment(sources: &[GitSource], repo: &str, name: &str) -> Vec<GitSource> {
    sources.iter().map(|s| if s.name == repo { GitSource { deployments: s.deployments.iter().filter(|d| d.name != name).cloned().collect(), ..s.clone() } } else { s.clone() }).collect()
}

pub fn remove_source(sources: &[GitSource], name: &str) -> Vec<GitSource> {
    sources.iter().filter(|s| s.name != name).cloned().collect()
}

/// The sync result recorded on its folder (POST /api/git/sync).
pub fn record_sync(sources: &[GitSource], repo: &str, dep: &str, sha: Option<String>, ok: bool, message: &str, at: String) -> Vec<GitSource> {
    sources
        .iter()
        .map(|s| {
            let mut s = s.clone();
            if s.name == repo {
                for d in s.deployments.iter_mut().filter(|d| d.name == dep) {
                    d.last_synced_sha = sha.clone().or(d.last_synced_sha.take());
                    d.last_synced_at = Some(at.clone());
                    d.last_status = Some(if ok { "ok" } else { "error" }.into());
                    d.last_message = Some(if ok { String::new() } else { message.chars().take(500).collect() });
                }
            }
            s
        })
        .collect()
}

pub fn configmap_manifest(sources: &[GitSource]) -> String {
    serde_json::to_string_pretty(&json!({
        "apiVersion": "v1",
        "kind": "ConfigMap",
        "metadata": {"name": GIT_SOURCES_CONFIGMAP, "namespace": repo_fix::state_namespace(), "labels": {"app.kubernetes.io/managed-by": "rigel"}},
        "data": {"sources.json": serde_json::to_string(sources).unwrap_or_default()},
    }))
    .unwrap_or_default()
}

pub fn secret_manifest(token: &str, login: &str) -> String {
    serde_json::to_string_pretty(&json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {"name": GITHUB_SECRET, "namespace": repo_fix::state_namespace(), "labels": {"app.kubernetes.io/managed-by": "rigel"}},
        "type": "Opaque",
        "stringData": {"token": token, "login": login},
    }))
    .unwrap_or_default()
}

/// The confirm-sheet action that writes the source list.
pub fn save_action(label: String, sources: &[GitSource]) -> Action {
    Action {
        kind: "applyManifest".into(),
        label: Some(label),
        manifest: Some(configmap_manifest(sources)),
        notice: Some(format!("Saves the GitOps source list in the {GIT_SOURCES_CONFIGMAP} ConfigMap ({} namespace). Nothing is deployed until you press Sync now.", repo_fix::state_namespace())),
        ..Default::default()
    }
}

pub fn connect_action(token: &str, login: &str) -> Action {
    Action {
        kind: "applyManifest".into(),
        label: Some(format!("Connect GitHub as {login}")),
        manifest: Some(secret_manifest(token, login)),
        notice: Some(format!("Stores the token in the {GITHUB_SECRET} Secret ({} namespace). Rigel uses it to list your repos, clone them and open pull requests.", repo_fix::state_namespace())),
        ..Default::default()
    }
}

/// Link a workload to a folder: the provenance annotations (linkSource.ts).
pub fn link_action(ns: &str, name: &str, dep: &GitDeployment) -> Action {
    Action {
        kind: "linkSourceRepo".into(),
        name: Some(name.into()),
        namespace: Some(ns.into()),
        resource_kind: Some("deployment".into()),
        source: Some(dep.name.clone()),
        file_path: Some(dep.path.clone()),
        label: Some(format!("Link {name} to {}", dep.name)),
        ..Default::default()
    }
}

pub fn unlink_action(ns: &str, name: &str) -> Action {
    Action {
        kind: "unlinkSourceRepo".into(),
        name: Some(name.into()),
        namespace: Some(ns.into()),
        resource_kind: Some("deployment".into()),
        label: Some(format!("Unlink {name} from its GitOps source")),
        ..Default::default()
    }
}

pub fn propose_action(dep: &GitDeployment, file: &str, content: String) -> Action {
    Action {
        kind: "proposeRepoFix".into(),
        source: Some(dep.name.clone()),
        file_path: Some(file.into()),
        content: Some(content),
        title: Some(format!("Update {file}")),
        label: Some(format!("Open PR: Update {file}")),
        ..Default::default()
    }
}

pub fn repo_to_name(full_name: &str) -> String {
    slug(full_name.rsplit('/').next().unwrap_or(full_name))
}

pub const GENERIC_DIRS: [&str; 11] = ["k8s", "kubernetes", "deploy", "deployment", "manifests", "manifest", "kustomize", "base", "overlays", "prod", "production"];

/// A default folder name from a manifest path: the last segment that isn't a
/// generic dir like k8s/deploy/manifests.
pub fn derive_deploy_name(path: &str, repo_name: &str) -> String {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    if let Some(s) = segs.iter().rev().find(|s| !GENERIC_DIRS.contains(&s.to_lowercase().as_str())) {
        return slug(s);
    }
    slug(segs.last().copied().unwrap_or(repo_name))
}

/// "github.com/acme/infra" from a clone URL.
pub fn repo_label(url: &str) -> String {
    let mut s = url.trim_start_matches("https://").trim_start_matches("http://").to_string();
    if let Some(rest) = s.strip_prefix("git@") {
        s = rest.replacen(':', "/", 1);
    }
    s.trim_end_matches(".git").to_string()
}

pub fn repo_web_url(url: &str) -> Option<String> {
    let label = repo_label(url);
    let ok = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    let parts: Vec<&str> = label.splitn(4, '/').collect();
    (parts.len() >= 3 && parts[..3].iter().all(|p| ok(p))).then(|| format!("https://{label}"))
}

/// "owner/repo" as the GitHub API wants it (AddDeploymentDialog's strip).
pub fn repo_full_name(url: &str) -> String {
    let u = url.strip_suffix(".git").unwrap_or(url);
    u.strip_prefix("https://github.com/").or_else(|| u.strip_prefix("http://github.com/")).unwrap_or(u).to_string()
}

/// The first line of a sync error, without kubectl's "error: " prefix.
pub fn sync_error(message: Option<&str>) -> String {
    let line = message.unwrap_or_default().lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim();
    let line = match line.get(..6) {
        Some(p) if p.eq_ignore_ascii_case("error:") => line[6..].trim(),
        _ => line,
    };
    if line.is_empty() { "No reason recorded".into() } else { line.to_string() }
}

pub fn synced_at(dep: &GitDeployment) -> Option<chrono::DateTime<chrono::Utc>> {
    dep.last_synced_at.as_deref().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&chrono::Utc))
}

// ── rows ───────────────────────────────────────────────────────────────────

/// A folder synced from a repo, a repo with no folders yet, or a deployment no repo owns.
#[derive(Clone, Debug)]
pub enum Item {
    Folder(GitSource, GitDeployment),
    Repo(GitSource),
    Unlinked(String, String),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tone {
    Failing,
    Ok,
    Inactive,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub group: usize,
    pub tone: Tone,
    pub status: Option<String>,
    pub reason: Option<String>,
    pub problem: Option<(String, String)>,
}

impl Item {
    pub fn key(&self) -> String {
        match self {
            Item::Folder(s, d) => format!("folder/{}/{}", s.name, d.name),
            Item::Repo(s) => format!("repo/{}", s.name),
            Item::Unlinked(ns, n) => format!("unlinked/{ns}/{n}"),
        }
    }
    pub fn name(&self) -> String {
        match self {
            Item::Folder(s, d) => format!("{} / {}", s.name, d.name),
            Item::Repo(s) => s.name.clone(),
            Item::Unlinked(_, n) => n.clone(),
        }
    }
    pub fn source(&self) -> Option<&GitSource> {
        match self {
            Item::Folder(s, _) | Item::Repo(s) => Some(s),
            Item::Unlinked(..) => None,
        }
    }
    pub fn matches(&self, q: &str) -> bool {
        let q = q.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        let fields: Vec<&str> = match self {
            Item::Unlinked(ns, n) => vec![n, ns],
            Item::Repo(s) => vec![&s.name, &s.repo_url],
            Item::Folder(s, d) => vec![&s.name, &s.repo_url, &d.name, &d.path],
        };
        fields.iter().any(|f| f.to_lowercase().contains(&q))
    }
    pub fn summary(&self) -> Summary {
        let quiet = |group, reason: Option<&str>| Summary { group, tone: Tone::Inactive, status: None, reason: reason.map(String::from), problem: None };
        let Item::Folder(_, d) = self else {
            return if matches!(self, Item::Repo(_)) { quiet(NEVER, Some("No folders added yet")) } else { quiet(UNLINKED, None) };
        };
        if d.last_synced_at.is_none() {
            return quiet(NEVER, Some("Never synced"));
        }
        if d.last_status.as_deref() == Some("error") {
            let msg = d.last_message.as_deref().map(str::trim).filter(|m| !m.is_empty()).unwrap_or("kubectl didn't say why.");
            return Summary {
                group: FAILED,
                tone: Tone::Failing,
                status: Some("Sync failed".into()),
                reason: Some(sync_error(d.last_message.as_deref())),
                problem: Some(("The last sync failed".into(), format!("{msg} The cluster still runs whatever the previous successful sync applied."))),
            };
        }
        Summary { group: SYNCED, tone: Tone::Ok, status: None, reason: None, problem: None }
    }
}

/// Folders, repos without folders, then deployments no repo owns (in `ns`).
pub fn items(sources: &[GitSource], store: &Store, ns: Option<&str>) -> Vec<Item> {
    let mut out: Vec<Item> = sources.iter().flat_map(|s| s.deployments.iter().map(move |d| Item::Folder(s.clone(), d.clone()))).collect();
    out.extend(sources.iter().filter(|s| s.deployments.is_empty()).map(|s| Item::Repo(s.clone())));
    out.extend(store.deployments.values().filter(|d| ns.is_none_or(|n| n == d.namespace) && linked_source(&d.annotations).is_none()).map(|d| Item::Unlinked(d.namespace.clone(), d.name.clone())));
    out
}

pub fn linked_source(annotations: &Value) -> Option<&str> {
    annotations[SOURCE_REPO_ANNOTATION].as_str()
}

// ── GitHub API (the server's /api/git/repos, repo-tree, repo-file, account) ─

/// Percent-encode for a URL query value or path segment ('/' kept when `path`).
fn enc(s: &str, path: bool) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b'/' if path => "/".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Validate a token: GET /user → the login it belongs to.
pub fn token_login(token: &str) -> Result<String, String> {
    let v = repo_fix::github(token, "GET", "/user", None)?;
    v["login"].as_str().map(String::from).ok_or_else(|| "invalid token".into())
}

pub fn parse_github_repos(v: &Value) -> Vec<GithubRepo> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            Some(GithubRepo {
                full_name: r["full_name"].as_str()?.into(),
                clone_url: r["clone_url"].as_str()?.into(),
                default_branch: r["default_branch"].as_str().unwrap_or("main").into(),
                private: r["private"].as_bool() == Some(true),
            })
        })
        .collect()
}

/// The account's repos, newest-updated first, up to 10 pages of 100.
pub fn list_repos(token: &str) -> Result<Vec<GithubRepo>, String> {
    let mut out = Vec::new();
    for page in 1..=10 {
        let path = format!("/user/repos?per_page=100&sort=updated&affiliation=owner,collaborator,organization_member&page={page}");
        let v = match repo_fix::github(token, "GET", &path, None) {
            Ok(v) => v,
            Err(e) if page == 1 => return Err(e),
            Err(_) => break,
        };
        let got = parse_github_repos(&v);
        let n = v.as_array().map_or(0, |a| a.len());
        out.extend(got);
        if n < 100 {
            break;
        }
    }
    Ok(out)
}

/// Dirs first, then files, each alphabetical.
pub fn parse_repo_contents(v: &Value) -> Vec<RepoEntry> {
    let mut out: Vec<RepoEntry> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let ty = e["type"].as_str()?;
            (ty == "dir" || ty == "file").then(|| RepoEntry { name: e["name"].as_str().unwrap_or_default().into(), path: e["path"].as_str().unwrap_or_default().into(), dir: ty == "dir" })
        })
        .filter(|e| !e.name.is_empty() && !e.path.is_empty())
        .collect();
    out.sort_by(|a, b| b.dir.cmp(&a.dir).then(a.name.cmp(&b.name)));
    out
}

/// One directory level of a repo ("" = root).
pub fn list_tree(token: &str, owner_repo: &str, branch: &str, path: &str) -> Result<Vec<RepoEntry>, String> {
    let clean = path.trim_matches('/');
    let v = repo_fix::github(token, "GET", &format!("/repos/{owner_repo}/contents/{}?ref={}", enc(clean, true), enc(branch, false)), None)?;
    Ok(parse_repo_contents(&v))
}

/// One file's text.
pub fn read_file(token: &str, owner_repo: &str, branch: &str, path: &str) -> Result<String, String> {
    let rel = repo_fix::safe_file_path(path)?;
    let v = repo_fix::github(token, "GET", &format!("/repos/{owner_repo}/contents/{}?ref={}", enc(&rel, true), enc(branch, false)), None)?;
    let content = v["content"].as_str().ok_or("not a file")?;
    if v["encoding"].as_str() == Some("base64") {
        let clean: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes = base64::engine::general_purpose::STANDARD.decode(clean).map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        Ok(content.to_string())
    }
}

// ── sync (POST /api/git/sync) ──────────────────────────────────────────────

pub fn target(repo: &GitSource, dep: &GitDeployment) -> Target {
    Target { name: dep.name.clone(), repo_url: repo.repo_url.clone(), branch: repo.branch.clone(), path: dep.path.clone() }
}

/// Where a folder's manifests land in its checkout.
pub fn manifest_dir(t: &Target) -> String {
    let base = std::env::temp_dir().join("rigel-repos").join(&t.name);
    let path = normalize_manifest_path(&t.path).unwrap_or_else(|_| ".".into());
    if path == "." { base.to_string_lossy().into() } else { base.join(path).to_string_lossy().into() }
}

fn kubectl_argv(context: &str, args: &[&str]) -> Vec<String> {
    let mut v = vec!["kubectl".to_string()];
    if !context.is_empty() {
        v.extend(["--context".into(), context.into()]);
    }
    v.extend(args.iter().map(|s| s.to_string()));
    v
}

/// The commands a sync runs, for the sheet to show before it runs them.
pub fn sync_commands(context: &str, t: &Target) -> Vec<Vec<String>> {
    let dir = manifest_dir(t);
    let path = normalize_manifest_path(&t.path).unwrap_or_else(|_| ".".into());
    let repo = format!("{SOURCE_REPO_ANNOTATION}={}", t.name);
    let src = format!("{SOURCE_PATH_ANNOTATION}={path}");
    vec![
        kubectl_argv(context, &["apply", "-f", &dir, "-R"]),
        kubectl_argv(context, &["annotate", "-f", &dir, "-R", &repo, &src, "--overwrite"]),
        kubectl_argv(context, &["apply", "-f", "-"]),
    ]
}

#[derive(Clone, Debug)]
pub struct SyncResult {
    pub ok: bool,
    pub output: String,
    pub sha: Option<String>,
}

fn head_sha(dir: &std::path::Path) -> Option<String> {
    let r = repo_fix::git(&["-C", &dir.to_string_lossy(), "rev-parse", "HEAD"]);
    r.ok.then(|| r.output.trim().to_string())
}

/// Clone and `kubectl diff -R` (read only). Exit 1 means "there are
/// differences", which is a successful preview.
pub fn sync_diff(context: &str, t: &Target) -> SyncResult {
    let token = repo_fix::load_token(context);
    let dir = match repo_fix::checkout(t, token.as_deref(), true) {
        Ok(d) => d,
        Err(e) => return SyncResult { ok: false, output: e, sha: None },
    };
    let sha = head_sha(&dir);
    let argv = kubectl_argv(context, &["diff", "-f", &manifest_dir(t), "-R"]);
    match Command::new(find_program(&argv[0])).args(&argv[1..]).stdin(Stdio::null()).output() {
        Ok(o) => {
            let code = o.status.code().unwrap_or(2);
            let (out, err) = (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned());
            SyncResult { ok: code <= 1, output: if out.trim().is_empty() { err } else { out }, sha }
        }
        Err(e) => SyncResult { ok: false, output: format!("could not start kubectl: {e}"), sha },
    }
}

/// Clone, apply, stamp provenance (best effort), then record the result on
/// the folder in the source list. Runs only from the sync sheet's Apply.
pub fn sync_apply(context: &str, repo: &str, dep: &str) -> SyncResult {
    let sources = parse_sources(&repo_fix::load_sources(context));
    let Some((r, d)) = sources.iter().find(|s| s.name == repo).and_then(|r| r.deployments.iter().find(|d| d.name == dep).map(|d| (r, d))) else {
        return SyncResult { ok: false, output: "unknown deployment".into(), sha: None };
    };
    let t = target(r, d);
    let token = repo_fix::load_token(context);
    let cmds = sync_commands(context, &t);
    let res = match repo_fix::checkout(&t, token.as_deref(), true) {
        Err(e) => SyncResult { ok: false, output: e, sha: None },
        Ok(dir) => {
            let sha = head_sha(&dir);
            let r = crate::actions::execute(&cmds[0], None);
            if r.ok {
                let _ = crate::actions::execute(&cmds[1], None);
            }
            SyncResult { ok: r.ok, output: r.output, sha }
        }
    };
    let at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let next = record_sync(&sources, repo, dep, res.sha.clone(), res.ok, &res.output, at);
    let saved = crate::actions::execute(&cmds[2], Some(&configmap_manifest(&next)));
    if !saved.ok {
        eprintln!("rigel: could not record the sync of {dep}: {}", saved.output);
    }
    res
}

// ── "Link to repo" (git.ts planRepoLink / provenanceId, gitSources.ts resolveRepoLink) ─

/// The workload's provenance id: `<ns>-<deployment>` slug plus the first 7 hex
/// of sha256("<ns>/<deployment>"), so dash-ambiguous pairs never collide. It is
/// the GitDeployment name and the rigel.dev/source-repo value. <= 63 chars.
pub fn provenance_id(namespace: &str, deployment: &str) -> String {
    use sha2::{Digest, Sha256};
    let (ns, dep) = (namespace.trim(), deployment.trim());
    let hash: String = Sha256::digest(format!("{ns}/{dep}").as_bytes()).iter().take(4).map(|b| format!("{b:02x}")).collect::<String>()[..7].to_string();
    let s = slug(&format!("{ns}-{dep}"));
    let prefix: String = s.chars().take(63 - hash.len() - 1).collect::<String>().trim_end_matches('-').to_string();
    if prefix.is_empty() { hash } else { format!("{prefix}-{hash}") }
}

fn same_repo_url(a: &str, b: &str) -> bool {
    let norm = |u: &str| u.trim().trim_end_matches(".git").trim_end_matches('/').to_string();
    norm(a) == norm(b)
}

/// What linking writes: the new source list and the folder whose provenance
/// annotations get stamped on the Deployment.
#[derive(Clone, Debug, PartialEq)]
pub struct RepoLinkPlan {
    pub sources: Vec<GitSource>,
    pub dep: GitDeployment,
    /// "owner/name".
    pub repo: String,
}

/// `planRepoLink`: create or extend the repo's source with this workload's folder.
pub fn plan_repo_link(sources: &[GitSource], namespace: &str, deployment: &str, repo_url: &str, branch: &str, path: &str) -> Result<RepoLinkPlan, String> {
    let repo_url = repo_url.trim();
    if repo_url.is_empty() {
        return Err("repoURL is required".into());
    }
    let (ns, dep) = (namespace.trim(), deployment.trim());
    if ns.is_empty() || dep.is_empty() {
        return Err("namespace and deployment are required".into());
    }
    let (owner, repo) = repo_fix::parse_repo_slug(repo_url).ok_or_else(|| format!("could not parse owner/repo from repoURL: {repo_url}"))?;
    let repo_name = slug(&format!("{owner}-{repo}"));
    if repo_name.is_empty() {
        return Err("could not derive a source slug from the repo URL".into());
    }
    let source = provenance_id(ns, dep);
    let path = normalize_manifest_path(path)?;
    if let Some((o, _)) = find_by_deployment(sources, &source).filter(|(o, _)| o.name != repo_name) {
        return Err(format!("deployment id \"{source}\" is already linked to repo \"{}\"", o.name));
    }
    let existing = sources.iter().find(|s| s.name == repo_name);
    if let Some(e) = existing.filter(|e| !same_repo_url(&e.repo_url, repo_url)) {
        return Err(format!("source slug \"{repo_name}\" is already used by {}; cannot link a different repo ({repo_url}) under the same slug", e.repo_url));
    }
    let branch = Some(branch.trim()).filter(|b| !b.is_empty()).map(String::from).or_else(|| existing.map(|e| e.branch.clone())).unwrap_or_else(|| "main".into());
    let deployments = upsert_deployment(existing.map(|e| e.deployments.as_slice()).unwrap_or(&[]), &source, &path);
    let dep_entry = deployments.iter().find(|d| d.name == source).cloned().unwrap_or_default();
    let next = GitSource { name: repo_name.clone(), repo_url: repo_url.into(), branch, deployments };
    let merged = if existing.is_some() { sources.iter().map(|s| if s.name == repo_name { next.clone() } else { s.clone() }).collect() } else { sources.iter().cloned().chain([next]).collect() };
    Ok(RepoLinkPlan { sources: merged, dep: dep_entry, repo: format!("{owner}/{repo}") })
}

/// A workload's resolved link: (repo label "owner/name" or the URL, branch, path).
#[derive(Clone, Debug, PartialEq)]
pub struct RepoLink {
    pub source: String,
    pub repo_url: String,
    pub repo: Option<String>,
    pub branch: String,
    pub path: String,
}

/// `resolveRepoLink`: the source-repo annotation names a folder in a source;
/// a stamped source-path overrides the configured one. None when unstamped or
/// the source is gone.
pub fn resolve_repo_link(sources: &[GitSource], annotations: &Value) -> Option<RepoLink> {
    let source = linked_source(annotations)?.trim();
    if source.is_empty() {
        return None;
    }
    let stamped = annotations[SOURCE_PATH_ANNOTATION].as_str().unwrap_or("").trim();
    let (repo, dep) = find_by_deployment(sources, source)?;
    Some(RepoLink {
        source: source.into(),
        repo_url: repo.repo_url.clone(),
        repo: repo_fix::parse_repo_slug(&repo.repo_url).map(|(o, r)| format!("{o}/{r}")),
        branch: repo.branch.clone(),
        path: if stamped.is_empty() { dep.path.clone() } else { stamped.into() },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src() -> GitSource {
        GitSource { name: "acme-infra".into(), repo_url: "https://github.com/acme/infra.git".into(), branch: "main".into(), deployments: vec![] }
    }
    fn dep(name: &str, path: &str) -> GitDeployment {
        GitDeployment { name: name.into(), path: path.into(), ..Default::default() }
    }

    #[test]
    fn slugs_and_names() {
        assert_eq!(slug("My App"), "my-app");
        assert_eq!(slug("Foo_Bar.Baz"), "foo-bar-baz");
        assert_eq!(slug("  Hello World  "), "hello-world");
        assert_eq!(slug("--weird--"), "weird");
        assert_eq!(slug("!!!only!!!"), "only");
        assert_eq!(repo_to_name("octocat/Hello-World"), "hello-world");
        assert_eq!(repo_to_name("my-org/My_Cool.Repo"), "my-cool-repo");
        assert_eq!(repo_to_name("StandaloneRepo"), "standalonerepo");
    }

    #[test]
    fn derives_folder_names() {
        assert_eq!(derive_deploy_name("apps/marketing", "fallback"), "marketing");
        assert_eq!(derive_deploy_name("marketing/k8s", "fallback"), "marketing");
        assert_eq!(derive_deploy_name("api/deploy/manifests", "fallback"), "api");
        assert_eq!(derive_deploy_name("svc/kubernetes/base/overlays/prod", "fallback"), "svc");
        assert_eq!(derive_deploy_name("./apps/web", "fallback"), "web");
        assert_eq!(derive_deploy_name("k8s/base", "fallback"), "base");
        assert_eq!(derive_deploy_name(".", "My Repo"), "my-repo");
    }

    #[test]
    fn summarizes_by_last_sync() {
        let mut failed = dep("billing", "apps/billing");
        failed.last_synced_at = Some("2026-12-11T10:00:00Z".into());
        failed.last_status = Some("error".into());
        failed.last_message = Some("error: unknown field \"spec.replica\"\nmore".into());
        let s = Item::Folder(src(), failed).summary();
        assert_eq!((s.group, s.reason.as_deref()), (FAILED, Some("unknown field \"spec.replica\"")));
        let mut ok = dep("web", "apps/web");
        ok.last_synced_at = Some("2026-12-11T10:00:00Z".into());
        ok.last_status = Some("ok".into());
        assert_eq!(Item::Folder(src(), ok).summary().group, SYNCED);
        assert_eq!(Item::Folder(src(), dep("new", "apps/new")).summary().group, NEVER);
        assert_eq!(Item::Repo(src()).summary().reason.as_deref(), Some("No folders added yet"));
        assert_eq!(Item::Unlinked("prod".into(), "orphan".into()).summary().group, UNLINKED);
    }

    #[test]
    fn labels() {
        let s = src();
        assert_eq!(Item::Folder(s.clone(), dep("billing", "apps/billing")).name(), "acme-infra / billing");
        assert_eq!(repo_label(&s.repo_url), "github.com/acme/infra");
        assert_eq!(repo_label("git@github.com:acme/infra.git"), "github.com/acme/infra");
        assert_eq!(repo_web_url(&s.repo_url).as_deref(), Some("https://github.com/acme/infra"));
        assert_eq!(repo_web_url("file:///tmp/x"), None);
        assert_eq!(repo_full_name(&s.repo_url), "acme/infra");
        assert_eq!(sync_error(None), "No reason recorded");
        assert_eq!(sync_error(Some("\n  Error: boom\nx")), "boom");
    }

    #[test]
    fn parses_both_source_shapes() {
        let s = parse_sources(r#"[{"name":"r","repoURL":"u","branch":"dev","deployments":[{"name":"a","path":"k8s","lastStatus":"weird"},{"path":"x"}]},
            {"name":"legacy","repoURL":"u2","path":"deploy","lastSyncedSha":"abc","lastStatus":"ok"}, {"name": 3}]"#);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].deployments, vec![dep("a", "k8s")]);
        assert_eq!(s[1].branch, "main");
        assert_eq!(s[1].deployments[0].path, "deploy");
        assert_eq!(s[1].deployments[0].last_status.as_deref(), Some("ok"));
        assert!(parse_sources("nope").is_empty());
        // Round trip keeps the wire names.
        let out = serde_json::to_string(&s[1]).unwrap();
        assert!(out.contains("\"repoURL\":\"u2\"") && out.contains("\"lastSyncedSha\":\"abc\"") && !out.contains("lastMessage"));
    }

    #[test]
    fn saves_sources_like_the_server() {
        let base = save_source(&[], "Acme Infra", "https://github.com/acme/infra.git", "", &[("web".into(), "/apps/web/".into())]).unwrap();
        assert_eq!(base[0].name, "acme-infra");
        assert_eq!(base[0].branch, "main");
        assert_eq!(base[0].deployments, vec![dep("web", "apps/web")]);
        assert!(save_source(&base, "acme-infra", "u", "", &[("a".into(), ".".into()), ("A".into(), "x".into())]).unwrap_err().contains("duplicate"));
        assert!(save_source(&base, "other", "u", "", &[("web".into(), ".".into())]).unwrap_err().contains("already used by repo \"acme-infra\""));
        assert!(save_source(&base, "x", "u", "", &[("a".into(), "../etc".into())]).is_err());
        // Re-saving keeps sync history and the branch.
        let synced = record_sync(&base, "acme-infra", "web", Some("abc".into()), true, "", "t".into());
        let again = save_source(&synced, "acme-infra", "u", "", &[("web".into(), "apps/web2".into())]).unwrap();
        assert_eq!(again[0].deployments[0].last_synced_sha.as_deref(), Some("abc"));
        assert_eq!(again[0].deployments[0].path, "apps/web2");
        let more = save_deployment(&again, "acme-infra", "Billing", "apps/billing").unwrap();
        assert_eq!(more[0].deployments.len(), 2);
        assert!(save_deployment(&again, "nope", "x", ".").is_err());
        assert_eq!(remove_deployment(&more, "acme-infra", "web")[0].deployments.len(), 1);
        assert!(remove_source(&more, "acme-infra").is_empty());
    }

    #[test]
    fn records_sync_results() {
        let s = vec![GitSource { deployments: vec![dep("web", ".")], ..src() }];
        let failed = record_sync(&s, "acme-infra", "web", None, false, &"x".repeat(900), "t".into());
        let d = &failed[0].deployments[0];
        assert_eq!((d.last_status.as_deref(), d.last_message.as_ref().map(|m| m.len())), (Some("error"), Some(500)));
        let ok = record_sync(&failed, "acme-infra", "web", Some("sha".into()), true, "", "t2".into());
        assert_eq!(ok[0].deployments[0].last_message.as_deref(), Some(""));
        assert_eq!(ok[0].deployments[0].last_synced_sha.as_deref(), Some("sha"));
    }

    #[test]
    fn parses_github_listings() {
        let v: Value = serde_json::from_str(r#"[{"name":"b.yaml","path":"k8s/b.yaml","type":"file"},{"name":"z","path":"k8s/z","type":"dir"},{"name":"a","path":"k8s/a","type":"dir"},{"name":"l","path":"l","type":"symlink"}]"#).unwrap();
        let e = parse_repo_contents(&v);
        assert_eq!(e.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["a", "z", "b.yaml"]);
        let r: Value = serde_json::from_str(r#"[{"full_name":"a/b","clone_url":"https://github.com/a/b.git","private":true},{"full_name":"bad"}]"#).unwrap();
        assert_eq!(parse_github_repos(&r), vec![GithubRepo { full_name: "a/b".into(), default_branch: "main".into(), private: true, clone_url: "https://github.com/a/b.git".into() }]);
        assert_eq!(enc("feature/x y", false), "feature%2Fx%20y");
        assert_eq!(enc("k8s/a b", true), "k8s/a%20b");
    }

    #[test]
    fn manifests_and_commands() {
        let cm: Value = serde_json::from_str(&configmap_manifest(&[src()])).unwrap();
        assert_eq!(cm["metadata"]["name"], GIT_SOURCES_CONFIGMAP);
        assert_eq!(parse_sources(cm["data"]["sources.json"].as_str().unwrap()), vec![src()]);
        let sec: Value = serde_json::from_str(&secret_manifest("tok", "me")).unwrap();
        assert_eq!((sec["kind"].as_str(), sec["stringData"]["login"].as_str()), (Some("Secret"), Some("me")));
        let t = target(&src(), &dep("web", "apps/web"));
        let cmds = sync_commands("ctx", &t);
        assert_eq!(cmds[0][..4], ["kubectl", "--context", "ctx", "apply"]);
        assert!(cmds[0][5].ends_with("rigel-repos/web/apps/web"));
        assert!(cmds[1].contains(&"rigel.dev/source-path=apps/web".to_string()));
        let a = link_action("prod", "api", &dep("web", "apps/web"));
        assert_eq!(crate::actions::build_args(&a).unwrap(), ["annotate", "deployment/api", "rigel.dev/source-repo=web", "rigel.dev/source-path=apps/web", "-n", "prod", "--overwrite"]);
    }
    #[test]
    fn provenance_id_is_collision_resistant_and_bounded() {
        assert_eq!(provenance_id("default", "web"), "default-web-82b3ade");
        let (a, b) = (provenance_id("prod", "web-api"), provenance_id("prod-web", "api"));
        assert!(a.starts_with("prod-web-api-") && b.starts_with("prod-web-api-"));
        assert_ne!(a, b);
        let long = provenance_id(&"a".repeat(80), &"b".repeat(80));
        assert!(long.len() <= 63 && !long.contains("--"));
    }

    #[test]
    fn plan_repo_link_creates_extends_and_rejects() {
        let id = provenance_id("default", "web");
        let p = plan_repo_link(&[], "default", "web", "https://github.com/me/my-app.git", "main", "k8s/prod").unwrap();
        assert_eq!(p.repo, "me/my-app");
        assert_eq!(p.sources.len(), 1);
        assert_eq!(p.sources[0].name, "me-my-app");
        assert_eq!(p.dep, dep(&id, "k8s/prod"));

        let existing = vec![GitSource { name: "me-my-app".into(), repo_url: "https://github.com/me/my-app".into(), branch: "develop".into(), deployments: vec![dep("default-api-legacy", "k8s/api")] }];
        let p = plan_repo_link(&existing, "default", "web", "https://github.com/me/my-app", "", "k8s/web").unwrap();
        assert_eq!(p.sources[0].branch, "develop");
        assert_eq!(p.sources[0].deployments.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["default-api-legacy", id.as_str()]);
        let p = plan_repo_link(&existing, "default", "web", "https://github.com/me/my-app.git", "", "").unwrap();
        assert_eq!(p.dep.path, ".");

        let other = vec![GitSource { name: "me-other".into(), repo_url: "https://github.com/me/other".into(), branch: "main".into(), deployments: vec![dep(&id, ".")] }];
        assert!(plan_repo_link(&other, "default", "web", "https://github.com/me/my-app", "", "").unwrap_err().contains("already linked to repo \"me-other\""));
        let clash = vec![GitSource { name: "me-my-app".into(), repo_url: "https://github.com/me/my_app".into(), branch: "main".into(), deployments: vec![] }];
        assert!(plan_repo_link(&clash, "default", "web", "https://github.com/me/my-app", "", "").unwrap_err().contains("already used by https://github.com/me/my_app"));
        assert!(plan_repo_link(&[], "n", "d", "", "", "").unwrap_err().contains("repoURL is required"));
        assert!(plan_repo_link(&[], "", "d", "https://github.com/me/r", "", "").unwrap_err().contains("namespace and deployment"));
        assert!(plan_repo_link(&[], "n", "d", "not a url", "", "").unwrap_err().contains("owner/repo"));
        assert!(plan_repo_link(&[], "n", "d", "https://github.com/me/r", "", "../escape").unwrap_err().contains(".."));
    }

    #[test]
    fn resolve_repo_link_reads_annotations() {
        let sources = vec![GitSource { name: "me-r".into(), repo_url: "https://github.com/me/r".into(), branch: "main".into(), deployments: vec![dep("ns-app-1234567", "k8s")] }];
        assert_eq!(resolve_repo_link(&sources, &json!({})), None);
        assert_eq!(resolve_repo_link(&sources, &json!({SOURCE_REPO_ANNOTATION: "gone"})), None);
        let l = resolve_repo_link(&sources, &json!({SOURCE_REPO_ANNOTATION: "ns-app-1234567"})).unwrap();
        assert_eq!((l.repo.as_deref(), l.path.as_str()), (Some("me/r"), "k8s"));
        let l = resolve_repo_link(&sources, &json!({SOURCE_REPO_ANNOTATION: "ns-app-1234567", SOURCE_PATH_ANNOTATION: "over"})).unwrap();
        assert_eq!(l.path, "over");
    }
}
