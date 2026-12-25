//! Update checks for installed catalog apps. Ports packages/catalog/src/updates.ts
//! (version parsing, tag picking, the registry / moving-tag / GitHub Releases
//! tiers), apps/server/src/updates.ts (the per-image and per-chart result) and
//! apps/web/src/panels/catalog/updateTargets.ts (which workload and container
//! each installed app runs as, and how it updates).
//!
//! Network calls go through `curl`, like the Settings release check.

use std::collections::HashMap;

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
    let (cf, nf) = (tag_flavor(cur_tag), tag_flavor(cand_tag));
    if is_content_hash_flavor(&cf) {
        if !nf.is_empty() && !is_content_hash_flavor(&nf) {
            return false;
        }
    } else if nf != cf {
        return false;
    }
    if !scheme_comparable(cand, cur) {
        return false;
    }
    if cand.components.len() < trimmed_zeros(&cur.components).len() {
        return false;
    }
    cand.components.len() <= cur.components.len().max(3)
}

pub fn newest_stable_tag(tags: &[String], flavorless_only: bool) -> Option<String> {
    let mut best: Option<(&String, Version)> = None;
    for t in tags {
        let Some(v) = parse_version(t).filter(|v| !v.prerelease) else { continue };
        if flavorless_only && !tag_flavor(t).is_empty() {
            continue;
        }
        if best.as_ref().is_none_or(|(_, b)| version_less(b, &v)) {
            best = Some((t, v));
        }
    }
    best.map(|(t, _)| t.clone())
}

/// The tag whose digest a moving `tag` is compared with: the newest version tag,
/// or `latest` itself when the image publishes no version tags (Excalidraw).
/// Comparing `latest` with itself only says something when the digest the pod
/// pulled is known, so without one there's nothing to compare.
fn moving_tag_target(tags: &[String], tag: &str, running_digest: Option<&str>) -> Option<String> {
    newest_stable_tag(tags, true).or_else(|| (tag == "latest" && running_digest.is_some()).then(|| tag.to_string()))
}

