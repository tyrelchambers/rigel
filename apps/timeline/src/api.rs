//! What the recorder serves and how it's installed: the HTTP contract the app
//! reads through the API server's service proxy, and the manifests that run it.

use serde::{Deserialize, Serialize};

use crate::store::Row;

/// Where the recorder is installed unless the person picks another namespace.
pub const DEFAULT_NAMESPACE: &str = "rigel-system";
/// The Deployment, Service, ServiceAccount, PVC and recorder ClusterRole.
pub const NAME: &str = "rigel-timeline";
/// Bound in the recorder's namespace to whoever may read the timeline.
pub const READER_ROLE: &str = "rigel-timeline-reader";
pub const PORT: u16 = 8080;
/// The image, without a tag. The tag is the recorder's minor version, which
/// CI moves to every new build of it.
pub const IMAGE: &str = "ghcr.io/tyrelchambers/rigel-timeline";
pub const IMAGE_TAG: &str = "0.1";
pub const RETENTION_CHOICES: [u32; 4] = [1, 7, 30, 90];

/// The path through the API server to one of the recorder's endpoints.
pub fn proxy_path(ns: &str, endpoint: &str) -> String {
    format!("/api/v1/namespaces/{ns}/services/{NAME}:http/proxy{endpoint}")
}

/// `GET /v1/rows?after=N&epoch=E`: the index rows from position `after` on.
/// When `epoch` doesn't match the recorder's (it pruned or restarted), the
/// reply starts from 0 and the reader replaces what it has.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowsReply {
    pub epoch: u64,
    /// The position of `rows[0]`.
    pub from: usize,
    pub rows: Vec<Row>,
    /// Spans of time the recorder was running, unix ms.
    pub coverage: Vec<(i64, i64)>,
    pub retention_days: u32,
    /// When this recorder process started, unix ms.
    pub started: i64,
    pub version: String,
}

/// `GET /v1/entry?day=YYYY-MM-DD&offset=N` returns a store::Entry.
/// `POST /v1/intent` takes an engine::Intent.
pub const ROWS: &str = "/v1/rows";
pub const ENTRY: &str = "/v1/entry";
pub const INTENT: &str = "/v1/intent";
pub const HEALTH: &str = "/healthz";

/// Settings picked in the setup sheet.
#[derive(Clone, Debug, PartialEq)]
pub struct Install {
    pub namespace: String,
    pub retention_days: u32,
    pub volume_gi: u32,
}

impl Default for Install {
    fn default() -> Self {
        Install { namespace: DEFAULT_NAMESPACE.into(), retention_days: 7, volume_gi: 1 }
    }
}

/// The kinds the recorder reads besides the recorded ones: Warning events, and
/// Pods and ReplicaSets to find which workload a Pod's warning belongs to.
const EXTRA_READS: [(&str, &str); 3] = [("", "events"), ("", "pods"), ("apps", "replicasets")];

