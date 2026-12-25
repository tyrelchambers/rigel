//! Helm releases, read straight from the `sh.helm.release.v1.*` Secrets the
//! store already watches: the port of packages/k8s/src/helm.ts (decode +
//! group) and panels/helm/helmHealth.ts (grouping, wording, rollback target).
//! Decoding gunzips every revision, so results are cached per Secret
//! resourceVersion and only changed Secrets are decoded again.

use std::{cell::RefCell, collections::HashMap, io::Read};

use base64::Engine;
use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::{model::Key, store::Store};

#[derive(Clone, Debug)]
pub struct Revision {
    pub revision: i64,
    pub status: String,
    pub chart_name: String,
    pub chart_version: String,
    pub app_version: String,
    pub updated: Option<DateTime<Utc>>,
    pub description: String,
    pub manifest: String,
    pub config: Value,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub name: String,
    pub namespace: String,
    pub current: i64,
    pub status: String,
    pub chart_name: String,
    pub chart_version: String,
    pub app_version: String,
    pub updated: Option<DateTime<Utc>>,
    /// Newest first.
    pub revisions: Vec<Revision>,
}

/// Helm stores base64(gzip(json)); the Secret's data base64-encodes it again.
pub fn decode(release: &str) -> Option<Value> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let inner = b64.decode(release.trim()).ok()?;
    let bytes = b64.decode(&inner).ok()?;
    let json = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = String::new();
        flate2::read::GzDecoder::new(&bytes[..]).read_to_string(&mut out).ok()?;
        out
    } else {
        String::from_utf8(bytes).ok()?
    };
    serde_json::from_str(&json).ok()
}

/// `sh.helm.release.v1.<release>.v<N>` → (release, N).
pub fn parse_secret_name(name: &str) -> Option<(String, i64)> {
    let rest = name.strip_prefix("sh.helm.release.v1.")?;
    let dot = rest.rfind(".v")?;
    let n: i64 = rest[dot + 2..].parse().ok()?;
    let rel = &rest[..dot];
    (!rel.is_empty()).then(|| (rel.to_string(), n))
}

fn revision_of(n: i64, p: &Value) -> Revision {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let meta = &p["chart"]["metadata"];
    Revision {
        revision: n,
        status: s(&p["info"]["status"]),
        chart_name: s(&meta["name"]),
        chart_version: s(&meta["version"]),
        app_version: s(&meta["appVersion"]),
        updated: p["info"]["last_deployed"].as_str().and_then(|t| DateTime::parse_from_rfc3339(t).ok()).map(|d| d.with_timezone(&Utc)),
        description: s(&p["info"]["description"]),
        manifest: s(&p["manifest"]),
        config: p["config"].clone(),
    }
}

thread_local! {
    /// Secret key → (resourceVersion, release name, decoded revision).
    static CACHE: RefCell<HashMap<Key, (String, String, Revision)>> = RefCell::new(HashMap::new());
}

/// Every release in the store, grouped from its revision Secrets.
pub fn releases(store: &Store) -> Vec<Release> {
    let secrets = store.of("secrets");
    CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        cache.retain(|k, _| secrets.contains_key(k));
        let mut by: HashMap<(String, String), Vec<Revision>> = HashMap::new();
        for (k, v) in secrets {
            if v["type"].as_str() != Some("helm.sh/release.v1") && !k.1.starts_with("sh.helm.release.v1.") {
                continue;
            }
            let Some((rel, n)) = parse_secret_name(&k.1) else { continue };
            let rv = v["metadata"]["resourceVersion"].as_str().unwrap_or_default();
            let fresh = cache.get(k).is_some_and(|e| e.0 == rv);
            if !fresh {
                let Some(p) = v["data"]["release"].as_str().and_then(decode) else { continue };
                cache.insert(k.clone(), (rv.to_string(), rel.clone(), revision_of(n, &p)));
            }
            let (_, rel, r) = &cache[k];
            by.entry((k.0.clone(), rel.clone())).or_default().push(r.clone());
        }
        by.into_iter()
            .map(|((namespace, name), mut revisions)| {
                revisions.sort_by(|a, b| b.revision.cmp(&a.revision));
                let cur = revisions.iter().find(|r| r.status == "deployed").unwrap_or(&revisions[0]).clone();
                Release {
                    name,
                    namespace,
                    current: cur.revision,
                    status: cur.status,
                    chart_name: cur.chart_name,
                    chart_version: cur.chart_version,
                    app_version: cur.app_version,
                    updated: cur.updated,
                    revisions,
                }
            })
            .collect()
    })
}