pub fn pick_latest(tags: &[String], current: &str) -> Option<String> {
    let cur = parse_version(current)?;
    let mut best: Option<(&String, Version)> = None;
    for t in tags {
        let Some(v) = parse_version(t).filter(|v| !v.prerelease) else { continue };
        if !version_less(&cur, &v) || !comparable_upgrade(t, &v, current, &cur) {
            continue;
        }
        if best.as_ref().is_none_or(|(_, b)| version_less(b, &v)) {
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

pub fn status_from_tags(current: &str, tags: &[String]) -> Status {
    if !tags.iter().any(|t| parse_version(t).is_some_and(|v| !v.prerelease)) {
        return Status::Unknown("registry returned no comparable version tags".into());
    }
    match pick_latest(tags, current) {
        Some(l) => Status::Available(current.into(), l),
        None => Status::UpToDate(current.into()),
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

#[derive(Clone, Debug, PartialEq)]
pub struct UpdateResult {
    /// The image, or the Helm release for a chart check.
    pub image: String,
    pub current_tag: Option<String>,
    pub latest: Option<String>,
    pub update_available: bool,
    /// "version" | "digest" | "unknown"
    pub kind: &'static str,
    pub reason: Option<String>,
    /// Chart name, for a Helm release.
    pub chart: Option<String>,
}

impl UpdateResult {
    pub fn unknown(image: &str, current: Option<String>, reason: impl Into<String>) -> Self {
        UpdateResult { image: image.into(), current_tag: current, latest: None, update_available: false, kind: "unknown", reason: Some(reason.into()), chart: None }
    }
    fn from_status(image: &str, current: Option<String>, st: Option<Status>, digest: bool) -> Self {
        let kind = if digest { "digest" } else { "version" };
        match st {
            None => Self::unknown(image, current, "could not determine an update for this image"),
            Some(Status::Unknown(r)) => Self::unknown(image, current, r),
            Some(Status::Available(c, l)) => UpdateResult { image: image.into(), current_tag: Some(c), latest: Some(l), update_available: true, kind, reason: None, chart: None },
            Some(Status::UpToDate(c)) => UpdateResult { image: image.into(), current_tag: Some(c), latest: None, update_available: false, kind, reason: None, chart: None },
        }
    }
    /// "1.2 → 1.3", or "newer latest" for a new build of the same tag.
    pub fn change_label(&self, latest: &str) -> String {
        match self.current_tag.as_deref() {
            Some(c) if c == latest => format!("newer {latest}"),
            c => format!("{} → {latest}", c.unwrap_or("?")),
        }
    }
    /// Shown as current right after the user updated it (no re-check).
    pub fn just_updated(image: &str) -> Self {
        UpdateResult { image: image.into(), current_tag: None, latest: None, update_available: false, kind: "version", reason: None, chart: None }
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
    let mut cmd = std::process::Command::new(crate::actions::find_program("curl"));
    cmd.args(["-sS", "--max-time", "20", "-A", "rigel"]);
    // -I already prints the headers; -D - would print them a second time.
    cmd.arg(if head { "-I" } else { "-D-" });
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

#[derive(Clone, Copy, PartialEq)]
enum Registry {
    DockerHub,
    Ghcr,
}

fn registry(host: &str) -> Option<Registry> {
    match host {
        "docker.io" | "registry-1.docker.io" | "index.docker.io" => Some(Registry::DockerHub),
        "ghcr.io" => Some(Registry::Ghcr),
        _ => None,
    }
}

fn token(reg: Registry, repo: &str) -> Result<String, String> {
    let url = match reg {
        Registry::DockerHub => format!("https://auth.docker.io/token?service=registry.docker.io&scope=repository:{repo}:pull"),
        Registry::Ghcr => format!("https://ghcr.io/token?scope=repository:{repo}:pull"),
    };
    let (_, v) = get_json(&url, &[])?;
    v["token"].as_str().map(str::to_string).ok_or_else(|| "could not decode registry token".into())
}

/// GHCR's `Link: <…>; rel="next"` header, resolved against the registry.
pub fn next_page(link: Option<&str>, base: &str) -> Option<String> {
    for part in link?.split(',') {
        let part = part.trim();
        if !part.contains("rel=\"next\"") && !part.contains("rel=next") {
            continue;
        }
        let (lo, hi) = (part.find('<')?, part.find('>')?);
        let r = &part[lo + 1..hi];
        return Some(if r.starts_with("http") { r.to_string() } else { format!("{base}{r}") });
    }
    None
}

/// The source repository a GHCR image's `org.opencontainers.image.source` label
/// names. None when it has none or it can't be read anonymously.
pub fn image_source(image: &str) -> Option<String> {
    const LABEL: &str = "org.opencontainers.image.source";
    let r = parse_image_ref(image).filter(|r| registry(&r.registry) == Some(Registry::Ghcr))?;
    let base = format!("https://ghcr.io/v2/{}", r.repository);
    let auth = ("Authorization", format!("Bearer {}", token(Registry::Ghcr, &r.repository).ok()?));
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

fn list_tags(reg: Registry, repo: &str) -> Result<Vec<String>, String> {
    match reg {
        Registry::DockerHub => {
            let (_, v) = get_json(&format!("https://hub.docker.com/v2/repositories/{repo}/tags?page_size=100&ordering=last_updated"), &[])?;
            let results = v["results"].as_array().ok_or("could not decode registry tag list")?;
            Ok(results.iter().filter_map(|r| r["name"].as_str().map(str::to_string)).collect())
        }
        Registry::Ghcr => {
            let tok = token(reg, repo)?;
            let base = "https://ghcr.io";
            let mut next = Some(format!("{base}/v2/{repo}/tags/list?n=100"));
            let mut all = Vec::new();
            let mut pages = 0;
            while let Some(url) = next.take() {
                if pages >= 50 {
                    break;
                }
                let (r, v) = get_json(&url, &[("Authorization", format!("Bearer {tok}"))])?;
                all.extend(v["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)));
                next = next_page(r.header("Link"), base);
                pages += 1;
            }
            Ok(all)
        }
    }
}

fn resolve_digest(reg: Registry, repo: &str, reference: &str) -> Result<Option<String>, String> {
    let tok = token(reg, repo)?;
    let host = match reg {
        Registry::DockerHub => "registry-1.docker.io",
        Registry::Ghcr => "ghcr.io",
    };
    let r = http(&format!("https://{host}/v2/{repo}/manifests/{reference}"), &[("Authorization", format!("Bearer {tok}")), ("Accept", OCI_ACCEPT.into())], true)?;
    if !(200..300).contains(&r.status) {
        return Err(format!("registry returned HTTP {}", r.status));
    }
    Ok(r.header("Docker-Content-Digest").map(str::to_string))
}

fn latest_release(owner_repo: &str) -> Result<String, String> {
    let (_, v) = get_json(&format!("https://api.github.com/repos/{owner_repo}/releases/latest"), &[("Accept", "application/vnd.github+json".into())])?;
    v["tag_name"].as_str().map(str::to_string).ok_or_else(|| "could not decode release".into())
}

/// The repoURL of the catalog app whose matchImages cover `image` (repoURLForImage).
fn repo_url_for_image(image: &str) -> Option<String> {
    let run = image_repo_path(image);
    crate::catalog_page::catalog().iter().find(|a| a.match_images.iter().any(|m| repo_paths_match(&run, &image_repo_path(m)))).and_then(|a| a.repo_url.clone())
}

/// One image through the three tiers (server/updates.ts resolveImage).
pub fn check_image(image: &str, running_digest: Option<&str>) -> UpdateResult {
    let r = parse_image_ref(image);
    let current = r.as_ref().and_then(|r| r.tag.clone());
    let Some(r) = r else { return UpdateResult::unknown(image, None, "could not determine an update for this image") };
    let reg = registry(&r.registry);
    // Tier 1: registry version tags.
    if let (Some(tag), Some(reg)) = (&r.tag, reg)
        && tag != "latest"
        && parse_version(tag).is_some()
        && let Ok(tags) = list_tags(reg, &r.repository)
    {
        return UpdateResult::from_status(image, current, Some(status_from_tags(tag, &tags)), false);
    }
    // Tier 1.5: a moving tag, by digest.
    if let (Some(tag), Some(reg)) = (&r.tag, reg)
        && parse_version(tag).is_none()
        && let Ok(tags) = list_tags(reg, &r.repository)
        && let Some(newest) = moving_tag_target(&tags, tag, running_digest)
        && let Ok(Some(newest_digest)) = resolve_digest(reg, &r.repository, &newest)
    {
        let cur = running_digest.map(str::to_string).or_else(|| resolve_digest(reg, &r.repository, tag).ok().flatten());
        if let Some(cur) = cur {
            let st = if cur == newest_digest { Status::UpToDate(tag.clone()) } else { Status::Available(tag.clone(), newest) };
            return UpdateResult::from_status(image, current, Some(st), true);
        }
    }
    // Tier 2: GitHub Releases of the app's repo.
    let st = repo_url_for_image(image)
        .filter(|u| u.split_once("://").is_some_and(|(_, rest)| rest.split('/').next() == Some("github.com")))
        .and_then(|u| owner_repo(&u))
        .and_then(|repo| latest_release(&repo).ok())
        .and_then(|rel| status_from_release(image, &rel));
    UpdateResult::from_status(image, current, st, false)
}

/// Every tag of an image's repository, where the registry can list them.
pub fn image_tags(image: &str) -> Option<Vec<String>> {
    let r = parse_image_ref(image)?;
    list_tags(registry(&r.registry)?, &r.repository).ok()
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

/// Every version of `chart` its repo's index.yaml lists.
pub fn repo_chart_versions(repo_url: &str, chart: &str) -> Result<Vec<String>, String> {
    let index = http(&format!("{}/index.yaml", repo_url.trim_end_matches('/')), &[], false).ok().filter(|r| (200..300).contains(&r.status));
    index.and_then(|r| chart_index_versions(&r.body, chart)).ok_or_else(|| format!("could not read the chart index at {repo_url}"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct HelmVia {
    pub release: String,
    pub namespace: String,
    pub repo_name: String,
    pub repo_url: String,
    pub chart: String,
}

/// One Helm release against its chart repo (server/updates.ts resolveChart).
pub fn check_chart(h: &HelmVia, context: &str) -> UpdateResult {
    let label = format!("{}/{}", h.namespace, h.release);
    let unknown = |cur: Option<String>, reason: String| UpdateResult { chart: Some(h.chart.clone()), ..UpdateResult::unknown(&label, cur, reason) };
    if !crate::helm::dns1123(&h.release) || !crate::helm::dns1123(&h.namespace) {
        return unknown(None, "release and namespace must be valid DNS-1123 names".into());
    }
    if !(h.repo_url.starts_with("https://") || h.repo_url.starts_with("http://")) {
        return unknown(None, "repo URL must be an http(s) URL".into());
    }
    let mut args = vec!["status".to_string(), "-n".into(), h.namespace.clone(), "-o".into(), "json".into()];
    if !context.is_empty() {
        args.extend(["--kube-context".into(), context.into()]);
    }
    args.extend(["--".into(), h.release.clone()]);
    let out = std::process::Command::new(crate::actions::find_program("helm")).args(&args).output();
    let meta = out.ok().filter(|o| o.status.success()).and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok()).map(|v| v["chart"]["metadata"].clone());
    let (Some(name), Some(version)) = (meta.as_ref().and_then(|m| m["name"].as_str()), meta.as_ref().and_then(|m| m["version"].as_str())) else {
        return unknown(None, format!("could not read Helm release {label}"));
    };
    if name != h.chart {
        return unknown(Some(version.into()), format!("release {label} runs chart {name}, not {}", h.chart));
    }
    let Ok(versions) = repo_chart_versions(&h.repo_url, &h.chart) else {
        return unknown(Some(version.into()), format!("could not read the chart index at {}", h.repo_url));
    };
    let mut r = match status_from_tags(version, &versions) {
        Status::Unknown(reason) => return unknown(Some(version.into()), reason),
        st => UpdateResult::from_status(&label, Some(version.into()), Some(st), false),
    };
    r.chart = Some(h.chart.clone());
    r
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
    pub via: Via,
}

impl Target {
    /// updateKey: the Helm release, or the image.
    pub fn key(&self) -> String {
        match &self.via {
            Via::Helm(h) => format!("helm:{}/{}", h.namespace, h.release),
            _ => self.image.clone(),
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
        return Via::Helm(HelmVia { release: release.into(), namespace: rel_ns, repo_name, repo_url, chart });
    }
    if helm_managed {
        let which = release.map(|r| format!(" {rel_ns}/{r}")).unwrap_or_default();
        return Via::Blocked(format!("Managed by Helm release{which} — upgrade the chart; swapping the image would drift the release."));
    }
    Via::Image
}

/// updateTargets: the bound workload first, else the first image match.
pub fn targets(apps: &[CatalogApp], wls: &[Wl], pods: &[(String, String)]) -> Vec<Target> {
    let digest_for = |repo: &str| pods.iter().find(|(img, _)| repo_paths_match(&image_repo_path(img), repo)).map(|(_, d)| d.clone());
    let mut bound: HashMap<&str, &Wl> = HashMap::new();
    for w in wls {
        if let Some(id) = w.bound() {
            bound.entry(id).or_insert(w);
        }
    }
    let mut out = Vec::new();
    for app in apps {
        if let Some(w) = bound.get(app.id.as_str()).filter(|w| !w.name.is_empty()) {
            let list: Vec<&(String, String)> = w.containers.iter().filter(|(n, i)| !n.is_empty() && !i.is_empty()).collect();
            let picked = w
                .bound_container()
                .and_then(|want| list.iter().find(|(n, _)| n == want))
                .or_else(|| (list.len() == 1).then(|| &list[0]))
                .or_else(|| app.match_images.iter().find_map(|m| list.iter().find(|(_, i)| repo_paths_match(&image_repo_path(i), &image_repo_path(m)))))
                .or_else(|| list.first());
            if let Some((name, image)) = picked {
                out.push(Target {
                    app_id: app.id.clone(),
                    image: image.clone(),
                    workload_name: w.name.clone(),
                    workload_kind: w.kind,
                    namespace: w.namespace.clone(),
                    container: name.clone(),
                    running_digest: digest_for(&image_repo_path(image)),
                    via: update_via(app, w),
                });
                continue;
            }
        }
        let hit = app.match_images.iter().find_map(|m| {
            let cand = image_repo_path(m);
            wls.iter().filter(|w| !w.name.is_empty()).find_map(|w| w.containers.iter().find(|(n, i)| !n.is_empty() && !i.is_empty() && repo_paths_match(&image_repo_path(i), &cand)).map(|c| (w, c)))
        });
        if let Some((w, (name, image))) = hit {
            out.push(Target {
                app_id: app.id.clone(),
                image: image.clone(),
                workload_name: w.name.clone(),
                workload_kind: w.kind,
                namespace: w.namespace.clone(),
                container: name.clone(),
                running_digest: digest_for(&image_repo_path(image)),
                via: update_via(app, w),
            });
        }
    }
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
        assert_eq!(newest_stable_tag(&tags(&["2.43.0-alpine", "2.42.0", "2.41.0"]), true).as_deref(), Some("2.42.0"));
        // No version tags: `latest` is compared with itself, but only against a digest the pod pulled.
        let unversioned = tags(&["latest", "sha-4bfc5bb"]);
        assert_eq!(moving_tag_target(&unversioned, "latest", Some("sha256:1")).as_deref(), Some("latest"));
        assert_eq!(moving_tag_target(&unversioned, "latest", None), None);
        assert_eq!(moving_tag_target(&unversioned, "sha-4bfc5bb", Some("sha256:1")), None);
        assert_eq!(moving_tag_target(&tags(&["latest", "2.42.0"]), "latest", None).as_deref(), Some("2.42.0"));
        assert_eq!(status_from_release("x/y:1.23", "v1.23.0"), Some(Status::UpToDate("1.23".into())));
        assert_eq!(status_from_release("x/y:1.23", "v1.24.0"), Some(Status::Available("1.23".into(), "v1.24.0".into())));
        assert_eq!(owner_repo("https://github.com/plausible/analytics.git").as_deref(), Some("plausible/analytics"));
        assert!(major_upgrade_warning("nextcloud:29", "34").is_some());
        assert!(major_upgrade_warning("nextcloud:29", "29.1").is_none());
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
