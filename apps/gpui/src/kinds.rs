//! Every Kubernetes resource kind the prototype can watch.

#[derive(Debug)]
pub struct KindSpec {
    pub name: &'static str,
    pub group: &'static str,
    pub version: &'static str,
    pub kind: &'static str,
    pub namespaced: bool,
}

const fn k(name: &'static str, group: &'static str, version: &'static str, kind: &'static str, namespaced: bool) -> KindSpec {
    KindSpec { name, group, version, kind, namespaced }
}

pub const KINDS: &[KindSpec] = &[
    k("pods", "", "v1", "Pod", true),
    k("deployments", "apps", "v1", "Deployment", true),
    k("replicasets", "apps", "v1", "ReplicaSet", true),
    k("statefulsets", "apps", "v1", "StatefulSet", true),
    k("daemonsets", "apps", "v1", "DaemonSet", true),
    k("horizontalpodautoscalers", "autoscaling", "v2", "HorizontalPodAutoscaler", true),
    k("poddisruptionbudgets", "policy", "v1", "PodDisruptionBudget", true),
    k("jobs", "batch", "v1", "Job", true),
    k("cronjobs", "batch", "v1", "CronJob", true),
    k("nodes", "", "v1", "Node", false),
    k("events", "", "v1", "Event", true),
    k("namespaces", "", "v1", "Namespace", false),
    k("services", "", "v1", "Service", true),
    k("endpoints", "", "v1", "Endpoints", true),
    k("ingresses", "networking.k8s.io", "v1", "Ingress", true),
    k("configmaps", "", "v1", "ConfigMap", true),
    k("secrets", "", "v1", "Secret", true),
    k("persistentvolumeclaims", "", "v1", "PersistentVolumeClaim", true),
    k("persistentvolumes", "", "v1", "PersistentVolume", false),
    k("storageclasses", "storage.k8s.io", "v1", "StorageClass", false),
    k("serviceaccounts", "", "v1", "ServiceAccount", true),
    k("roles", "rbac.authorization.k8s.io", "v1", "Role", true),
    k("rolebindings", "rbac.authorization.k8s.io", "v1", "RoleBinding", true),
    k("clusterroles", "rbac.authorization.k8s.io", "v1", "ClusterRole", false),
    k("clusterrolebindings", "rbac.authorization.k8s.io", "v1", "ClusterRoleBinding", false),
    k("certificates", "cert-manager.io", "v1", "Certificate", true),
    k("clusterissuers", "cert-manager.io", "v1", "ClusterIssuer", false),
    k("certificaterequests", "cert-manager.io", "v1", "CertificateRequest", true),
    k("orders", "acme.cert-manager.io", "v1", "Order", true),
    k("challenges", "acme.cert-manager.io", "v1", "Challenge", true),
    k("clusters.postgresql.cnpg.io", "postgresql.cnpg.io", "v1", "Cluster", true),
    k("backups.postgresql.cnpg.io", "postgresql.cnpg.io", "v1", "Backup", true),
    k("scheduledbackups.postgresql.cnpg.io", "postgresql.cnpg.io", "v1", "ScheduledBackup", true),
    k("volumesnapshots", "snapshot.storage.k8s.io", "v1", "VolumeSnapshot", true),
    k("resourcequotas", "", "v1", "ResourceQuota", true),
    k("validatingwebhookconfigurations", "admissionregistration.k8s.io", "v1", "ValidatingWebhookConfiguration", false),
    k("mutatingwebhookconfigurations", "admissionregistration.k8s.io", "v1", "MutatingWebhookConfiguration", false),
    k("apiservices", "apiregistration.k8s.io", "v1", "APIService", false),
    k("poddisruptionbudgets", "policy", "v1", "PodDisruptionBudget", true),
    k("networkpolicies", "networking.k8s.io", "v1", "NetworkPolicy", true),
    k("customresourcedefinitions", "apiextensions.k8s.io", "v1", "CustomResourceDefinition", false),
];

pub fn spec(name: &str) -> Option<&'static KindSpec> {
    KINDS.iter().find(|k| k.name == name)
}

impl KindSpec {
    pub fn plural(&self) -> &'static str {
        self.name.split('.').next().unwrap_or(self.name)
    }
}
