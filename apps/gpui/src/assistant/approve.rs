//! "Approve all" for one chat: which of the assistant's actions may run
//! without a click, and which still wait for the user's yes.
//!
//! This is an allow list. A kind, kubectl verb or flag that isn't known here
//! waits, so a new action kind has to be let in on purpose. What waits:
//! deletes, drains, anything that can lose data, commands inside pods or on
//! SSH hosts (Rigel can't tell what they do), and pull requests.

use std::sync::LazyLock;

use regex_lite::Regex;

use super::blocks::SuggestedAction;
use crate::actions::Action;

const DELETES: &str = "it deletes something";
const LOSES_DATA: &str = "it can lose data";
const UNKNOWN: &str = "Rigel can't tell that it's safe to undo";

/// Typed kinds that change something in a way that can be changed back.
const KINDS: &[&str] = &[
    "restart", "scale", "rollback", "pause", "resume", "setEnv", "setEnvRef", "setImage", "setResources", "setImagePullSecrets", "cordon", "uncordon",
    "suspendCronJob", "resumeCronJob", "triggerCronJob", "createNamespace", "annotate", "label", "linkCatalogApp", "unlinkCatalogApp", "linkSourceRepo",
    "unlinkSourceRepo",
];

/// Flags a `command` may carry. `-f`, `-k`, `--force`, `--prune`, `--all` and
/// the like are missing on purpose.
const FLAGS: &[&str] = &[
    "-n", "--namespace", "-l", "--selector", "-c", "--container", "--containers", "-p", "--patch", "--type", "-o", "--output", "--replicas", "--current-replicas",
    "--overwrite", "--image", "--from", "--from-literal", "--schedule", "--limits", "--requests", "--to-revision", "--timeout", "--for", "--min", "--max",
    "--cpu-percent", "--port", "--target-port", "--name", "--method", "--dry-run", "--watch",
];

/// Commands that destroy data, wherever they sit in a manifest or a patch.
static DESTROYS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(drop\s+(database|schema|table|owned)|truncate\s+(table\s+)?\w|delete\s+from|rm\s+-\w*[rf]|dropdb|mkfs|wipefs|flushall|kubectl\s+delete|helm\s+(uninstall|delete))\b",
    )
    .unwrap()
});

fn destroys(text: &str) -> bool {
    // YAML and JSON lists split a command into items: read them as one line.
    let flat: String = text.replace("- ", " ").chars().map(|c| if "\"',[]\n\r\t".contains(c) { ' ' } else { c }).collect();
    DESTROYS.is_match(&flat)
}

/// Why this proposed action still waits for a click, or `None` when "Approve
/// all" covers it.
pub fn waits_for_yes(a: &SuggestedAction) -> Option<&'static str> {
    match serde_json::from_value::<Action>(a.raw.clone()) {
        Ok(action) => action_waits(&action),
        Err(_) => Some(UNKNOWN),
    }
}

pub fn action_waits(a: &Action) -> Option<&'static str> {
    match a.kind.as_str() {
        "purge" | "deletePod" | "deleteWorkload" | "deleteNamespace" | "deleteResource" => return Some(DELETES),
        "drain" => return Some("it evicts every pod on the node"),
        "sshCommand" => return Some("it runs on a server, outside the cluster"),
        "proposeRepoFix" | "adoptWorkload" => return Some("it opens a pull request"),
        "mergePullRequest" => return Some("it merges a pull request"),
        // A chart can migrate its data on the way up, and a rollback won't undo that.
        "helmUpgrade" => return Some("a chart upgrade can't always be rolled back"),
        "debugContainer" => return Some("it opens a terminal session"),
        _ => {}
    }
    // The model can only raise the caution.
    if a.destructive() {
        return Some(LOSES_DATA);
    }
    match a.kind.as_str() {
        "command" => command_waits(a.args.as_deref().unwrap_or(&[])),
        "applyManifest" => manifest_waits(a.manifest.as_deref().unwrap_or("")),
        k if KINDS.contains(&k) => typed_waits(a),
        _ => Some(UNKNOWN),
    }
}

