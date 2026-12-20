//! A made-up change history for the demo cluster, so the Timeline page has
//! something to show without a recorder.

use std::sync::OnceLock;

use serde_json::{Value, json};

use crate::timeline::{Index, Status};
use crate::timeline_store::{Entry, Op, Row, day_of};

fn deployment(ns: &str, name: &str, image: &str, replicas: i64, env: Value) -> Value {
    json!({
        "apiVersion": "apps/v1", "kind": "Deployment",
        "metadata": {"namespace": ns, "name": name, "labels": {"app": name}},
        "spec": {"replicas": replicas, "selector": {"matchLabels": {"app": name}},
                 "template": {"metadata": {"labels": {"app": name}},
                              "spec": {"containers": [{"name": name, "image": image, "env": env,
                                                       "ports": [{"containerPort": 8080, "name": "http"}]}]}}}
    })
}

fn configmap(ns: &str, name: &str, data: Value) -> Value {
    json!({"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"namespace": ns, "name": name}, "data": data})
}

fn entries() -> &'static Vec<Entry> {
    static E: OnceLock<Vec<Entry>> = OnceLock::new();
    E.get_or_init(|| {
        let now = chrono::Utc::now().timestamp_millis();
        let min = 60_000;
        let at = |m: i64| now - m * min;
        let e = |t: i64, op: Op, kind: &str, ns: &str, name: &str, summary: &str, by: &str, obj: Option<Value>, prev: Option<Value>| Entry {
            t,
            op,
            kind: kind.into(),
            ns: ns.into(),
            name: name.into(),
            summary: summary.into(),
            by: Some(by.into()),
            action: None,
            obj,
            prev,
            uid: None,
            owner: None,
            via: None,
        };
        let warn = |t: i64, pod: &str, owner: &str, via: &str, summary: &str| Entry {
            t,
            op: Op::Warning,
            kind: "pods".into(),
            ns: "prod".into(),
            name: pod.into(),
            summary: summary.into(),
            by: None,
            action: None,
            obj: None,
            prev: None,
            uid: Some(format!("demo-{t}")),
            owner: Some(owner.into()),
            via: Some(via.into()),
        };
        let level = |l: &str| json!([{"name": "LOG_LEVEL", "value": l}]);
        let web = |img: &str, r: i64, l: &str| deployment("prod", "web-frontend", img, r, level(l));
        let api = |img: &str, r: i64| deployment("prod", "api-gateway", img, r, level("info"));
        let mut v = vec![
            e(at(352), Op::Changed, "deployments", "prod", "web-frontend", "replicas 3 → 4", "kubectl", Some(web("acme/web:v4.2.0", 4, "info")), Some(web("acme/web:v4.2.0", 3, "info"))),
            e(at(301), Op::Changed, "configmaps", "prod", "web-config", "data.FEATURE_CHECKOUT_V2 false → true", "kubectl", Some(configmap("prod", "web-config", json!({"FEATURE_CHECKOUT_V2": "true", "CACHE_TTL": "300"}))), Some(configmap("prod", "web-config", json!({"FEATURE_CHECKOUT_V2": "false", "CACHE_TTL": "300"})))),
            e(at(248), Op::Changed, "deployments", "prod", "api-gateway", "image acme/api:v2.13.0 → v2.14.0", "helm", Some(api("acme/api:v2.14.0", 3)), Some(api("acme/api:v2.13.0", 3))),
            e(at(196), Op::Created, "services", "staging", "search-preview", "created", "kubectl", Some(json!({"apiVersion": "v1", "kind": "Service", "metadata": {"namespace": "staging", "name": "search-preview"}, "spec": {"type": "ClusterIP", "ports": [{"port": 80}]}})), None),
            e(at(142), Op::Changed, "deployments", "prod", "web-frontend", "image acme/web:v4.2.0 → v4.2.1, LOG_LEVEL info → debug", "Rigel", Some(web("acme/web:v4.2.1", 4, "debug")), None),
            e(at(97), Op::Changed, "horizontalpodautoscalers", "payments", "worker-billing", "maxReplicas 6 → 10", "kubectl", None, None),
            e(at(64), Op::Deleted, "configmaps", "staging", "search-flags-old", "deleted", "kubectl", Some(configmap("staging", "search-flags-old", json!({"RANKER": "bm25"}))), None),
            e(at(38), Op::Changed, "deployments", "prod", "api-gateway", "replicas 3 → 5", "kubectl", Some(api("acme/api:v2.14.0", 5)), None),
            e(at(12), Op::Changed, "deployments", "prod", "web-frontend", "LOG_LEVEL debug → info", "Rigel", Some(web("acme/web:v4.2.1", 4, "info")), None),
        ];
        v[4].action = Some("Set image and env".into());
        v[8].action = Some("Edit env".into());
        for (m, pod) in [(140, "x7k2p"), (136, "x7k2p"), (131, "q9m4t"), (126, "q9m4t")] {
            v.push(warn(at(m), &format!("web-frontend-6c9d7f5b8-{pod}"), "deployments/web-frontend", "replicasets/web-frontend-6c9d7f5b8", "Back-off restarting failed container"));
        }
        v.push(warn(at(240), "api-gateway-7d9f8b6c5-x2k4p", "deployments/api-gateway", "replicasets/api-gateway-7d9f8b6c5", "Readiness probe failed: HTTP 503"));
        v.sort_by_key(|e| e.t);
        v
    })
}

/// The demo index.
pub fn index() -> Index {
    let mut i = Index::default();
    i.retention_days = 7;
    let rows: Vec<Row> = entries().iter().enumerate().map(|(n, e)| Row::of(e, &day_of(e.t), n as u64)).collect();
    let start = chrono::Utc::now().timestamp_millis() - 7 * 86_400_000;
    for r in rows {
        i.push(r);
    }
    i.coverage = vec![(start, chrono::Utc::now().timestamp_millis())];
    i.status = Status::Ready;
    i
}

/// The entry behind a demo row.
pub fn entry(row: &Row) -> Option<Entry> {
    entries().get(row.offset as usize).cloned()
}
