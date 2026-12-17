//! Cluster-aware suggestion chips above the composer, ported from
//! apps/server/src/suggestions.ts. Same one-shot reads (pods, deployments,
//! nodes, Warning events), same priority and wording: unhealthy pods, degraded
//! deployments, grouped warnings, node pressure, then "Investigate cluster".

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pod,
    Deploy,
    Warn,
    Node,
    Investigate,
}

#[derive(Debug, Clone)]
pub struct SuggestedPrompt {
    pub id: String,
    pub kind: Kind,
    pub label: String,
    pub prompt: String,
}

const ERROR_WAITING_REASONS: [&str; 7] = [
    "CrashLoopBackOff",
    "ImagePullBackOff",
    "ErrImagePull",
    "CreateContainerConfigError",
    "CreateContainerError",
    "InvalidImageName",
    "RunContainerError",
];
const PRESSURE_CONDITIONS: [&str; 4] = ["MemoryPressure", "DiskPressure", "PIDPressure", "NetworkUnavailable"];

fn s<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(v, |v, k| v.get(k))?.as_str()
}

fn n(v: &Value, path: &[&str]) -> Option<i64> {
    path.iter().try_fold(v, |v, k| v.get(k))?.as_i64()
}

fn statuses(pod: &Value) -> impl Iterator<Item = &Value> {
    pod["status"]["containerStatuses"].as_array().into_iter().flatten()
}

fn pod_error_reason(pod: &Value) -> Option<String> {
    for cs in statuses(pod) {
        if let Some(r) = s(cs, &["state", "waiting", "reason"]) {
            if ERROR_WAITING_REASONS.contains(&r) {
                return Some(r.into());
            }
        }
    }
    (s(pod, &["status", "phase"]) == Some("Failed")).then(|| "Failed".into())
}

fn total_restarts(pod: &Value) -> i64 {
    statuses(pod).map(|c| c["restartCount"].as_i64().unwrap_or(0)).sum()
}

struct WarningGroup {
    reason: String,
    kind: String,
    namespace: String,
    total: i64,
    sample_message: String,
    object_names: Vec<String>,
}