/// Typed kinds put these fields into argv, so none may turn into a flag or
/// name a second resource.
fn typed_waits(a: &Action) -> Option<&'static str> {
    let fields = [&a.name, &a.deployment, &a.pod, &a.node, &a.namespace, &a.container, &a.resource_kind];
    let keys = a.env.iter().flat_map(|m| m.keys()).chain(a.unset_env.iter().flatten()).chain(a.annotations.iter().flat_map(|m| m.keys())).chain(a.labels.iter().flat_map(|m| m.keys()));
    if fields.into_iter().flatten().chain(keys).any(|v| v.starts_with('-') || v.contains(char::is_whitespace) || v.contains(',')) {
        return Some(UNKNOWN);
    }
    if a.kind == "scale" && !scalable(a.resource_kind.as_deref().unwrap_or("deployment")) {
        return Some(LOSES_DATA);
    }
    None
}

/// Kinds that keep their data when scaled down. A database cluster drops the
/// volumes of the instances it loses.
fn scalable(kind: &str) -> bool {
    matches!(kind.to_lowercase().split('.').next().unwrap_or(""), "deployment" | "deployments" | "deploy" | "statefulset" | "statefulsets" | "sts" | "replicaset" | "replicasets" | "rs")
}

fn manifest_waits(manifest: &str) -> Option<&'static str> {
    let resources = crate::ledger::applied_resources(manifest);
    if resources.is_empty() {
        return Some(UNKNOWN);
    }
    // Applying over a database cluster or a volume can shrink or release it.
    if resources.iter().any(|(kind, ..)| matches!(kind.as_str(), "Cluster" | "PersistentVolume")) || destroys(manifest) {
        return Some(LOSES_DATA);
    }
    None
}

