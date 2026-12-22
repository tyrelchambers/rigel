//! Kubeconfig contexts as clusters: the rail's list, provider classification,
//! tile icons, per-context prefs, and the two kubeconfig writes Rigel makes
//! (import a kubeconfig, remove a context). Ports apps/server/src/contexts.ts,
//! kubeconfig.ts, kubeconfigBackup.ts, disconnectContext.ts, the import half of
//! cloudConnect.ts, requiredTools.ts, and packages/k8s/src/provider.ts.
//!
//! Every write backs the kubeconfig up first (`<path>.rigel-backup-<stamp>`)
//! and runs against one explicit file through `KUBECONFIG=<path>`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use kube::config::Kubeconfig;
use serde::{Deserialize, Serialize};

/// A selectable cluster, derived from one kubeconfig context.
#[derive(Clone, Debug, PartialEq)]
pub struct ClusterContext {
    /// The context name (what `--context` takes).
    pub name: String,
    /// The cluster ref this context points at.
    pub cluster: String,
    /// The resolved API server URL ("" when unknown).
    pub server: String,
    /// The kubeconfig's current-context.
    pub active: bool,
}

/// `parseContexts`: each context with its server resolved through its cluster ref.
pub fn parse_contexts(k: &Kubeconfig) -> Vec<ClusterContext> {
    let current = k.current_context.as_deref();
    k.contexts
        .iter()
        .map(|c| {
            let cluster = c.context.as_ref().map(|x| x.cluster.clone()).unwrap_or_default();
            let server = k
                .clusters
                .iter()
                .find(|n| n.name == cluster)
                .and_then(|n| n.cluster.as_ref()?.server.clone())
                .unwrap_or_default();
            ClusterContext { active: Some(c.name.as_str()) == current, name: c.name.clone(), cluster, server }
        })
        .collect()
}

/// `listContexts`: the merged kubeconfig's contexts, [] when there is none.
pub fn list_contexts() -> Vec<ClusterContext> {
    Kubeconfig::read().map(|k| parse_contexts(&k)).unwrap_or_default()
}

// ── provider (packages/k8s/src/provider.ts) ─────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Local,
    Aws,
    Gcp,
    Azure,
    DigitalOcean,
    Generic,
}

impl Provider {
    /// `providerLabel`: the tile tooltip's second line.
    pub fn label(self) -> &'static str {
        match self {
            Provider::Local => "Local cluster",
            Provider::Aws => "Amazon EKS",
            Provider::Gcp => "Google GKE",
            Provider::Azure => "Azure AKS",
            Provider::DigitalOcean => "DigitalOcean",
            Provider::Generic => "Kubernetes cluster",
        }
    }
    /// `providerDefaultIcon`.
    pub fn default_icon(self) -> &'static str {
        match self {
            Provider::Local => "monitor",
            Provider::Aws => "aws",
            Provider::Gcp => "gcp",
            Provider::Azure => "azure",
            Provider::DigitalOcean => "digitalocean",
            Provider::Generic => "kubernetes",
        }
    }
}

pub fn server_host(server: &str) -> String {
    let rest = match server.split_once("://") {
        Some((_, r)) => r,
        None => return String::new(),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or("");
    if let Some(v6) = authority.strip_prefix('[') {
        return v6.split(']').next().unwrap_or("").to_lowercase();
    }
    authority.split(':').next().unwrap_or("").to_lowercase()
}

fn is_local_host(host: &str) -> bool {
    if host == "localhost" || host == "kubernetes.docker.internal" || host == "0.0.0.0" {
        return true;
    }
    let o: Vec<u32> = host.split('.').filter_map(|p| p.parse().ok()).collect();
    if o.len() != 4 || host.split('.').count() != 4 {
        return false;
    }
    matches!((o[0], o[1]), (127, _) | (10, _) | (192, 168)) || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 100 && (64..=127).contains(&o[1]))
}

/// `classifyProvider`: name signals first (GKE's server is a bare IP), then the server host.
pub fn classify(name: &str, server: &str) -> Provider {
    let name = name.to_lowercase();
    let host = server_host(server);
    if name.starts_with("gke_") {
        return Provider::Gcp;
    }
    if name.starts_with("arn:aws:eks") || host.ends_with(".eks.amazonaws.com") {
        return Provider::Aws;
    }
    if host.ends_with(".azmk8s.io") {
        return Provider::Azure;
    }
    if host.ends_with(".k8s.ondigitalocean.com") {
        return Provider::DigitalOcean;
    }
    if name.starts_with("kind-") || name.starts_with("k3d-") || ["docker-desktop", "minikube", "rancher-desktop", "colima"].contains(&name.as_str()) {
        return Provider::Local;
    }
    if !host.is_empty() && is_local_host(&host) {
        return Provider::Local;
    }
    Provider::Generic
}

