//! Image update checks, ported from packages/catalog/src/updates.ts and the
//! image half of apps/server/src/updates.ts (`POST /api/updates`).
//!
//! Tiers, in order: the registry's version tags (semver compare), then for a
//! moving tag (`:latest`/`:stable`) the digest it resolves to against the
//! newest plain release. Registry I/O sits behind `TagSource` so the logic is
//! testable without network; the real sources are read-only GETs/HEADs via curl.
//! The GitHub Releases tier needs a catalog repo URL, which only catalog apps
//! have, so it isn't part of this port.

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct ImageRef {
    pub registry: String,
    pub repository: String,
    pub tag: Option<String>,
}

/// `parseImageRef`: None only for an empty string.
pub fn parse_image_ref(raw: &str) -> Option<ImageRef> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let s = trimmed.split('@').next().unwrap_or("");
    let (mut host, mut remainder) = ("docker.io", s);
    if let Some((first, rest)) = s.split_once('/')
        && (first == "localhost" || first.contains('.') || first.contains(':'))
    {
        host = first;
        remainder = rest;
    }
    let tag_from = remainder.rfind('/').map_or(0, |i| i + 1);
    let (repo, tag) = match remainder[tag_from..].find(':') {
        Some(c) => (&remainder[..tag_from + c], Some(&remainder[tag_from + c + 1..])),
        None => (remainder, None),
    };
    let repository = if host == "docker.io" && !repo.contains('/') { format!("library/{repo}") } else { repo.to_string() };
    Some(ImageRef { registry: host.to_string(), repository, tag: tag.filter(|t| !t.is_empty()).map(String::from) })
}