fn command_waits(args: &[String]) -> Option<&'static str> {
    let args: Vec<&str> = args.iter().map(String::as_str).filter(|a| !a.is_empty()).collect();
    if args.iter().any(|a| matches!(*a, "delete" | "destroy" | "evict" | "purge" | "remove" | "uninstall" | "prune")) {
        return Some(DELETES);
    }
    if args.contains(&"drain") {
        return Some("it evicts every pod on the node");
    }
    if matches!(args.first(), Some(&("exec" | "cp" | "attach" | "debug" | "run"))) {
        return Some("it runs a command inside a pod");
    }
    if args.iter().any(|a| a.starts_with('-') && !FLAGS.contains(&a.split('=').next().unwrap_or(a))) {
        return Some(UNKNOWN);
    }
    let sub = args.get(1).copied().unwrap_or("");
    let known = match args.first().copied().unwrap_or("") {
        "rollout" => matches!(sub, "restart" | "undo" | "pause" | "resume" | "status" | "history"),
        "set" => matches!(sub, "image" | "env" | "resources"),
        "create" => matches!(sub, "job" | "cronjob" | "cj" | "configmap" | "cm" | "namespace" | "ns" | "deployment" | "deploy" | "service" | "svc"),
        "cnpg" => matches!(sub, "backup" | "status" | "restart" | "reload" | "promote"),
        "annotate" | "label" | "expose" | "autoscale" | "cordon" | "uncordon" | "wait" => true,
        "scale" => {
            if !args[1..].iter().any(|a| scalable(a.split('/').next().unwrap_or(""))) {
                return Some(LOSES_DATA);
            }
            true
        }
        "patch" => {
            let text = args.join(" ").to_lowercase();
            if ["finalizers", "reclaimpolicy", "retentionpolicy", "\"instances\"", "instances:", "/instances"].iter().any(|w| text.contains(w)) {
                return Some(LOSES_DATA);
            }
            true
        }
        _ => false,
    };
    if !known {
        return Some(UNKNOWN);
    }
    destroys(&args.join(" ")).then_some(LOSES_DATA)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn waits(raw: Value) -> bool {
        waits_for_yes(&SuggestedAction { label: "x".into(), kind: raw["kind"].as_str().unwrap().into(), raw }).is_some()
    }
    fn cmd(args: &str) -> bool {
        waits(json!({"kind": "command", "args": args.split(' ').collect::<Vec<_>>()}))
    }

    #[test]
    fn an_upgrade_runs_through() {
        assert!(!waits(json!({"kind": "scale", "name": "web", "namespace": "apps", "replicas": 0})));
        assert!(!waits(json!({"kind": "triggerCronJob", "name": "backup", "namespace": "apps"})));
        assert!(!waits(json!({"kind": "setImage", "name": "web", "container": "web", "image": "web:2"})));
        assert!(!cmd("cnpg backup db -n apps"));
        assert!(!cmd("scale deployment/web --replicas=3 -n apps"));
        assert!(!cmd("scale sts web --replicas 3 -n apps"));
        assert!(!cmd("rollout restart deployment/web -n apps"));
        assert!(!waits(json!({"kind": "applyManifest", "manifest": "apiVersion: postgresql.cnpg.io/v1\nkind: Backup\nmetadata:\n  name: b\n"})));
    }

    #[test]
    fn deletes_and_unknowns_wait() {
        for kind in ["deletePod", "deleteWorkload", "deleteNamespace", "deleteResource", "drain", "purge", "sshCommand", "proposeRepoFix", "mergePullRequest", "debugContainer", "helmUpgrade", "ui:helmUninstall", "somethingNew"] {
            assert!(waits(json!({"kind": kind, "name": "x"})), "{kind}");
        }
        assert!(waits(json!({"kind": "restart", "name": "web", "destructive": true})));
        for c in [
            "delete pvc data", "cnpg destroy db db-1", "-n apps delete pod x", "exec web -- rm -rf /data", "drain n1", "replace --force -f x.yaml", "apply -f https://x/y.yaml",
            "rollout restart deployment --all", "scale cluster/db --replicas=1", "patch pvc x -p {\"metadata\":{\"finalizers\":null}}", "create token admin", "create -fx.yaml", "get secret x -o yaml",
            "patch cluster db --type merge -p {\"spec\":{\"instances\":1}}", "set image deployment/web web=web:2 -shttps://other",
        ] {
            assert!(cmd(c), "{c}");
        }
        assert!(waits(json!({"kind": "command"})));
    }

    #[test]
    fn typed_fields_cant_smuggle_flags() {
        assert!(waits(json!({"kind": "cordon", "node": "--selector=a"})));
        assert!(waits(json!({"kind": "setEnv", "name": "web", "env": {"--all": "1"}})));
        assert!(waits(json!({"kind": "scale", "name": "db", "resourceKind": "cluster", "replicas": 1})));
    }

    #[test]
    fn manifests_that_can_lose_data_wait() {
        let m = |y: &str| waits(json!({"kind": "applyManifest", "manifest": y}));
        assert!(!m("kind: ConfigMap\nmetadata:\n  name: a\n---\nkind: Deployment\nmetadata:\n  name: b\n"));
        assert!(m("kind: ConfigMap\nmetadata:\n  name: a\n---\nkind: Cluster\nmetadata:\n  name: db\n"));
        assert!(m("kind: Job\nmetadata:\n  name: a\nspec:\n  command:\n    - kubectl\n    - delete\n    - ns\n"));
        assert!(m("kind: Job\nmetadata:\n  name: a\nspec:\n  command: [\"rm\", \"-rf\", \"/data\"]\n"));
        assert!(m("kind: Job\nmetadata:\n  name: a\nspec:\n  args: [\"psql -c 'DROP TABLE users'\"]\n"));
        assert!(m("not a manifest"));
    }
}