// ── tile icons (clusterIcons.tsx) ───────────────────────────────────────────

/// (id, label, asset icon), in the picker's order (`ICON_PALETTE`).
pub const ICONS: &[(&str, &str, &str)] = &[
    ("aws", "Amazon Web Services", "brand-aws"),
    ("gcp", "Google Cloud", "brand-gcp"),
    ("azure", "Microsoft Azure", "brand-azure"),
    ("digitalocean", "DigitalOcean", "brand-digitalocean"),
    ("kubernetes", "Kubernetes", "brand-kubernetes"),
    ("docker", "Docker", "brand-docker"),
    ("monitor", "Monitor / local", "monitor"),
    ("laptop", "Laptop", "laptop"),
    ("server", "Server", "server"),
    ("servercog", "Server config", "server"),
    ("harddrive", "Storage", "hard-drive"),
    ("database", "Database", "database"),
    ("cloud", "Cloud", "cloud"),
    ("cloudcog", "Cloud config", "cloud"),
    ("box", "Box", "box"),
    ("boxes", "Cluster", "boxes"),
    ("container", "Container", "package"),
    ("cpu", "CPU", "cpu"),
    ("network", "Network", "network"),
    ("globe", "Globe / public", "globe"),
    ("home", "Home / homelab", "house"),
    ("building", "Org / on-prem", "building"),
    ("factory", "Factory", "factory"),
    ("warehouse", "Warehouse", "warehouse"),
    ("flask", "Dev / test", "flask-conical"),
    ("rocket", "Production", "rocket"),
    ("shield", "Secure", "shield"),
    ("shieldcheck", "Verified", "shield-check"),
    ("lock", "Locked", "lock"),
    ("zap", "Fast / edge", "zap"),
    ("activity", "Activity", "activity"),
    ("layers", "Layers", "layers"),
    ("hexagon", "Hexagon", "hexagon"),
    ("circle", "Circle", "circle"),
    ("circledot", "Dot", "circle-dot"),
    ("square", "Square", "square"),
    ("star", "Star", "star"),
    ("heart", "Heart", "heart"),
    ("flag", "Flag", "flag"),
    ("anchor", "Anchor", "anchor"),
    ("cog", "Settings", "settings"),
    ("terminal", "Terminal", "terminal"),
    ("gitbranch", "Git", "git-branch"),
    ("folder", "Folder", "folder"),
    ("tag", "Tag", "tag"),
];

/// The asset icon for a tile icon id.
pub fn icon_asset(id: &str) -> &'static str {
    ICONS.iter().find(|i| i.0 == id).map_or("brand-kubernetes", |i| i.2)
}

/// The picker's search: label or id contains the query.
pub fn search_icons(query: &str) -> Vec<&'static (&'static str, &'static str, &'static str)> {
    let q = query.trim().to_lowercase();
    ICONS.iter().filter(|(id, label, _)| q.is_empty() || label.to_lowercase().contains(&q) || id.contains(q.as_str())).collect()
}

// ── per-context prefs (Electron's localStorage keys) ────────────────────────

/// rigel.activeContext, rigel_namespace_by_context and rigel.cluster.icons.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Prefs {
    pub active: Option<String>,
    pub namespace_by_context: HashMap<String, Option<String>>,
    pub icons: HashMap<String, String>,
}

const PREFS_FILE: &str = "gpui-clusters.json";

impl Prefs {
    pub fn load() -> Prefs {
        let mut p: Prefs = crate::prefs::load_json(PREFS_FILE).unwrap_or_default();
        // `loadIconOverrides` drops ids it doesn't know.
        p.icons.retain(|_, id| ICONS.iter().any(|i| i.0 == id));
        p
    }
    pub fn save(&self) {
        crate::prefs::save_json(PREFS_FILE, self);
    }
    /// `resolveIconId`: the user's override, else the provider default.
    pub fn icon_for(&self, c: &ClusterContext) -> &str {
        self.icons.get(&c.name).map(String::as_str).unwrap_or_else(|| classify(&c.name, &c.server).default_icon())
    }
}