/// `withTag` (catalog/updateTargets.ts): the image with its tag (and digest) replaced.
pub fn with_tag(image: &str, tag: &str) -> String {
    let s = image.split('@').next().unwrap_or("");
    let from = s.rfind('/').map_or(0, |i| i + 1);
    let base = match s[from..].find(':') {
        Some(c) => &s[..from + c],
        None => s,
    };
    format!("{base}:{tag}")
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseVersion {
    pub components: Vec<u64>,
    pub is_prerelease: bool,
}

const PRERELEASE_MARKERS: [&str; 8] = ["rc", "alpha", "beta", "pre", "dev", "snapshot", "nightly", "canary"];

fn is_hex(s: &str) -> bool {
    s.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

fn strip_edges<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_matches(|c| chars.contains(c))
}

/// The leading run of digits and dots, and the rest.
fn split_core(s: &str) -> (&str, &str) {
    let i = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    (&s[..i], &s[i..])
}

/// `parseReleaseVersion`: None for tags with no numeric version (`latest`, a commit hash).
pub fn parse_release_version(tag: &str) -> Option<ReleaseVersion> {
    let lower = tag.trim().to_lowercase();
    let commit_hash = (7..=64).contains(&lower.len()) && is_hex(&lower) && lower.chars().any(|c| c.is_ascii_alphabetic());
    if lower.is_empty() || commit_hash {
        return None;
    }
    let s = lower.strip_prefix('v').unwrap_or(&lower);
    let (core, suffix) = split_core(s);
    let components: Vec<u64> = core.split('.').filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect();
    if components.is_empty() {
        return None;
    }
    let suffix = strip_edges(suffix, "-_.");
    Some(ReleaseVersion { components, is_prerelease: PRERELEASE_MARKERS.iter().any(|m| suffix.starts_with(m)) })
}

/// `versionLess`: component-wise, a prerelease below its stable, shorter below longer.
pub fn version_less(l: &ReleaseVersion, r: &ReleaseVersion) -> bool {
    let n = l.components.len().max(r.components.len());
    for i in 0..n {
        let (a, b) = (l.components.get(i).copied().unwrap_or(0), r.components.get(i).copied().unwrap_or(0));
        if a != b {
            return a < b;
        }
    }
    if l.is_prerelease != r.is_prerelease {
        return l.is_prerelease;
    }
    l.components.len() < r.components.len()
}

/// `tagFlavor`: the normalized non-numeric suffix ("16-alpine" -> "alpine").
pub fn tag_flavor(tag: &str) -> String {
    let lower = tag.trim().to_lowercase();
    let s = lower.strip_prefix('v').unwrap_or(&lower);
    strip_edges(split_core(s).1, "-_.").to_string()
}

/// `isContentHashFlavor`: a git sha or `sha-<hex>` build stamp.
pub fn is_content_hash_flavor(f: &str) -> bool {
    let sha = f.strip_prefix("sha").map(|r| r.strip_prefix('-').unwrap_or(r)).is_some_and(|h| h.len() >= 6 && is_hex(h));
    sha || ((7..=40).contains(&f.len()) && is_hex(f))
}

/// `newestStableTag`: the newest stable version tag, optionally plain (flavorless) only.
pub fn newest_stable_tag(tags: &[String], flavorless_only: bool) -> Option<String> {
    let mut best: Option<(&String, ReleaseVersion)> = None;
    for t in tags {
        let Some(v) = parse_release_version(t).filter(|v| !v.is_prerelease) else { continue };
        if flavorless_only && !tag_flavor(t).is_empty() {
            continue;
        }
        if best.as_ref().is_none_or(|(_, b)| version_less(b, &v)) {
            best = Some((t, v));
        }
    }
    best.map(|(t, _)| t.clone())
}

fn trimmed_trailing_zeros(c: &[u64]) -> Vec<u64> {
    let mut v = c.to_vec();
    while v.len() > 1 && v.last() == Some(&0) {
        v.pop();
    }
    v
}

/// `schemeComparable`: leading components within one digit of width.
pub fn scheme_comparable(a: &ReleaseVersion, b: &ReleaseVersion) -> bool {
    let w = |v: &ReleaseVersion| v.components[0].to_string().len() as i64;
    (w(a) - w(b)).abs() <= 1
}

fn is_comparable_upgrade(cand_tag: &str, cand: &ReleaseVersion, cur_tag: &str, cur: &ReleaseVersion) -> bool {
    let (cur_f, cand_f) = (tag_flavor(cur_tag), tag_flavor(cand_tag));
    if is_content_hash_flavor(&cur_f) {
        if !cand_f.is_empty() && !is_content_hash_flavor(&cand_f) {
            return false;
        }
    } else if cand_f != cur_f {
        return false;
    }
    scheme_comparable(cand, cur) && cand.components.len() >= trimmed_trailing_zeros(&cur.components).len() && cand.components.len() <= cur.components.len().max(3)
}

/// `pickLatestVersion`: the newest stable, same-scheme tag newer than `current`.
pub fn pick_latest_version(tags: &[String], current: &str) -> Option<String> {
    let cur = parse_release_version(current)?;
    let mut best: Option<(&String, ReleaseVersion)> = None;
    for t in tags {
        let Some(v) = parse_release_version(t).filter(|v| !v.is_prerelease) else { continue };
        if !version_less(&cur, &v) || !is_comparable_upgrade(t, &v, current, &cur) {
            continue;
        }
        if best.as_ref().is_none_or(|(_, b)| version_less(b, &v)) {
            best = Some((t, v));
        }
    }
    best.map(|(t, _)| t.clone())
}

#[derive(Clone, Debug, PartialEq)]
pub enum UpdateStatus {
    UpToDate { current: String },
    UpdateAvailable { current: String, latest: String },
    Unknown { reason: String },
}

/// `statusFromTags`: no comparable stable tag is "unknown", never a false up-to-date.
pub fn status_from_tags(current: &str, tags: &[String]) -> UpdateStatus {
    if !tags.iter().any(|t| parse_release_version(t).is_some_and(|v| !v.is_prerelease)) {
        return UpdateStatus::Unknown { reason: "registry returned no comparable version tags".into() };
    }
    match pick_latest_version(tags, current) {
        Some(latest) => UpdateStatus::UpdateAvailable { current: current.into(), latest },
        None => UpdateStatus::UpToDate { current: current.into() },
    }
}

// ── tag sources ───────────────────────────────────────────────────────────

pub trait TagSource {
    fn list_tags(&self, repository: &str) -> Result<Vec<String>, String>;
    fn resolve_digest(&self, repository: &str, reference: &str) -> Result<Option<String>, String>;
}

const OCI_MANIFEST_ACCEPT: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    fn ok(self) -> Result<Self, String> {
        if (200..300).contains(&self.status) { Ok(self) } else { Err(format!("registry returned HTTP {}", self.status)) }
    }
}

