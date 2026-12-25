//! Update checks for installed catalog apps. Ports packages/catalog/src/updates.ts
//! (version parsing, tag picking, the registry / moving-tag / GitHub Releases
//! tiers), apps/server/src/updates.ts (the per-image and per-chart result) and
//! apps/web/src/panels/catalog/updateTargets.ts (which workload and container
//! each installed app runs as, and how it updates).
//!
//! Tags come from the registry's own API (`/v2/<repo>/tags/list`), which lists
//! every tag. Docker Hub's website API only pages through recent pushes, and
//! apps that publish nightly builds push their releases off its first page.
//!
//! Network calls go through `curl`, like the Settings release check.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog_page::{CatalogApp, image_repo_path, repo_paths_match};
use crate::store::Store;

// ── image references and versions ──────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct ImageRef {
    pub registry: String,
    pub repository: String,
    pub tag: Option<String>,
}

pub fn parse_image_ref(raw: &str) -> Option<ImageRef> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let s = t.split('@').next().unwrap_or(t);
    let (mut host, mut rest) = ("docker.io".to_string(), s.to_string());
    if let Some((first, r)) = s.split_once('/')
        && (first == "localhost" || first.contains('.') || first.contains(':'))
    {
        host = first.to_string();
        rest = r.to_string();
    }
    let (mut repo, mut tag) = (rest.clone(), None);
    let from = rest.rfind('/').map_or(0, |i| i + 1);
    if let Some(c) = rest[from..].find(':') {
        repo = rest[..from + c].to_string();
        tag = Some(rest[from + c + 1..].to_string());
    }
    if host == "docker.io" && !repo.contains('/') {
        repo = format!("library/{repo}");
    }
    Some(ImageRef { registry: host, repository: repo, tag: tag.filter(|t| !t.is_empty()) })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub components: Vec<u64>,
    pub prerelease: bool,
}

const PRERELEASE: [&str; 8] = ["rc", "alpha", "beta", "pre", "dev", "snapshot", "nightly", "canary"];

fn strip_edges<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_matches(|c| chars.contains(c))
}

fn is_commit_hash(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.chars().all(|c| c.is_ascii_hexdigit()) && s.chars().any(|c| ('a'..='f').contains(&c))
}

fn numeric_split(tag: &str) -> (String, String) {
    let mut s = tag.trim().to_lowercase();
    if s.starts_with('v') {
        s.remove(0);
    }
    let i = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    (s[..i].to_string(), s[i..].to_string())
}

pub fn parse_version(tag: &str) -> Option<Version> {
    let low = tag.trim().to_lowercase();
    if low.is_empty() || is_commit_hash(&low) {
        return None;
    }
    let (core, suffix) = numeric_split(&low);
    let components: Vec<u64> = core.split('.').filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect();
    if components.is_empty() {
        return None;
    }
    let suf = strip_edges(&suffix, "-_.");
    Some(Version { components, prerelease: PRERELEASE.iter().any(|m| suf.starts_with(m)) })
}

pub fn version_less(l: &Version, r: &Version) -> bool {
    let n = l.components.len().max(r.components.len());
    for i in 0..n {
        let a = l.components.get(i).copied().unwrap_or(0);
        let b = r.components.get(i).copied().unwrap_or(0);
        if a != b {
            return a < b;
        }
    }
    if l.prerelease != r.prerelease {
        return l.prerelease;
    }
    l.components.len() < r.components.len()
}

pub fn tag_flavor(tag: &str) -> String {
    strip_edges(&numeric_split(tag).1, "-_.").to_string()
}

fn is_content_hash_flavor(f: &str) -> bool {
    let hex = |s: &str, min: usize, max: usize| (min..=max).contains(&s.len()) && s.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c));
    f.strip_prefix("sha").map(|r| r.strip_prefix('-').unwrap_or(r)).is_some_and(|r| hex(r, 6, usize::MAX)) || hex(f, 7, 40)
}

/// A flavor with the base image's own version removed, so `alpine3.22` and
/// `alpine3.24` (or `bookworm` and `trixie`) count as the same variant. Only
/// known base images: `pg14` and `pg16` are different apps to upgrade between.
fn flavor_key(f: &str) -> String {
    const DEBIAN: [&str; 5] = ["buster", "bullseye", "bookworm", "trixie", "forky"];
    const UBUNTU: [&str; 3] = ["focal", "jammy", "noble"];
    let numeric = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.');
    let mut out: Vec<String> = Vec::new();
    for tok in f.split('-') {
        let versioned = ["alpine", "debian", "ubuntu", "ls", "r"].into_iter().find(|b| tok.strip_prefix(b).is_some_and(numeric));
        if DEBIAN.contains(&tok) {
            out.push("debian#".into());
        } else if UBUNTU.contains(&tok) {
            out.push("ubuntu#".into());
        } else if let Some(b) = versioned {
            out.push(format!("{b}#"));
        } else if numeric(tok) && out.last().is_some_and(|l| l == "debian" || l == "ubuntu") {
            out.last_mut().unwrap().push('#');
        } else {
            out.push(tok.to_string());
        }
    }
    out.join("-")
}

/// The same variant of the image: equal flavors, or both build stamps.
fn same_variant(cand_tag: &str, cur_tag: &str) -> bool {
    let (cf, nf) = (tag_flavor(cur_tag), tag_flavor(cand_tag));
    if is_content_hash_flavor(&cf) { nf.is_empty() || is_content_hash_flavor(&nf) } else { flavor_key(&nf) == flavor_key(&cf) }
}

fn scheme_comparable(a: &Version, b: &Version) -> bool {
    let w = |v: &Version| v.components[0].to_string().len() as i64;
    (w(a) - w(b)).abs() <= 1
}

fn trimmed_zeros(c: &[u64]) -> Vec<u64> {
    let mut v = c.to_vec();
    while v.len() > 1 && v.last() == Some(&0) {
        v.pop();
    }
    v
}

fn comparable_upgrade(cand_tag: &str, cand: &Version, cur_tag: &str, cur: &Version) -> bool {
    if !same_variant(cand_tag, cur_tag) {
        return false;
    }
    if !scheme_comparable(cand, cur) {
        return false;
    }
    cand.components.len() <= cur.components.len().max(3)
}

/// The newest plain release tag. Tags with a single number (build dates, major
/// aliases) only count when nothing better is published.
pub fn newest_stable_tag(tags: &[String]) -> Option<String> {
    let mut best: Option<(&String, Version)> = None;
    for t in tags.iter().filter(|t| tag_flavor(t).is_empty()) {
        let Some(v) = parse_version(t).filter(|v| !v.prerelease) else { continue };
        let better = best.as_ref().is_none_or(|(_, b)| match (b.components.len() > 1, v.components.len() > 1) {
            (false, true) => true,
            (true, false) => false,
            _ => version_less(b, &v),
        });
        if better {
            best = Some((t, v));
        }
    }
    best.map(|(t, _)| t.clone())
}

/// Digit runs of a flavor, to pick `alpine3.24` over `alpine3.22` at one version.
fn flavor_numbers(tag: &str) -> Vec<u64> {
    tag_flavor(tag).split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect()
}