/// The context the app starts on: the saved one if it still exists, else the
/// kubeconfig's current-context, else the first. `None` with no contexts.
pub fn initial_context(contexts: &[ClusterContext], saved: Option<&str>) -> Option<String> {
    saved
        .and_then(|s| contexts.iter().find(|c| c.name == s))
        .or_else(|| contexts.iter().find(|c| c.active))
        .or_else(|| contexts.first())
        .map(|c| c.name.clone())
}

/// Where to go when the active context disappears (removed or edited out).
pub fn fallback_context(contexts: &[ClusterContext]) -> Option<String> {
    initial_context(contexts, None)
}

// ── kubeconfig file, backup ─────────────────────────────────────────────────

/// `resolveKubeconfigPath`: KUBECONFIG wins, else ~/.kube/config. A KUBECONFIG
/// list resolves to its first file, the one a write would land in.
pub fn resolve_kubeconfig_path(kubeconfig_env: Option<&str>, home: &Path) -> PathBuf {
    match kubeconfig_env.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => std::env::split_paths(v).find(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from(v)),
        None => home.join(".kube").join("config"),
    }
}

pub fn kubeconfig_path() -> PathBuf {
    let env = std::env::var("KUBECONFIG").ok();
    resolve_kubeconfig_path(env.as_deref(), &crate::platform::home_dir())
}

/// `backupKubeconfigPath`.
pub fn backup_path(kubeconfig: &Path, stamp: &str) -> PathBuf {
    let mut s = kubeconfig.as_os_str().to_owned();
    s.push(format!(".rigel-backup-{stamp}"));
    PathBuf::from(s)
}

/// `backupStamp`: local time, 20260621-101500.
pub fn backup_stamp(now: chrono::DateTime<chrono::Local>) -> String {
    now.format("%Y%m%d-%H%M%S").to_string()
}

/// `backupKubeconfig`: copy in place before a write. `None` when there is no
/// file or the copy fails; callers go ahead and say the backup wasn't written.
pub fn backup(kubeconfig: &Path) -> Option<PathBuf> {
    if !kubeconfig.exists() {
        return None;
    }
    let dst = backup_path(kubeconfig, &backup_stamp(chrono::Local::now()));
    std::fs::copy(kubeconfig, &dst).ok().map(|_| dst)
}

/// `kubectl <args>` against exactly `kubeconfig`.
fn kubectl(kubeconfig: &std::ffi::OsStr, args: &[String]) -> crate::actions::RunResult {
    let mut cmd = crate::actions::command("kubectl");
    cmd.args(args).env("KUBECONFIG", kubeconfig);
    match cmd.output() {
        Ok(o) => {
            let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
            if !o.status.success() {
                text = String::from_utf8_lossy(&o.stderr).trim().to_string();
            }
            crate::actions::RunResult { ok: o.status.success(), output: text }
        }
        Err(e) => crate::actions::RunResult { ok: false, output: format!("could not start kubectl: {e}") },
    }
}

/// How a command reads in the confirm dialogs.
pub fn show_command(kubeconfig: &Path, args: &[String]) -> String {
    let mut argv = vec!["kubectl".to_string()];
    argv.extend(args.iter().cloned());
    format!("KUBECONFIG={} {}", crate::actions::shell_quote(&[kubeconfig.display().to_string()]), crate::actions::shell_quote(&argv))
}

// ── remove (disconnectContext.ts) ───────────────────────────────────────────

/// `buildDisconnectCommands`: delete-context, plus delete-cluster / delete-user
/// when no other context still uses them, plus repointing current-context when
/// it was the removed one. `None` when the context isn't there.
pub fn disconnect_commands(k: &Kubeconfig, target: &str) -> Option<Vec<Vec<String>>> {
    let t = k.contexts.iter().find(|c| c.name == target)?;
    let others: Vec<_> = k.contexts.iter().filter(|c| c.name != target).collect();
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let mut cmds = vec![s(&["config", "delete-context", target])];
    let cluster = t.context.as_ref().map(|c| c.cluster.as_str()).filter(|c| !c.is_empty());
    let user = t.context.as_ref().and_then(|c| c.user.as_deref()).filter(|u| !u.is_empty());
    if let Some(cl) = cluster
        && !others.iter().any(|c| c.context.as_ref().is_some_and(|x| x.cluster == cl))
    {
        cmds.push(s(&["config", "delete-cluster", cl]));
    }
    if let Some(u) = user
        && !others.iter().any(|c| c.context.as_ref().and_then(|x| x.user.as_deref()) == Some(u))
    {
        cmds.push(s(&["config", "delete-user", u]));
    }
    if k.current_context.as_deref() == Some(target) {
        cmds.push(match others.first() {
            Some(o) => s(&["config", "use-context", &o.name]),
            None => s(&["config", "unset", "current-context"]),
        });
    }
    Some(cmds)
}