/// A read-only GET (or HEAD) through curl, headers included in the result.
fn http(url: &str, headers: &[(&str, &str)], head: bool) -> Result<Response, String> {
    let mut args: Vec<String> = vec!["-sS".into(), "-L".into(), "--max-time".into(), "20".into(), "-A".into(), "rigel".into()];
    // HEAD prints its headers itself; a GET writes them ahead of the body.
    args.extend(if head { ["-I"].as_slice() } else { ["-D", "-"].as_slice() }.iter().map(|a| a.to_string()));
    for (k, v) in headers {
        args.push("-H".into());
        args.push(format!("{k}: {v}"));
    }
    args.push(url.into());
    let out = std::process::Command::new(crate::actions::find_program("curl")).args(&args).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    parse_response(&String::from_utf8_lossy(&out.stdout), head)
}

/// Split curl's `-D -` output: the last header block (after redirects), then the body.
fn parse_response(raw: &str, head: bool) -> Result<Response, String> {
    let mut rest = raw;
    let mut last: Option<&str> = None;
    while rest.starts_with("HTTP/") {
        let (block, after) = match rest.find("\r\n\r\n") {
            Some(i) => (&rest[..i], &rest[i + 4..]),
            None => (rest, ""),
        };
        last = Some(block);
        rest = after;
        if head && rest.is_empty() {
            break;
        }
    }
    let block = last.ok_or("no HTTP response")?;
    let mut lines = block.lines();
    let status = lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|c| c.parse().ok()).ok_or("bad HTTP status line")?;
    let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    Ok(Response { status, headers, body: rest.to_string() })
}

fn token_from(body: &str) -> Result<String, String> {
    serde_json::from_str::<Value>(body).ok().and_then(|v| v["token"].as_str().map(String::from)).ok_or_else(|| "could not decode registry token".into())
}

/// Docker Hub: tags from hub.docker.com, digests via registry-1 with an anonymous token.
pub struct DockerHub;

impl TagSource for DockerHub {
    fn list_tags(&self, repository: &str) -> Result<Vec<String>, String> {
        let r = http(&format!("https://hub.docker.com/v2/repositories/{repository}/tags?page_size=100&ordering=last_updated"), &[], false)?.ok()?;
        let v: Value = serde_json::from_str(&r.body).map_err(|_| "could not decode registry tag list")?;
        let results = v["results"].as_array().ok_or("could not decode registry tag list")?;
        Ok(results.iter().filter_map(|t| t["name"].as_str().map(String::from)).collect())
    }
    fn resolve_digest(&self, repository: &str, reference: &str) -> Result<Option<String>, String> {
        let t = http(&format!("https://auth.docker.io/token?service=registry.docker.io&scope=repository:{repository}:pull"), &[], false)?.ok()?;
        let token = token_from(&t.body)?;
        let auth = format!("Bearer {token}");
        let r = http(&format!("https://registry-1.docker.io/v2/{repository}/manifests/{reference}"), &[("Authorization", &auth), ("Accept", OCI_MANIFEST_ACCEPT)], true)?.ok()?;
        Ok(r.header("Docker-Content-Digest").map(String::from))
    }
}

/// GHCR: anonymous bearer token; the tag list is paginated oldest-first, so
/// every page is walked through `Link: rel="next"` (capped at 50).
pub struct Ghcr;

impl Ghcr {
    fn token(repository: &str) -> Result<String, String> {
        token_from(&http(&format!("https://ghcr.io/token?scope=repository:{repository}:pull"), &[], false)?.ok()?.body)
    }
}