pub fn pick_latest(tags: &[String], current: &str) -> Option<String> {
    let cur = parse_version(current)?;
    let flavor = tag_flavor(current);
    // A shorter tag is a release of its own (`12.4` after `10.11.11`) unless a
    // longer one spells it out (`2.9` next to `2.9.1`).
    let aliases: HashSet<Vec<u64>> = tags
        .iter()
        .filter(|t| same_variant(t, current))
        .filter_map(|t| parse_version(t))
        .flat_map(|v| (1..v.components.len()).map(move |n| v.components[..n].to_vec()).collect::<Vec<_>>())
        .collect();
    let shorter = |v: &Version| v.components.len() < trimmed_zeros(&cur.components).len();
    let mut best: Option<(&String, Version)> = None;
    for t in tags {
        let Some(v) = parse_version(t).filter(|v| !v.prerelease) else { continue };
        if !version_less(&cur, &v) || !comparable_upgrade(t, &v, current, &cur) || (shorter(&v) && (v.components.len() < 2 || aliases.contains(&v.components))) {
            continue;
        }
        let better = best.as_ref().is_none_or(|(bt, b)| {
            let rank = |t: &str| (t.starts_with('v') == current.starts_with('v'), tag_flavor(t) == flavor, flavor_numbers(t));
            version_less(b, &v) || (!version_less(&v, b) && !is_content_hash_flavor(&flavor) && rank(t) > rank(bt))
        });
        if better {
            best = Some((t, v));
        }
    }
    best.map(|(t, _)| t.clone())
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    UpToDate(String),
    Available(String, String),
    Unknown(String),
}

/// "Up to date" only when there is something to compare with: another tag of
/// the same variant, or nothing but the running tag.
pub fn status_from_tags(current: &str, tags: &[String]) -> Status {
    if let Some(l) = pick_latest(tags, current) {
        return Status::Available(current.into(), l);
    }
    let Some(cur) = parse_version(current) else { return Status::Unknown(format!("The tag {current} isn\u{2019}t a version.")) };
    let mut stable = tags.iter().filter(|t| *t != current).filter_map(|t| parse_version(t).filter(|v| !v.prerelease).map(|v| (t, v))).peekable();
    if stable.peek().is_none() {
        return if tags.iter().any(|t| t == current) { Status::UpToDate(current.into()) } else { Status::Unknown("The registry lists no version tags for this image.".into()) };
    }
    if stable.any(|(t, v)| same_variant(t, current) && scheme_comparable(&v, &cur)) {
        Status::UpToDate(current.into())
    } else {
        Status::Unknown(format!("No other published tag follows the same pattern as {current}, so there is nothing to compare it with."))
    }
}

fn is_newer_release(cand: &Version, running: &Version) -> bool {
    let (a, b) = (trimmed_zeros(&running.components), trimmed_zeros(&cand.components));
    for i in 0..a.len().max(b.len()) {
        let (l, r) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if l != r {
            return r > l;
        }
    }
    false
}

pub fn status_from_release(image: &str, release_tag: &str) -> Option<Status> {
    let r = parse_image_ref(image)?;
    let rel = parse_version(release_tag)?;
    let tag = r.tag?;
    let run = parse_version(&tag)?;
    if !scheme_comparable(&run, &rel) {
        return None;
    }
    Some(if is_newer_release(&rel, &run) { Status::Available(tag, release_tag.into()) } else { Status::UpToDate(tag) })
}

pub fn owner_repo(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let path = rest.split_once('/')?.1;
    let parts: Vec<&str> = path.split(['/', '?', '#']).filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return None;
    }
    Some(format!("{}/{}", parts[0], parts[1].strip_suffix(".git").unwrap_or(parts[1])))
}

/// withTag: the running image with a new tag (digest dropped).
pub fn with_tag(image: &str, tag: &str) -> String {
    let s = image.split('@').next().unwrap_or(image);
    let from = s.rfind('/').map_or(0, |i| i + 1);
    let base = match s[from..].find(':') {
        Some(c) => &s[..from + c],
        None => s,
    };
    format!("{base}:{tag}")
}

/// majorUpgradeWarning.
pub fn major_upgrade_warning(current_image: &str, latest: &str) -> Option<String> {
    let cur = parse_version(&parse_image_ref(current_image)?.tag?)?;
    let next = parse_version(latest)?;
    let (from, to) = (cur.components[0], next.components[0]);
    (to > from).then(|| {
        format!("Major version jump (v{from} → v{to}). Major upgrades often need manual migration (database schema, config) and may not support skipping intermediate versions — review this app's upgrade notes before continuing.")
    })
}

/// runningImageDigest: the sha256 a pod pulled, from its imageID.
pub fn running_digest(image_id: &str) -> Option<String> {
    image_id.find("sha256:").map(|i| image_id[i..].to_string())
}

// ── the wire result ────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Version,
    Digest,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateResult {
    /// The image, or the Helm release for a chart check.
    pub image: String,
    pub current_tag: Option<String>,
    pub latest: Option<String>,
    pub update_available: bool,
    pub kind: Kind,
    pub reason: Option<String>,
    /// Chart name, for a Helm release.
    pub chart: Option<String>,
    /// `latest` is the app's upstream version, not a tag seen in this image's
    /// own registry (a mirror or fork), so it can't be swapped in with one click.
    #[serde(default)]
    pub upstream: bool,
}

impl UpdateResult {
    pub fn unknown(image: &str, current: Option<String>, reason: impl Into<String>) -> Self {
        UpdateResult { image: image.into(), current_tag: current, latest: None, update_available: false, kind: Kind::Unknown, reason: Some(reason.into()), chart: None, upstream: false }
    }
    fn from_status(image: &str, current: Option<String>, st: Status, kind: Kind) -> Self {
        let known = |c, latest: Option<String>| UpdateResult { image: image.into(), current_tag: Some(c), update_available: latest.is_some(), latest, kind, reason: None, chart: None, upstream: false };
        match st {
            Status::Unknown(r) => Self::unknown(image, current, r),
            Status::Available(c, l) => known(c, Some(l)),
            Status::UpToDate(c) => known(c, None),
        }
    }
    /// "1.2 → 1.3", or "newer latest" for a new build of the same tag.
    pub fn change_label(&self, latest: &str) -> String {
        match self.current_tag.as_deref() {
            Some(c) if c == latest => format!("newer {latest}"),
            c => format!("{} → {latest}", c.unwrap_or("?")),
        }
    }
    pub fn is_unknown(&self) -> bool {
        self.kind == Kind::Unknown
    }
}

// ── HTTP via curl ──────────────────────────────────────────────────────────

pub(crate) struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

fn http(url: &str, headers: &[(&str, String)], head: bool) -> Result<Resp, String> {
    // -I already prints the headers; -D - would print them a second time.
    http_with(url, headers, &[if head { "-I" } else { "-D-" }], 20)
}

fn http_with(url: &str, headers: &[(&str, String)], flags: &[&str], seconds: u32) -> Result<Resp, String> {
    let mut cmd = std::process::Command::new(crate::actions::find_program("curl"));
    cmd.args(["-sS", "-A", "rigel", "--max-time"]).arg(seconds.to_string()).args(flags);
    for (k, v) in headers {
        cmd.arg("-H").arg(format!("{k}: {v}"));
    }
    cmd.arg("--").arg(url);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut rest = text.as_str();
    // Skip interim header blocks (100 Continue, proxy CONNECT).
    loop {
        let Some(end) = rest.find("\r\n\r\n") else { return Err("malformed response".into()) };
        let block = &rest[..end];
        let after = &rest[end + 4..];
        if after.starts_with("HTTP/") {
            rest = after;
            continue;
        }
        let mut lines = block.lines();
        let status = lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|c| c.parse().ok()).unwrap_or(0);
        let headers = lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))).collect();
        return Ok(Resp { status, headers, body: after.to_string() });
    }
}