fn compact_message(m: &str) -> String {
    let marker = "(combined from similar events): ";
    let m = match m.find(marker) {
        Some(i) => format!("{}{}", &m[..i], &m[i + marker.len()..]),
        None => m.to_string(),
    };
    m.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Bucket warnings by (reason, involved kind, namespace), summing counts.
fn group_warnings(events: &[&Value]) -> Vec<WarningGroup> {
    // (key, total, message counts in first-seen order, names)
    let mut groups: Vec<(String, String, String, i64, Vec<(String, i64)>, Vec<String>)> = Vec::new();
    for e in events {
        let reason = s(e, &["reason"]).unwrap_or("Warning").to_string();
        let kind = s(e, &["involvedObject", "kind"]).unwrap_or("Resource").to_string();
        let ns = s(e, &["involvedObject", "namespace"]).unwrap_or("default").to_string();
        let i = match groups.iter().position(|g| g.0 == reason && g.1 == kind && g.2 == ns) {
            Some(i) => i,
            None => {
                groups.push((reason, kind, ns, 0, Vec::new(), Vec::new()));
                groups.len() - 1
            }
        };
        let g = &mut groups[i];
        let occ = e["count"].as_i64().unwrap_or(1).max(1);
        g.3 += occ;
        let msg = compact_message(s(e, &["message"]).unwrap_or(""));
        if !msg.is_empty() {
            match g.4.iter_mut().find(|(m, _)| *m == msg) {
                Some((_, c)) => *c += occ,
                None => g.4.push((msg, occ)),
            }
        }
        if let Some(name) = s(e, &["involvedObject", "name"]) {
            if !g.5.iter().any(|x| x == name) {
                g.5.push(name.into());
            }
        }
    }
    let mut out: Vec<WarningGroup> = groups
        .into_iter()
        .map(|(reason, kind, namespace, total, msgs, names)| {
            // First message with the highest count wins (strict > in the TS loop).
            let mut sample = String::new();
            let mut best = -1;
            for (m, c) in msgs {
                if c > best {
                    best = c;
                    sample = m;
                }
            }
            WarningGroup { reason, kind, namespace, total, sample_message: sample, object_names: names }
        })
        .collect();
    out.sort_by(|a, b| b.total.cmp(&a.total));
    out
}

fn short_label(g: &WarningGroup) -> String {
    let base = if g.sample_message.is_empty() { &g.reason } else { &g.sample_message };
    // JS slices UTF-16 units; for the ASCII-heavy event text this is the same cut.
    if base.chars().count() > 44 { format!("{}…", base.chars().take(44).collect::<String>()) } else { base.clone() }
}

fn group_prompt(g: &WarningGroup) -> String {
    let names = g.object_names.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
    let more = if g.object_names.len() > 8 { format!(" (+{} more)", g.object_names.len() - 8) } else { String::new() };
    let affected = if names.is_empty() { String::new() } else { format!("\nAffected {}: {names}{more}", g.kind) };
    format!(
        "{} Warning event{} in namespace **{}** — reason **{}** on {} resources.\nMessage: \"{}\"{affected}\n\nInvestigate the root cause and tell me what needs attention and how to fix it.",
        g.total,
        if g.total == 1 { "" } else { "s" },
        g.namespace,
        g.reason,
        g.kind,
        g.sample_message
    )
}

/// Build the chip list from one-shot cluster reads. Capped at 8.
pub fn build(pods: &[Value], deployments: &[Value], nodes: &[Value], events: &[Value]) -> Vec<SuggestedPrompt> {
    let mut out = Vec::new();

    // 1. Unhealthy pods (top 3 by restarts)
    let mut unhealthy: Vec<&Value> = pods.iter().filter(|p| pod_error_reason(p).is_some()).collect();
    unhealthy.sort_by_key(|p| std::cmp::Reverse(total_restarts(p)));
    for pod in unhealthy.iter().take(3) {
        let reason = pod_error_reason(pod).unwrap_or_else(|| "unhealthy".into());
        let name = s(pod, &["metadata", "name"]).unwrap_or("?");
        let ns = s(pod, &["metadata", "namespace"]).unwrap_or("default");
        out.push(SuggestedPrompt {
            id: format!("pod-{}", s(pod, &["metadata", "uid"]).unwrap_or(name)),
            kind: Kind::Pod,
            label: format!("Why is {name} {}?", reason.to_lowercase()),
            prompt: format!(
                "Pod **{name}** in namespace **{ns}** is in {reason}.\nRestarts: {}. Node: {}.\n\nInvestigate why. Run kubectl describe + logs + events as needed. Be specific about the root cause and what to do.",
                total_restarts(pod),
                s(pod, &["spec", "nodeName"]).unwrap_or("?")
            ),
        });
    }

    // 2. Degraded deployments (top 3 by gap)
    let desired = |d: &Value| n(d, &["spec", "replicas"]).or_else(|| n(d, &["status", "replicas"])).unwrap_or(0);
    let ready = |d: &Value| n(d, &["status", "readyReplicas"]).unwrap_or(0);
    let mut degraded: Vec<&Value> = deployments.iter().filter(|d| desired(d) > 0 && ready(d) < desired(d)).collect();
    degraded.sort_by_key(|d| std::cmp::Reverse(n(d, &["spec", "replicas"]).unwrap_or(0) - ready(d)));
    for dep in degraded.iter().take(3) {
        let name = s(dep, &["metadata", "name"]).unwrap_or("?");
        let ns = s(dep, &["metadata", "namespace"]).unwrap_or("default");
        out.push(SuggestedPrompt {
            id: format!("dep-{}", s(dep, &["metadata", "uid"]).unwrap_or(name)),
            kind: Kind::Deploy,
            label: format!("Why is {name} degraded?"),
            prompt: format!(
                "Deployment **{name}** in namespace **{ns}** is degraded — {}/{} replicas ready.\n\nInvestigate why pods aren't coming up. Check rollout status, pod events, recent template changes. Be specific.",
                ready(dep),
                desired(dep)
            ),
        });
    }

    // 3. Recent warning events (grouped), once there's a meaningful surge
    let warnings: Vec<&Value> = events.iter().filter(|e| e["type"] == "Warning").collect();
    if warnings.len() >= 3 {
        for g in group_warnings(&warnings).iter().take(3) {
            out.push(SuggestedPrompt {
                id: format!("warn-{}|{}|{}", g.reason, g.kind, g.namespace),
                kind: Kind::Warn,
                label: format!("{}× {}", g.total, short_label(g)),
                prompt: group_prompt(g),
            });
        }
    }

    // 4. Node pressure
    for node in nodes {
        let pressure = node["status"]["conditions"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| c["type"].as_str().is_some_and(|t| PRESSURE_CONDITIONS.contains(&t)) && c["status"] == "True");
        if !pressure {
            continue;
        }
        let name = s(node, &["metadata", "name"]).unwrap_or("?");
        out.push(SuggestedPrompt {
            id: format!("node-{}", s(node, &["metadata", "uid"]).unwrap_or(name)),
            kind: Kind::Node,
            label: format!("{name}: node pressure"),
            prompt: format!("Node **{name}** is reporting pressure conditions. Look at its status and recent events, identify the cause, and tell me how to relieve it."),
        });
        if out.len() >= 6 {
            break;
        }
    }

    // 5. Always-on fallback
    out.push(SuggestedPrompt {
        id: "investigate".into(),
        kind: Kind::Investigate,
        label: "Investigate cluster".into(),
        prompt: "Investigate the cluster's current health. Run kubectl read-only commands across nodes, pods, recent events, deployment status, and CNPG cluster health. Identify anything broken, broken-soon, or unusual.\n\nBe concise. Group findings by severity. If everything looks fine, say so briefly.".into(),
    });
    out.truncate(8);
    out
}

/// The same four one-shot reads the server does, through kube-rs. Any failed
/// read counts as empty, so this always returns at least the fallback chip.
pub fn fetch(context: Option<&str>) -> Vec<SuggestedPrompt> {
    use kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind, ListParams};
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return build(&[], &[], &[], &[]) };
    rt.block_on(async {
        let opts = kube::config::KubeConfigOptions { context: context.map(String::from), ..Default::default() };
        let client = match kube::Config::from_kubeconfig(&opts).await.ok().and_then(|c| kube::Client::try_from(c).ok()) {
            Some(c) => c,
            None => return build(&[], &[], &[], &[]),
        };
        let list = |group: &str, version: &str, kind: &str, plural: &str, lp: ListParams| {
            let ar = ApiResource::from_gvk_with_plural(&GroupVersionKind::gvk(group, version, kind), plural);
            let api: Api<DynamicObject> = Api::all_with(client.clone(), &ar);
            async move {
                match api.list(&lp).await {
                    Ok(l) => l.items.into_iter().filter_map(|o| serde_json::to_value(o).ok()).collect::<Vec<Value>>(),
                    Err(_) => Vec::new(),
                }
            }
        };
        let (pods, deps, nodes, events) = futures::join!(
            list("", "v1", "Pod", "pods", ListParams::default()),
            list("apps", "v1", "Deployment", "deployments", ListParams::default()),
            list("", "v1", "Node", "nodes", ListParams::default()),
            list("", "v1", "Event", "events", ListParams::default().fields("type=Warning")),
        );
        build(&pods, &deps, &nodes, &events)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn priority_and_cap() {
        let pods = vec![json!({"metadata":{"name":"api-1","namespace":"prod","uid":"u1"},"spec":{"nodeName":"n1"},
            "status":{"containerStatuses":[{"restartCount":7,"state":{"waiting":{"reason":"CrashLoopBackOff"}}}]}})];
        let deps = vec![json!({"metadata":{"name":"web","namespace":"prod"},"spec":{"replicas":3},"status":{"readyReplicas":1}})];
        let ev = |r: &str, c: i64| json!({"type":"Warning","reason":r,"message":"Back-off restarting","count":c,"involvedObject":{"kind":"Pod","name":"api-1","namespace":"prod"}});
        let events = vec![ev("BackOff", 2), ev("BackOff", 3), ev("Unhealthy", 1)];
        let nodes = vec![json!({"metadata":{"name":"n1"},"status":{"conditions":[{"type":"MemoryPressure","status":"True"}]}})];
        let out = build(&pods, &deps, &nodes, &events);
        let kinds: Vec<Kind> = out.iter().map(|p| p.kind).collect();
        assert_eq!(kinds, [Kind::Pod, Kind::Deploy, Kind::Warn, Kind::Warn, Kind::Node, Kind::Investigate]);
        assert_eq!(out[0].label, "Why is api-1 crashloopbackoff?");
        assert!(out[1].prompt.contains("1/3 replicas ready"));
        assert_eq!(out[2].label, "5× Back-off restarting");
        assert!(out[2].prompt.starts_with("5 Warning events in namespace **prod** — reason **BackOff** on Pod resources."));
    }
}
