//! Which GitHub repository a Deployment's source is in, for auto-fix: the
//! image's own `org.opencontainers.image.source` label where it can be read,
//! else its name. Only repositories the connected account can push to are ever
//! suggested, so third-party apps aren't.

use std::collections::HashMap;

use crate::catalog_updates::{image_source, parse_image_ref};
use crate::gitops::GithubRepo;

/// What a check found.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    /// No GitHub account is connected.
    NoAccount,
    Failed(String),
    /// (app `namespace/deployment`, repository URL), by app.
    Repos(Vec<(String, String)>),
}

fn slug(url: &str) -> Option<String> {
    crate::repo_fix::parse_repo_slug(url).map(|(o, r)| format!("{o}/{r}").to_lowercase())
}

/// `https://github.com/owner/repo`, or None when it isn't a GitHub repository.
pub fn normalize(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    crate::repo_fix::parse_repo_slug(url).map(|(o, r)| format!("https://github.com/{o}/{r}"))
}

/// Registries whose images belong to the account in their path.
const BY_OWNER: [&str; 3] = ["ghcr.io", "docker.io", "quay.io"];
/// Public registries of other people's images.
const OTHERS: [&str; 6] = ["registry.k8s.io", "k8s.gcr.io", "gcr.io", "public.ecr.aws", "mcr.microsoft.com", "lscr.io"];

/// The repository of one app. `labels` maps an image to the source its label
/// names; an image that names somebody else's source is never matched by name.
pub fn match_repo(deployment: &str, images: &[String], labels: &HashMap<String, String>, repos: &[GithubRepo]) -> Option<String> {
    let mine = |name: &str| repos.iter().find(|r| r.push && r.full_name.eq_ignore_ascii_case(name)).map(|r| format!("https://github.com/{}", r.full_name));
    for image in images {
        if let Some(source) = labels.get(image) {
            match slug(source).and_then(|s| mine(&s)) {
                Some(url) => return Some(url),
                None => continue,
            }
        }
        let Some(r) = parse_image_ref(image) else { continue };
        let last = r.repository.rsplit('/').next().unwrap_or_default().to_string();
        let found = if BY_OWNER.contains(&r.registry.as_str()) {
            let owner = r.repository.split('/').next().unwrap_or_default();
            mine(&format!("{owner}/{last}")).or_else(|| mine(&format!("{owner}/{deployment}")))
        } else if OTHERS.contains(&r.registry.as_str()) {
            None
        } else {
            // A private registry says nothing about the owner: the name has to
            // fit exactly one repository.
            let named = |n: &str| {
                let mut hits = repos.iter().filter(|r| r.push && r.full_name.rsplit('/').next().is_some_and(|x| x.eq_ignore_ascii_case(n)));
                hits.next().filter(|_| hits.next().is_none()).map(|r| format!("https://github.com/{}", r.full_name))
            };
            named(&last).or_else(|| named(deployment))
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// Look up the repositories of `apps` (app, deployment name, images). Blocking.
pub fn find(context: &str, apps: Vec<(String, String, Vec<String>)>) -> Found {
    let Some(token) = crate::repo_fix::load_token(context) else { return Found::NoAccount };
    let repos = match crate::gitops::list_repos(&token) {
        Ok(r) => r,
        Err(e) => return Found::Failed(e),
    };
    let mut images: Vec<String> = apps.iter().flat_map(|a| a.2.iter().cloned()).collect();
    images.sort();
    images.dedup();
    let labels = std::sync::Mutex::new(HashMap::new());
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                while let Some(image) = images.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    if let Some(source) = image_source(image) {
                        labels.lock().unwrap_or_else(|e| e.into_inner()).insert(image.clone(), source);
                    }
                }
            });
        }
    });
    let labels = labels.into_inner().unwrap_or_else(|e| e.into_inner());
    Found::Repos(apps.into_iter().filter_map(|(app, name, images)| match_repo(&name, &images, &labels, &repos).map(|url| (app, url))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(full_name: &str, push: bool) -> GithubRepo {
        GithubRepo { full_name: full_name.into(), default_branch: "main".into(), private: false, clone_url: String::new(), push }
    }
    fn found(dep: &str, image: &str, label: Option<&str>) -> Option<String> {
        let repos = [repo("Me/api", true), repo("me/shop", true), repo("org/shop", true), repo("org/readonly", false), repo("me/postgres", true)];
        let labels = label.map(|l| (image.to_string(), l.to_string())).into_iter().collect();
        match_repo(dep, &[image.to_string()], &labels, &repos)
    }

    #[test]
    fn the_image_label_decides() {
        assert_eq!(found("web", "ghcr.io/me/web:1", Some("https://github.com/me/api")).as_deref(), Some("https://github.com/Me/api"));
        // Somebody else's app, or one the account can't push to.
        assert_eq!(found("api", "ghcr.io/me/api:1", Some("https://github.com/other/api")), None);
        assert_eq!(found("readonly", "ghcr.io/org/readonly:1", Some("https://github.com/org/readonly")), None);
    }

    #[test]
    fn without_a_label_the_owner_and_name_have_to_fit() {
        assert_eq!(found("x", "ghcr.io/me/api:1", None).as_deref(), Some("https://github.com/Me/api"));
        assert_eq!(found("shop", "ghcr.io/me/shop-image:1", None).as_deref(), Some("https://github.com/me/shop"));
        assert_eq!(found("api", "docker.io/other/api:1", None), None);
        // A fork of an official image's project isn't the app's source.
        assert_eq!(found("postgres", "postgres:16", None), None);
        assert_eq!(found("api", "registry.k8s.io/api:1", None), None);
    }

    #[test]
    fn a_private_registry_matches_one_repository_by_name() {
        assert_eq!(found("x", "registry.example.com/team/api:1", None).as_deref(), Some("https://github.com/Me/api"));
        assert_eq!(found("x", "registry.example.com/shop:1", None), None); // two called shop
    }

    #[test]
    fn repository_urls_are_normalized() {
        for u in ["https://github.com/me/api.git", " git@github.com:me/api ", "https://github.com/me/api/"] {
            assert_eq!(normalize(u).as_deref(), Some("https://github.com/me/api"));
        }
        assert_eq!(normalize("https://gitlab.com/me/api"), None);
        assert_eq!(normalize("me/api"), None);
    }
}