pub(crate) fn get_json(url: &str, headers: &[(&str, String)]) -> Result<(Resp, Value), String> {
    let r = http(url, headers, false)?;
    if !(200..300).contains(&r.status) {
        return Err(format!("registry returned HTTP {}", r.status));
    }
    let v = serde_json::from_str(&r.body).map_err(|_| "could not decode registry response".to_string())?;
    Ok((r, v))
}

const OCI_ACCEPT: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";

/// The host that serves a registry's API. lscr.io is LinuxServer's name for GHCR.
fn api_host(registry: &str) -> &str {
    match registry {
        "docker.io" | "index.docker.io" => "registry-1.docker.io",
        "lscr.io" => "ghcr.io",
        other => other,
    }
}

/// `WWW-Authenticate: Bearer realm="…",service="…",scope="…"` as the URL to
/// fetch an anonymous token from. None unless the realm is https.
pub fn token_url(challenge: &str) -> Option<String> {
    let (scheme, mut rest) = challenge.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let (mut realm, mut query) = (None, Vec::new());
    while let Some((k, after)) = rest.split_once("=\"") {
        let (v, tail) = after.split_once('"')?;
        match k.trim_matches([',', ' ']) {
            "realm" => realm = Some(v.to_string()),
            k @ ("service" | "scope") => query.push(format!("{k}={}", v.replace(' ', "%20"))),
            _ => {}
        }
        rest = tail;
    }
    let realm = realm.filter(|r| r.starts_with("https://"))?;
    Some(if query.is_empty() { realm } else { format!("{realm}{}{}", if realm.contains('?') { '&' } else { '?' }, query.join("&")) })
}

/// Read-only, anonymous access to one repository of any registry that speaks
/// the distribution API (Docker Hub, GHCR, Quay, GitLab, Codeberg, …).
struct Repo {
    host: String,
    repo: String,
    token: std::cell::RefCell<Option<String>>,
}

impl Repo {
    fn new(r: &ImageRef) -> Self {
        Repo { host: api_host(&r.registry).to_string(), repo: r.repository.clone(), token: Default::default() }
    }

    fn base(&self) -> String {
        format!("https://{}", self.host)
    }

    fn request(&self, url: &str, accept: Option<&str>, head: bool) -> Result<Resp, String> {
        let send = || {
            let mut headers: Vec<(&str, String)> = accept.map(|a| ("Accept", a.to_string())).into_iter().collect();
            if let Some(t) = self.token.borrow().as_ref() {
                headers.push(("Authorization", format!("Bearer {t}")));
            }
            http(url, &headers, head).map_err(|_| format!("Couldn\u{2019}t reach {}.", self.host))
        };
        let mut r = send()?;
        if r.status == 401
            && self.token.borrow().is_none()
            && let Some(url) = r.header("WWW-Authenticate").and_then(token_url)
            && let Ok((_, v)) = get_json(&url, &[])
            && let Some(t) = v["token"].as_str().or(v["access_token"].as_str())
        {
            *self.token.borrow_mut() = Some(t.to_string());
            r = send()?;
        }
        match r.status {
            200..300 => Ok(r),
            401 | 403 => Err(format!("{} needs a sign-in to read this image, so its versions can\u{2019}t be listed.", self.host)),
            404 => Err(format!("{} has no public image called {}.", self.host, self.repo)),
            429 => Err(format!("{} is limiting requests right now. Try again later.", self.host)),
            s => Err(format!("{} answered with an error (HTTP {s}).", self.host)),
        }
    }