/// The removal planned for the dialog, from the file a write would change.
pub fn plan_disconnect(kubeconfig: &Path, target: &str) -> Result<Vec<Vec<String>>, String> {
    let k = Kubeconfig::read_from(kubeconfig).map_err(|e| format!("could not read kubeconfig: {e}"))?;
    disconnect_commands(&k, target).ok_or_else(|| format!("context \"{target}\" isn't in {}", kubeconfig.display()))
}

/// `disconnectContext`: back up, then run the planned commands. The remote
/// cluster is never touched. Ok carries the backup path.
pub fn disconnect(kubeconfig: &Path, cmds: &[Vec<String>]) -> Result<Option<PathBuf>, (Option<PathBuf>, String)> {
    let saved = backup(kubeconfig);
    for c in cmds {
        let r = kubectl(kubeconfig.as_os_str(), c);
        if !r.ok {
            return Err((saved, if r.output.is_empty() { "disconnect failed".into() } else { r.output }));
        }
    }
    Ok(saved)
}

// ── import (cloudConnect.ts importKubeconfig) ───────────────────────────────

/// What merging a pasted kubeconfig would do.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportPlan {
    /// Every context in the pasted file (`added` in Electron's result).
    pub incoming: Vec<String>,
    /// Incoming contexts already in the kubeconfig: the existing entry wins.
    pub kept: Vec<String>,
    /// The merged kubeconfig that will be written.
    pub merged: String,
}

/// Validate the paste and build the merge (`kubectl config view --flatten`
/// over `<kubeconfig>:<paste>`, existing entries win). Writes nothing but a
/// temp file, removed before returning.
pub fn plan_import(text: &str, kubeconfig: &Path) -> Result<ImportPlan, String> {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = std::env::temp_dir().join(format!("rigel-import-{}-{}-{n}.yaml", std::process::id(), chrono::Utc::now().timestamp_millis()));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    let out = (|| {
        let view = kubectl(tmp.as_os_str(), &["config".into(), "view".into(), "-o".into(), "json".into()]);
        if !view.ok {
            return Err(if view.output.is_empty() { "invalid kubeconfig".to_string() } else { view.output });
        }
        let v: serde_json::Value = serde_json::from_str(&view.output).map_err(|_| "invalid kubeconfig".to_string())?;
        let incoming: Vec<String> = v["contexts"].as_array().into_iter().flatten().filter_map(|c| c["name"].as_str().map(String::from)).collect();
        let existing: Vec<String> = Kubeconfig::read_from(kubeconfig).map(|k| k.contexts.into_iter().map(|c| c.name).collect()).unwrap_or_default();
        let kept = incoming.iter().filter(|n| existing.contains(n)).cloned().collect();
        let list = std::env::join_paths([kubeconfig, tmp.as_path()]).map_err(|e| e.to_string())?;
        let merged = kubectl(&list, &["config".into(), "view".into(), "--flatten".into(), "-o".into(), "yaml".into()]);
        if !merged.ok {
            return Err(if merged.output.is_empty() { "merge failed".to_string() } else { merged.output });
        }
        Ok(ImportPlan { incoming, kept, merged: merged.output })
    })();
    let _ = std::fs::remove_file(&tmp);
    out
}

/// Back up, then write the merged kubeconfig (0600 when it's a new file).
/// Ok carries the backup path.
pub fn write_import(kubeconfig: &Path, plan: &ImportPlan) -> Result<Option<PathBuf>, String> {
    let saved = backup(kubeconfig);
    if let Some(dir) = kubeconfig.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let fresh = !kubeconfig.exists();
    std::fs::write(kubeconfig, &plan.merged).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    if fresh {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(kubeconfig, std::fs::Permissions::from_mode(0o600));
    }
    Ok(saved)
}

// ── required tools (requiredTools.ts) ───────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MissingTool {
    pub bin: &'static str,
    pub install_url: &'static str,
    /// ToolIssues' CONSEQUENCE line.
    pub consequence: &'static str,
}

