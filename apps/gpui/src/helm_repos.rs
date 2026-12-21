//! The Helm repositories configured on this computer (`helm repo add`), and
//! the charts in each one's cached index: the Helm page's chart catalog.
//! Read straight from Helm's own files, so browsing needs no helm binary and
//! no network; `helm repo update` refreshes the cached indexes.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use yaml_rust2::{Yaml, YamlLoader};

use crate::platform::{self, MAC, WINDOWS};

#[derive(Clone, Debug, PartialEq)]
pub struct RepoChart {
    pub name: String,
    pub version: String,
    pub app_version: String,
    pub description: String,
}

#[derive(Clone, Debug)]
pub struct Repo {
    pub name: String,
    pub url: String,
    /// When the cached index was last written (the last `helm repo update`).
    pub updated: Option<DateTime<Utc>>,
    /// Latest non-deprecated version of each chart, by name.
    pub charts: Vec<RepoChart>,
    /// Why the index couldn't be read, e.g. never updated.
    pub error: Option<String>,
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Helm's helmpath: `$HELM_REPOSITORY_CONFIG`, else `$HELM_CONFIG_HOME`, else
/// `$XDG_CONFIG_HOME/helm`, else the OS default.
pub fn repositories_file() -> PathBuf {
    if let Some(p) = env_dir("HELM_REPOSITORY_CONFIG") {
        return p;
    }
    let home = env_dir("HELM_CONFIG_HOME").or_else(|| env_dir("XDG_CONFIG_HOME").map(|d| d.join("helm"))).unwrap_or_else(|| {
        if MAC {
            platform::home_dir().join("Library/Preferences/helm")
        } else if WINDOWS {
            env_dir("APPDATA").unwrap_or_else(|| platform::home_dir().join("AppData/Roaming")).join("helm")
        } else {
            platform::home_dir().join(".config/helm")
        }
    });
    home.join("repositories.yaml")
}

/// `$HELM_REPOSITORY_CACHE`, else `<cache home>/repository`.
pub fn cache_dir() -> PathBuf {
    if let Some(p) = env_dir("HELM_REPOSITORY_CACHE") {
        return p;
    }
    let home = env_dir("HELM_CACHE_HOME").or_else(|| env_dir("XDG_CACHE_HOME").map(|d| d.join("helm"))).unwrap_or_else(|| {
        if MAC {
            platform::home_dir().join("Library/Caches/helm")
        } else if WINDOWS {
            env_dir("TEMP").unwrap_or_else(std::env::temp_dir).join("helm")
        } else {
            platform::home_dir().join(".cache/helm")
        }
    });
    home.join("repository")
}

fn s(y: &Yaml) -> String {
    match y {
        Yaml::String(v) => v.clone(),
        Yaml::Real(v) => v.clone(),
        Yaml::Integer(v) => v.to_string(),
        _ => String::new(),
    }
}

/// (name, url) of each entry in repositories.yaml.
pub fn parse_repositories(text: &str) -> Vec<(String, String)> {
    let Ok(docs) = YamlLoader::load_from_str(text) else { return Vec::new() };
    let Some(doc) = docs.first() else { return Vec::new() };
    doc["repositories"]
        .as_vec()
        .map(|v| v.iter().map(|r| (s(&r["name"]), s(&r["url"]))).filter(|(n, u)| !n.is_empty() && !u.is_empty()).collect())
        .unwrap_or_default()
}

/// Each chart's newest version in an index.yaml, skipping deprecated charts
/// (as `helm search repo` does). Helm writes versions newest first.
pub fn parse_index(text: &str) -> Result<Vec<RepoChart>, String> {
    let docs = YamlLoader::load_from_str(text).map_err(|e| e.to_string())?;
    let entries = docs.first().and_then(|d| d["entries"].as_hash()).ok_or("the index has no entries")?;
    let mut out: Vec<RepoChart> = entries
        .iter()
        .filter_map(|(k, versions)| {
            let v = versions.as_vec()?.first()?;
            if v["deprecated"].as_bool() == Some(true) {
                return None;
            }
            Some(RepoChart { name: s(k), version: s(&v["version"]), app_version: s(&v["appVersion"]), description: s(&v["description"]) })
        })
        .filter(|c| !c.name.is_empty())
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn read_repo(cache: &Path, name: String, url: String) -> Repo {
    let path = cache.join(format!("{name}-index.yaml"));
    let updated = std::fs::metadata(&path).and_then(|m| m.modified()).ok().map(|t: SystemTime| DateTime::<Utc>::from(t));
    let (charts, error) = match std::fs::read_to_string(&path) {
        Ok(text) => match parse_index(&text) {
            Ok(c) => (c, None),
            Err(e) => (Vec::new(), Some(format!("Couldn't read its index: {e}"))),
        },
        Err(_) => (Vec::new(), Some("No cached index yet. Update it to list its charts.".into())),
    };
    Repo { name, url, updated, charts, error }
}

/// Every configured repository with its charts. Indexes can be tens of MB
/// (bitnami), so call this off the UI thread.
pub fn load() -> Vec<Repo> {
    let text = std::fs::read_to_string(repositories_file()).unwrap_or_default();
    let cache = cache_dir();
    parse_repositories(&text).into_iter().map(|(n, u)| read_repo(&cache, n, u)).collect()
}

/// A few believable repositories for `--demo`.
pub fn demo() -> Vec<Repo> {
    let c = |name: &str, version: &str, app: &str, desc: &str| RepoChart {
        name: name.into(),
        version: version.into(),
        app_version: app.into(),
        description: desc.into(),
    };
    let ago = |h: i64| Some(Utc::now() - chrono::Duration::hours(h));
    vec![
        Repo {
            name: "bitnami".into(),
            url: "https://charts.bitnami.com/bitnami".into(),
            updated: ago(26),
            charts: vec![
                c("mariadb", "20.4.2", "11.4.5", "MariaDB is an open source, community-developed SQL database server."),
                c("minio", "16.0.10", "2025.4.22", "MinIO is an object storage server, compatible with Amazon S3 cloud storage service."),
                c("mongodb", "16.5.1", "8.0.8", "MongoDB is a relational open source NoSQL database."),
                c("nginx", "20.0.3", "1.28.0", "NGINX Open Source is a web server that can also be used as a reverse proxy, load balancer and HTTP cache."),
                c("postgresql", "16.6.6", "17.4.0", "PostgreSQL is an object-relational database management system (ORDBMS) with an emphasis on extensibility."),
                c("rabbitmq", "16.0.2", "4.1.0", "RabbitMQ is an open source general-purpose message broker."),
                c("redis", "21.0.2", "8.0.1", "Redis is an open source, advanced key-value store."),
            ],
            error: None,
        },
        Repo {
            name: "jetstack".into(),
            url: "https://charts.jetstack.io".into(),
            updated: ago(3),
            charts: vec![
                c("cert-manager", "v1.17.2", "v1.17.2", "A Helm chart for cert-manager"),
                c("trust-manager", "v0.17.1", "v0.17.1", "trust-manager is the easiest way to manage TLS trust bundles in Kubernetes."),
            ],
            error: None,
        },
        Repo {
            name: "prometheus-community".into(),
            url: "https://prometheus-community.github.io/helm-charts".into(),
            updated: ago(3),
            charts: vec![
                c("kube-prometheus-stack", "72.3.0", "v0.82.2", "kube-prometheus-stack collects Kubernetes manifests, Grafana dashboards, and Prometheus rules."),
                c("prometheus", "27.13.0", "v3.3.1", "Prometheus is a monitoring system and time series database."),
                c("prometheus-node-exporter", "4.46.0", "1.9.1", "A Helm chart for prometheus node-exporter"),
            ],
            error: None,
        },
        Repo {
            name: "ingress-nginx".into(),
            url: "https://kubernetes.github.io/ingress-nginx".into(),
            updated: None,
            charts: Vec::new(),
            error: Some("No cached index yet. Update it to list its charts.".into()),
        },
    ]
}

/// `helm repo add`, guarded like the install form's fields.
pub fn add_argv(name: &str, url: &str) -> Result<Vec<String>, String> {
    let name_ok = !name.is_empty() && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if !name_ok {
        return Err("Name can use letters, digits, '-', '_' and '.'".into());
    }
    let url_ok = (url.starts_with("https://") || url.starts_with("http://") || url.starts_with("oci://"))
        && url.len() > "https://".len()
        && !url.contains(char::is_whitespace);
    if !url_ok {
        return Err("URL must start with https:// or http://".into());
    }
    if url.starts_with("oci://") {
        return Err("OCI registries aren't repositories: install an oci:// chart from Install chart".into());
    }
    Ok(["helm", "repo", "add", "--", name, url].map(String::from).to_vec())
}

/// `helm repo update`, for one repository or all of them.
pub fn update_argv(name: Option<&str>) -> Vec<String> {
    let mut v: Vec<String> = ["helm", "repo", "update"].map(String::from).to_vec();
    if let Some(n) = name {
        v.extend(["--".into(), n.into()]);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_repositories_yaml() {
        let text = "apiVersion: \"\"\ngenerated: \"0001-01-01T00:00:00Z\"\nrepositories:\n- caFile: \"\"\n  name: bitnami\n  url: https://charts.bitnami.com/bitnami\n- name: jetstack\n  url: https://charts.jetstack.io\n";
        assert_eq!(
            parse_repositories(text),
            vec![("bitnami".into(), "https://charts.bitnami.com/bitnami".into()), ("jetstack".into(), "https://charts.jetstack.io".into())]
        );
        assert!(parse_repositories("").is_empty());
    }

    #[test]
    fn reads_index_newest_and_skips_deprecated() {
        let text = r#"apiVersion: v1
entries:
  redis:
  - appVersion: 8.0.1
    description: Redis is an open source, advanced key-value store.
    name: redis
    version: 21.0.2
  - appVersion: 7.4.2
    name: redis
    version: 20.0.0
  old-thing:
  - deprecated: true
    name: old-thing
    version: 1.0.0
  cert-manager:
    - name: cert-manager
      version: v1.17.2
      appVersion: v1.17.2
generated: "2025-05-01T00:00:00Z"
"#;
        let charts = parse_index(text).unwrap();
        assert_eq!(charts.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["cert-manager", "redis"]);
        assert_eq!(charts[1].version, "21.0.2");
        assert_eq!(charts[1].app_version, "8.0.1");
        assert!(parse_index("nope: 1").is_err());
    }

    #[test]
    fn argv_guards() {
        assert_eq!(add_argv("jetstack", "https://charts.jetstack.io").unwrap(), ["helm", "repo", "add", "--", "jetstack", "https://charts.jetstack.io"]);
        assert!(add_argv("-x", "https://a.io").is_err());
        assert!(add_argv("ok", "ftp://a.io").is_err());
        assert!(add_argv("ok", "oci://reg.io/charts").is_err());
        assert_eq!(update_argv(Some("bitnami")), ["helm", "repo", "update", "--", "bitnami"]);
        assert_eq!(update_argv(None), ["helm", "repo", "update"]);
    }
}