pub fn find(store: &Store, key: &Key) -> Option<Release> {
    releases(store).into_iter().find(|r| r.namespace == key.0 && r.name == key.1)
}

/// (chart, version) a release runs now, without gathering every release.
pub fn deployed_chart(store: &Store, namespace: &str, release: &str) -> Option<(String, String)> {
    let ours = |k: &Key| (k.0 == namespace).then(|| parse_secret_name(&k.1)).flatten().filter(|(r, _)| r == release).map(|(_, n)| n);
    let mut revisions: Vec<(i64, &Key, &Value)> = store.of("secrets").iter().filter_map(|(k, v)| ours(k).map(|n| (n, k, v))).collect();
    revisions.sort_by(|a, b| b.0.cmp(&a.0));
    CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        let mut newest = None;
        for (n, k, v) in revisions {
            let rv = v["metadata"]["resourceVersion"].as_str().unwrap_or_default();
            if cache.get(k).is_none_or(|e| e.0 != rv) {
                let Some(p) = v["data"]["release"].as_str().and_then(decode) else { continue };
                cache.insert(k.clone(), (rv.to_string(), release.to_string(), revision_of(n, &p)));
            }
            let r = &cache[k].2;
            let chart = (r.chart_name.clone(), r.chart_version.clone());
            if chart.0.is_empty() || chart.1.is_empty() {
                continue;
            }
            if r.status == "deployed" {
                return Some(chart);
            }
            newest.get_or_insert(chart);
        }
        newest
    })
}

pub const GROUPS: [&str; 3] = ["Needs attention", "Changing", "Deployed"];
const STUCK_MINUTES: i64 = 10;

fn operation(status: &str) -> Option<&'static str> {
    Some(match status {
        "pending-install" => "Installing",
        "pending-upgrade" => "Upgrading",
        "pending-rollback" => "Rolling back",
        "uninstalling" => "Uninstalling",
        _ => return None,
    })
}

impl Release {
    pub fn latest(&self) -> &Revision {
        &self.revisions[0]
    }

    /// The newest revision below `below` that deployed cleanly.
    pub fn rollback_target(&self, below: i64) -> Option<&Revision> {
        self.revisions.iter().find(|r| r.revision < below && (r.status == "superseded" || r.status == "deployed"))
    }

    /// After a failed change, roll back to the newest good revision (often the
    /// one still running, which clears the failed state); else the one before.
    pub fn suggested_rollback(&self) -> Option<i64> {
        let failed = self.summary(Utc::now()).group == 0;
        let below = if failed { self.latest().revision } else { self.current };
        self.rollback_target(below).map(|r| r.revision)
    }

