//! What a list page says when it has no rows: loading, the page's own kind
//! can't be read (KindAccessNotice.tsx), nothing there, or nothing matching
//! the filters (each panel's empty copy). Other kinds a page also watches
//! (certificates on Ingresses, endpoints on Services) never surface here.

use crate::panels::Panel;
use crate::source::Kind;
use crate::store::Store;

/// The kinds whose access the page reports (the panel's KindAccessNotice).
fn primary(panel: Panel) -> &'static [Kind] {
    match panel {
        Panel::Deployments => &["deployments"],
        Panel::Pods => &["pods"],
        Panel::Services => &["services"],
        Panel::Ingresses => &["ingresses"],
        Panel::ConfigMaps => &["configmaps"],
        Panel::Secrets => &["secrets"],
        Panel::Storage => &["persistentvolumeclaims"],
        Panel::Namespaces => &["namespaces"],
        Panel::Nodes => &["nodes"],
        Panel::Workloads => &["statefulsets", "daemonsets", "jobs", "cronjobs"],
        _ => &[],
    }
}

/// KindAccessNotice's text for a watch status other than "live".
pub fn access_notice(kind: &str, status: &str) -> String {
    if status == "forbidden" { format!("No access to {kind}.") } else { format!("Couldn't load {kind}.") }
}

fn loading_text(panel: Panel) -> String {
    match panel {
        Panel::Connectivity => "Tracing traffic…".into(),
        Panel::Helm => "Loading releases…".into(),
        p => format!("Loading {}…", p.title().to_lowercase()),
    }
}

/// Shown instead of the empty copy: the first of the page's own kinds that
/// failed to load (Backups only reports forbidden kinds), else a loading
/// line while any kind the page watches hasn't answered yet.
pub fn status(panel: Panel, store: &Store, demo: bool) -> Option<String> {
    let st = |k: &str| store.status.get(k).map(String::as_str);
    if let Some((k, s)) = primary(panel).iter().find_map(|k| st(k).filter(|s| *s != "live").map(|s| (k, s))) {
        return Some(access_notice(k, s));
    }
    if panel == Panel::Backups {
        let denied: Vec<String> = panel.kinds().iter().filter(|k| st(k) == Some("forbidden")).map(|k| access_notice(k, "forbidden")).collect();
        if !denied.is_empty() {
            return Some(denied.join(" "));
        }
    }
    let core: &[Kind] = match panel {
        Panel::Deployments => &["deployments"],
        Panel::Pods => &["pods"],
        Panel::Nodes => &["nodes"],
        Panel::Events => &["events"],
        _ => &[],
    };
    let loading = !demo && panel.kinds().iter().chain(core).any(|k| !store.raw.contains_key(k) && !store.status.contains_key(k));
    loading.then(|| loading_text(panel))
}

/// The page's empty copy: nothing there at all, or nothing matching the
/// search, filter select or health tab.
pub fn empty_text(panel: Panel, filtered: bool) -> String {
    if filtered {
        return match panel {
            Panel::Storage => "No storage matches your filters".into(),
            Panel::Connectivity => "Nothing matches your filters".into(),
            Panel::Helm => "No releases match your filters".into(),
            p => format!("No {} match your filters", p.title().to_lowercase()),
        };
    }
    match panel {
        Panel::Certificates => "No certificates found — cert-manager may not be installed.".into(),
        Panel::Orders => "No ACME orders found — cert-manager may not be installed or no ACME issuance has run.".into(),
        Panel::Challenges => "No ACME challenges in flight — cert-manager may not be installed or nothing is being validated.".into(),
        Panel::Connectivity => "No services or ingresses".into(),
        Panel::Helm => "No Helm releases found.".into(),
        p => format!("No {} found", p.title().to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secondary_kinds_never_surface() {
        let mut s = Store::default();
        for k in ["ingresses", "secrets", "services"] {
            s.status.insert(k, "live".into());
        }
        s.status.insert("certificates", "not installed".into());
        assert_eq!(status(Panel::Ingresses, &s, false), None);
        assert_eq!(empty_text(Panel::Ingresses, false), "No ingresses found");
        assert_eq!(empty_text(Panel::Ingresses, true), "No ingresses match your filters");
    }

    #[test]
    fn own_kind_access() {
        let mut s = Store::default();
        s.status.insert("ingresses", "forbidden".into());
        assert_eq!(status(Panel::Ingresses, &s, false).as_deref(), Some("No access to ingresses."));
        s.status.insert("ingresses", "connection refused".into());
        assert_eq!(status(Panel::Ingresses, &s, false).as_deref(), Some("Couldn't load ingresses."));
        s.status.insert("statefulsets", "live".into());
        s.status.insert("daemonsets", "forbidden".into());
        assert_eq!(status(Panel::Workloads, &s, false).as_deref(), Some("No access to daemonsets."));
    }

    #[test]
    fn loading_and_cert_manager_copy() {
        let s = Store::default();
        assert_eq!(status(Panel::Certificates, &s, false).as_deref(), Some("Loading certificates…"));
        assert_eq!(status(Panel::Connectivity, &s, false).as_deref(), Some("Tracing traffic…"));
        assert_eq!(status(Panel::Certificates, &s, true), None);
        let mut s = Store::default();
        for k in Panel::Certificates.kinds() {
            s.status.insert(k, "not installed".into());
        }
        assert_eq!(status(Panel::Certificates, &s, false), None);
        assert_eq!(empty_text(Panel::Certificates, false), "No certificates found — cert-manager may not be installed.");
        assert_eq!(empty_text(Panel::Storage, true), "No storage matches your filters");
    }
}