/// Everything the recorder needs, as one multi-document manifest.
pub fn manifests(i: &Install) -> String {
    let ns = &i.namespace;
    let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
    let reads = crate::record::KINDS.iter().map(|k| (k.group, k.name)).chain(EXTRA_READS);
    for (g, r) in reads {
        match groups.iter_mut().find(|(gg, _)| *gg == g) {
            Some((_, rs)) => rs.push(r),
            None => groups.push((g, vec![r])),
        }
    }
    let rules: String = groups
        .iter()
        .map(|(g, rs)| format!("  - apiGroups: [\"{g}\"]\n    resources: [{}]\n    verbs: [get, list, watch]\n", rs.iter().map(|r| format!("\"{r}\"")).collect::<Vec<_>>().join(", ")))
        .collect();
    let labels = format!("app.kubernetes.io/name: {NAME}\n    app.kubernetes.io/part-of: rigel");
    format!(
        r#"apiVersion: v1
kind: Namespace
metadata:
  name: {ns}
---
apiVersion: v1
kind: ServiceAccount
metadata:
  name: {NAME}
  namespace: {ns}
  labels:
    {labels}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: {NAME}
  labels:
    {labels}
rules:
{rules}---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata:
  name: {NAME}
  labels:
    {labels}
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: ClusterRole
  name: {NAME}
subjects:
  - kind: ServiceAccount
    name: {NAME}
    namespace: {ns}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: {READER_ROLE}
  labels:
    {labels}
rules:
  - apiGroups: [""]
    resources: ["services/proxy"]
    resourceNames: ["{NAME}", "{NAME}:http"]
    verbs: [get, create]
---
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: {NAME}
  namespace: {ns}
  labels:
    {labels}
spec:
  accessModes: [ReadWriteOnce]
  resources:
    requests:
      storage: {vol}Gi
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: {NAME}
  namespace: {ns}
  labels:
    {labels}
spec:
  replicas: 1
  strategy:
    type: Recreate
  selector:
    matchLabels:
      app.kubernetes.io/name: {NAME}
  template:
    metadata:
      labels:
        {pod_labels}
    spec:
      serviceAccountName: {NAME}
      securityContext:
        runAsNonRoot: true
        runAsUser: 65532
        runAsGroup: 65532
        fsGroup: 65532
        seccompProfile:
          type: RuntimeDefault
      containers:
        - name: recorder
          image: {IMAGE}:{IMAGE_TAG}
          imagePullPolicy: Always
          args: ["--data", "/data", "--port", "{PORT}"]
          env:
            - name: RETENTION_DAYS
              value: "{days}"
          ports:
            - name: http
              containerPort: {PORT}
          readinessProbe:
            httpGet:
              path: {HEALTH}
              port: http
          livenessProbe:
            httpGet:
              path: {HEALTH}
              port: http
            periodSeconds: 30
          resources:
            requests:
              cpu: 20m
              memory: 48Mi
            limits:
              memory: 256Mi
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities:
              drop: [ALL]
          volumeMounts:
            - name: data
              mountPath: /data
      volumes:
        - name: data
          persistentVolumeClaim:
            claimName: {NAME}
---
apiVersion: v1
kind: Service
metadata:
  name: {NAME}
  namespace: {ns}
  labels:
    {labels}
spec:
  selector:
    app.kubernetes.io/name: {NAME}
  ports:
    - name: http
      port: {PORT}
      targetPort: http
"#,
        vol = i.volume_gi,
        days = i.retention_days,
        pod_labels = format!("app.kubernetes.io/name: {NAME}\n        app.kubernetes.io/part-of: rigel"),
    )
}

/// A RoleBinding giving one user, group or service account the reader role.
/// `kind` is "User", "Group" or "ServiceAccount"; a service account's name is
/// "namespace/name".
pub fn reader_binding(ns: &str, kind: &str, name: &str) -> String {
    let slug: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let slug = slug.trim_matches('-');
    let subject = if kind == "ServiceAccount" {
        let (sns, sname) = name.split_once('/').unwrap_or((ns, name));
        format!("  - kind: ServiceAccount\n    name: {sname}\n    namespace: {sns}\n")
    } else {
        format!("  - kind: {kind}\n    apiGroup: rbac.authorization.k8s.io\n    name: \"{name}\"\n")
    };
    format!(
        "apiVersion: rbac.authorization.k8s.io/v1\nkind: RoleBinding\nmetadata:\n  name: {READER_ROLE}-{}-{slug}\n  namespace: {ns}\n  labels:\n    app.kubernetes.io/part-of: rigel\nroleRef:\n  apiGroup: rbac.authorization.k8s.io\n  kind: ClusterRole\n  name: {READER_ROLE}\nsubjects:\n{subject}",
        kind.to_lowercase()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_parse_and_cover_every_kind() {
        let docs = crate::clean::parse_yaml(&manifests(&Install::default())).unwrap();
        let kinds: Vec<&str> = docs.iter().filter_map(|d| d["kind"].as_str()).collect();
        assert_eq!(kinds, ["Namespace", "ServiceAccount", "ClusterRole", "ClusterRoleBinding", "ClusterRole", "PersistentVolumeClaim", "Deployment", "Service"]);
        let rules = docs[2]["rules"].as_array().unwrap();
        let all: Vec<&str> = rules.iter().flat_map(|r| r["resources"].as_array().unwrap().iter().filter_map(|x| x.as_str())).collect();
        for k in crate::record::RECORDED {
            assert!(all.contains(&k), "{k}");
        }
        assert!(all.contains(&"events") && all.contains(&"replicasets"));
        let dep = &docs[6];
        assert_eq!(dep["spec"]["template"]["spec"]["containers"][0]["env"][0]["value"], "7");
        assert_eq!(docs[5]["spec"]["resources"]["requests"]["storage"], "1Gi");
    }

    #[test]
    fn reader_bindings() {
        let d = &crate::clean::parse_yaml(&reader_binding("rigel-system", "Group", "Platform Team")).unwrap()[0];
        assert_eq!(d["metadata"]["name"], "rigel-timeline-reader-group-platform-team");
        assert_eq!(d["subjects"][0]["name"], "Platform Team");
        let d = &crate::clean::parse_yaml(&reader_binding("rigel-system", "ServiceAccount", "ci/deployer")).unwrap()[0];
        assert_eq!(d["subjects"][0]["namespace"], "ci");
        assert_eq!(d["subjects"][0]["name"], "deployer");
    }
}