    pub fn summary(&self, now: DateTime<Utc>) -> Summary {
        let latest = self.latest();
        let ago = latest.updated.map(|u| crate::ui::ago_words(u, now)).unwrap_or_default();
        if latest.status == "failed" {
            let upgrade = latest.revision > self.current && self.status == "deployed";
            let target = self.rollback_target(latest.revision);
            let mut detail = if latest.description.is_empty() { "Helm didn't say why.".to_string() } else { latest.description.clone() };
            if !detail.ends_with(['.', '!', '?']) {
                detail.push('.');
            }
            if upgrade {
                detail.push_str(&format!(" Helm left the release on {}, which is still running.", self.chart_version));
            } else if let Some(t) = target {
                detail.push_str(&format!(" Rolling back to revision {} restores the last version that deployed.", t.revision));
            }
            return Summary {
                group: 0,
                status: Some(if upgrade { "Upgrade failed" } else { "Failed" }.into()),
                reason: Some(if upgrade {
                    format!("Upgrade to {} failed {ago}, still on {}", latest.chart_version, self.chart_version)
                } else {
                    format!("{} failed {ago}", if latest.revision == 1 { "Install" } else { "Last change" })
                }),
                problem: Some((
                    if upgrade { format!("The upgrade to {} failed", latest.chart_version) } else { format!("Revision {} failed", latest.revision) },
                    detail,
                )),
            };
        }
        if let Some(op) = operation(&latest.status) {
            let stuck = latest.updated.is_some_and(|u| (now - u).num_minutes() >= STUCK_MINUTES);
            if stuck {
                return Summary {
                    group: 0,
                    status: Some("Stuck".into()),
                    reason: Some(format!("{op} since {ago}, Helm still holds the lock")),
                    problem: Some((
                        format!("Stuck {}", op.to_lowercase()),
                        "Helm is still marked as busy with this release, so new upgrades are refused. This usually means the helm process was interrupted; rolling back clears the lock.".into(),
                    )),
                };
            }
            return Summary { group: 1, status: Some(op.into()), reason: Some(format!("{op} {}, started {ago}", latest.chart_version)), problem: None };
        }
        Summary { group: 2, status: None, reason: None, problem: None }
    }
}

pub struct Summary {
    pub group: usize,
    pub status: Option<String>,
    pub reason: Option<String>,
    /// (headline, detail)
    pub problem: Option<(String, String)>,
}

/// Plain words for a revision in the history list.
pub fn revision_text(rv: &Revision, prev: Option<&Revision>) -> String {
    let v = &rv.chart_version;
    if rv.status == "failed" {
        return if prev.is_some() { format!("Upgrade to {v} failed") } else { format!("Install of {v} failed") };
    }
    if rv.status.starts_with("pending") || rv.status == "uninstalling" {
        return format!("{} {v}", operation(&rv.status).unwrap_or(&rv.status));
    }
    if rv.description.to_lowercase().starts_with("rollback") {
        return format!("Rolled back, on {v}");
    }
    match prev {
        None => format!("Installed {v}"),
        Some(p) if p.chart_version != *v => format!("Upgraded to {v}"),
        Some(_) => format!("{v}, values changed"),
    }
}

/// Kind → count of what the manifest creates, in first-seen order.
pub fn manifest_kinds(manifest: &str) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for doc in manifest.split("\n---") {
        let Some(kind) = doc.lines().find_map(|l| l.strip_prefix("kind:")).map(|k| k.trim().to_string()) else { continue };
        if kind.is_empty() {
            continue;
        }
        match out.iter_mut().find(|(k, _)| *k == kind) {
            Some(e) => e.1 += 1,
            None => out.push((kind, 1)),
        }
    }
    out
}

/// Values the user set, each leaf once.
pub fn leaf_count(v: &Value) -> usize {
    match v {
        Value::Object(m) => m.values().map(leaf_count).sum(),
        Value::Array(a) => a.iter().map(leaf_count).sum(),
        _ => 1,
    }
}

/// Manifest kinds grouped the way the sidebar groups pages (ReleaseDrawer's INSTALLED).
pub const INSTALLED: [(&str, &[&str]); 8] = [
    ("Deployments", &["Deployment"]),
    ("StatefulSets and DaemonSets", &["StatefulSet", "DaemonSet"]),
    ("Jobs and CronJobs", &["Job", "CronJob"]),
    ("Services", &["Service"]),
    ("Ingresses", &["Ingress"]),
    ("ConfigMaps", &["ConfigMap"]),
    ("Secrets", &["Secret"]),
    ("Volume claims", &["PersistentVolumeClaim"]),
];

/// DNS-1123 subdomain, as validateHelmTarget requires of release and namespace.
pub fn dns1123(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|p| {
            !p.is_empty()
                && p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                && !p.starts_with('-')
                && !p.ends_with('-')
        })
}

fn ctx_args(context: &str) -> Vec<String> {
    if context.is_empty() { vec![] } else { vec!["--kube-context".into(), context.into()] }
}

