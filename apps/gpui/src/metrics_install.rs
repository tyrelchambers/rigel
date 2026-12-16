//! Metrics backend install manifest: port of packages/k8s/src/metricsInstall.ts.
//! VictoriaMetrics or Prometheus scraping cAdvisor through the API-server node
//! proxy, behind a Service named `rigel-metrics`. Applied with `kubectl apply -f -`.

use crate::rightsizing::{Backend, INSTALL_SERVICE};

const VM_IMAGE: &str = "victoriametrics/victoria-metrics:v1.93.0";
const PROM_IMAGE: &str = "prom/prometheus:v2.53.0";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Flavor {
    Victoria,
    Prometheus,
}

impl Flavor {
    pub fn title(self) -> &'static str {
        match self {
            Flavor::Victoria => "VictoriaMetrics",
            Flavor::Prometheus => "Prometheus",
        }
    }
    pub fn note(self) -> &'static str {
        match self {
            Flavor::Victoria => "Single-node, lightest footprint (~tens of MB).",
            Flavor::Prometheus => "Bare Prometheus, familiar, a few hundred MB.",
        }
    }
    pub fn port(self) -> i64 {
        match self {
            Flavor::Victoria => 8428,
            Flavor::Prometheus => 9090,
        }
    }
}

pub fn resulting_backend(f: Flavor, ns: &str) -> Backend {
    Backend { namespace: ns.to_string(), service: INSTALL_SERVICE.to_string(), port: f.port(), flavor: f.title() }
}

/// RFC-1123 label.
pub fn namespace_valid(ns: &str) -> bool {
    let ns = ns.trim();
    let b = ns.as_bytes();
    !b.is_empty()
        && b.len() <= 63
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && b[0] != b'-'
        && b[b.len() - 1] != b'-'
}

const SCRAPE: &str = "global:
  scrape_interval: 60s
scrape_configs:
  - job_name: kubernetes-cadvisor
    scheme: https
    tls_config:
      ca_file: /var/run/secrets/kubernetes.io/serviceaccount/ca.crt
      insecure_skip_verify: true
    bearer_token_file: /var/run/secrets/kubernetes.io/serviceaccount/token
    kubernetes_sd_configs:
      - role: node
    relabel_configs:
      - action: labelmap
        regex: __meta_kubernetes_node_label_(.+)
      - target_label: __address__
        replacement: kubernetes.default.svc:443
      - source_labels: [__meta_kubernetes_node_name]
        regex: (.+)
        target_label: __metrics_path__
        replacement: /api/v1/nodes/${1}/proxy/metrics/cadvisor";

fn indent(text: &str, by: usize) -> String {
    let pad = " ".repeat(by);
    text.split('\n').map(|l| format!("{pad}{l}")).collect::<Vec<_>>().join("\n")
}

