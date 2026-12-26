//! `performanceAudit.ts`: missing limits and autoscaling from the spec, and CPU
//! throttling and memory pressure from observed usage when there is any.

use super::inputs::{Input, Workload};
use super::{Evidence, Finding, Severity};
use crate::rightsizing::{UsageRow, window_stats};

const CPU_THROTTLE_FRACTION: f64 = 0.95;
const MEM_PRESSURE_FRACTION: f64 = 0.9;
/// Less history than this isn't worth judging.
const MIN_HOURS: i64 = 24;

/// `usage` is empty when no metrics backend answered.
pub(super) fn analyze(input: &Input, usage: &[UsageRow]) -> Vec<Finding> {
    input.workloads.iter().flat_map(|w| check(w, input, usage)).collect()
}

fn check(w: &Workload, input: &Input, usage: &[UsageRow]) -> Vec<Finding> {
    use Severity::{Info, Warning};
    let mut out = Vec::new();
    if w.kind == "Deployment" && w.replicas >= 2 && !input.hpas.iter().any(|h| h.targets(w)) {
        out.push(w.finding(
            "noAutoscaling",
            Info,
            "Runs multiple fixed replicas with no HorizontalPodAutoscaler, so it can't scale up under load or down when idle.",
            "Add a HorizontalPodAutoscaler targeting CPU or memory utilization.",
        ));
    }
    for c in &w.containers {
        let u = window_stats(usage, &w.namespace, &w.kind.to_lowercase(), &w.name, &c.name);
        let evidence = (u.hours >= MIN_HOURS).then_some(Evidence { cpu_peak: u.cpu_peak, mem_peak: u.mem_peak, cpu_limit: c.cpu_limit, mem_limit: c.mem_limit, hours_covered: u.hours });
        if !c.has_mem_limit {
            let fix = match evidence {
                Some(_) => "Set resources.limits.memory sized from the observed peak in the evidence (add best-practice headroom).",
                None => "Set a memory limit, sized from observed usage — needs a metrics backend to recommend a value.",
            };
            let f = w.finding("noMemoryLimit", Warning, "Container has no memory limit, so a leak or spike can consume the node's memory and evict its neighbors.", fix).of(c);
            out.push(Finding { evidence, ..f });
        }
        if evidence.is_none() {
            continue;
        }
        if let Some(limit) = c.cpu_limit.filter(|l| u.cpu_peak >= CPU_THROTTLE_FRACTION * l) {
            let f = w.finding(
                "cpuThrottlingRisk",
                Warning,
                format!("Observed peak CPU ({:.2} cores) is at or above 95% of the {limit}-core limit over the window, so the container is likely being CPU-throttled.", u.cpu_peak),
                "Raise the CPU limit toward the observed peak (with headroom), or remove it if bursting is acceptable.",
            );
            out.push(Finding { evidence, ..f.of(c) });
        }
        if c.mem_limit.is_some_and(|l| u.mem_peak >= MEM_PRESSURE_FRACTION * l) {
            let f = w.finding(
                "memoryPressure",
                Warning,
                "Observed peak memory is at or above 90% of the container's memory limit over the window, so it is at risk of being OOM-killed.",
                "Raise the memory limit toward the observed peak (with headroom), or reduce the workload's memory use.",
            );
            out.push(Finding { evidence, ..f.of(c) });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::inputs::{Container, Hpa};
    use super::*;
    use crate::rightsizing::Stats;

    /// Limits set and (with `hpa()`) autoscaled: trips nothing.
    fn healthy() -> Workload {
        Workload {
            kind: "Deployment",
            name: "web".into(),
            namespace: "default".into(),
            replicas: 2,
            containers: vec![Container { name: "web".into(), has_mem_limit: true, cpu_limit: Some(1.0), mem_limit: Some(1e9), ..Default::default() }],
            ..Default::default()
        }
    }

    fn hpa() -> Vec<Hpa> {
        vec![Hpa { namespace: "default".into(), target_kind: "Deployment".into(), target_name: "web".into(), min_replicas: 2 }]
    }

    fn used(cpu_peak: f64, mem_peak: f64, hours: i64) -> Vec<UsageRow> {
        vec![UsageRow { namespace: "default".into(), pod: "web-5d8c7f9b4-a1b2c".into(), container: "web".into(), stats: Stats { cpu_peak, mem_peak, hours, ..Default::default() } }]
    }

    fn run(w: Workload, hpas: Vec<Hpa>, usage: &[UsageRow]) -> Vec<Finding> {
        analyze(&Input { workloads: vec![w], hpas, ..Default::default() }, usage)
    }

    #[test]
    fn a_healthy_workload_trips_nothing() {
        assert!(run(healthy(), hpa(), &[]).is_empty());
        assert!(run(healthy(), hpa(), &used(0.1, 1e8, 720)).is_empty());
    }

    #[test]
    fn missing_memory_limit() {
        let unlimited = || {
            let mut w = healthy();
            (w.containers[0].has_mem_limit, w.containers[0].mem_limit) = (false, None);
            w
        };
        let f = run(unlimited(), hpa(), &[]);
        assert_eq!((f.len(), f[0].id, f[0].severity, f[0].container.as_deref()), (1, "noMemoryLimit", Severity::Warning, Some("web")));
        assert!(f[0].evidence.is_none() && f[0].fix.contains("needs a metrics backend"));
        let f = run(unlimited(), hpa(), &used(0.1, 1e8, 720));
        assert!(f[0].evidence.is_some() && f[0].fix.contains("in the evidence"));
    }

    #[test]
    fn autoscaling_is_for_replicated_deployments() {
        let f = run(healthy(), vec![], &[]);
        assert_eq!((f.len(), f[0].id, f[0].severity, &f[0].container), (1, "noAutoscaling", Severity::Info, &None));
        assert!(run(Workload { replicas: 1, ..healthy() }, vec![], &[]).is_empty());
        assert!(run(Workload { kind: "StatefulSet", ..healthy() }, vec![], &[]).is_empty());
    }

    #[test]
    fn usage_near_a_limit() {
        for (cpu, mem, id) in [(0.96, 1e8, "cpuThrottlingRisk"), (0.1, 9.5e8, "memoryPressure")] {
            let f = run(healthy(), hpa(), &used(cpu, mem, 720));
            assert_eq!((f.len(), f[0].id, f[0].severity, f[0].container.as_deref()), (1, id, Severity::Warning, Some("web")));
            assert_eq!(f[0].evidence, Some(Evidence { cpu_peak: cpu, mem_peak: mem, cpu_limit: Some(1.0), mem_limit: Some(1e9), hours_covered: 720 }));
        }
        let f = run(healthy(), hpa(), &used(0.96, 1e8, 720));
        assert!(f[0].rationale.contains("(0.96 cores)") && f[0].rationale.contains("the 1-core limit"));
        // Too little history to judge.
        assert!(run(healthy(), hpa(), &used(0.99, 9.99e8, 10)).is_empty());
    }
}