/// buildHelmRollbackArgs, with the leading `helm`.
pub fn rollback_argv(release: &str, revision: i64, namespace: &str, context: &str) -> Result<Vec<String>, String> {
    validate(release, namespace)?;
    let mut v = vec!["helm".into(), "rollback".into(), "-n".into(), namespace.into()];
    v.extend(ctx_args(context));
    v.extend(["--".into(), release.into(), revision.to_string()]);
    Ok(v)
}

/// buildHelmUninstallArgs, with the leading `helm`.
pub fn uninstall_argv(release: &str, namespace: &str, context: &str) -> Result<Vec<String>, String> {
    validate(release, namespace)?;
    let mut v = vec!["helm".into(), "uninstall".into(), "-n".into(), namespace.into()];
    v.extend(ctx_args(context));
    v.extend(["--".into(), release.into()]);
    Ok(v)
}

/// A chart upgrade to another version, naming the repo by URL so no
/// `helm repo add` is needed. The new chart's own defaults apply, with the
/// release's values on top: plain `--reuse-values` would keep the old chart's
/// defaults, and a chart that added a setting then fails or misbehaves.
/// `values` reads more values from stdin, which win over both.
pub fn upgrade_argv(release: &str, namespace: &str, repo_url: &str, chart: &str, version: &str, values: bool, context: &str) -> Result<Vec<String>, String> {
    validate(release, namespace)?;
    let ok = |v: &str| !v.is_empty() && !v.starts_with('-') && !v.contains(char::is_whitespace);
    if !ok(chart) || !ok(version) {
        return Err("chart name or version is invalid".into());
    }
    if !(repo_url.starts_with("https://") || repo_url.starts_with("http://")) || !ok(repo_url) {
        return Err("repo URL must be an http(s) URL".into());
    }
    let mut v: Vec<String> = ["helm", "upgrade", "--repo", repo_url, "--version", version, "--reset-then-reuse-values", "-n", namespace].map(String::from).to_vec();
    if values {
        v.extend(["-f".into(), "-".into()]);
    }
    v.extend(ctx_args(context));
    v.extend(["--".into(), release.into(), chart.into()]);
    Ok(v)
}