/// `GHCRTagSource.parseTags`: None on malformed JSON, `[]` for `{"tags": null}`.
pub fn parse_tags(body: &str) -> Option<Vec<String>> {
    let v: Value = serde_json::from_str(body).ok()?;
    Some(v["tags"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default())
}

/// `GHCRTagSource.nextPageURL`: the `rel="next"` reference resolved against `base`.
pub fn next_page_url(link: Option<&str>, base: &str) -> Option<String> {
    for part in link?.split(',').map(str::trim) {
        if !(part.contains("rel=\"next\"") || part.contains("rel=next")) {
            continue;
        }
        let (lo, hi) = (part.find('<')?, part.find('>')?);
        if lo >= hi {
            continue;
        }
        let r = &part[lo + 1..hi];
        return Some(if r.starts_with("http://") || r.starts_with("https://") { r.to_string() } else { format!("{}/{}", base.trim_end_matches('/'), r.trim_start_matches('/')) });
    }
    None
}

impl TagSource for Ghcr {
    fn list_tags(&self, repository: &str) -> Result<Vec<String>, String> {
        let auth = format!("Bearer {}", Ghcr::token(repository)?);
        let base = "https://ghcr.io";
        let mut next = Some(format!("{base}/v2/{repository}/tags/list?n=100"));
        let mut all = Vec::new();
        let mut pages = 0;
        while let Some(url) = next.filter(|_| pages < 50) {
            let r = http(&url, &[("Authorization", &auth)], false)?.ok()?;
            all.extend(parse_tags(&r.body).ok_or("could not decode registry tag list")?);
            next = next_page_url(r.header("Link"), base);
            pages += 1;
        }
        Ok(all)
    }
    fn resolve_digest(&self, repository: &str, reference: &str) -> Result<Option<String>, String> {
        let auth = format!("Bearer {}", Ghcr::token(repository)?);
        let r = http(&format!("https://ghcr.io/v2/{repository}/manifests/{reference}"), &[("Authorization", &auth), ("Accept", OCI_MANIFEST_ACCEPT)], true)?.ok()?;
        Ok(r.header("Docker-Content-Digest").map(String::from))
    }
}

/// `tagSourceFor`: None for registries without a source.
pub fn tag_source_for(registry: &str) -> Option<Box<dyn TagSource>> {
    match registry {
        "docker.io" | "registry-1.docker.io" | "index.docker.io" => Some(Box::new(DockerHub)),
        "ghcr.io" => Some(Box::new(Ghcr)),
        _ => None,
    }
}

// ── resolver ──────────────────────────────────────────────────────────────

/// Tier 1: a version tag on a known registry.
fn via_registry(r: &ImageRef, source: &dyn TagSource) -> Option<UpdateStatus> {
    let tag = r.tag.as_deref().filter(|t| *t != "latest" && parse_release_version(t).is_some())?;
    source.list_tags(&r.repository).ok().map(|tags| status_from_tags(tag, &tags))
}

/// Tier 1.5: a moving tag, by digest against the newest plain release.
fn via_moving_tag(r: &ImageRef, running_digest: Option<&str>, source: &dyn TagSource) -> Option<UpdateStatus> {
    let tag = r.tag.as_deref().filter(|t| parse_release_version(t).is_none())?;
    let newest = newest_stable_tag(&source.list_tags(&r.repository).ok()?, true)?;
    let newest_digest = source.resolve_digest(&r.repository, &newest).ok()??;
    let current = match running_digest {
        Some(d) => d.to_string(),
        None => source.resolve_digest(&r.repository, tag).ok()??,
    };
    Some(if current == newest_digest { UpdateStatus::UpToDate { current: tag.into() } } else { UpdateStatus::UpdateAvailable { current: tag.into(), latest: newest } })
}

/// The wire `UpdateResult` for one image.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateResult {
    pub current_tag: Option<String>,
    pub latest: Option<String>,
    pub update_available: bool,
    /// "version" | "digest" | "unknown"
    pub kind: &'static str,
    pub reason: Option<String>,
}

fn to_result(current_tag: Option<String>, status: Option<UpdateStatus>, digest_tier: bool) -> UpdateResult {
    let kind = if digest_tier { "digest" } else { "version" };
    match status {
        None => UpdateResult { current_tag, latest: None, update_available: false, kind: "unknown", reason: Some("could not determine an update for this image".into()) },
        Some(UpdateStatus::Unknown { reason }) => UpdateResult { current_tag, latest: None, update_available: false, kind: "unknown", reason: Some(reason) },
        Some(UpdateStatus::UpdateAvailable { current, latest }) => UpdateResult { current_tag: Some(current), latest: Some(latest), update_available: true, kind, reason: None },
        Some(UpdateStatus::UpToDate { current }) => UpdateResult { current_tag: Some(current), latest: None, update_available: false, kind, reason: None },
    }
}