    /// Every tag. An error rather than a partial list: a missing page could
    /// hide the newest release.
    fn tags(&self) -> Result<Vec<String>, String> {
        let base = self.base();
        let mut next = Some(format!("{base}/v2/{}/tags/list?n=1000", self.repo));
        let mut all = Vec::new();
        for _ in 0..200 {
            let Some(url) = next.take() else { return Ok(all) };
            let r = self.request(&url, None, false)?;
            let v: Value = serde_json::from_str(&r.body).map_err(|_| format!("{} sent a tag list Rigel couldn\u{2019}t read.", self.host))?;
            all.extend(v["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)));
            // Only on this host: the request carries its token.
            next = next_page(r.header("Link"), &base).filter(|u| u.starts_with(&format!("{base}/")));
        }
        Err("This image has too many tags to list.".into())
    }

    fn digest(&self, reference: &str) -> Option<String> {
        let r = self.request(&format!("{}/v2/{}/manifests/{reference}", self.base(), self.repo), Some(OCI_ACCEPT), true).ok()?;
        r.header("Docker-Content-Digest").map(str::to_string)
    }
}

/// The `Link: <…>; rel="next"` header, resolved against the registry.
pub fn next_page(link: Option<&str>, base: &str) -> Option<String> {
    for part in link?.split(',') {
        let part = part.trim();
        if !part.contains("rel=\"next\"") && !part.contains("rel=next") {
            continue;
        }
        let (lo, hi) = (part.find('<')?, part.find('>')?);
        let r = part.get(lo + 1..hi)?;
        return Some(if r.starts_with("http") { r.to_string() } else { format!("{base}{r}") });
    }
    None
}

/// The source repository a GHCR image's `org.opencontainers.image.source` label
/// names. None when it has none or it can't be read anonymously.
pub fn image_source(image: &str) -> Option<String> {
    const LABEL: &str = "org.opencontainers.image.source";
    let r = parse_image_ref(image).filter(|r| r.registry == "ghcr.io")?;
    let base = format!("https://ghcr.io/v2/{}", r.repository);
    let (_, tok) = get_json(&format!("https://ghcr.io/token?scope=repository:{}:pull", r.repository), &[]).ok()?;
    let auth = ("Authorization", format!("Bearer {}", tok["token"].as_str()?));
    let get = |reference: &str| get_json(&format!("{base}/manifests/{reference}"), &[auth.clone(), ("Accept", OCI_ACCEPT.to_string())]).ok().map(|(_, v)| v);
    let reference = image.split_once('@').map_or(r.tag.as_deref().unwrap_or("latest"), |(_, digest)| digest);
    let mut manifest = get(reference)?;
    if let Some(list) = manifest["manifests"].as_array() {
        let one = list.iter().find(|m| m["platform"]["os"] == "linux")?["digest"].as_str()?.to_string();
        manifest = get(&one)?;
    }
    if let Some(s) = manifest["annotations"][LABEL].as_str() {
        return Some(s.to_string());
    }
    // Blobs are served from storage, which refuses the registry's token.
    let blob = http(&format!("{base}/blobs/{}", manifest["config"]["digest"].as_str()?), std::slice::from_ref(&auth), false).ok()?;
    let config: Value = match blob.header("Location").filter(|_| (300..400).contains(&blob.status)) {
        Some(url) if url.starts_with("https://") => get_json(url, &[]).ok()?.1,
        _ => serde_json::from_str(&blob.body).ok()?,
    };
    config["config"]["Labels"][LABEL].as_str().map(str::to_string)
}

fn latest_release(owner_repo: &str) -> Result<String, String> {
    let (_, v) = get_json(&format!("https://api.github.com/repos/{owner_repo}/releases/latest"), &[("Accept", "application/vnd.github+json".into())])?;
    v["tag_name"].as_str().map(str::to_string).ok_or_else(|| "could not decode release".into())
}

/// Is `tag` a moving alias of `latest`, like `2` or `2.9` for `2.9.1`?
fn covers(tag: &Version, latest: &Version) -> bool {
    tag.components.len() < latest.components.len() && latest.components.starts_with(&tag.components)
}

/// `tag` written the way the running tag is (`v1.2` against `1.2`).
fn in_style_of(tag: &str, current: &str) -> String {
    let bare = tag.strip_prefix('v').unwrap_or(tag);
    if current.starts_with('v') { format!("v{bare}") } else { bare.to_string() }
}

/// A version tag against its own registry.
fn check_version_tag(repo: &Repo, tag: &str, running_digest: Option<&str>) -> Status {
    let tags = match repo.tags() {
        Ok(t) => t,
        Err(e) => return Status::Unknown(e),
    };
    let st = status_from_tags(tag, &tags);
    // `:2` may already have pulled 2.9.1.
    if let Status::Available(_, latest) = &st
        && let (Some(c), Some(l), Some(running)) = (parse_version(tag), parse_version(latest), running_digest)
        && covers(&c, &l)
        && repo.digest(latest).as_deref() == Some(running)
    {
        return Status::UpToDate(tag.into());
    }
    st
}

/// A tag that moves to each new build (`latest`, `stable`), unlike a pinned
/// build (`sha-4bfc5bb`).
fn is_channel(tag: &str) -> bool {
    !tag.chars().any(|c| c.is_ascii_digit()) && !is_commit_hash(&tag.to_lowercase())
}

/// A tag that isn't a version, by digest.
fn check_moving_tag(repo: &Repo, tag: &str, running_digest: Option<&str>) -> Status {
    let Some(running) = running_digest else { return Status::Unknown(format!("The tag {tag} isn\u{2019}t a version, and no running pod shows which build it pulled.")) };
    // Only a tag that moves says anything by matching itself.
    let own = if is_channel(tag) { repo.digest(tag) } else { None };
    if own.as_deref() == Some(running) {
        return Status::UpToDate(tag.into());
    }
    let tags = match repo.tags() {
        Ok(t) => t,
        Err(e) => return Status::Unknown(e),
    };
    let Some(newest) = newest_stable_tag(&tags) else {
        // No versions (Excalidraw): a newer build of the same tag.
        if own.is_some() {
            return Status::Available(tag.into(), tag.into());
        }
        // Builds only (`sha-…`): `latest` is the only thing to compare with.
        return match repo.digest("latest") {
            Some(d) if d == running => Status::UpToDate(tag.into()),
            Some(_) => Status::Unknown(format!("This image publishes builds, not versions. The newest build is not the one tagged {tag}.")),
            None => Status::Unknown("The registry lists no version tags for this image.".into()),
        };
    };
    match repo.digest(&newest) {
        Some(d) if d == running => Status::UpToDate(tag.into()),
        Some(_) => Status::Available(tag.into(), newest),
        None => Status::Unknown(format!("Couldn\u{2019}t read which build {newest} is.")),
    }
}

/// One running image of `app`: its own registry first, then the app's upstream
/// image and GitHub releases, for a mirror, a fork or a private registry.
pub fn check_image(image: &str, running_digest: Option<&str>, app: Option<&CatalogApp>) -> UpdateResult {
    let Some(r) = parse_image_ref(image) else { return UpdateResult::unknown(image, None, "This workload has no image to check.") };
    let tag = r.tag.clone().unwrap_or_else(|| "latest".into());
    let current = Some(tag.clone());
    let repo = Repo::new(&r);
    if parse_version(&tag).is_none() {
        return UpdateResult::from_status(image, current, check_moving_tag(&repo, &tag, running_digest), Kind::Digest);
    }
    let own = check_version_tag(&repo, &tag, running_digest);
    let mirror = app.is_some_and(|a| !a.match_images.iter().any(|m| repo_paths_match(&image_repo_path(image), &image_repo_path(m))));
    // A mirror can be behind upstream with nothing newer of its own.
    if let Some(app) = app
        && (matches!(own, Status::Unknown(_)) || (mirror && matches!(own, Status::UpToDate(_))))
    {
        let upstream = mirror
            .then(|| app.match_images.iter().filter_map(|m| parse_image_ref(m)).filter_map(|m| Repo::new(&m).tags().ok()).map(|tags| status_from_tags(&tag, &tags)).find(|s| !matches!(s, Status::Unknown(_))))
            .flatten()
            .or_else(|| {
                let url = app.repo_url.as_deref().filter(|u| u.starts_with("https://github.com/"))?;
                match status_from_release(image, &latest_release(&owner_repo(url)?).ok()?)? {
                    Status::Available(c, l) => Some(Status::Available(c, in_style_of(&l, &tag))),
                    s => Some(s),
                }
            });
        match upstream {
            Some(st @ Status::Available(..)) => return UpdateResult { upstream: true, ..UpdateResult::from_status(image, current, st, Kind::Version) },
            Some(st @ Status::UpToDate(_)) => return UpdateResult::from_status(image, current, st, Kind::Version),
            _ => {}
        }
    }
    UpdateResult::from_status(image, current, own, Kind::Version)
}

/// Every tag of an image's repository, where the registry can list them.
pub fn image_tags(image: &str) -> Option<Vec<String>> {
    Repo::new(&parse_image_ref(image)?).tags().ok()
}

/// Every version of `chart` in a Helm repo index (parseChartIndexVersions).
pub fn chart_index_versions(index: &str, chart: &str) -> Option<Vec<String>> {
    let docs = yaml_rust2::YamlLoader::load_from_str(index).ok()?;
    let entries = &docs.first()?["entries"];
    if entries.as_hash().is_none() {
        return None;
    }
    Some(entries[chart].as_vec().map(|l| l.iter().filter_map(|e| e["version"].as_str().filter(|v| !v.is_empty()).map(str::to_string)).collect()).unwrap_or_default())
}

/// Every version of `chart` its repo's index.yaml lists. Follows redirects,
/// like Helm: many repos moved behind one.
pub fn repo_chart_versions(repo_url: &str, chart: &str) -> Result<Vec<String>, String> {
    let r = http_with(&format!("{}/index.yaml", repo_url.trim_end_matches('/')), &[], &["-D-", "-L", "--proto-redir", "=http,https", "--compressed"], 60)
        .map_err(|e| format!("Couldn\u{2019}t reach the chart repo at {repo_url}: {e}"))?;
    if !(200..300).contains(&r.status) {
        return Err(format!("The chart repo at {repo_url} answered with HTTP {}.", r.status));
    }
    let versions = chart_index_versions(&r.body, chart).ok_or_else(|| format!("The chart repo at {repo_url} sent an index Rigel couldn\u{2019}t read."))?;
    if versions.is_empty() { Err(format!("The chart repo at {repo_url} doesn\u{2019}t list a chart called {chart}.")) } else { Ok(versions) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HelmVia {
    pub release: String,
    pub namespace: String,
    pub repo_name: String,
    pub repo_url: String,
    pub chart: String,
    /// (chart, version) the release runs now, from the store.
    pub deployed: Option<(String, String)>,
}

/// The chart a release runs, asked from Helm. Only for when the release isn't
/// in the store. Not `helm status`: its JSON leaves the chart out.
fn chart_from_helm(h: &HelmVia, context: &str) -> Result<(String, String), String> {
    let mut args = vec!["get".to_string(), "metadata".into(), "-n".into(), h.namespace.clone(), "-o".into(), "json".into()];
    if !context.is_empty() {
        args.extend(["--kube-context".into(), context.into()]);
    }
    args.extend(["--".into(), h.release.clone()]);
    let out = crate::actions::command("helm").args(&args).output().map_err(|e| format!("couldn\u{2019}t start helm: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    parse_helm_metadata(&out.stdout).ok_or_else(|| "helm didn\u{2019}t report its chart".into())
}

fn parse_helm_metadata(json: &[u8]) -> Option<(String, String)> {
    let v: Value = serde_json::from_slice(json).ok()?;
    Some((v["chart"].as_str()?.to_string(), v["version"].as_str()?.to_string()))
}

/// One Helm release against its chart repo.
pub fn check_chart(h: &HelmVia, context: &str) -> UpdateResult {
    let label = format!("{}/{}", h.namespace, h.release);
    let unknown = |cur: Option<String>, reason: String| UpdateResult { chart: Some(h.chart.clone()), ..UpdateResult::unknown(&label, cur, reason) };
    if !crate::helm::dns1123(&h.release) || !crate::helm::dns1123(&h.namespace) {
        return unknown(None, "The release and namespace must be valid Kubernetes names.".into());
    }
    if !(h.repo_url.starts_with("https://") || h.repo_url.starts_with("http://")) {
        return unknown(None, "The chart repo must be an http(s) address.".into());
    }
    let (name, version) = match h.deployed.clone().map_or_else(|| chart_from_helm(h, context), Ok) {
        Ok(c) => c,
        Err(e) => return unknown(None, format!("Couldn\u{2019}t read the Helm release {label}: {e}")),
    };
    if name != h.chart {
        return unknown(Some(version), format!("The release {label} runs the chart {name}, not {}.", h.chart));
    }
    let versions = match repo_chart_versions(&h.repo_url, &h.chart) {
        Ok(v) => v,
        Err(e) => return unknown(Some(version), e),
    };
    let st = status_from_tags(&version, &versions);
    UpdateResult { chart: Some(h.chart.clone()), ..UpdateResult::from_status(&label, Some(version), st, Kind::Version) }
}

// ── update targets (updateTargets.ts) ──────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum Via {
    Image,
    Helm(HelmVia),
    Blocked(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub app_id: String,
    pub image: String,
    pub workload_name: String,
    pub workload_kind: &'static str,
    pub namespace: String,
    pub container: String,
    pub running_digest: Option<String>,
    /// The `helm.sh/chart` label, which changes when the release is upgraded.
    pub chart_label: Option<String>,
    pub via: Via,
}

impl Target {
    /// What a saved check result belongs to: the Helm release at its chart
    /// version, or the image (with the pulled build, for a moving tag). It
    /// changes when the app is updated, so an old result never outlives it.
    pub fn key(&self) -> String {
        match &self.via {
            Via::Helm(h) => format!("helm:{}/{}@{}", h.namespace, h.release, h.deployed.as_ref().map(|(_, v)| v.as_str()).or(self.chart_label.as_deref()).unwrap_or_default()),
            _ => match parse_image_ref(&self.image).and_then(|r| r.tag).and_then(|t| parse_version(&t)) {
                Some(_) => self.image.clone(),
                None => format!("{}#{}", self.image, self.running_digest.as_deref().unwrap_or_default()),
            },
        }
    }
}

/// A workload with what update detection needs.
#[derive(Clone, Debug)]
pub struct Wl {
    pub kind: &'static str,
    pub name: String,
    pub namespace: String,
    pub labels: Value,
    pub annotations: Value,
    /// (container name, image)
    pub containers: Vec<(String, String)>,
}

impl Wl {
    pub fn bound(&self) -> Option<&str> {
        self.annotations["rigel.dev/catalog-app"].as_str().filter(|s| !s.is_empty())
    }
    pub fn bound_container(&self) -> Option<&str> {
        self.annotations["rigel.dev/catalog-container"].as_str().filter(|s| !s.is_empty())
    }
}

fn containers_of(v: &Value) -> Vec<(String, String)> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| Some((c["name"].as_str()?.to_string(), c["image"].as_str().unwrap_or_default().to_string())))
        .collect()
}

/// Deployments → StatefulSets → DaemonSets, in scan order.
pub fn scan(store: &Store) -> Vec<Wl> {
    let mut out: Vec<Wl> = store
        .deployments
        .values()
        .map(|d| Wl { kind: "deployment", name: d.name.clone(), namespace: d.namespace.clone(), labels: d.labels.clone(), annotations: d.annotations.clone(), containers: containers_of(&d.containers) })
        .collect();
    for (kind, label) in [("statefulsets", "statefulset"), ("daemonsets", "daemonset")] {
        for v in store.raw.get(kind).into_iter().flat_map(|m| m.values()) {
            let m = &v["metadata"];
            out.push(Wl {
                kind: label,
                name: m["name"].as_str().unwrap_or_default().to_string(),
                namespace: m["namespace"].as_str().unwrap_or("default").to_string(),
                labels: m["labels"].clone(),
                annotations: m["annotations"].clone(),
                containers: containers_of(&v["spec"]["template"]["spec"]["containers"]),
            });
        }
    }
    out
}

/// updateVia: image swap, Helm chart upgrade, or blocked.
pub fn update_via(app: &CatalogApp, w: &Wl) -> Via {
    let helm_managed = w.labels["app.kubernetes.io/managed-by"].as_str() == Some("Helm");
    let release = w.annotations["meta.helm.sh/release-name"].as_str().filter(|s| !s.is_empty());
    let rel_ns = w.annotations["meta.helm.sh/release-namespace"].as_str().unwrap_or(&w.namespace).to_string();
    if let Some(i) = app.install.as_ref().filter(|i| i.mode == "helm") {
        let (Some(repo_name), Some(repo_url), Some(chart)) = (i.repo_name.clone().filter(|s| !s.is_empty()), i.repo_url.clone().filter(|s| !s.is_empty()), i.chart.clone().filter(|s| !s.is_empty())) else {
            return Via::Blocked(format!("{} installs from a Helm chart, but its catalog entry has no chart repo/name to upgrade with.", app.name));
        };
        let (true, Some(release)) = (helm_managed, release) else {
            return Via::Blocked(format!("{} installs from a Helm chart, but this workload has no Helm release metadata — upgrade it with helm, not by swapping the image.", app.name));
        };
        return Via::Helm(HelmVia { release: release.into(), namespace: rel_ns, repo_name, repo_url, chart, deployed: None });
    }
    if helm_managed {
        let which = release.map(|r| format!(" {rel_ns}/{r}")).unwrap_or_default();
        return Via::Blocked(format!("Managed by Helm release{which} — upgrade the chart; swapping the image would drift the release."));
    }
    Via::Image
}

/// updateTargets: a linked workload first, else the first image match. Of
/// several linked workloads, the one running the app's own image leads.
pub fn targets(apps: &[CatalogApp], wls: &[Wl], pods: &[(String, String)]) -> Vec<Target> {
    let digest_for = |repo: &str| pods.iter().find(|(img, _)| repo_paths_match(&image_repo_path(img), repo)).map(|(_, d)| d.clone());
    let make = |app: &CatalogApp, w: &Wl, (name, image): &(String, String)| Target {
        app_id: app.id.clone(),
        image: image.clone(),
        workload_name: w.name.clone(),
        workload_kind: w.kind,
        namespace: w.namespace.clone(),
        container: name.clone(),
        running_digest: digest_for(&image_repo_path(image)),
        chart_label: w.labels["helm.sh/chart"].as_str().map(str::to_string),
        via: update_via(app, w),
    };
    // The workload and container running one of the app's images, in catalog order.
    fn image_hit<'a>(app: &CatalogApp, wls: &[&'a Wl]) -> Option<(&'a Wl, &'a (String, String))> {
        app.match_images.iter().find_map(|m| {
            let cand = image_repo_path(m);
            wls.iter().find_map(|w| w.containers.iter().find(|(n, i)| !n.is_empty() && !i.is_empty() && repo_paths_match(&image_repo_path(i), &cand)).map(|c| (*w, c)))
        })
    }
    let mut bound: HashMap<&str, Vec<&Wl>> = HashMap::new();
    let named: Vec<&Wl> = wls.iter().filter(|w| !w.name.is_empty()).collect();
    for w in &named {
        if let Some(id) = w.bound() {
            bound.entry(id).or_default().push(w);
        }
    }
    let mut out = Vec::new();
    for app in apps {
        let linked = bound.get(app.id.as_str()).and_then(|ws| {
            // A container picked by hand wins, then the app's own image.
            let by_hand = ws.iter().find_map(|w| w.bound_container().and_then(|want| w.containers.iter().find(|(n, i)| n == want && !i.is_empty())).map(|c| (*w, c)));
            let own = image_hit(app, ws);
            let first = || ws.iter().find_map(|w| w.containers.iter().find(|(n, i)| !n.is_empty() && !i.is_empty()).map(|c| (*w, c)));
            if ws.len() == 1 { by_hand.or(own) } else { own.or(by_hand) }.or_else(first)
        });
        if let Some((w, c)) = linked.or_else(|| image_hit(app, &named)) {
            out.push(make(app, w, c));
        }
    }
    out
}

/// The other containers to move with `t` when its image goes to a new tag, as
/// (workload, container, image).
pub fn companions<'a>(t: &Target, lockstep: &[String], wls: &'a [Wl]) -> Vec<(&'a Wl, &'a str, &'a str)> {
    let main_repo = image_repo_path(&t.image);
    let inst = |w: &Wl| w.labels["app.kubernetes.io/instance"].as_str().map(str::to_string);
    let main_inst = wls.iter().find(|w| w.name == t.workload_name && w.namespace == t.namespace && w.kind == t.workload_kind).and_then(inst);
    let org = |image: &str| parse_image_ref(image).and_then(|r| r.repository.rsplit_once('/').map(|(o, _)| (r.registry.clone(), o.to_string()))).filter(|(_, o)| o != "library");
    let version_tag = |image: &str| parse_image_ref(image).and_then(|r| r.tag).filter(|t| parse_version(t).is_some());
    let (main_org, main_tag) = (org(&t.image), version_tag(&t.image));
    let mut out = Vec::new();
    for w in wls.iter().filter(|w| w.labels["app.kubernetes.io/managed-by"].as_str() != Some("Helm")) {
        let linked = w.bound() == Some(t.app_id.as_str());
        let near = w.namespace == t.namespace;
        if (!linked && !near) || w.bound().is_some_and(|b| b != t.app_id) {
            continue;
        }
        for (c, img) in &w.containers {
            if near && w.name == t.workload_name && w.kind == t.workload_kind && *c == t.container {
                continue;
            }
            let repo = image_repo_path(img);
            let same_repo = repo_paths_match(&repo, &main_repo);
            let locked = !same_repo && lockstep.iter().any(|l| repo_paths_match(&repo, &image_repo_path(l)));
            let same_version = main_tag.is_some() && version_tag(img) == main_tag;
            let moves = if linked {
                same_repo || locked || same_version
            } else {
                (locked && (main_inst.is_none() || inst(w) == main_inst))
                    || (same_repo && main_inst.is_some() && inst(w) == main_inst)
                    || (same_version && main_org.is_some() && org(img) == main_org && inst(w) == main_inst)
            };
            if moves {
                out.push((w, c.as_str(), img.as_str()));
            }
        }
    }
    out
}

// ── finding an app that isn't detected ─────────────────────────────────────

/// Images other apps bring along; a match on name alone doesn't make them the app.
const INFRA: [&str; 16] = [
    "postgres", "postgresql", "pgvector", "redis", "valkey", "mysql", "mariadb", "mongo", "mongodb", "memcached", "clickhouse", "clickhouse-server", "elasticsearch", "opensearch", "rabbitmq", "busybox",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Likeness {
    /// Only the name points at the app.
    Name,
    /// Its image or labels name the app.
    Strong,
}

/// Does `w` look like it runs `app`? For workloads the image match missed.
pub fn likeness(app: &CatalogApp, w: &Wl) -> Option<Likeness> {
    let id = app.id.as_str();
    let is_id = |s: &str| s.eq_ignore_ascii_case(id);
    let starts = |s: &str| s.to_lowercase().strip_prefix(id).is_some_and(|r| r.is_empty() || r.starts_with(['-', '_', '.']));
    let infra = w.containers.iter().all(|(_, i)| INFRA.contains(&image_repo_path(i).rsplit('/').next().unwrap_or_default()));
    if infra {
        return None;
    }
    let image = w.containers.iter().any(|(_, i)| parse_image_ref(i).is_some_and(|r| r.repository.split('/').any(starts)));
    let label = ["app.kubernetes.io/name", "app.kubernetes.io/part-of", "app"].iter().any(|k| w.labels[*k].as_str().is_some_and(is_id)) || w.labels["helm.sh/chart"].as_str().is_some_and(starts);
    if image || label {
        Some(Likeness::Strong)
    } else if starts(&w.name) || (is_id(&w.namespace) && w.containers.len() == 1) {
        Some(Likeness::Name)
    } else {
        None
    }
}

/// Unlinked workloads that look like `app`, the surest first.
pub fn suggest<'a>(app: &CatalogApp, wls: &'a [Wl]) -> Vec<(&'a Wl, Likeness)> {
    let mut out: Vec<(&Wl, Likeness)> = wls.iter().filter(|w| !w.name.is_empty() && w.bound().is_none()).filter_map(|w| likeness(app, w).map(|l| (w, l))).collect();
    out.sort_by(|a, b| b.1.cmp(&a.1));
    out
}

/// (image, running digest) per pod container, for the moving-tag tier.
pub fn pod_digests(store: &Store) -> Vec<(String, String)> {
    store.pods.values().flat_map(|p| p.containers.iter().filter_map(|c| running_digest(&c.image_id).map(|d| (c.image.clone(), d)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn image_refs() {
        let r = parse_image_ref("nextcloud:29-apache").unwrap();
        assert_eq!((r.registry.as_str(), r.repository.as_str(), r.tag.as_deref()), ("docker.io", "library/nextcloud", Some("29-apache")));
        let r = parse_image_ref("ghcr.io/x/y:v1.2.3@sha256:ab").unwrap();
        assert_eq!((r.registry.as_str(), r.repository.as_str(), r.tag.as_deref()), ("ghcr.io", "x/y", Some("v1.2.3")));
        let r = parse_image_ref("localhost:5000/app").unwrap();
        assert_eq!((r.registry.as_str(), r.tag), ("localhost:5000", None));
        assert_eq!(with_tag("ghcr.io/x/y:v1.2.3", "v1.3.0"), "ghcr.io/x/y:v1.3.0");
        assert_eq!(with_tag("nextcloud:29-apache", "30"), "nextcloud:30");
        assert_eq!(with_tag("repo/app@sha256:ab", "v2"), "repo/app:v2");
        assert_eq!(with_tag("localhost:5000/app", "v2"), "localhost:5000/app:v2");
    }

    #[test]
    fn versions() {
        assert!(parse_version("latest").is_none());
        assert!(parse_version("abcdef1").is_none());
        assert!(parse_version("1.2.3-rc1").unwrap().prerelease);
        assert!(!parse_version("16-alpine").unwrap().prerelease);
        assert!(version_less(&parse_version("1.2.3-rc1").unwrap(), &parse_version("1.2.3").unwrap()));
        assert_eq!(tag_flavor("v2.34.2-amd64"), "amd64");
        assert_eq!(tag_flavor("v2.33.8"), "");
    }

    #[test]
    fn picking() {
        let t = tags(&["v2.1.4", "v2.2.0", "v2.3.0-rc1", "v3.0.0-amd64", "2026061506", "latest"]);
        assert_eq!(pick_latest(&t, "v2.1.4").as_deref(), Some("v2.2.0"));
        assert_eq!(status_from_tags("v2.2.0", &t), Status::UpToDate("v2.2.0".into()));
        assert!(matches!(status_from_tags("1.0", &tags(&["latest", "1.1-rc1"])), Status::Unknown(_)));
        assert_eq!(pick_latest(&tags(&["16-alpine", "17-alpine", "17-bookworm"]), "16-alpine").as_deref(), Some("17-alpine"));
        assert_eq!(pick_latest(&tags(&["39", "4.124.0"]), "4.123.0").as_deref(), Some("4.124.0"));
        assert_eq!(newest_stable_tag(&tags(&["2.43.0-alpine", "2.42.0", "2.41.0", "2026122112", "39"])).as_deref(), Some("2.42.0"));
        assert_eq!(status_from_release("x/y:1.23", "v1.23.0"), Some(Status::UpToDate("1.23".into())));
        assert_eq!(status_from_release("x/y:1.23", "v1.24.0"), Some(Status::Available("1.23".into(), "v1.24.0".into())));
        assert_eq!(owner_repo("https://github.com/plausible/analytics.git").as_deref(), Some("plausible/analytics"));
        assert!(major_upgrade_warning("nextcloud:29", "34").is_some());
        assert!(major_upgrade_warning("nextcloud:29", "29.1").is_none());
    }

    #[test]
    fn base_image_versions_are_one_variant() {
        let t = tags(&["6.9.1-alpine3.22", "6.9.3-alpine3.23", "6.9.3-alpine3.24", "6.9.4", "6.9.5-pg16"]);
        assert_eq!(pick_latest(&t, "6.9.1-alpine3.22").as_deref(), Some("6.9.3-alpine3.24"));
        assert_eq!(pick_latest(&tags(&["16-bookworm", "17-trixie"]), "16-bookworm").as_deref(), Some("17-trixie"));
        assert_eq!(flavor_key("debian-12-r5"), "debian#-r#");
        assert_ne!(flavor_key("pg14"), flavor_key("pg16"));
    }

    #[test]
    fn a_project_can_shorten_its_versions() {
        assert_eq!(pick_latest(&tags(&["10.11.11", "12.3", "12.4", "13"]), "10.11.11").as_deref(), Some("12.4"));
        assert_eq!(pick_latest(&tags(&["1.3.0", "v1.3.0"]), "v1.2.0").as_deref(), Some("v1.3.0"));
        assert_eq!(pick_latest(&tags(&["2.8.1", "2.9", "2.9.1"]), "2.8.1").as_deref(), Some("2.9.1"));
    }

    #[test]
    fn channels_move_and_builds_do_not() {
        assert!(is_channel("latest") && is_channel("stable-alpine"));
        assert!(!is_channel("sha-4bfc5bb") && !is_channel("abcdefa"));
        let r = UpdateResult::from_status("a/b:latest", None, Status::Available("latest".into(), "latest".into()), Kind::Digest);
        assert_eq!(r.change_label("latest"), "newer latest");
    }

    #[test]
    fn up_to_date_needs_something_to_compare_with() {
        assert_eq!(status_from_tags("1.2", &tags(&["1.2"])), Status::UpToDate("1.2".into()));
        assert_eq!(status_from_tags("1.2", &tags(&["1.1", "1.2"])), Status::UpToDate("1.2".into()));
        assert!(matches!(status_from_tags("1.2-custom", &tags(&["1.2-custom", "1.3", "1.4"])), Status::Unknown(_)));
        assert!(matches!(status_from_tags("1.2", &tags(&["2026122112", "2026122113"])), Status::Unknown(_)));
        let v = |s: &str| parse_version(s).unwrap();
        assert!(covers(&v("2"), &v("2.9.1")) && !covers(&v("2.9.1"), &v("2.9.1")) && !covers(&v("2"), &v("3.0")));
        assert_eq!((in_style_of("v1.4", "1.3"), in_style_of("1.4", "v1.3")), ("1.4".into(), "v1.4".into()));
    }

    #[test]
    fn registry_challenges() {
        assert_eq!(
            token_url(r#"Bearer realm="https://auth.docker.io/token",service="registry.docker.io",scope="repository:a/b:pull,push""#).as_deref(),
            Some("https://auth.docker.io/token?service=registry.docker.io&scope=repository:a/b:pull,push")
        );
        assert_eq!(token_url(r#"Bearer realm="http://x/token""#), None);
        assert_eq!(token_url("Basic realm=\"x\""), None);
        assert_eq!((api_host("docker.io"), api_host("lscr.io"), api_host("quay.io")), ("registry-1.docker.io", "ghcr.io", "quay.io"));
    }

    #[test]
    fn several_linked_workloads() {
        let app: CatalogApp = serde_json::from_value(serde_json::json!({
            "id": "baserow", "name": "Baserow", "tagline": "", "category": "database", "matchImages": ["baserow/baserow", "baserow/backend"],
            "requirements": {"cpuRequest": "100m", "memoryRequest": "64Mi"}
        }))
        .unwrap();
        let w = |name: &str, image: &str, app: Option<&str>| Wl {
            kind: "deployment",
            name: name.into(),
            namespace: "tables".into(),
            labels: Value::Null,
            annotations: app.map(|a| serde_json::json!({"rigel.dev/catalog-app": a})).unwrap_or_default(),
            containers: vec![("main".into(), image.into())],
        };
        let b = Some("baserow");
        let wls = vec![w("cache", "redis:7", b), w("front", "registry.example.com/web:2.2.2", b), w("api", "baserow/backend:2.2.2", b), w("jobs", "baserow/backend:2.2.1", b), w("other", "acme/other:2.2.2", None)];
        let t = &targets(std::slice::from_ref(&app), &wls, &[])[0];
        assert_eq!(t.workload_name, "api");
        // The same image and the same version move along; the cache and strangers stay.
        let moved: Vec<&str> = companions(t, &[], &wls).iter().map(|(w, _, _)| w.name.as_str()).collect();
        assert_eq!(moved, ["front", "jobs"]);
    }

    #[test]
    fn spots_an_undetected_app() {
        let app: CatalogApp = serde_json::from_value(serde_json::json!({
            "id": "plane", "name": "Plane", "tagline": "", "category": "x", "matchImages": ["makeplane/plane-backend"],
            "requirements": {"cpuRequest": "100m", "memoryRequest": "64Mi"}
        }))
        .unwrap();
        let w = |name: &str, image: &str, labels: Value| Wl { kind: "deployment", name: name.into(), namespace: "x".into(), labels, annotations: Value::Null, containers: vec![("main".into(), image.into())] };
        assert_eq!(likeness(&app, &w("web", "ghcr.io/me/plane-web:1", Value::Null)), Some(Likeness::Strong));
        assert_eq!(likeness(&app, &w("web", "me/web:1", serde_json::json!({"app.kubernetes.io/name": "plane"}))), Some(Likeness::Strong));
        assert_eq!(likeness(&app, &w("plane-web", "me/web:1", Value::Null)), Some(Likeness::Name));
        assert_eq!(likeness(&app, &w("control-plane", "me/planes:1", Value::Null)), None);
        assert_eq!(likeness(&app, &w("plane-db", "postgres:16", serde_json::json!({"app": "plane"}))), None);
    }

    /// Every app at its catalog version against the live registries:
    /// `cargo test live_registry -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_registry_checks() {
        let check = |a: &'static CatalogApp| {
            let ours = |i: &str| a.match_images.iter().any(|c| repo_paths_match(&image_repo_path(i), &image_repo_path(c)));
            let manifest = a.install.as_ref()?.manifest.as_deref()?;
            let image = manifest.lines().filter_map(|l| l.trim().strip_prefix("image: ")).find(|i| ours(i))?;
            let r = check_image(image, None, Some(a));
            println!("{:<16} {image} -> {} {}", a.id, r.latest.as_deref().unwrap_or(if r.is_unknown() { "?" } else { "up to date" }), r.reason.unwrap_or_default());
            Some(())
        };
        std::thread::scope(|s| {
            for a in crate::catalog_page::catalog() {
                s.spawn(move || check(a));
            }
        });
        // A Helm app behind its chart repo, at the version from its release.
        let plane = HelmVia {
            release: "plane".into(),
            namespace: "apps".into(),
            repo_name: "plane".into(),
            repo_url: "https://raw.githubusercontent.com/makeplane/helm-charts/gh-pages".into(),
            chart: "plane-ce".into(),
            deployed: Some(("plane-ce".into(), "1.0.0".into())),
        };
        let r = check_chart(&plane, "");
        println!("plane chart 1.0.0 -> {:?} {:?}", r.latest, r.reason);
        assert!(r.update_available);
        // An image with no versions: the build behind `latest`, and an older one.
        let image = "excalidraw/excalidraw:latest";
        let now = Repo::new(&parse_image_ref(image).unwrap()).digest("latest");
        assert!(!check_image(image, now.as_deref(), None).update_available);
        assert_eq!(check_image(image, Some("sha256:old"), None).latest.as_deref(), Some("latest"));
    }

    /// `helm status -o json` leaves the chart out, so the version has to come
    /// from the release itself (or `helm get metadata`).
    #[test]
    fn helm_release_versions() {
        let app = crate::catalog_page::catalog().iter().find(|a| a.id == "plane").unwrap();
        let w = Wl {
            kind: "deployment",
            name: "plane-api".into(),
            namespace: "apps".into(),
            labels: serde_json::json!({"app.kubernetes.io/managed-by": "Helm"}),
            annotations: serde_json::json!({"meta.helm.sh/release-name": "plane", "meta.helm.sh/release-namespace": "apps"}),
            containers: vec![("api".into(), "makeplane/plane-backend:v1.4.2".into())],
        };
        let mut t = targets(std::slice::from_ref(app), &[w], &[]).remove(0);
        let before = t.key();
        let Via::Helm(h) = &mut t.via else { panic!("not a Helm target") };
        h.deployed = Some(("plane-ce".into(), "1.6.2".into()));
        // The key follows the release's version, so an upgrade drops the old result.
        assert_eq!(t.key(), "helm:apps/plane@1.6.2");
        assert_ne!(t.key(), before);
        assert_eq!(parse_helm_metadata(br#"{"name":"plane","chart":"plane-ce","version":"1.6.2","appVersion":"1.4.2"}"#), Some(("plane-ce".into(), "1.6.2".into())));
        assert_eq!(parse_helm_metadata(br#"{"name":"plane","info":{"status":"deployed"}}"#), None);
    }

    #[test]
    fn ghcr_link_and_index() {
        assert_eq!(next_page(Some("</v2/x/y/tags/list?last=v1&n=100>; rel=\"next\""), "https://ghcr.io").as_deref(), Some("https://ghcr.io/v2/x/y/tags/list?last=v1&n=100"));
        assert_eq!(next_page(None, "https://ghcr.io"), None);
        let idx = "apiVersion: v1\nentries:\n  signoz:\n    - version: 0.50.0\n    - version: 0.49.1\n  other:\n    - version: 1.0.0\n";
        assert_eq!(chart_index_versions(idx, "signoz").unwrap(), tags(&["0.50.0", "0.49.1"]));
        assert_eq!(chart_index_versions(idx, "none").unwrap(), Vec::<String>::new());
        assert!(chart_index_versions("- a", "x").is_none());
        assert_eq!(running_digest("docker-pullable://nginx@sha256:abc").as_deref(), Some("sha256:abc"));
    }

    #[test]
    fn via_and_targets() {
        let app: CatalogApp = serde_json::from_value(serde_json::json!({
            "id": "memos", "name": "Memos", "tagline": "", "category": "x", "matchImages": ["neosmemo/memos"],
            "requirements": {"cpuRequest": "100m", "memoryRequest": "64Mi"}
        }))
        .unwrap();
        let w = |name: &str, image: &str, labels: Value, ann: Value| Wl { kind: "deployment", name: name.into(), namespace: "apps".into(), labels, annotations: ann, containers: vec![("main".into(), image.into())] };
        let wls = vec![w("other", "nginx:1", Value::Null, serde_json::json!({"rigel.dev/catalog-app": "memos"})), w("memos", "neosmemo/memos:0.22.0", Value::Null, Value::Null)];
        let t = targets(std::slice::from_ref(&app), &wls, &[]);
        assert_eq!(t[0].workload_name, "other");
        assert_eq!(t[0].via, Via::Image);
        let t = targets(std::slice::from_ref(&app), &wls[1..], &[("neosmemo/memos:0.22.0".into(), "sha256:1".into())]);
        assert_eq!((t[0].workload_name.as_str(), t[0].running_digest.as_deref()), ("memos", Some("sha256:1")));
        let helm = w("memos", "neosmemo/memos:0.22.0", serde_json::json!({"app.kubernetes.io/managed-by": "Helm"}), serde_json::json!({"meta.helm.sh/release-name": "m"}));
        assert!(matches!(update_via(&app, &helm), Via::Blocked(r) if r.contains("apps/m")));
    }
}