fn validate(release: &str, namespace: &str) -> Result<(), String> {
    if !dns1123(release) {
        return Err("release name must be a valid DNS-1123 name".into());
    }
    if !dns1123(namespace) {
        return Err("namespace must be a valid DNS-1123 name".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_args() {
        let v = upgrade_argv("sz", "obs", "https://charts.example.com", "signoz", "0.50.0", false, "c").unwrap();
        assert_eq!(v.join(" "), "helm upgrade --repo https://charts.example.com --version 0.50.0 --reset-then-reuse-values -n obs --kube-context c -- sz signoz");
        let v = upgrade_argv("sz", "obs", "https://charts.example.com", "signoz", "0.50.0", true, "").unwrap();
        assert!(v.join(" ").ends_with("-n obs -f - -- sz signoz"));
        assert!(upgrade_argv("sz", "obs", "file:///x", "signoz", "1", false, "").is_err());
        assert!(upgrade_argv("sz", "obs", "https://x", "--post-renderer", "1", false, "").is_err());
    }
    use std::io::Write;

    fn secret_value(json: &str) -> String {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(json.as_bytes()).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD;
        b64.encode(b64.encode(gz.finish().unwrap()))
    }

    #[test]
    fn decodes_double_base64_gzip() {
        let v = decode(&secret_value(r#"{"name":"web","info":{"status":"deployed"}}"#)).unwrap();
        assert_eq!(v["info"]["status"], "deployed");
        assert!(decode("not base64!").is_none());
    }

    #[test]
    fn deployed_chart_is_the_live_revision() {
        let mut store = Store::default();
        let mut add = |rel: &str, n: i64, status: &str, ver: &str| {
            let name = format!("sh.helm.release.v1.{rel}.v{n}");
            let data = secret_value(&format!(r#"{{"info":{{"status":"{status}"}},"chart":{{"metadata":{{"name":"plane-ce","version":"{ver}"}}}}}}"#));
            let v = serde_json::json!({"type": "helm.sh/release.v1", "metadata": {"name": name, "namespace": "apps", "resourceVersion": n.to_string()}, "data": {"release": data}});
            store.raw.entry("secrets").or_default().insert(("apps".into(), name), v);
        };
        add("plane", 1, "superseded", "1.0.0");
        add("plane", 2, "deployed", "1.1.0");
        add("plane", 3, "failed", "1.2.0");
        add("planet", 9, "deployed", "9.9.9");
        assert_eq!(deployed_chart(&store, "apps", "plane"), Some(("plane-ce".into(), "1.1.0".into())));
        assert_eq!(deployed_chart(&store, "other", "plane"), None);
    }

    #[test]
    fn secret_names() {
        assert_eq!(parse_secret_name("sh.helm.release.v1.my.app.v12"), Some(("my.app".into(), 12)));
        assert_eq!(parse_secret_name("sh.helm.release.v1.web.vx"), None);
        assert_eq!(parse_secret_name("other"), None);
    }

    fn rev(n: i64, status: &str, ver: &str, desc: &str) -> Revision {
        Revision {
            revision: n,
            status: status.into(),
            chart_name: "c".into(),
            chart_version: ver.into(),
            app_version: String::new(),
            updated: Some(Utc::now() - chrono::Duration::minutes(30)),
            description: desc.into(),
            manifest: String::new(),
            config: Value::Null,
        }
    }

    fn rel(revs: Vec<Revision>) -> Release {
        let cur = revs.iter().find(|r| r.status == "deployed").unwrap_or(&revs[0]).clone();
        Release {
            name: "web".into(),
            namespace: "apps".into(),
            current: cur.revision,
            status: cur.status,
            chart_name: "c".into(),
            chart_version: cur.chart_version,
            app_version: String::new(),
            updated: cur.updated,
            revisions: revs,
        }
    }

    #[test]
    fn health_groups_like_electron() {
        let ok = rel(vec![rev(2, "deployed", "1.1", "Upgrade complete"), rev(1, "superseded", "1.0", "Install complete")]);
        assert_eq!(ok.summary(Utc::now()).group, 2);
        assert_eq!(ok.suggested_rollback(), Some(1));

        let failed_upgrade = rel(vec![rev(3, "failed", "2.0", "timed out"), rev(2, "deployed", "1.1", ""), rev(1, "superseded", "1.0", "")]);
        let s = failed_upgrade.summary(Utc::now());
        assert_eq!((s.group, s.status.as_deref()), (0, Some("Upgrade failed")));
        assert!(s.problem.unwrap().1.contains("Helm left the release on 1.1"));
        assert_eq!(failed_upgrade.suggested_rollback(), Some(2));

        let stuck = rel(vec![rev(2, "pending-upgrade", "1.1", ""), rev(1, "deployed", "1.0", "")]);
        assert_eq!(stuck.summary(Utc::now()).status.as_deref(), Some("Stuck"));
    }

    #[test]
    fn words_and_argv() {
        let a = rev(2, "superseded", "1.1", "");
        let b = rev(1, "superseded", "1.0", "");
        assert_eq!(revision_text(&a, Some(&b)), "Upgraded to 1.1");
        assert_eq!(revision_text(&b, None), "Installed 1.0");
        assert_eq!(revision_text(&rev(3, "superseded", "1.0", "Rollback to 1"), Some(&a)), "Rolled back, on 1.0");
        assert_eq!(rollback_argv("web", 2, "apps", "prod").unwrap().join(" "), "helm rollback -n apps --kube-context prod -- web 2");
        assert_eq!(uninstall_argv("web", "apps", "").unwrap().join(" "), "helm uninstall -n apps -- web");
        assert!(uninstall_argv("--post-renderer", "apps", "").is_err());
        assert_eq!(manifest_kinds("---\nkind: Service\n---\nkind: Deployment\n---\nkind: Service\n"), vec![("Service".into(), 2), ("Deployment".into(), 1)]);
    }
}