/// `handleUpdates` for one image: registry tier, then the moving-tag tier.
pub fn resolve_image_with(image: &str, running_digest: Option<&str>, source_for: impl Fn(&str) -> Option<Box<dyn TagSource>>) -> UpdateResult {
    let r = parse_image_ref(image);
    let current_tag = r.as_ref().and_then(|r| r.tag.clone());
    let Some(r) = r else { return to_result(current_tag, None, false) };
    let Some(source) = source_for(&r.registry) else { return to_result(current_tag, None, false) };
    if let Some(s) = via_registry(&r, source.as_ref()) {
        return to_result(current_tag, Some(s), false);
    }
    if let Some(s) = via_moving_tag(&r, running_digest, source.as_ref()) {
        return to_result(current_tag, Some(s), true);
    }
    to_result(current_tag, None, false)
}

/// Check one running image against its registry (blocking; network).
pub fn check_image(image: &str) -> UpdateResult {
    resolve_image_with(image, None, tag_source_for)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }
    fn rv(c: &[u64], pre: bool) -> ReleaseVersion {
        ReleaseVersion { components: c.to_vec(), is_prerelease: pre }
    }
    fn r(registry: &str, repository: &str, tag: Option<&str>) -> Option<ImageRef> {
        Some(ImageRef { registry: registry.into(), repository: repository.into(), tag: tag.map(String::from) })
    }

    #[test]
    fn parse_image_refs() {
        assert_eq!(parse_image_ref("  "), None);
        assert_eq!(parse_image_ref("nextcloud"), r("docker.io", "library/nextcloud", None));
        assert_eq!(parse_image_ref("nextcloud:29-apache"), r("docker.io", "library/nextcloud", Some("29-apache")));
        assert_eq!(parse_image_ref("docker.io/nextcloud:29-apache"), r("docker.io", "library/nextcloud", Some("29-apache")));
        assert_eq!(parse_image_ref("vaultwarden/server:latest"), r("docker.io", "vaultwarden/server", Some("latest")));
        assert_eq!(parse_image_ref("ghcr.io/plausible/community-edition:v2.1.4"), r("ghcr.io", "plausible/community-edition", Some("v2.1.4")));
        assert_eq!(parse_image_ref("ghcr.io/x/y@sha256:abc"), r("ghcr.io", "x/y", None));
        assert_eq!(parse_image_ref("localhost:5000/myapp:v1@sha256:abc"), r("localhost:5000", "myapp", Some("v1")));
        assert_eq!(parse_image_ref("registry.example.com:5000/app:v2"), r("registry.example.com:5000", "app", Some("v2")));
    }

    #[test]
    fn with_tag_replaces_tag_and_digest() {
        assert_eq!(with_tag("ghcr.io/x/agent:latest", "0.1.5"), "ghcr.io/x/agent:0.1.5");
        assert_eq!(with_tag("localhost:5000/app@sha256:abc", "v2"), "localhost:5000/app:v2");
        assert_eq!(with_tag("nginx", "1.27"), "nginx:1.27");
    }

    #[test]
    fn parse_release_versions() {
        for t in ["latest", "stable", "main", "", "alpine", "21075f5b3a175bd9c6ae4a39c790f8a90c40a34d", "5ad02b5"] {
            assert_eq!(parse_release_version(t), None, "{t}");
        }
        assert_eq!(parse_release_version("1-alpine"), Some(rv(&[1], false)));
        assert_eq!(parse_release_version("20240101"), Some(rv(&[20240101], false)));
        assert_eq!(parse_release_version("v1.2.3"), Some(rv(&[1, 2, 3], false)));
        assert_eq!(parse_release_version("15.1.0.147"), Some(rv(&[15, 1, 0, 147], false)));
        assert_eq!(parse_release_version("v2.0.0-rc.1"), Some(rv(&[2, 0, 0], true)));
        for t in ["3.0.0-alpha", "3.0.0-beta.2", "1.0.0-nightly"] {
            assert!(parse_release_version(t).unwrap().is_prerelease, "{t}");
        }
        assert!(!parse_release_version("1.0.0-alpine").unwrap().is_prerelease);
        assert!(!parse_release_version("24.3_ce").unwrap().is_prerelease);
    }

    #[test]
    fn version_ordering() {
        assert!(version_less(&rv(&[1, 22], false), &rv(&[1, 100], false)));
        assert!(!version_less(&rv(&[1, 100], false), &rv(&[1, 22], false)));
        assert!(version_less(&rv(&[1, 2], false), &rv(&[1, 2, 1], false)));
        assert!(version_less(&rv(&[3, 0, 0], true), &rv(&[3, 0, 0], false)));
        assert!(!version_less(&rv(&[3, 0, 0], false), &rv(&[3, 0, 0], true)));
    }

    #[test]
    fn pick_latest() {
        let p = |tags: &[&str], cur: &str| pick_latest_version(&s(tags), cur);
        assert_eq!(p(&["1.22", "1.23", "1.24", "v2.0.0-rc.1", "latest"], "1.22").as_deref(), Some("1.24"));
        assert_eq!(p(&["1.22", "1.23", "1.24"], "1.24"), None);
        assert_eq!(p(&["1.23.0", "1.23.1", "latest-alpine"], "1.23").as_deref(), Some("1.23.1"));
        assert_eq!(p(&["1.0", "2.0"], "latest"), None);
        assert_eq!(p(&["v2.33.8", "v2.34.2-amd64"], "v2.33.8"), None);
        assert_eq!(p(&["4.123.0", "39"], "4.123.0"), None);
        assert_eq!(p(&["10.11.11", "2026061506"], "10.11.11"), None);
        assert_eq!(p(&["v0.62.1", "v0.62.1.7"], "v0.62.1"), None);
        assert_eq!(p(&["2.25.7", "2.26.4-24ab031"], "2.25.7"), None);
        assert_eq!(p(&["16-alpine", "17-alpine", "17"], "16-alpine").as_deref(), Some("17-alpine"));
        assert_eq!(p(&["26.6.0.1-community", "26.7.0.1-enterprise"], "26.6.0.1-community"), None);
        assert_eq!(p(&["2025.06.02-sha-8f2993d", "2026.07.20-sha-74a0848"], "2025.06.02-sha-8f2993d").as_deref(), Some("2026.07.20-sha-74a0848"));
        assert_eq!(p(&["2025.06.02-sha-8f2993d", "2026.07.20-alpine"], "2025.06.02-sha-8f2993d"), None);
    }

    #[test]
    fn newest_stable() {
        assert_eq!(newest_stable_tag(&s(&["v1.0.0", "v1.1.0", "v2.0.0", "v2.1.0-rc.1"]), false).as_deref(), Some("v2.0.0"));
        assert_eq!(newest_stable_tag(&s(&["latest", "stable", "main"]), false), None);
        assert_eq!(newest_stable_tag(&s(&["2.39.0", "2.43.0", "2.43.0-alpine"]), true).as_deref(), Some("2.43.0"));
        assert_eq!(newest_stable_tag(&s(&["2.25.7", "2.31.4-c7dd6b9"]), true).as_deref(), Some("2.25.7"));
        assert_eq!(newest_stable_tag(&s(&["2.39.0", "2.43.0-alpine"]), false).as_deref(), Some("2.43.0-alpine"));
    }

    #[test]
    fn status_from_tag_lists() {
        assert!(matches!(status_from_tags("1.2.3", &[]), UpdateStatus::Unknown { .. }));
        assert!(matches!(status_from_tags("1.2.3", &s(&["latest", "main", "2.0.0-rc.1"])), UpdateStatus::Unknown { .. }));
        assert_eq!(status_from_tags("1.2.3", &s(&["1.2.0", "1.2.3"])), UpdateStatus::UpToDate { current: "1.2.3".into() });
        assert_eq!(status_from_tags("1.2.3", &s(&["1.2.3", "1.3.0"])), UpdateStatus::UpdateAvailable { current: "1.2.3".into(), latest: "1.3.0".into() });
        // The agent's continuous patch scheme.
        assert_eq!(status_from_tags("0.1.410", &s(&["0.1.409", "0.1.410", "0.1.415", "latest"])), UpdateStatus::UpdateAvailable { current: "0.1.410".into(), latest: "0.1.415".into() });
    }

    #[test]
    fn scheme_comparable_widths() {
        assert!(!scheme_comparable(&rv(&[20240101], false), &rv(&[1, 2], false)));
        assert!(scheme_comparable(&rv(&[10, 1], false), &rv(&[9, 2], false)));
    }

    #[test]
    fn ghcr_pagination_helpers() {
        let link = r#"</v2/x/y/tags/list?last=v1&n=100>; rel="next""#;
        assert_eq!(next_page_url(Some(link), "https://ghcr.io").as_deref(), Some("https://ghcr.io/v2/x/y/tags/list?last=v1&n=100"));
        assert_eq!(next_page_url(None, "https://ghcr.io"), None);
        assert_eq!(next_page_url(Some(r#"</x>; rel="prev""#), "https://ghcr.io"), None);
        assert_eq!(parse_tags(r#"{"tags":["a","b"]}"#), Some(s(&["a", "b"])));
        assert_eq!(parse_tags(r#"{"tags":null}"#), Some(vec![]));
        assert_eq!(parse_tags("nope"), None);
    }

    #[test]
    fn curl_output_parsing() {
        let raw = "HTTP/1.1 301 Moved\r\nLocation: x\r\n\r\nHTTP/2 200\r\ndocker-content-digest: sha256:abc\r\nlink: <a>; rel=\"next\"\r\n\r\n{\"tags\":[]}";
        let r = parse_response(raw, false).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.header("Docker-Content-Digest"), Some("sha256:abc"));
        assert_eq!(r.body, "{\"tags\":[]}");
        let h = parse_response("HTTP/2 404\r\nx: y\r\n\r\n", true).unwrap();
        assert!(h.ok().is_err());
    }

    struct Stub {
        tags: Vec<String>,
        digests: HashMap<String, String>,
        fail: bool,
    }
    impl TagSource for Stub {
        fn list_tags(&self, _: &str) -> Result<Vec<String>, String> {
            if self.fail { Err("boom".into()) } else { Ok(self.tags.clone()) }
        }
        fn resolve_digest(&self, _: &str, reference: &str) -> Result<Option<String>, String> {
            Ok(self.digests.get(reference).cloned())
        }
    }
    fn stub(tags: &[&str], digests: &[(&str, &str)], fail: bool) -> impl Fn(&str) -> Option<Box<dyn TagSource>> {
        let (tags, digests): (Vec<String>, HashMap<String, String>) = (s(tags), digests.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
        move |reg: &str| (reg == "ghcr.io").then(|| Box::new(Stub { tags: tags.clone(), digests: digests.clone(), fail }) as Box<dyn TagSource>)
    }

    #[test]
    fn resolver_tiers() {
        let r = resolve_image_with("ghcr.io/a/b:1.2.0", None, stub(&["1.2.0", "1.3.0"], &[], false));
        assert_eq!((r.update_available, r.kind, r.latest.as_deref()), (true, "version", Some("1.3.0")));
        let r = resolve_image_with("ghcr.io/a/b:1.3.0", None, stub(&["1.2.0", "1.3.0"], &[], false));
        assert_eq!((r.update_available, r.kind, r.current_tag.as_deref()), (false, "version", Some("1.3.0")));
        // Moving tag: digest differs from the newest plain release.
        let r = resolve_image_with("ghcr.io/a/b:latest", None, stub(&["1.0.0", "1.1.0", "1.1.0-alpine", "latest"], &[("1.1.0", "sha256:new"), ("latest", "sha256:old")], false));
        assert_eq!((r.update_available, r.kind, r.latest.as_deref()), (true, "digest", Some("1.1.0")));
        let r = resolve_image_with("ghcr.io/a/b:latest", Some("sha256:new"), stub(&["1.1.0", "latest"], &[("1.1.0", "sha256:new")], false));
        assert_eq!((r.update_available, r.kind), (false, "digest"));
        // No obtainable digest, a failing registry, an unknown registry: unknown.
        assert_eq!(resolve_image_with("ghcr.io/a/b:latest", None, stub(&["1.1.0"], &[], false)).kind, "unknown");
        assert_eq!(resolve_image_with("ghcr.io/a/b:1.0.0", None, stub(&[], &[], true)).kind, "unknown");
        let r = resolve_image_with("quay.io/a/b:1.0.0", None, stub(&[], &[], false));
        assert_eq!((r.kind, r.current_tag.as_deref()), ("unknown", Some("1.0.0")));
    }
}
