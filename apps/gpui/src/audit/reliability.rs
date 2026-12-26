//! `reliabilityAudit.ts`: single replicas, probes, budgets, spread, requests,
//! mutable tags and hostPath volumes.

use super::inputs::{Input, Workload};
use super::{Finding, Severity};

/// Untagged or `:latest`. A digest pins nothing here on its own: `app@sha256:…`
/// still counts, as it always has.
fn mutable_tag(image: &str) -> bool {
    if image.is_empty() {
        return false;
    }
    let name = image.split('@').next().unwrap_or(image);
    // Only a ':' after the last '/' starts a tag; before it, a registry port.
    let last = name.rsplit('/').next().unwrap_or(name);
    last.rsplit_once(':').is_none_or(|(_, tag)| tag == "latest")
}

pub(super) fn analyze(input: &Input) -> Vec<Finding> {
    input.workloads.iter().flat_map(|w| check(w, input)).collect()
}

fn check(w: &Workload, input: &Input) -> Vec<Finding> {
    use Severity::{Info, Warning};
    let mut out = Vec::new();
    // A DaemonSet runs one pod per node, so replica counts don't apply.
    let replicated = w.kind != "DaemonSet";

    if replicated && w.replicas <= 1 && !input.hpas.iter().any(|h| h.targets(w) && h.min_replicas >= 2) {
        out.push(w.finding(
            "singleReplica",
            Warning,
            "Runs a single replica, so any pod restart, eviction, or node failure causes downtime.",
            "Scale to 2 or more replicas (or set an HPA with minReplicas >= 2).",
        ));
    }
    if w.has_host_path {
        out.push(w.finding(
            "hostPathVolume",
            Warning,
            "Pod mounts a hostPath volume, which pins it to a specific node and loses its data if the pod is rescheduled elsewhere.",
            "Replace the hostPath volume with a PersistentVolumeClaim.",
        ));
    }
    if replicated && w.replicas >= 2 && !w.has_anti_affinity {
        out.push(w.finding(
            "noAntiAffinity",
            Info,
            "Multiple replicas have no pod anti-affinity, so Kubernetes may co-locate them on one node — a single node failure can take them all down.",
            "Add podAntiAffinity across kubernetes.io/hostname to spread replicas over nodes.",
        ));
    }
    if replicated && w.replicas >= 2 && !input.pdbs.iter().any(|p| p.selects(&w.namespace, &w.labels)) {
        out.push(w.finding(
            "noPodDisruptionBudget",
            Warning,
            "Multiple replicas have no PodDisruptionBudget, so a voluntary disruption (node drain/upgrade) can evict every replica at once.",
            "Create a PodDisruptionBudget selecting this workload (e.g. minAvailable: 1).",
        ));
    }

    for c in &w.containers {
        if !c.has_liveness {
            out.push(w.finding("noLivenessProbe", Warning, "Container has no liveness probe, so Kubernetes cannot detect and restart a hung process.", "Add a livenessProbe to the container spec.").of(c));
        }
        if !c.has_readiness {
            out.push(w.finding("noReadinessProbe", Warning, "Container has no readiness probe, so traffic can be routed to it before it is ready to serve.", "Add a readinessProbe to the container spec.").of(c));
        }
        let missing = match (c.has_cpu_request, c.has_mem_request) {
            (true, true) => None,
            (false, true) => Some("cpu"),
            (true, false) => Some("memory"),
            (false, false) => Some("cpu and memory"),
        };
        if let Some(missing) = missing {
            out.push(
                w.finding(
                    "missingResourceRequests",
                    Warning,
                    format!("Container has no {missing} request, so the scheduler cannot place it reliably and it is first to be evicted under pressure."),
                    "Set cpu and memory requests, sized from observed usage — a metrics backend or the Right-sizing panel is needed to recommend values.",
                )
                .of(c),
            );
        }
        if mutable_tag(&c.image) {
            out.push(
                w.finding(
                    "latestImageTag",
                    Warning,
                    "Container uses a mutable image tag (:latest or untagged), so the running image can change unexpectedly and cannot be rolled back to a known version.",
                    "Pin the image to a specific version tag or digest.",
                )
                .of(c),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::inputs::{Container, Hpa, Pdb};
    use super::*;

    /// Two replicas, probes, requests, a pinned image and spread: trips
    /// nothing once `pdb("web")` selects it.
    fn healthy() -> Workload {
        Workload {
            kind: "Deployment",
            name: "web".into(),
            namespace: "default".into(),
            replicas: 2,
            labels: [("app".to_string(), "web".to_string())].into(),
            has_anti_affinity: true,
            containers: vec![Container {
                name: "web".into(),
                image: "nginx:1.27.0".into(),
                has_liveness: true,
                has_readiness: true,
                has_cpu_request: true,
                has_mem_request: true,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn pdb(ns: &str, app: &str) -> Pdb {
        Pdb { namespace: ns.into(), selector: [("app".to_string(), app.to_string())].into() }
    }

    fn run(w: Workload, pdbs: Vec<Pdb>, hpas: Vec<Hpa>) -> Vec<Finding> {
        analyze(&Input { workloads: vec![w], pdbs, hpas })
    }

    fn ids(f: &[Finding]) -> Vec<&str> {
        f.iter().map(|f| f.id).collect()
    }

    /// What the one container trips after `change`, with a budget in place.
    fn container(change: impl Fn(&mut Container)) -> Vec<Finding> {
        let mut w = healthy();
        change(&mut w.containers[0]);
        run(w, vec![pdb("default", "web")], vec![])
    }

    #[test]
    fn a_healthy_workload_trips_nothing() {
        assert!(container(|_| {}).is_empty());
    }

    #[test]
    fn single_replica() {
        let one = Workload { replicas: 1, has_anti_affinity: false, ..healthy() };
        let f = run(one.clone(), vec![], vec![]);
        // No spread or budget findings: there is nothing to spread.
        assert_eq!(ids(&f), ["singleReplica"]);
        assert_eq!((f[0].severity, &f[0].container), (Severity::Warning, &None));

        let hpa = |min_replicas| Hpa { namespace: "default".into(), target_kind: "Deployment".into(), target_name: "web".into(), min_replicas };
        assert!(run(one.clone(), vec![], vec![hpa(2)]).is_empty());
        assert_eq!(ids(&run(one.clone(), vec![], vec![hpa(1)])), ["singleReplica"]);
        assert!(run(Workload { kind: "DaemonSet", ..one }, vec![], vec![]).is_empty());
    }

    #[test]
    fn container_checks() {
        for (f, id) in [
            (container(|c| c.has_liveness = false), "noLivenessProbe"),
            (container(|c| c.has_readiness = false), "noReadinessProbe"),
            (container(|c| c.has_cpu_request = false), "missingResourceRequests"),
            (container(|c| c.image = "nginx".into()), "latestImageTag"),
        ] {
            assert_eq!(ids(&f), [id]);
            assert_eq!((f[0].severity, f[0].container.as_deref()), (Severity::Warning, Some("web")));
        }
        let both = container(|c| (c.has_cpu_request, c.has_mem_request) = (false, false));
        assert!(both[0].rationale.contains("no cpu and memory request"));
    }

    #[test]
    fn mutable_tags() {
        for i in ["nginx", "nginx:latest", "registry:5000/nginx", "ghcr.io/a/b:latest"] {
            assert!(mutable_tag(i), "{i}");
        }
        for i in ["", "nginx:1.27.0", "registry:5000/nginx:1.27.0", "nginx:1.27.0@sha256:abc"] {
            assert!(!mutable_tag(i), "{i}");
        }
    }

    #[test]
    fn host_path_and_spread() {
        let budget = || vec![pdb("default", "web")];
        let f = run(Workload { has_host_path: true, ..healthy() }, budget(), vec![]);
        assert_eq!((ids(&f), f[0].severity, &f[0].container), (vec!["hostPathVolume"], Severity::Warning, &None));
        let f = run(Workload { has_anti_affinity: false, ..healthy() }, budget(), vec![]);
        assert_eq!((ids(&f), f[0].severity), (vec!["noAntiAffinity"], Severity::Info));
    }

    #[test]
    fn disruption_budget_must_select_the_workload() {
        assert_eq!(ids(&run(healthy(), vec![], vec![])), ["noPodDisruptionBudget"]);
        assert_eq!(ids(&run(healthy(), vec![pdb("other", "web"), pdb("default", "api")], vec![])), ["noPodDisruptionBudget"]);
        assert!(run(healthy(), vec![Pdb { namespace: "default".into(), ..Default::default() }], vec![]).is_empty());
    }
}