fn rbac(ns: &str) -> String {
    let n = INSTALL_SERVICE;
    format!(
        "apiVersion: v1
kind: ServiceAccount
metadata:
  name: {n}
  namespace: {ns}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: {n}-{ns}
rules:
  - apiGroups: [\"\"]
    resources: [nodes, nodes/proxy, nodes/metrics, services, endpoints, pods]
    verbs: [get, list, watch]
  - nonResourceURLs: [\"/metrics\", \"/metrics/cadvisor\"]
    verbs: [get]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata:
  name: {n}-{ns}
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: ClusterRole
  name: {n}-{ns}
subjects:
  - kind: ServiceAccount
    name: {n}
    namespace: {ns}"
    )
}

fn data_volume(persistent: bool) -> String {
    if persistent {
        format!("        - name: data\n          persistentVolumeClaim:\n            claimName: {INSTALL_SERVICE}")
    } else {
        "        - name: data\n          emptyDir: {}".to_string()
    }
}

fn pvc(ns: &str, size: u32) -> String {
    format!(
        "apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: {INSTALL_SERVICE}
  namespace: {ns}
spec:
  accessModes: [ReadWriteOnce]
  resources:
    requests:
      storage: {size}Gi"
    )
}

fn namespace_doc(ns: &str) -> String {
    format!("apiVersion: v1\nkind: Namespace\nmetadata:\n  name: {ns}")
}

fn config_map(ns: &str, name: &str, key: &str) -> String {
    format!("apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {name}\n  namespace: {ns}\ndata:\n  {key}: |\n{}", indent(SCRAPE, 4))
}

fn service(ns: &str, port: i64) -> String {
    let n = INSTALL_SERVICE;
    format!(
        "apiVersion: v1
kind: Service
metadata:
  name: {n}
  namespace: {ns}
spec:
  selector: {{ app: {n} }}
  ports:
    - {{ name: http, port: {port}, targetPort: {port} }}"
    )
}

/// Final multi-doc YAML for `kubectl apply -f -`.
pub fn render(f: Flavor, ns: &str, persistent: bool, size_gib: u32) -> String {
    let n = INSTALL_SERVICE;
    let (container, image, args, port, cm, key) = match f {
        Flavor::Victoria => (
            "victoria-metrics",
            VM_IMAGE,
            "            - -storageDataPath=/data\n            - -retentionPeriod=1\n            - -promscrape.config=/config/scrape.yml\n            - -httpListenAddr=:8428",
            8428,
            format!("{n}-scrape"),
            "scrape.yml",
        ),
        Flavor::Prometheus => (
            "prometheus",
            PROM_IMAGE,
            "            - --config.file=/config/prometheus.yml\n            - --storage.tsdb.path=/data\n            - --storage.tsdb.retention.time=30d\n            - --web.listen-address=:9090",
            9090,
            format!("{n}-config"),
            "prometheus.yml",
        ),
    };
    let deployment = format!(
        "apiVersion: apps/v1
kind: Deployment
metadata:
  name: {n}
  namespace: {ns}
spec:
  replicas: 1
  selector:
    matchLabels: {{ app: {n} }}
  template:
    metadata:
      labels: {{ app: {n} }}
    spec:
      serviceAccountName: {n}
      containers:
        - name: {container}
          image: {image}
          args:
{args}
          ports:
            - containerPort: {port}
          volumeMounts:
            - {{ name: data, mountPath: /data }}
            - {{ name: config, mountPath: /config }}
      volumes:
{}
        - name: config
          configMap: {{ name: {cm} }}",
        data_volume(persistent)
    );
    let mut docs = vec![namespace_doc(ns), rbac(ns), config_map(ns, &cm, key), deployment, service(ns, port)];
    if persistent {
        docs.push(pvc(ns, size_gib));
    }
    docs.join("\n---\n") + "\n"
}

/// One document of a rendered manifest, for the Remove dialog's switches.
#[derive(Clone, Debug, PartialEq)]
pub struct Doc {
    pub kind: String,
    pub name: String,
    pub namespace: String,
    pub text: String,
}

impl Doc {
    pub fn key(&self) -> String {
        format!("{}/{}/{}", self.kind, self.namespace, self.name)
    }
}

/// listResourceDocs: every resource of the full (persistent) install manifest.
/// Size is irrelevant to a delete, which matches by kind/name/namespace.
pub fn remove_docs(f: Flavor, ns: &str) -> Vec<Doc> {
    render(f, ns, true, 1)
        .split("\n---\n")
        .filter_map(|text| {
            let r = crate::apply_page::list_resources(text).into_iter().next()?;
            Some(Doc { kind: r.kind, name: r.name, namespace: r.namespace, text: text.trim_end().to_string() })
        })
        .collect()
}

/// joinResourceDocs: the chosen subset as one multi-doc YAML for stdin.
pub fn join_docs<'a>(docs: impl IntoIterator<Item = &'a Doc>) -> String {
    docs.into_iter().map(|d| d.text.as_str()).collect::<Vec<_>>().join("\n---\n") + "\n"
}

pub fn flavor_of(b: &Backend) -> Flavor {
    if b.flavor == "VictoriaMetrics" { Flavor::Victoria } else { Flavor::Prometheus }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_docs_cover_the_install() {
        let d = remove_docs(Flavor::Victoria, "mon");
        let kinds: Vec<&str> = d.iter().map(|d| d.kind.as_str()).collect();
        assert_eq!(kinds, ["Namespace", "ServiceAccount", "ClusterRole", "ClusterRoleBinding", "ConfigMap", "Deployment", "Service", "PersistentVolumeClaim"]);
        assert_eq!(d[0].key(), "Namespace//mon");
        let y = join_docs(d.iter().filter(|d| d.kind != "Namespace"));
        assert_eq!(crate::apply_page::list_resources(&y).len(), 7);
        assert!(!y.contains("kind: Namespace"));
    }

    #[test]
    fn renders_both() {
        let y = render(Flavor::Victoria, "rigel-metrics", true, 5);
        assert!(y.contains("image: victoriametrics/victoria-metrics:v1.93.0"));
        assert!(y.contains("claimName: rigel-metrics"));
        assert!(y.contains("storage: 5Gi"));
        assert!(y.contains("replacement: /api/v1/nodes/${1}/proxy/metrics/cadvisor"));
        assert!(y.contains("    - { name: http, port: 8428, targetPort: 8428 }"));
        let p = render(Flavor::Prometheus, "mon", false, 5);
        assert!(p.contains("emptyDir: {}"));
        assert!(!p.contains("PersistentVolumeClaim"));
        assert_eq!(crate::apply_page::list_resources(&p).len(), 7);
        assert!(namespace_valid("rigel-metrics"));
        assert!(!namespace_valid("-bad"));
        assert!(!namespace_valid("Bad"));
    }
}