pub const REQUIRED_TOOLS: [MissingTool; 2] = [
    MissingTool { bin: "kubectl", install_url: "https://kubernetes.io/docs/tasks/tools/", consequence: "Watches, logs, metrics and port-forward can't run." },
    MissingTool { bin: "helm", install_url: "https://helm.sh/docs/intro/install/", consequence: "Catalog installs and upgrades can't run." },
];

/// How often a missing tool is probed again (RECHECK_MS).
pub const RECHECK_SECS: u64 = 10;

/// Probe every required binary with the cheapest call that proves it exists.
/// Only "not found" counts as missing: any exit code means it ran.
pub fn probe_missing() -> Vec<MissingTool> {
    REQUIRED_TOOLS
        .into_iter()
        .filter(|t| {
            let args: &[&str] = if t.bin == "kubectl" { &["version", "--client"] } else { &["version"] };
            let mut cmd = crate::actions::command(t.bin);
            cmd.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            matches!(cmd.status(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kc(yaml: &str) -> Kubeconfig {
        Kubeconfig::from_yaml(yaml).unwrap()
    }

    const TWO: &str = r#"
apiVersion: v1
kind: Config
current-context: a
clusters:
- name: ca
  cluster: { server: "https://127.0.0.1:6443" }
- name: shared
  cluster: { server: "https://k8s.example.com:6443" }
contexts:
- name: a
  context: { cluster: ca, user: ua }
- name: b
  context: { cluster: shared, user: shared-user }
- name: c
  context: { cluster: shared, user: shared-user }
users:
- name: ua
  user: { token: "tok-a" }
- name: shared-user
  user: { token: "tok-b" }
"#;

    #[test]
    fn contexts_resolve_server_and_active() {
        let list = parse_contexts(&kc(TWO));
        assert_eq!(list.len(), 3);
        assert_eq!(list[0], ClusterContext { name: "a".into(), cluster: "ca".into(), server: "https://127.0.0.1:6443".into(), active: true });
        assert_eq!(list[1].server, "https://k8s.example.com:6443");
        assert!(!list[1].active);
    }

    #[test]
    fn classify_matches_provider_ts() {
        assert_eq!(classify("gke_proj_us-central1_prod", "https://34.121.0.1"), Provider::Gcp);
        assert_eq!(classify("prod", "https://ABC.gr7.us-east-1.eks.amazonaws.com"), Provider::Aws);
        assert_eq!(classify("arn:aws:eks:us-east-1:1:cluster/prod", ""), Provider::Aws);
        assert_eq!(classify("aks-prod", "https://x.hcp.eastus.azmk8s.io:443"), Provider::Azure);
        assert_eq!(classify("do", "https://y.k8s.ondigitalocean.com"), Provider::DigitalOcean);
        assert_eq!(classify("kind-dev", "https://127.0.0.1:52001"), Provider::Local);
        assert_eq!(classify("k3d-test", "https://0.0.0.0:6443"), Provider::Local);
        assert_eq!(classify("home", "https://100.99.155.125:6443"), Provider::Local);
        assert_eq!(classify("lan", "https://172.20.0.4:6443"), Provider::Local);
        assert_eq!(classify("public", "https://172.40.0.4:6443"), Provider::Generic);
        assert_eq!(classify("mystery", "https://k8s.example.com:6443"), Provider::Generic);
    }

    #[test]
    fn icons_resolve_and_search() {
        let mut p = Prefs::default();
        let c = ClusterContext { name: "kind-dev".into(), cluster: "".into(), server: "".into(), active: false };
        assert_eq!(p.icon_for(&c), "monitor");
        p.icons.insert("kind-dev".into(), "rocket".into());
        assert_eq!(p.icon_for(&c), "rocket");
        assert_eq!(icon_asset("aws"), "brand-aws");
        assert!(search_icons("home").iter().any(|i| i.0 == "home"));
        assert_eq!(search_icons("").len(), ICONS.len());
        for (_, _, asset) in ICONS {
            assert_ne!(crate::assets::icon_path(asset), "icons/x.svg", "{asset} is not in the icon table");
        }
    }

    #[test]
    fn initial_context_prefers_saved_then_current() {
        let list = parse_contexts(&kc(TWO));
        assert_eq!(initial_context(&list, Some("c")).as_deref(), Some("c"));
        assert_eq!(initial_context(&list, Some("gone")).as_deref(), Some("a"));
        assert_eq!(initial_context(&[], Some("a")), None);
    }

    #[test]
    fn kubeconfig_path_and_backup_names() {
        let home = Path::new("/home/u");
        assert_eq!(resolve_kubeconfig_path(None, home), PathBuf::from("/home/u/.kube/config"));
        assert_eq!(resolve_kubeconfig_path(Some("  "), home), PathBuf::from("/home/u/.kube/config"));
        assert_eq!(resolve_kubeconfig_path(Some("/x/kc"), home), PathBuf::from("/x/kc"));
        let list = std::env::join_paths(["/x/a", "/x/b"]).unwrap();
        assert_eq!(resolve_kubeconfig_path(list.to_str(), home), PathBuf::from("/x/a"));
        assert_eq!(backup_path(Path::new("/x/kc"), "20260621-101500"), PathBuf::from("/x/kc.rigel-backup-20260621-101500"));
        use chrono::TimeZone;
        assert_eq!(backup_stamp(chrono::Local.with_ymd_and_hms(2026, 6, 21, 10, 15, 0).unwrap()), "20260621-101500");
    }

    #[test]
    fn disconnect_keeps_shared_cluster_and_user() {
        let k = kc(TWO);
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        // b shares its cluster and user with c: only the context goes.
        assert_eq!(disconnect_commands(&k, "b").unwrap(), vec![s(&["config", "delete-context", "b"])]);
        // a is the current context and owns its cluster and user.
        assert_eq!(
            disconnect_commands(&k, "a").unwrap(),
            vec![
                s(&["config", "delete-context", "a"]),
                s(&["config", "delete-cluster", "ca"]),
                s(&["config", "delete-user", "ua"]),
                s(&["config", "use-context", "b"]),
            ]
        );
        assert!(disconnect_commands(&k, "nope").is_none());
        let solo = kc("current-context: x\ncontexts:\n- name: x\n  context: { cluster: cx }\nclusters: []\nusers: []\n");
        assert_eq!(disconnect_commands(&solo, "x").unwrap().last().unwrap(), &s(&["config", "unset", "current-context"]));
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rigel-clusters-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn have_kubectl() -> bool {
        crate::actions::command("kubectl").arg("version").arg("--client").output().is_ok()
    }

    /// Runs real `kubectl config` against temp files only (never ~/.kube/config).
    #[test]
    fn import_and_disconnect_round_trip_on_a_temp_kubeconfig() {
        if !have_kubectl() {
            eprintln!("kubectl not on PATH; skipping");
            return;
        }
        let dir = temp_dir("roundtrip");
        let path = dir.join("config");
        std::fs::write(&path, TWO).unwrap();
        let paste = "apiVersion: v1\nkind: Config\nclusters:\n- name: nc\n  cluster: { server: \"https://new.example.com\" }\ncontexts:\n- name: new\n  context: { cluster: nc, user: nu }\n- name: b\n  context: { cluster: nc, user: nu }\nusers:\n- name: nu\n  user: { token: \"tok-c\" }\n";
        let plan = plan_import(paste, &path).unwrap();
        assert_eq!(plan.incoming, vec!["b".to_string(), "new".to_string()]);
        assert_eq!(plan.kept, vec!["b".to_string()]);
        let saved = write_import(&path, &plan).unwrap().expect("backup written");
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), TWO);
        let after = Kubeconfig::read_from(&path).unwrap();
        let names: Vec<_> = after.contexts.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"new") && names.contains(&"a"));
        // The existing "b" won.
        assert_eq!(after.contexts.iter().find(|c| c.name == "b").unwrap().context.as_ref().unwrap().cluster, "shared");

        assert!(plan_import("not: [valid", &path).is_err());

        let cmds = plan_disconnect(&path, "new").unwrap();
        disconnect(&path, &cmds).unwrap();
        let after = Kubeconfig::read_from(&path).unwrap();
        assert!(!after.contexts.iter().any(|c| c.name == "new"));
        assert!(!after.clusters.iter().any(|c| c.name == "nc"));
        assert!(!after.auth_infos.iter().any(|u| u.name == "nu"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_into_a_missing_kubeconfig_creates_it() {
        if !have_kubectl() {
            return;
        }
        let dir = temp_dir("fresh");
        let path = dir.join(".kube").join("config");
        let plan = plan_import(TWO, &path).unwrap();
        assert_eq!(plan.kept, Vec::<String>::new());
        assert_eq!(write_import(&path, &plan).unwrap(), None);
        assert_eq!(parse_contexts(&Kubeconfig::read_from(&path).unwrap()).len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
