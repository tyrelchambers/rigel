//! `haAudit.ts`: what the cluster survives. Control-plane and etcd quorum, node
//! redundancy, failure domains, and the two Deployments everything depends on
//! (CoreDNS and the ingress controller).

use super::{Finding, Severity};

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Node {
    pub name: String,
    pub ready: bool,
    /// Also an etcd member in the usual embedded-etcd setup.
    pub control_plane: bool,
    /// Takes ordinary workloads: not cordoned, no control-plane taint.
    pub schedulable: bool,
    pub zone: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Role {
    Dns,
    Ingress,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Component {
    pub role: Role,
    pub name: String,
    pub namespace: String,
    pub replicas: i64,
    /// Something forces the replicas apart.
    pub spread: bool,
    pub has_pdb: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Input {
    pub nodes: Vec<Node>,
    pub components: Vec<Component>,
}

/// The majority etcd needs to accept writes.
fn quorum(members: usize) -> usize {
    members / 2 + 1
}

/// Members that can fail at once: 1→0, 2→0, 3→1, 4→1, 5→2.
fn tolerated_failures(members: usize) -> usize {
    members - quorum(members)
}

fn finding(kind: &'static str, name: &str, namespace: &str, id: &'static str, severity: Severity, rationale: impl Into<String>, fix: impl Into<String>) -> Finding {
    Finding { kind, name: name.into(), namespace: namespace.into(), container: None, id, severity, rationale: rationale.into(), fix: fix.into(), evidence: None }
}

pub(super) fn analyze(input: &Input) -> Vec<Finding> {
    let mut out = if input.nodes.iter().filter(|n| n.ready).count() <= 1 {
        // Nothing is redundant, so the quorum checks would only be noise.
        vec![finding(
            "Cluster",
            "cluster",
            "",
            "singleNodeCluster",
            Severity::Warning,
            "The cluster has a single Ready node, so the control plane and every workload share one failure domain — losing that node takes the whole cluster down.",
            "Add nodes so workloads (and control-plane quorum) can survive a node failure.",
        )]
    } else {
        topology(&input.nodes)
    };
    out.extend(input.components.iter().flat_map(component));
    out
}

fn topology(nodes: &[Node]) -> Vec<Finding> {
    use Severity::{Critical, Info, Warning};
    let ready = || nodes.iter().filter(|n| n.ready);
    let control_plane: Vec<&Node> = ready().filter(|n| n.control_plane).collect();
    let count = control_plane.len();
    let cp = |id, severity, rationale: String, fix: String| finding("Cluster", "control-plane", "", id, severity, rationale, fix);
    let mut out = Vec::new();

    match count {
        1 => out.push(cp(
            "controlPlaneSinglePoint",
            Critical,
            "Only one control-plane node runs etcd and the API server, so losing it freezes the whole cluster (no scheduling, scaling, or self-healing) even though the workers keep running.".into(),
            "Run 3 control-plane nodes so etcd keeps quorum through a single failure.".into(),
        )),
        2 => out.push(cp(
            "controlPlaneNoFailureTolerance",
            Critical,
            "Two control-plane nodes form an etcd quorum of 2, which tolerates zero failures — losing either one loses quorum and freezes the control plane.".into(),
            "Add a third control-plane node (3 members tolerate 1 failure).".into(),
        )),
        n if n >= 4 && n % 2 == 0 => out.push(cp(
            "controlPlaneEvenCount",
            Warning,
            format!(
                "An even number of control-plane nodes ({n}) tolerates the same {} failures as {} would, while adding split-vote risk — even member counts don't improve quorum.",
                tolerated_failures(n),
                n - 1
            ),
            format!("Use an odd number of control-plane nodes ({} or {}).", n - 1, n + 1),
        )),
        _ => {}
    }

    // With 3 or more members the count looks healthy, so a quorum sharing one
    // failure domain is a hidden risk. Without zone labels on all of them the
    // layout can't be seen, so say that rather than pass silently.
    if count >= 3 {
        let q = quorum(count);
        let zones: Vec<&str> = control_plane.iter().filter_map(|n| n.zone.as_deref()).collect();
        let held = |zone: &str| zones.iter().filter(|z| **z == zone).count();
        if zones.len() < count {
            out.push(cp(
                "controlPlaneFailureDomainUnknown",
                Info,
                format!(
                    "The {count} control-plane/etcd nodes aren't labeled with failure domains (topology.kubernetes.io/zone), so this audit can't confirm they're physically spread. If a quorum of them ({q}) share one domain — the same host, rack, switch, power feed, or network/site — losing that one domain takes the whole control plane down even though a node survives."
                ),
                "Confirm the control-plane nodes don't share a single failure domain (host/rack/switch/power/network/site); label them with topology.kubernetes.io/zone so it's verifiable, and if a majority do share one, move or add a node so no single domain holds a quorum.".into(),
            ));
        } else if let Some(zone) = zones.iter().find(|z| held(z) >= q) {
            out.push(cp(
                "controlPlaneQuorumInOneFailureDomain",
                Warning,
                format!(
                    "Zone \"{zone}\" holds {} of {count} control-plane nodes — a full quorum. If that failure domain goes down the survivors can't form a majority and the whole control plane freezes, so the cluster only tolerates losing a node outside \"{zone}\".",
                    held(zone)
                ),
                "Spread control-plane nodes so no single failure domain holds a quorum (an odd split across 3 domains).".into(),
            ));
        }
    }

    // Only a finding when there are workers to move that load to.
    if ready().any(|n| !n.control_plane) {
        out.extend(control_plane.iter().filter(|n| n.schedulable).map(|n| {
            finding(
                "Node",
                &n.name,
                "",
                "controlPlaneSchedulable",
                Info,
                "This control-plane node also schedules general workloads, so a noisy pod can starve etcd or the API server of CPU/memory and destabilize the control plane.",
                "Taint control-plane nodes NoSchedule so workloads run on the worker nodes.",
            )
        }));
    }
    out
}

fn component(c: &Component) -> Vec<Finding> {
    use Severity::{Critical, Info, Warning};
    let f = |id, severity, rationale: &str, fix: &str| finding("Deployment", &c.name, &c.namespace, id, severity, rationale, fix);
    let mut out = Vec::new();
    match (c.role, c.replicas <= 1) {
        (Role::Dns, true) => out.push(f(
            "dnsSinglePoint",
            Critical,
            "Cluster DNS (CoreDNS) runs a single replica, so losing its node breaks name resolution cluster-wide and most apps start failing even though their own pods are still running.",
            "Scale CoreDNS to at least 2 replicas and spread them across nodes.",
        )),
        (Role::Dns, false) => {
            if !c.spread {
                out.push(f(
                    "dnsNotSpread",
                    Warning,
                    "CoreDNS runs multiple replicas but nothing forces them apart, so the scheduler can place them all on one node — losing it takes cluster DNS down.",
                    "Add topologySpreadConstraints (or pod anti-affinity) across kubernetes.io/hostname to CoreDNS.",
                ));
            }
            if !c.has_pdb {
                out.push(f(
                    "dnsNoPodDisruptionBudget",
                    Info,
                    "CoreDNS has no PodDisruptionBudget, so a node drain or rolling upgrade can evict every DNS replica at once.",
                    "Create a PodDisruptionBudget for CoreDNS (e.g. minAvailable: 1).",
                ));
            }
        }
        (Role::Ingress, true) => out.push(f(
            "ingressSinglePoint",
            Warning,
            "The ingress controller runs a single replica, so losing its node drops all external traffic into the cluster even when the backend pods are healthy.",
            "Scale the ingress controller to at least 2 replicas and spread them across nodes.",
        )),
        (Role::Ingress, false) if !c.spread => out.push(f(
            "ingressNotSpread",
            Info,
            "The ingress controller runs multiple replicas but nothing forces them apart, so they can co-locate on one node and a single node failure drops external traffic.",
            "Add topologySpreadConstraints (or pod anti-affinity) across kubernetes.io/hostname to the ingress controller.",
        )),
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worker() -> Node {
        Node { name: "w".into(), ready: true, schedulable: true, ..Default::default() }
    }

    /// A control-plane node that takes no workloads.
    fn cp(zone: Option<&str>) -> Node {
        Node { control_plane: true, schedulable: false, zone: zone.map(String::from), ..worker() }
    }

    fn dns(replicas: i64, spread: bool, has_pdb: bool) -> Component {
        Component { role: Role::Dns, name: "coredns".into(), namespace: "kube-system".into(), replicas, spread, has_pdb }
    }

    fn ingress(replicas: i64, spread: bool) -> Component {
        Component { role: Role::Ingress, name: "ingress-nginx-controller".into(), namespace: "ingress-nginx".into(), replicas, spread, has_pdb: false }
    }

    fn run(nodes: Vec<Node>, components: Vec<Component>) -> Vec<(&'static str, Severity)> {
        analyze(&Input { nodes, components }).iter().map(|f| (f.id, f.severity)).collect()
    }

    fn nodes(nodes: Vec<Node>) -> Vec<&'static str> {
        run(nodes, vec![]).iter().map(|f| f.0).collect()
    }

    #[test]
    fn quorum_math() {
        assert_eq!([1, 2, 3, 4, 5].map(quorum), [1, 2, 2, 3, 3]);
        assert_eq!([1, 2, 3, 4, 5].map(tolerated_failures), [0, 0, 1, 1, 2]);
    }

    #[test]
    fn one_ready_node_skips_the_quorum_checks() {
        let down = || Node { ready: false, ..worker() };
        assert_eq!(nodes(vec![cp(None)]), ["singleNodeCluster"]);
        assert_eq!(nodes(vec![cp(None), down(), down()]), ["singleNodeCluster"]);
    }

    #[test]
    fn control_plane_counts() {
        assert_eq!(run(vec![cp(None), worker(), worker()], vec![]), [("controlPlaneSinglePoint", Severity::Critical)]);
        assert_eq!(run(vec![cp(None), cp(None), worker()], vec![]), [("controlPlaneNoFailureTolerance", Severity::Critical)]);
        assert_eq!(nodes(vec![cp(None); 4]), ["controlPlaneEvenCount", "controlPlaneFailureDomainUnknown"]);
    }

    #[test]
    fn failure_domains() {
        let zones = |z: [Option<&str>; 3]| nodes(z.map(cp).to_vec());
        assert_eq!(zones([None, None, None]), ["controlPlaneFailureDomainUnknown"]);
        assert_eq!(zones([Some("a"), Some("b"), None]), ["controlPlaneFailureDomainUnknown"]);
        assert_eq!(zones([Some("onprem"), Some("onprem"), Some("offprem")]), ["controlPlaneQuorumInOneFailureDomain"]);
        assert_eq!(zones([Some("home"); 3]), ["controlPlaneQuorumInOneFailureDomain"]);
        assert!(zones([Some("a"), Some("b"), Some("c")]).is_empty());
        let f = analyze(&Input { nodes: vec![cp(Some("off")), cp(Some("on")), cp(Some("on"))], components: vec![] });
        assert!(f[0].rationale.starts_with("Zone \"on\" holds 2 of 3"));
    }

    #[test]
    fn schedulable_control_plane_matters_only_with_workers() {
        let open = |zone| Node { schedulable: true, ..cp(Some(zone)) };
        assert_eq!(nodes(vec![open("a"), open("b"), open("c"), worker()]), ["controlPlaneSchedulable"; 3]);
        assert!(nodes(vec![open("a"), open("b"), open("c")]).is_empty());
    }

    #[test]
    fn dns_and_ingress() {
        let ok = || ["a", "b", "c"].map(|z| cp(Some(z))).to_vec();
        assert_eq!(run(ok(), vec![dns(1, true, true)]), [("dnsSinglePoint", Severity::Critical)]);
        assert_eq!(run(ok(), vec![dns(2, false, false)]), [("dnsNotSpread", Severity::Warning), ("dnsNoPodDisruptionBudget", Severity::Info)]);
        assert!(run(ok(), vec![dns(2, true, true)]).is_empty());
        assert_eq!(run(ok(), vec![ingress(1, true)]), [("ingressSinglePoint", Severity::Warning)]);
        assert_eq!(run(ok(), vec![ingress(3, false)]), [("ingressNotSpread", Severity::Info)]);
        assert!(run(ok(), vec![ingress(3, true)]).is_empty());
        // Still checked on a single node.
        assert_eq!(run(vec![worker()], vec![dns(1, true, true)]).iter().map(|f| f.0).collect::<Vec<_>>(), ["singleNodeCluster", "dnsSinglePoint"]);
    }
}
