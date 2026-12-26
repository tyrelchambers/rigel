//! `securityAudit.ts`: what pod and container security settings allow.

use super::inputs::{Container, Input, Workload};
use super::{Finding, Severity};

/// Named in the finding when a container adds one.
const DANGEROUS_CAPS: [&str; 4] = ["SYS_ADMIN", "NET_ADMIN", "NET_RAW", "ALL"];

/// Is the container sure to run as a non-root user? Its own settings win over
/// the pod's, in both directions.
fn runs_as_non_root(c: &Container, w: &Workload) -> bool {
    if let Some(v) = c.run_as_non_root {
        return v;
    }
    if let Some(uid) = c.run_as_user {
        return uid != 0;
    }
    w.run_as_non_root == Some(true) || w.run_as_user.is_some_and(|uid| uid != 0)
}

pub(super) fn analyze(input: &Input) -> Vec<Finding> {
    input.workloads.iter().flat_map(check).collect()
}

fn check(w: &Workload) -> Vec<Finding> {
    use Severity::{Critical, Info, Warning};
    let mut out = Vec::new();
    let host: Vec<&str> = [(w.host_network, "hostNetwork"), (w.host_pid, "hostPID"), (w.host_ipc, "hostIPC")].into_iter().filter(|h| h.0).map(|h| h.1).collect();
    if !host.is_empty() {
        out.push(w.finding(
            "hostNamespace",
            Critical,
            format!("Pod shares the host's {}, breaking the container's isolation from the node.", host.join(", ")),
            format!("Remove {} from the pod spec unless strictly required.", host.join("/")),
        ));
    }
    for c in &w.containers {
        if c.privileged {
            out.push(
                w.finding(
                    "privilegedContainer",
                    Critical,
                    "Container runs privileged, giving it near-root access to the host kernel and devices.",
                    "Remove securityContext.privileged (grant only the specific capabilities actually needed).",
                )
                .of(c),
            );
        }
        if !runs_as_non_root(c, w) {
            out.push(
                w.finding(
                    "runsAsRoot",
                    Warning,
                    "Container is not pinned to a non-root user, so it may run as root and widen the blast radius of a compromise.",
                    "Set securityContext.runAsNonRoot: true (and a non-zero runAsUser).",
                )
                .of(c),
            );
        }
        // Kubernetes allows it unless the spec says no.
        if c.allow_privilege_escalation != Some(false) {
            out.push(
                w.finding(
                    "allowsPrivilegeEscalation",
                    Warning,
                    "Container allows privilege escalation, so a process can gain more privileges than its parent (e.g. via setuid).",
                    "Set securityContext.allowPrivilegeEscalation: false.",
                )
                .of(c),
            );
        }
        if !c.added_capabilities.is_empty() {
            let flagged: Vec<&str> = c.added_capabilities.iter().map(String::as_str).filter(|x| DANGEROUS_CAPS.contains(x)).collect();
            let note = if flagged.is_empty() { String::new() } else { format!(" including {}", flagged.join(", ")) };
            out.push(
                w.finding(
                    "addedCapabilities",
                    Warning,
                    format!("Container adds Linux capabilities{note}, expanding what a compromised process can do to the host."),
                    "Drop unneeded capabilities (capabilities.drop: [ALL], then add back only what is required).",
                )
                .of(c),
            );
        }
        if !c.read_only_root {
            out.push(
                w.finding(
                    "writableRootFilesystem",
                    Info,
                    "Container's root filesystem is writable, so a compromise can persist changes or drop tooling into the image.",
                    "Set securityContext.readOnlyRootFilesystem: true (mount an emptyDir for paths that need writes).",
                )
                .of(c),
            );
        }
        if !c.host_ports.is_empty() {
            let ports: Vec<String> = c.host_ports.iter().map(i64::to_string).collect();
            out.push(
                w.finding(
                    "hostPort",
                    Info,
                    format!("Container binds host port {}, exposing it directly on the node and pinning scheduling.", ports.join(", ")),
                    "Expose the container through a Service instead of a hostPort.",
                )
                .of(c),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Locked down: trips nothing.
    fn secure() -> Workload {
        Workload {
            kind: "Deployment",
            name: "web".into(),
            namespace: "default".into(),
            replicas: 2,
            run_as_non_root: Some(true),
            containers: vec![Container {
                name: "web".into(),
                allow_privilege_escalation: Some(false),
                run_as_non_root: Some(true),
                run_as_user: Some(1000),
                read_only_root: true,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn run(change: impl Fn(&mut Workload)) -> Vec<Finding> {
        let mut w = secure();
        change(&mut w);
        analyze(&Input { workloads: vec![w], ..Default::default() })
    }

    /// Exactly one finding, `id`, on the container (or on the pod).
    fn trips(id: &str, severity: Severity, on_container: bool, change: impl Fn(&mut Workload)) -> Finding {
        let f = run(change);
        assert_eq!(f.iter().map(|f| f.id).collect::<Vec<_>>(), [id]);
        assert_eq!((f[0].severity, f[0].container.is_some()), (severity, on_container));
        f[0].clone()
    }

    #[test]
    fn a_locked_down_workload_trips_nothing() {
        assert!(run(|_| {}).is_empty());
    }

    #[test]
    fn host_namespaces_share_one_finding() {
        trips("hostNamespace", Severity::Critical, false, |w| w.host_network = true);
        let f = trips("hostNamespace", Severity::Critical, false, |w| (w.host_network, w.host_pid, w.host_ipc) = (true, true, true));
        assert!(f.rationale.contains("hostNetwork, hostPID, hostIPC"));
    }

    #[test]
    fn container_checks() {
        trips("privilegedContainer", Severity::Critical, true, |w| w.containers[0].privileged = true);
        trips("allowsPrivilegeEscalation", Severity::Warning, true, |w| w.containers[0].allow_privilege_escalation = Some(true));
        // Unset means allowed.
        trips("allowsPrivilegeEscalation", Severity::Warning, true, |w| w.containers[0].allow_privilege_escalation = None);
        trips("writableRootFilesystem", Severity::Info, true, |w| w.containers[0].read_only_root = false);
        let f = trips("hostPort", Severity::Info, true, |w| w.containers[0].host_ports = vec![8080]);
        assert!(f.rationale.contains("8080"));
        let f = trips("addedCapabilities", Severity::Warning, true, |w| w.containers[0].added_capabilities = vec!["NET_BIND_SERVICE".into(), "SYS_ADMIN".into()]);
        assert!(f.rationale.contains("including SYS_ADMIN,") && !f.rationale.contains("NET_BIND_SERVICE"));
    }

    #[test]
    fn root_is_decided_by_the_container_then_the_pod() {
        let root = |c: Option<bool>, cu: Option<i64>, p: Option<bool>, pu: Option<i64>| {
            let f = run(|w| {
                (w.containers[0].run_as_non_root, w.containers[0].run_as_user) = (c, cu);
                (w.run_as_non_root, w.run_as_user) = (p, pu);
            });
            !f.is_empty() && f[0].id == "runsAsRoot" && f[0].severity == Severity::Warning
        };
        assert!(root(None, None, None, None));
        assert!(root(None, Some(0), Some(true), None));
        assert!(root(Some(false), None, Some(true), None));
        assert!(root(None, None, None, Some(0)));
        assert!(!root(None, Some(1000), None, None));
        assert!(!root(None, None, Some(true), None));
        assert!(!root(None, None, None, Some(1000)));
    }
}
