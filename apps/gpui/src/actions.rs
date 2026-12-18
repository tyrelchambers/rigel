//! Cluster mutations.
//!
//! Every change Rigel makes to a cluster goes through here: an `Action` (the
//! ```action block schema from apps/CONTRACTS.md, also built by the drawer
//! buttons) becomes an exact `kubectl` argv, the confirm sheet shows that argv
//! verbatim, and only the sheet's Run button executes it. Nothing else in the
//! app spawns kubectl.
//!
//! The argv table mirrors `buildCommand` in apps/server/src/actions.ts.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, Focusable, Rgba, FontWeight, MouseButton, SharedString, Subscription, Window, div, px};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::RigelApp;
use crate::input::{InputEvent, TextInput};
use crate::theme as t;
use crate::ui::{self, icon, mono, sans};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct EnvRef {
    pub name: String,
    pub source: String,
    pub resource_name: String,
    pub key: String,
}

/// One action block. Field names follow the wire format (camelCase).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Action {
    pub kind: String,
    pub label: Option<String>,
    pub name: Option<String>,
    pub deployment: Option<String>,
    pub pod: Option<String>,
    pub node: Option<String>,
    pub namespace: Option<String>,
    pub replicas: Option<i64>,
    /// Helm revision, for the Helm page's own rollback (not a chat field).
    #[serde(skip)]
    pub revision: Option<i64>,
    pub env: Option<BTreeMap<String, String>>,
    pub unset_env: Option<Vec<String>>,
    pub container: Option<String>,
    pub image: Option<String>,
    pub requests: Option<String>,
    pub limits: Option<String>,
    pub resource_kind: Option<String>,
    #[serde(rename = "appID")]
    pub app_id: Option<String>,
    pub args: Option<Vec<String>>,
    pub host: Option<String>,
    pub command: Option<String>,
    pub sudo: Option<bool>,
    pub destructive: Option<bool>,
    pub manifest: Option<String>,
    pub source: Option<String>,
    pub file_path: Option<String>,
    /// proposeRepoFix: PR title and body, and the new file (from the paired block).
    pub title: Option<String>,
    pub body: Option<String>,
    pub content: Option<String>,
    /// proposeRepoFix: a typed manifest edit instead of a whole file.
    pub edit: Option<Value>,
    /// mergePullRequest: the pull request to merge.
    pub pr_url: Option<String>,
    pub image_pull_secrets: Option<Vec<String>>,
    pub env_refs: Option<Vec<EnvRef>>,
    pub annotations: Option<BTreeMap<String, Option<String>>>,
    pub labels: Option<BTreeMap<String, Option<String>>>,
    /// What to know before confirming (ConfirmSheet's `notice`): set by pages,
    /// never by chat blocks.
    #[serde(skip)]
    pub notice: Option<String>,
    /// applyManifest only: what the sheet shows instead of `manifest`, when the
    /// manifest carries a credential (set by pages, never by chat blocks).
    #[serde(skip)]
    pub manifest_preview: Option<String>,
    /// A follow-up the sheet offers once this one succeeds (e.g. restart the
    /// agent after its credentials Secret changes). It opens its own sheet.
    #[serde(skip)]
    pub then: Option<Box<Action>>,
    /// ui:expandClaim: the claim's current size in bytes (it can only grow).
    #[serde(skip)]
    pub current_bytes: Option<i64>,
    /// Run against this kubeconfig context instead of the active one (set by
    /// pages that write to several clusters, never by chat blocks).
    #[serde(skip)]
    pub target_context: Option<String>,
    /// ui:helmUpgrade only (Apps page [Update]): (repo URL, chart, version).
    #[serde(skip)]
    pub helm_chart: Option<(String, String, String)>,
    /// applyManifest only: the Rigel surface that applied it (apply-yaml,
    /// compose-migration, catalog-install), so what it creates is recorded in
    /// the apply ledger for Overview's Undo. Set by pages, never by chat blocks.
    #[serde(skip)]
    pub apply_source: Option<String>,
    /// ui:clusterConnect / ui:clusterCreate only: the exact commands, program
    /// first, run in order against the kubeconfig (set by the cluster wizards,
    /// never by chat blocks).
    #[serde(skip)]
    pub steps: Option<Vec<Vec<String>>>,
    /// ui:podUpload only: the ephemeral container the copy runs through, when
    /// the target image has no tar (set by the file browser, never by chat blocks).
    #[serde(skip)]
    pub via: Option<String>,
}

/// The cluster wizards' kubeconfig writes: they run on this machine, not
/// against the active context.
pub fn is_cluster_write(kind: &str) -> bool {
    matches!(kind, "ui:clusterConnect" | "ui:clusterCreate")
}

const ALWAYS_DESTRUCTIVE: &[&str] = &["deletePod", "deleteWorkload", "deleteNamespace", "deleteResource", "drain", "purge", "ui:helmUninstall", "ui:deleteManifest", "ui:deleteIfPresent"];

impl Action {
    pub fn new(kind: &str) -> Self {
        Action { kind: kind.into(), ..Default::default() }
    }
    pub fn named(kind: &str, ns: &str, name: &str) -> Self {
        Action {
            kind: kind.into(),
            name: Some(name.into()),
            namespace: (!ns.is_empty()).then(|| ns.to_string()),
            ..Default::default()
        }
    }
    fn target(&self) -> &str {
        self.name.as_deref().or(self.deployment.as_deref()).unwrap_or("")
    }
    fn workload_kind(&self) -> &str {
        self.resource_kind.as_deref().unwrap_or("deployment")
    }
    /// Red treatment: the model's hint can't downgrade a delete/drain/purge.
    pub fn destructive(&self) -> bool {
        self.destructive == Some(true) || ALWAYS_DESTRUCTIVE.contains(&self.kind.as_str())
    }
    pub fn title(&self) -> String {
        if let Some(l) = self.label.as_ref().filter(|l| !l.is_empty()) {
            return l.clone();
        }
        let t = self.target();
        match self.kind.as_str() {
            "restart" => format!("Restart {t}"),
            "scale" => format!("Scale {t}"),
            "rollback" => format!("Roll back {t}"),
            "pause" => format!("Pause rollout of {t}"),
            "resume" => format!("Resume rollout of {t}"),
            "deletePod" => format!("Delete pod {}", self.pod.as_deref().unwrap_or("")),
            "deleteWorkload" => format!("Delete {} {t}", self.workload_kind()),
            "cordon" => format!("Cordon {}", self.node.as_deref().unwrap_or("")),
            "uncordon" => format!("Uncordon {}", self.node.as_deref().unwrap_or("")),
            "drain" => format!("Drain {}", self.node.as_deref().unwrap_or("")),
            "suspendCronJob" => format!("Suspend {t}"),
            "resumeCronJob" => format!("Resume {t}"),
            "triggerCronJob" => format!("Run {t} now"),
            "deleteNamespace" => format!("Delete namespace {t}"),
            "createNamespace" => format!("Create namespace {t}"),
            "deleteResource" => format!("Delete {} {t}", self.resource_kind.as_deref().unwrap_or("")),
            "ui:helmRollback" => format!("Roll back {t} to revision {}?", self.revision.unwrap_or(0)),
            "ui:helmUninstall" => format!("Uninstall {t}?"),
            "ui:expandClaim" => format!("Expand {t}"),
            "ui:podUpload" => format!(
                "Upload {} to {}",
                self.file_path.as_deref().and_then(|p| p.rsplit('/').next()).unwrap_or("file"),
                self.pod.as_deref().unwrap_or("")
            ),
            "ui:podDebugFiles" => format!("Add a file browser container to {}", self.pod.as_deref().unwrap_or("")),
            "ui:newNamespace" => "New namespace".into(),
            "debugContainer" => format!("Debug {}", self.pod.as_deref().or(self.name.as_deref()).unwrap_or("")),
            "ui:debugNode" => format!("Shell on node {}", self.node.as_deref().unwrap_or("")),
            k => k.to_string(),
        }
    }
    /// What the run reaches: kubectl (most kinds), kubectl apply with a manifest
    /// on stdin, or ssh.
    pub fn program(&self) -> &'static str {
        match self.kind.as_str() {
            "sshCommand" => "ssh",
            "mergePullRequest" => "curl",
            "ui:helmRollback" | "ui:helmUninstall" | "ui:helmUpgrade" => "helm",
            _ => "kubectl",
        }
    }
}

/// Extract the fenced ```action blocks from an assistant reply, the same way
/// `extractActionBlocks` in packages/k8s/src/actionBlocks.ts does: malformed or
/// unlabeled blocks are skipped, and applyManifest takes the yaml block right
/// after it (and is dropped without one).
pub fn extract_blocks(markdown: &str) -> Vec<Action> {
    let mut out = Vec::new();
    let mut rest = markdown;
    while let Some(start) = rest.find("```action") {
        let after = &rest[start + "```action".len()..];
        let Some(nl) = after.find('\n') else { break };
        if !after[..nl].trim().is_empty() {
            rest = after;
            continue;
        }
        let body = &after[nl + 1..];
        let Some(end) = body.find("\n```") else { break };
        let json = &body[..end];
        rest = &body[end + 4..];
        let Ok(v) = serde_json::from_str::<Value>(json.trim()) else { continue };
        if !v["label"].is_string() || !v["kind"].is_string() {
            continue;
        }
        // "ui:" kinds are the app's own buttons (Helm page), never chat blocks.
        if v["kind"].as_str().is_some_and(|k| k.starts_with("ui:")) {
            continue;
        }
        let Ok(mut a) = serde_json::from_value::<Action>(v) else { continue };
        if a.kind == "applyManifest" {
            let t = rest.trim_start();
            let fence = if t.starts_with("```yaml") { "```yaml" } else if t.starts_with("```yml") { "```yml" } else { continue };
            let t = &t[fence.len()..];
            let Some(nl) = t.find('\n') else { continue };
            let Some(end) = t[nl + 1..].find("\n```") else { continue };
            a.manifest = Some(t[nl + 1..nl + 1 + end].to_string());
        } else if a.kind == "proposeRepoFix" {
            // Any language: the new file comes in the very next fence.
            let t = rest.trim_start();
            if !t.starts_with("```") {
                continue;
            }
            let Some(nl) = t.find('\n') else { continue };
            let Some(end) = t[nl + 1..].find("\n```") else { continue };
            a.content = Some(t[nl + 1..nl + 1 + end].to_string());
        }
        out.push(a);
    }
    out
}

fn ns_flags(a: &Action) -> Vec<String> {
    a.namespace.as_ref().filter(|n| !n.is_empty()).map(|n| vec!["-n".into(), n.clone()]).unwrap_or_default()
}

fn need(v: Option<&str>, what: &str) -> Result<String, String> {
    match v {
        Some(s) if !s.is_empty() => Ok(s.to_string()),
        _ => Err(format!("missing {what}")),
    }
}

/// Flags that would point a verbatim `command` somewhere other than the
/// cluster the sheet names.
const FORBIDDEN_FLAGS: &[&str] = &["--context", "--kubeconfig", "--server", "-s", "--token", "--as", "--as-group", "--cluster", "--user"];

/// kubectl args (verb onward). The caller prepends `kubectl --context <ctx>`.
pub fn build_args(a: &Action) -> Result<Vec<String>, String> {
    let ns = ns_flags(a);
    let s = |x: &str| x.to_string();
    let tgt = || need(Some(a.target()), "name");
    let wk = a.workload_kind();
    let mut v: Vec<String> = match a.kind.as_str() {
        "restart" => vec![s("rollout"), s("restart"), format!("{wk}/{}", tgt()?)],
        "rollback" => vec![s("rollout"), s("undo"), format!("deployment/{}", tgt()?)],
        "pause" => vec![s("rollout"), s("pause"), format!("deployment/{}", tgt()?)],
        "resume" => vec![s("rollout"), s("resume"), format!("deployment/{}", tgt()?)],
        "scale" => {
            let r = a.replicas.filter(|r| *r >= 0).ok_or("replicas must be a whole number, 0 or more")?;
            vec![s("scale"), format!("{wk}/{}", tgt()?), format!("--replicas={r}")]
        }
        "setEnv" => {
            let mut pairs: Vec<String> = a.env.iter().flatten().map(|(k, v)| format!("{k}={v}")).collect();
            pairs.extend(a.unset_env.iter().flatten().map(|k| format!("{k}-")));
            if pairs.is_empty() {
                return Err("setEnv needs at least one variable".into());
            }
            pairs.sort();
            let mut v = vec![s("set"), s("env"), format!("deployment/{}", tgt()?)];
            if let Some(c) = a.container.as_ref().filter(|c| !c.is_empty()) {
                v.push(format!("--containers={c}"));
            }
            v.extend(ns.iter().cloned());
            v.extend(pairs);
            return Ok(v);
        }
        "setImage" => vec![
            s("set"),
            s("image"),
            format!("{wk}/{}", tgt()?),
            format!("{}={}", need(a.container.as_deref(), "container")?, need(a.image.as_deref(), "image")?),
        ],
        "setResources" => {
            let mut v = vec![s("set"), s("resources"), format!("{wk}/{}", tgt()?), s("-c"), need(a.container.as_deref(), "container")?];
            if let Some(r) = a.requests.as_ref().filter(|r| !r.is_empty()) {
                v.push(format!("--requests={r}"));
            }
            if let Some(l) = a.limits.as_ref().filter(|l| !l.is_empty()) {
                v.push(format!("--limits={l}"));
            }
            v
        }
        "deletePod" => vec![s("delete"), s("pod"), need(a.pod.as_deref().or(a.name.as_deref()), "pod")?],
        "deleteWorkload" => vec![s("delete"), s(wk), tgt()?],
        "cordon" => return Ok(vec![s("cordon"), need(a.node.as_deref(), "node")?]),
        "uncordon" => return Ok(vec![s("uncordon"), need(a.node.as_deref(), "node")?]),
        "drain" => return Ok(vec![s("drain"), need(a.node.as_deref(), "node")?, s("--ignore-daemonsets"), s("--delete-emptydir-data")]),
        "suspendCronJob" | "resumeCronJob" => {
            let p = json!({"spec": {"suspend": a.kind == "suspendCronJob"}}).to_string();
            let mut v = vec![s("patch"), s("cronjob"), tgt()?];
            v.extend(ns.iter().cloned());
            v.extend([s("--type=merge"), s("-p"), p]);
            return Ok(v);
        }
        "triggerCronJob" => {
            let t = tgt()?;
            let job = a.pod.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| format!("{t}-manual-{}", chrono::Utc::now().format("%H%M%S")));
            vec![s("create"), s("job"), job, format!("--from=cronjob/{t}")]
        }
        "createNamespace" => return Ok(vec![s("create"), s("namespace"), tgt()?]),
        // NamespacesPanel's New dialog: the name comes from the sheet's field.
        "ui:newNamespace" => {
            let name = tgt()?;
            if !crate::list_parity::valid_namespace_name(&name) {
                return Err("Names use lowercase letters, digits, and hyphens (DNS-1123).".into());
            }
            return Ok(vec![s("create"), s("namespace"), name]);
        }
        // StoragePanel's ExpandDialog: a bigger size in whole GiB.
        "ui:expandClaim" => {
            let gib = a.replicas.filter(|g| *g > 0).ok_or("enter a size in whole GiB")?;
            let current = a.current_bytes.unwrap_or(0);
            if gib.saturating_mul(1 << 30) <= current {
                return Err(format!("It must be bigger than {}; claims can't shrink", crate::list_parity::fmt_bytes(current as f64)));
            }
            let patch = json!({"spec": {"resources": {"requests": {"storage": format!("{gib}Gi")}}}}).to_string();
            let ns = a.namespace.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| "default".into());
            return Ok(vec![s("patch"), s("pvc"), tgt()?, s("-n"), ns, s("--type"), s("merge"), s("-p"), patch]);
        }
        "deleteNamespace" => return Ok(vec![s("delete"), s("namespace"), tgt()?]),
        "deleteResource" => {
            let rk = a.resource_kind.as_deref().unwrap_or("").to_lowercase();
            if rk.is_empty() {
                return Err("missing resourceKind".into());
            }
            let name = tgt()?;
            if ["pv", "persistentvolume", "clusterrole", "clusterrolebinding"].contains(&rk.as_str()) {
                return Ok(vec![s("delete"), s(if rk == "persistentvolume" { "pv" } else { &rk }), name]);
            }
            let k = match rk.as_str() {
                "svc" => "service",
                "ing" => "ingress",
                "cm" => "configmap",
                "persistentvolumeclaim" => "pvc",
                "order" => "orders.acme.cert-manager.io",
                "challenge" => "challenges.acme.cert-manager.io",
                "certificaterequest" => "certificaterequests.cert-manager.io",
                "certificate" => "certificates.cert-manager.io",
                other => other,
            };
            vec![s("delete"), s(k), name]
        }
        "linkCatalogApp" => {
            let mut v = vec![s("annotate"), format!("{wk}/{}", tgt()?), format!("rigel.dev/catalog-app={}", a.app_id.as_deref().unwrap_or(""))];
            if let Some(c) = a.container.as_ref().filter(|c| !c.is_empty()) {
                v.push(format!("rigel.dev/catalog-container={c}"));
            }
            v.extend(ns.iter().cloned());
            v.push(s("--overwrite"));
            return Ok(v);
        }
        "unlinkCatalogApp" => vec![s("annotate"), format!("{wk}/{}", tgt()?), s("rigel.dev/catalog-app-"), s("rigel.dev/catalog-container-")],
        "linkSourceRepo" => {
            let mut v = vec![
                s("annotate"),
                format!("{wk}/{}", tgt()?),
                format!("rigel.dev/source-repo={}", a.source.as_deref().unwrap_or("")),
                format!("rigel.dev/source-path={}", a.file_path.as_deref().unwrap_or(".")),
            ];
            v.extend(ns.iter().cloned());
            v.push(s("--overwrite"));
            return Ok(v);
        }
        "unlinkSourceRepo" => vec![s("annotate"), format!("{wk}/{}", tgt()?), s("rigel.dev/source-repo-"), s("rigel.dev/source-path-")],
        "setImagePullSecrets" => {
            let list: Vec<Value> = a.image_pull_secrets.iter().flatten().map(|n| json!({"name": n})).collect();
            let p = json!({"spec": {"template": {"spec": {"imagePullSecrets": list}}}}).to_string();
            let mut v = vec![s("patch"), format!("{wk}/{}", tgt()?)];
            v.extend(ns.iter().cloned());
            v.extend([s("--type=merge"), s("-p"), p]);
            return Ok(v);
        }
        "setEnvRef" => {
            let c = need(a.container.as_deref(), "container")?;
            let env: Vec<Value> = a
                .env_refs
                .iter()
                .flatten()
                .map(|r| {
                    let r2 = json!({"name": r.resource_name, "key": r.key});
                    let vf = if r.source == "configMap" { json!({"configMapKeyRef": r2}) } else { json!({"secretKeyRef": r2}) };
                    json!({"name": r.name, "valueFrom": vf})
                })
                .collect();
            let p = json!({"spec": {"template": {"spec": {"containers": [{"name": c, "env": env}]}}}}).to_string();
            let mut v = vec![s("patch"), format!("{wk}/{}", tgt()?)];
            v.extend(ns.iter().cloned());
            v.extend([s("--type=strategic"), s("-p"), p]);
            return Ok(v);
        }
        "annotate" | "label" => {
            let pairs = if a.kind == "annotate" { &a.annotations } else { &a.labels };
            let kv: Vec<String> = pairs
                .iter()
                .flatten()
                .map(|(k, v)| match v {
                    Some(v) => format!("{k}={v}"),
                    None => format!("{k}-"),
                })
                .collect();
            if kv.is_empty() {
                return Err(format!("{} needs at least one key", a.kind));
            }
            let mut v = vec![a.kind.clone(), format!("{wk}/{}", tgt()?)];
            v.extend(ns.iter().cloned());
            v.push(s("--overwrite"));
            v.extend(kv);
            return Ok(v);
        }
        "command" => {
            let args: Vec<String> = a.args.iter().flatten().filter(|s| !s.is_empty()).cloned().collect();
            if args.is_empty() {
                return Err("empty command".into());
            }
            if args[0] == "kubectl" {
                return Err("args must not include the kubectl binary".into());
            }
            if let Some(f) = args.iter().find(|x| FORBIDDEN_FLAGS.iter().any(|f| *x == f || x.starts_with(&format!("{f}=")))) {
                return Err(format!("{f} would aim the command at a different cluster or identity"));
            }
            return Ok(args);
        }
        "applyManifest" => {
            need(a.manifest.as_deref(), "manifest")?;
            vec![s("apply"), s("-f"), s("-")]
        }
        // Page-only (Right-sizing's Remove dialog): delete what a manifest declares.
        "ui:deleteManifest" => {
            need(a.manifest.as_deref(), "manifest")?;
            vec![s("delete"), s("-f"), s("-"), s("--ignore-not-found")]
        }
        // Page-only (the pod file browser): copy a local file into a container.
        "ui:podUpload" => {
            let ns = a.namespace.as_deref().filter(|n| !n.is_empty()).unwrap_or("default");
            let (pod, container) = (need(a.pod.as_deref(), "pod")?, need(a.container.as_deref(), "container")?);
            let (local, remote) = (need(a.source.as_deref(), "source")?, need(a.file_path.as_deref(), "filePath")?);
            return crate::pod_files::upload_args(ns, &pod, &container, a.via.as_deref(), &local, &remote);
        }
        // Page-only (the pod file browser): a busybox container sharing the target's processes.
        "ui:podDebugFiles" => {
            let ns = a.namespace.as_deref().filter(|n| !n.is_empty()).unwrap_or("default");
            return crate::pod_files::debug_args(ns, &need(a.pod.as_deref(), "pod")?, &need(a.container.as_deref(), "container")?, &need(a.name.as_deref(), "name")?);
        }
        // Page-only (Overview's Undo): delete one recorded resource, if it's still there.
        "ui:deleteIfPresent" => {
            let kind = need(a.resource_kind.as_deref(), "resourceKind")?;
            let name = tgt()?;
            if kind.starts_with('-') || name.starts_with('-') {
                return Err("invalid resource".into());
            }
            let mut v = vec![s("delete"), kind, name];
            v.extend(ns);
            v.push(s("--ignore-not-found"));
            return Ok(v);
        }
        "sshCommand" => {
            let host = need(a.host.as_deref().map(str::trim), "host")?;
            let command = need(a.command.as_deref().map(str::trim), "command")?;
            let sudo = a.sudo == Some(true);
            if command.starts_with('-') {
                return Err("sshCommand command can't start with -".into());
            }
            if sudo && (command == "sudo" || command.starts_with("sudo ") || command.starts_with("sudo\t")) {
                return Err("With \"sudo\": true, write the command without the sudo prefix; Rigel adds it.".into());
            }
            if !ssh::enabled_hosts().iter().any(|h| *h == host) {
                return Err(format!("{host} isn't enabled in Settings > AI agents > SSH hosts"));
            }
            return Ok(ssh::argv(&host, &command, sudo));
        }
        "debugContainer" | "ui:debugNode" => return crate::pod_shell::debug_args(a),
        "purge" => return Err("purge opens its own sheet".into()),
        "proposeRepoFix" | "adoptWorkload" => return Err("a repo fix opens its own sheet".into()),
        // A squash merge through the GitHub API; the token goes in on stdin.
        "mergePullRequest" => {
            let (path, body) = crate::repo_fix::merge_request(&need(a.pr_url.as_deref(), "prUrl")?)?;
            return Ok(crate::repo_fix::github_argv("PUT", &path, Some(&body))[1..].to_vec());
        }
        k => return Err(format!("unsupported action kind: {k}")),
    };
    v.extend(ns);
    Ok(v)
}

/// The full argv that runs, program first.
pub fn full_argv(a: &Action, context: &str) -> Result<Vec<String>, String> {
    let context = a.target_context.as_deref().unwrap_or(context);
    if is_cluster_write(&a.kind) {
        return a.steps.as_ref().and_then(|s| s.first()).filter(|s| !s.is_empty()).cloned().ok_or_else(|| "missing command".to_string());
    }
    match a.kind.as_str() {
        "ui:helmRollback" => {
            let rev = a.revision.ok_or("missing revision")?;
            return crate::helm::rollback_argv(a.target(), rev, a.namespace.as_deref().unwrap_or(""), context);
        }
        "ui:helmUninstall" => return crate::helm::uninstall_argv(a.target(), a.namespace.as_deref().unwrap_or(""), context),
        "ui:helmUpgrade" => {
            let (repo_url, chart, version) = a.helm_chart.as_ref().ok_or("missing chart")?;
            return crate::helm::upgrade_argv(a.target(), a.namespace.as_deref().unwrap_or(""), repo_url, chart, version, context);
        }
        _ => {}
    }
    let args = build_args(a)?;
    if a.kind == "sshCommand" {
        return Ok(args);
    }
    if a.kind == "mergePullRequest" {
        let mut v = vec!["curl".to_string()];
        v.extend(args);
        return Ok(v);
    }
    let mut v = vec![a.program().to_string()];
    let ctx = (a.program() == "kubectl" && !context.is_empty()).then(|| ["--context".to_string(), context.to_string()]);
    // kubectl refuses global flags before a plugin name ("flags cannot be placed
    // before plugin name"), so a plugin like `cnpg` gets --context after its args.
    let plugin = args.first().is_some_and(|w| is_kubectl_plugin(w));
    match ctx {
        Some(c) if plugin => {
            v.extend(args);
            v.extend(c);
        }
        Some(c) => {
            v.extend(c);
            v.extend(args);
        }
        None => v.extend(args),
    }
    Ok(v)
}

/// Whether `word` names a kubectl plugin (a `kubectl-<word>` binary on the search path).
fn is_kubectl_plugin(word: &str) -> bool {
    !word.starts_with('-') && crate::platform::find_in(search_path(), &format!("kubectl-{word}")).is_some()
}

/// Shell-style rendering for the sheet, so the command can be copied as is.
pub fn shell_quote(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            if !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,@%+".contains(c)) {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// PATH plus the platform's usual install dirs: an app started from Finder or a
/// desktop launcher gets a bare PATH, which misses Homebrew and kubectl plugins
/// (`kubectl-cnpg`).
pub fn search_path() -> Vec<PathBuf> {
    let mut dirs = crate::platform::path_dirs();
    dirs.extend(crate::platform::extra_bin_dirs());
    dirs
}

pub fn find_program(name: &str) -> PathBuf {
    crate::platform::find_in(search_path(), name).unwrap_or_else(|| name.into())
}

/// A command for `program` whose own PATH can find kubectl plugins too.
pub fn command(program: &str) -> Command {
    let mut cmd = Command::new(find_program(program));
    if let Ok(path) = std::env::join_paths(search_path()) {
        cmd.env("PATH", path);
    }
    cmd
}

pub struct RunResult {
    pub ok: bool,
    pub output: String,
}

/// Run an ssh sudo action: the remote `sudo -S` prompt is answered with the
/// password once, then stdin is closed. Markers are cut from the output.
/// Mirrors the SudoGate in apps/server/src/actionRunManager.ts.
pub fn execute_sudo(argv: &[String], password: &str) -> RunResult {
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};
    let mut cmd = command(&argv[0]);
    cmd.args(&argv[1..]).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return RunResult { ok: false, output: format!("could not start {}: {e}", argv[0]) },
    };
    let stdin = Arc::new(Mutex::new(child.stdin.take()));
    let secret = Arc::new(Mutex::new(Some(password.to_string())));
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let (stdin2, secret2) = (stdin.clone(), secret.clone());
    let out_thread = std::thread::spawn(move || {
        let mut text = String::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = out.read(&mut buf) {
            if n == 0 {
                break;
            }
            // Any stdout means sudo is past its prompt.
            stdin2.lock().unwrap().take();
            secret2.lock().unwrap().take();
            text.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        text
    });
    let mut errtext = String::new();
    let mut pending = String::new();
    let mut buf = [0u8; 8192];
    while let Ok(n) = err.read(&mut buf) {
        if n == 0 {
            break;
        }
        pending.push_str(&String::from_utf8_lossy(&buf[..n]));
        loop {
            let p = pending.find(ssh::SUDO_PROMPT_MARKER);
            let o = pending.find(ssh::SUDO_OK_MARKER);
            match (p, o) {
                (None, None) => break,
                (_, Some(o)) if p.is_none_or(|p| o < p) => {
                    pending.replace_range(o..o + ssh::SUDO_OK_MARKER.len(), "");
                    stdin.lock().unwrap().take();
                    secret.lock().unwrap().take();
                }
                (Some(p), _) => {
                    let start = if pending[..p].ends_with("[sudo: ") { p - "[sudo: ".len() } else { p };
                    let mut rest = pending[p + ssh::SUDO_PROMPT_MARKER.len()..].to_string();
                    if let Some(r) = rest.strip_prefix("] Password: ").or_else(|| rest.strip_prefix("] Password:")) {
                        rest = r.to_string();
                    }
                    pending = format!("{}{}", &pending[..start], rest);
                    let mut si = stdin.lock().unwrap();
                    if let (Some(pipe), Some(pw)) = (si.as_mut(), secret.lock().unwrap().take()) {
                        let _ = pipe.write_all(format!("{pw}\n").as_bytes());
                    }
                    si.take();
                }
                _ => break,
            }
        }
        // Keep a possible partial marker; flush whole lines.
        if let Some(nl) = pending.rfind('\n') {
            errtext.push_str(&pending[..=nl]);
            pending = pending[nl + 1..].to_string();
        }
    }
    errtext.push_str(&pending);
    stdin.lock().unwrap().take();
    let outtext = out_thread.join().unwrap_or_default();
    let status = child.wait();
    let mut text = outtext;
    if !errtext.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&errtext);
    }
    RunResult { ok: status.map(|s| s.success()).unwrap_or(false), output: text.trim_end().to_string() }
}

/// Blocking: call from a background task.
pub fn execute(argv: &[String], stdin: Option<&str>) -> RunResult {
    execute_lines(argv, stdin, |_| {})
}

/// `execute`, handing each output line (stdout and stderr) to `on_line` as it
/// arrives: what a progress toast streams (action.progress).
pub fn execute_lines(argv: &[String], stdin: Option<&str>, on_line: impl Fn(&str) + Send + Sync) -> RunResult {
    use std::io::{BufRead, BufReader, Write};
    let mut cmd = command(&argv[0]);
    cmd.args(&argv[1..]).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return RunResult { ok: false, output: format!("could not start {}: {e}", argv[0]) },
    };
    if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let _ = pipe.write_all(input.as_bytes());
    }
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let read = |r: Option<Box<dyn std::io::Read + Send>>| {
        let mut text = String::new();
        if let Some(r) = r {
            for line in BufReader::new(r).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line).trim_end_matches('\r').to_string();
                on_line(&line);
                text.push_str(&line);
                text.push('\n');
            }
        }
        text
    };
    let (text, err) = std::thread::scope(|s| {
        let o = s.spawn(|| read(out.map(|o| Box::new(o) as Box<dyn std::io::Read + Send>)));
        let e = read(err.map(|e| Box::new(e) as Box<dyn std::io::Read + Send>));
        (o.join().unwrap_or_default(), e)
    });
    match child.wait() {
        Ok(status) => {
            let mut text = text;
            if !err.trim().is_empty() {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&err);
            }
            RunResult { ok: status.success(), output: text.trim_end().to_string() }
        }
        Err(e) => RunResult { ok: false, output: e.to_string() },
    }
}

/// SSH hosts and argv, ported from apps/server/src/ssh.ts and sshPolicy.ts.
pub mod ssh {
    use std::path::{Path, PathBuf};

    pub const SUDO_PROMPT_MARKER: &str = "[rigel-sudo-prompt]";
    pub const SUDO_OK_MARKER: &str = "[rigel-sudo-ok]";
    pub const BATCH_ARGS: [&str; 7] = ["-T", "-o", "BatchMode=yes", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4"];

    fn q(s: &str) -> String {
        format!("'{}'", s.replace('\'', r"'\''"))
    }

    pub fn argv(host: &str, command: &str, sudo: bool) -> Vec<String> {
        let remote = if sudo {
            format!(
                "sh -c {}",
                q(&format!("sudo -S -p {} -v && printf %s {} >&2 && exec </dev/null && sudo -n -- sh -c {}", q(SUDO_PROMPT_MARKER), q(SUDO_OK_MARKER), q(command)))
            )
        } else {
            command.to_string()
        };
        let mut v = vec!["ssh".to_string()];
        v.extend(BATCH_ARGS.iter().map(|s| s.to_string()));
        v.extend(["--".into(), host.into(), remote]);
        v
    }

    /// `Host` aliases (no wildcards) and `Include`s from an ssh config.
    pub fn parse_config(text: &str) -> (Vec<String>, Vec<String>) {
        let (mut aliases, mut includes) = (Vec::new(), Vec::new());
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, rest) = match line.find(|c: char| c.is_whitespace() || c == '=') {
                Some(i) => (&line[..i], line[i..].trim_start_matches(|c: char| c.is_whitespace() || c == '=')),
                None => continue,
            };
            let mut values = Vec::new();
            let mut it = rest.chars().peekable();
            while it.peek().is_some() {
                while it.peek().is_some_and(|c| c.is_whitespace()) {
                    it.next();
                }
                let Some(&c) = it.peek() else { break };
                let mut v = String::new();
                if c == '"' {
                    it.next();
                    for c in it.by_ref() {
                        if c == '"' {
                            break;
                        }
                        v.push(c);
                    }
                } else {
                    while let Some(&c) = it.peek() {
                        if c.is_whitespace() {
                            break;
                        }
                        v.push(c);
                        it.next();
                    }
                    if v.starts_with('#') {
                        break;
                    }
                }
                values.push(v);
            }
            match key.to_lowercase().as_str() {
                "host" => aliases.extend(values.into_iter().filter(|v| !v.contains(['*', '?', '!']))),
                "include" => includes.extend(values),
                _ => {}
            }
        }
        (aliases, includes)
    }

    use crate::platform::home_dir as home;

    fn expand(inc: &str, ssh_dir: &Path) -> Vec<PathBuf> {
        let p = if let Some(r) = inc.strip_prefix("~/") { home().join(r) } else if Path::new(inc).is_absolute() { PathBuf::from(inc) } else { ssh_dir.join(inc) };
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if !name.contains('*') {
            return vec![p];
        }
        // Wildcards in the last component only (the common `config.d/*`).
        let (pre, post) = name.split_once('*').unwrap();
        let mut out: Vec<PathBuf> = std::fs::read_dir(p.parent().unwrap_or(Path::new(".")))
            .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|e| e.file_name().is_some_and(|n| { let n = n.to_string_lossy(); n.starts_with(pre) && n.ends_with(post) })).collect())
            .unwrap_or_default();
        out.sort();
        out
    }

    pub fn aliases() -> Vec<String> {
        let ssh_dir = home().join(".ssh");
        let mut out = Vec::new();
        let mut seen = Vec::new();
        fn visit(path: PathBuf, depth: usize, ssh_dir: &Path, seen: &mut Vec<PathBuf>, out: &mut Vec<String>) {
            if depth > 5 || seen.contains(&path) {
                return;
            }
            seen.push(path.clone());
            let Ok(text) = std::fs::read_to_string(&path) else { return };
            let (aliases, includes) = parse_config(&text);
            for a in aliases {
                if !out.contains(&a) {
                    out.push(a);
                }
            }
            for inc in includes {
                for p in expand(&inc, ssh_dir) {
                    visit(p, depth + 1, ssh_dir, seen, out);
                }
            }
        }
        visit(ssh_dir.join("config"), 0, &ssh_dir, &mut seen, &mut out);
        out
    }

    /// Where Electron keeps ssh-hosts.json: its userData dir, else ~/.rigel.
    pub fn enabled_file() -> Vec<PathBuf> {
        let mut v = Vec::new();
        if let Some(d) = std::env::var_os("RIGEL_USER_DATA_DIR") {
            v.push(PathBuf::from(d).join("ssh-hosts.json"));
        }
        v.push(crate::platform::electron_user_data_dir().join("ssh-hosts.json"));
        v.push(home().join(".rigel/ssh-hosts.json"));
        v
    }

    /// Hosts the user enabled in Settings that still exist in ~/.ssh/config.
    pub fn enabled_hosts() -> Vec<String> {
        let known = aliases();
        for f in enabled_file() {
            if let Ok(text) = std::fs::read_to_string(&f) {
                let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                return v["enabled"].as_array().into_iter().flatten().filter_map(|h| h.as_str()).filter(|h| known.iter().any(|k| k == h)).map(String::from).collect();
            }
        }
        Vec::new()
    }
}

/// A JSON Secret manifest with its values masked, for display only: the
/// sheet shows what will be applied without putting a token on screen.
pub fn shown_manifest(m: &str) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(m) else { return m.to_string() };
    if v["kind"] != "Secret" {
        return m.to_string();
    }
    for field in ["data", "stringData"] {
        if let Some(map) = v[field].as_object_mut() {
            for val in map.values_mut() {
                *val = Value::String("••••••••".into());
            }
        }
    }
    serde_json::to_string_pretty(&v).unwrap_or_else(|_| m.to_string())
}

/// Kinds that can't run in a batch: they have their own flows. Same set as
/// isBatchable in apps/web/src/panels/chat/chatLogic.ts.
/// adoptWorkload and mergePullRequest also run their own flows (a PR sheet,
/// a GitHub call with the token), so they stay out of a batch too.
pub fn is_batchable(a: &Action) -> bool {
    // A catalog update's Job re-run is page-built and reviewed in the batch.
    if a.kind == "applyManifest" && a.apply_source.as_deref() == Some(CATALOG_UPDATE) {
        return true;
    }
    !matches!(a.kind.as_str(), "purge" | "applyManifest" | "proposeRepoFix" | "adoptWorkload" | "mergePullRequest" | "debugContainer" | "ui:debugNode") && !(a.kind == "sshCommand" && a.sudo == Some(true))
}

/// `apply_source` of the Job a catalog update re-runs: it runs inside the
/// update's batch and isn't recorded in the apply ledger (nothing to undo).
pub const CATALOG_UPDATE: &str = "catalog-update";

// ── confirm sheet ──────────────────────────────────────────────────────────

pub enum RunState {
    Ready,
    Running,
    Done(RunResult),
}

pub struct Confirm {
    pub action: Action,
    pub context: String,
    pub demo: bool,
    pub replicas: Option<Entity<TextInput>>,
    /// sudo sshCommand only. Lives in the sheet, never logged or sent anywhere
    /// but the remote sudo prompt.
    pub password: Option<Entity<TextInput>>,
    pub state: RunState,
    /// The Copy button just copied the command.
    pub copied: bool,
    _subs: Vec<Subscription>,
}

impl Confirm {
    /// The action as it will run, with the sheet's own fields applied.
    fn resolved(&self, cx: &gpui::App) -> Action {
        let mut a = self.action.clone();
        if let Some(r) = &self.replicas {
            let text = r.read(cx).text().trim().to_string();
            if a.kind == "ui:newNamespace" {
                a.name = Some(text);
            } else {
                a.replicas = text.parse().ok();
            }
        }
        a
    }
    pub fn argv(&self, cx: &gpui::App) -> Result<Vec<String>, String> {
        full_argv(&self.resolved(cx), &self.context)
    }
}

/// Open the confirm sheet for `action`. This is the only way to run one.
pub fn open_confirm(app: &mut RigelApp, action: Action, window: &mut Window, cx: &mut Context<RigelApp>) {
    // Purge has its own typed-name sheet (PurgeSheet.tsx).
    if action.kind == "purge" {
        crate::purge::open(app, &action, window, cx);
        return;
    }
    // A repo fix (or an adoption) shows a git diff, then opens a PR (ConfirmSheet's fix flow).
    if action.kind == "proposeRepoFix" || action.kind == "adoptWorkload" {
        crate::repo_fix::open(app, action, window, cx);
        return;
    }
    let mut action = action;
    if crate::pod_shell::is_interactive(&action.kind) {
        if action.image.as_deref().is_none_or(|i| i.trim().is_empty()) {
            action.image = Some(crate::pod_shell::custom_image().unwrap_or_else(|| crate::pod_shell::DEFAULT_IMAGE.into()));
        }
        action.notice = Some(crate::pod_shell::debug_notice(&action.kind).into());
    }
    let mut subs = Vec::new();
    let replicas = matches!(action.kind.as_str(), "scale" | "ui:expandClaim" | "ui:newNamespace").then(|| {
        let input = cx.new(|cx| {
            let new_ns = action.kind == "ui:newNamespace";
            let mut i = TextInput::new(if new_ns { "namespace name" } else { "replicas" }, cx);
            i.set_text(&if new_ns { action.name.clone().unwrap_or_default() } else { action.replicas.map(|r| r.to_string()).unwrap_or_default() }, cx);
            i
        });
        subs.push(cx.subscribe_in(&input, window, |this: &mut RigelApp, _, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Submit => run(this, window, cx),
                InputEvent::Cancel => close(this, window, cx),
                _ => {}
            }
            cx.notify();
        }));
        window.focus(&input.focus_handle(cx), cx);
        input
    });
    let sudo = action.kind == "sshCommand" && action.sudo == Some(true);
    let password = sudo.then(|| {
        let input = cx.new(|cx| {
            let mut i = TextInput::new("sudo password", cx);
            i.set_masked(true);
            i
        });
        subs.push(cx.subscribe_in(&input, window, |this: &mut RigelApp, _, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Submit => run(this, window, cx),
                InputEvent::Cancel => close(this, window, cx),
                _ => {}
            }
            cx.notify();
        }));
        window.focus(&input.focus_handle(cx), cx);
        input
    });
    if replicas.is_none() && password.is_none() {
        window.focus(&app.focus_handle(), cx);
    }
    app.confirm = Some(Confirm {
        context: app.kube_context(),
        demo: app.is_demo(),
        action,
        replicas,
        password,
        state: RunState::Ready,
        copied: false,
        _subs: subs,
    });
    cx.notify();
}

pub fn close(app: &mut RigelApp, window: &mut Window, cx: &mut Context<RigelApp>) {
    if matches!(app.confirm.as_ref().map(|c| &c.state), Some(RunState::Running)) {
        return;
    }
    app.confirm = None;
    app.chat_action = None;
    window.focus(&app.focus_handle(), cx);
    cx.notify();
}

pub fn run(app: &mut RigelApp, window: &mut Window, cx: &mut Context<RigelApp>) {
    let Some(c) = app.confirm.as_mut() else { return };
    if !matches!(c.state, RunState::Ready) || c.demo {
        return;
    }
    let a = c.resolved(cx);
    let Ok(argv) = full_argv(&a, &c.context) else { return };
    // Connect / create: the wizard that opened the sheet runs it and shows
    // the progress (ConnectWizard's "Connecting…", CreateClusterBody's log).
    if is_cluster_write(&a.kind) {
        app.confirm = None;
        app.run_cluster_write(a, cx);
        cx.notify();
        return;
    }
    // The change timeline credits what this changes to Rigel ("Scaled to 3, from Rigel").
    let mut targets: Vec<String> = [&a.name, &a.deployment, &a.node].into_iter().flatten().cloned().collect();
    if let Some(m) = &a.manifest {
        targets.extend(crate::timeline::manifest_names(m));
    }
    let k = a.kind.to_lowercase();
    let deletes = ["delete", "purge", "uninstall"].iter().any(|w| k.contains(w));
    crate::timeline::note_rigel_write(&c.context, &a.title(), a.namespace.as_deref(), targets, deletes);
    // A debug container is interactive: it runs in a terminal session, not in the background.
    if crate::pod_shell::is_interactive(&a.kind) {
        app.confirm = None;
        if app.chat_action.is_some() {
            app.action_finished(&shell_quote(&argv), true, "Opened in the terminal drawer.", cx);
        }
        app.open_terminal_session(a.title(), argv, None, window, cx);
        return;
    }
    let argv_shown = argv.clone();
    let stdin = if matches!(a.kind.as_str(), "applyManifest" | "ui:deleteManifest") { a.manifest.clone() } else { None };
    let ledger = a.apply_source.clone().filter(|_| a.kind == "applyManifest").map(|src| (c.context.clone(), src));
    let password = c.password.as_ref().map(|p| p.read(cx).text().to_string());
    if let Some(p) = &c.password {
        p.update(cx, |i, cx| i.set_text("", cx));
    }
    let context = c.context.clone();
    let merge_url = a.pr_url.clone().filter(|_| a.kind == "mergePullRequest");
    // A chained follow-up (`then`) is offered by the sheet once this succeeds,
    // so that run stays in the sheet. Everything else runs in the background
    // with a progress toast, as runActionInBackground does: the sheet closes now.
    let in_sheet = a.then.is_some();
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<String>();
    let task = cx.background_spawn(async move {
        if let Some(url) = merge_url {
            return match crate::repo_fix::merge(&context, &url) {
                Ok(m) => RunResult { ok: true, output: m },
                Err(e) => RunResult { ok: false, output: e },
            };
        }
        let r = match password {
            Some(pw) => {
                let r = execute_sudo(&argv, &pw);
                for l in r.output.lines() {
                    let _ = tx.unbounded_send(l.to_string());
                }
                r
            }
            None => execute_lines(&argv, stdin.as_deref(), |l| {
                let _ = tx.unbounded_send(l.to_string());
            }),
        };
        if let (true, Some((ctx, src)), Some(m)) = (r.ok, &ledger, &stdin) {
            crate::ledger::record(ctx, src, m, &r.output);
        }
        r
    });
    let toast = if in_sheet {
        c.state = RunState::Running;
        None
    } else {
        // Electron's REST kinds get the plain loading toast; the rest stream.
        let streamed = !matches!(a.kind.as_str(), "applyManifest" | "mergePullRequest");
        let label = a.title();
        let id = app.toasts.update(cx, |t, cx| t.start(label, streamed, cx));
        app.confirm = None;
        Some((id, streamed, app.chat_action.take()))
    };
    if let Some((id, true, _)) = toast {
        let toasts = app.toasts.clone();
        cx.spawn(async move |_, cx| {
            use futures::StreamExt;
            while let Some(l) = rx.next().await {
                toasts.update(cx, |t, cx| t.line(id, l, cx));
            }
        })
        .detach();
    }
    cx.spawn(async move |this, cx| {
        let res = task.await;
        let _ = this.update(cx, |app, cx| {
            match toast {
                Some((id, streamed, chat_label)) => {
                    // This run's chat label, not whatever sheet is open now.
                    let open = std::mem::replace(&mut app.chat_action, chat_label);
                    app.action_finished(&shell_quote(&argv_shown), res.ok, &res.output, cx);
                    app.chat_action = open;
                    // A streamed run's output is in the toast already; the plain toast describes it.
                    let error = (!res.ok).then(|| if streamed { "Command failed".to_string() } else { crate::action_toast::trim_err(&res.output) });
                    app.toasts.update(cx, |t, cx| t.finish(id, error, cx));
                }
                None => {
                    app.action_finished(&shell_quote(&argv_shown), res.ok, &res.output, cx);
                    if let Some(c) = app.confirm.as_mut() {
                        c.state = RunState::Done(res);
                    }
                }
            }
            app.recent.update(cx, |r, cx| r.mark_stale(cx));
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

pub fn render_sheet(c: &Confirm, cx: &mut Context<RigelApp>) -> AnyElement {
    let argv = c.argv(cx);
    let destructive = c.action.destructive();
    let tone = if destructive {
        t::bad()
    } else if c.password.is_some() {
        t::sudo()
    } else {
        t::accent()
    };
    let cluster_write = is_cluster_write(&c.action.kind);
    let kubeconfig = crate::clusters::kubeconfig_path();
    let cmd_text: SharedString = match &argv {
        Ok(_) if cluster_write => c.action.steps.iter().flatten().map(|s| crate::cloud_connect::show_step(&kubeconfig, s)).collect::<Vec<_>>().join("\n").into(),
        Ok(v) => shell_quote(v).into(),
        Err(e) => format!("Can't run this: {e}").into(),
    };
    let running = matches!(c.state, RunState::Running);
    let done = matches!(c.state, RunState::Done(_));
    let can_run = argv.is_ok() && !c.demo && matches!(c.state, RunState::Ready);

    let is_apply = c.action.kind == "applyManifest";
    let interactive = crate::pod_shell::is_interactive(&c.action.kind);
    let ssh_host = c.action.host.clone().filter(|_| c.action.kind == "sshCommand");
    let sudo = c.password.is_some();
    let (risk, neutral) = if cluster_write {
        ("KUBECONFIG", false)
    } else if destructive {
        ("DESTRUCTIVE", false)
    } else if is_apply {
        ("APPLY", false)
    } else if sudo {
        ("NEEDS SUDO", false)
    } else if ssh_host.is_some() {
        ("REMOTE", true)
    } else if interactive {
        ("CHANGES POD", false)
    } else {
        ("SAFE", false)
    };
    let header_icon = if cluster_write {
        if c.action.kind == "ui:clusterCreate" { "boxes" } else { "cloud" }
    } else if is_apply {
        "layers"
    } else if destructive {
        "triangle-alert"
    } else if sudo {
        "lock"
    } else if interactive {
        "bug"
    } else {
        "terminal"
    };
    let title: String = match &ssh_host {
        Some(h) if !is_apply => format!("Run on {h}"),
        _ => c.action.title(),
    };
    let is_merge = c.action.kind == "mergePullRequest";
    let description = if cluster_write {
        let n = c.action.steps.as_ref().map_or(0, Vec::len);
        format!(
            "{} that will run on this machine. {} the cluster to your kubeconfig, which is backed up to {} first.",
            if n > 1 { "These are the exact commands" } else { "This is the exact command" },
            if c.action.kind == "ui:clusterCreate" { "It creates the cluster in Docker and adds" } else if n > 1 { "They add" } else { "It adds" },
            crate::clusters::backup_path(&kubeconfig, "<timestamp>").display()
        )
    } else if is_merge {
        "This is the exact request that will squash-merge the pull request on GitHub. Your GitHub token goes in on stdin.".to_string()
    } else if is_apply {
        "Review the resources below, then apply them to the cluster.".to_string()
    } else if let Some(h) = &ssh_host {
        format!("This is the exact command that will run on {h}.")
    } else {
        "This is the exact command that will run against your cluster.".to_string()
    };
    let runs_on: Option<(String, bool)> = match &ssh_host {
        None if cluster_write => Some(("This machine".into(), false)),
        None if is_merge => Some(("GitHub".into(), false)),
        None => Some((if c.context.is_empty() { "current context".into() } else { c.context.clone() }, false)),
        Some(h) if sudo => Some((h.clone(), true)),
        Some(_) => None,
    };

    let mut body = div().flex().flex_col().gap(px(14.)).px(px(20.)).pt(px(16.)).pb(px(18.)).child(sans(12.).text_color(t::fg2()).child(description));
    if c.action.apply_source.is_some() && is_apply {
        body = body.child(sans(12.).line_height(px(17.)).text_color(t::fg3()).child(format!(
            "Rigel also records what this creates in a ConfigMap labelled {}={} (kubectl apply -f -), so Overview can undo it for 14 days.",
            crate::ledger::LABEL_KEY,
            crate::ledger::LABEL_VALUE
        )));
    }
    if let Some(n) = c.action.notice.as_ref() {
        body = body.child(
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.4))
                .bg(t::warn().alpha(0.1))
                .border_1()
                .border_color(t::warn().alpha(0.4))
                .child(sans(12.).flex_1().min_w(px(0.)).line_height(px(18.)).text_color(t::warn()).child(n.clone())),
        );
    }
    if let Some((target, mono_font)) = runs_on {
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(sans(11.).text_color(t::fg3()).child("Runs on"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(8.4))
                        .bg(crate::theme::deep())
                        .border_1()
                        .border_color(gpui::rgb(0x26272b))
                        .when(!mono_font, |d| d.child(icon("server", 12., t::fg2())))
                        .child(if mono_font { mono(12.).text_color(t::fg()).child(target) } else { sans(12.).font_weight(FontWeight::MEDIUM).text_color(t::fg()).child(target) }),
                ),
        );
    }

    if let Some(r) = &c.replicas {
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(sans(12.).text_color(t::fg2()).w(px(70.)).child(match c.action.kind.as_str() {
                    "ui:expandClaim" => "New size",
                    "ui:newNamespace" => "Name",
                    _ => "Replicas",
                }))
                .child(
                    div()
                        .w(px(if c.action.kind == "ui:newNamespace" { 240. } else { 100. }))
                        .h(px(30.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(px(4.8))
                        .bg(t::sunken())
                        .border_1()
                        .border_color(t::border_strong())
                        .font_family(t::MONO)
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .child(r.clone()),
                )
                .when(c.action.kind == "ui:expandClaim", |d| d.child(sans(12.).text_color(t::fg2()).child("GiB"))),
        );
    }

    if interactive {
        body = body.child(image_picker(c, cx));
    }

    if let (Some(pw), Some(h)) = (&c.password, c.action.host.as_ref()) {
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(sans(12.).font_weight(FontWeight::MEDIUM).child(format!("Sudo password for {h}")))
                .child(
                    div()
                        .h(px(32.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .bg(t::sunken())
                        .border_1()
                        .border_color(t::sudo())
                        .font_family(t::MONO)
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .child(pw.clone()),
                )
                .child(sans(11.).text_color(t::fg3()).child("Leave empty if sudo doesn't ask for a password on this host.")),
        );
    }
    body = body.child(match &argv {
        Err(_) => div().px(px(12.)).py(px(10.)).rounded(px(8.4)).bg(t::bad().alpha(0.1)).child(sans(12.).text_color(t::bad()).child(cmd_text)).into_any_element(),
        Ok(_) => {
            let copied = c.copied;
            let copy_text = cmd_text.to_string();
            div()
                .relative()
                .rounded(px(10.8))
                .bg(crate::theme::deep())
                .border_1()
                .border_color(gpui::rgb(0x26272b))
                .child(
                    div()
                        .id("confirm-cmd")
                        .flex()
                        .gap(px(8.))
                        .px(px(16.))
                        .py(px(14.))
                        .pr(px(76.))
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .child(mono(13.).text_color(tone).child("$"))
                        .child(mono(13.).flex_1().min_w(px(0.)).text_color(t::fg()).child(cmd_text)),
                )
                .child(
                    div()
                        .id("confirm-copy")
                        .absolute()
                        .top(px(8.))
                        .right(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|d| d.bg(t::white_a(0x0d)))
                        .child(icon(if copied { "check" } else { "copy" }, 12., if copied { gpui::rgb(0x28c840) } else { t::fg3() }))
                        .child(sans(11.).font_weight(FontWeight::MEDIUM).text_color(t::fg3()).child(if copied { "Copied" } else { "Copy" }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.clone()));
                            if let Some(c) = this.confirm.as_mut() {
                                c.copied = true;
                            }
                            cx.notify();
                            cx.spawn(async move |this, cx| {
                                cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                                let _ = this.update(cx, |app, cx| {
                                    if let Some(c) = app.confirm.as_mut() {
                                        c.copied = false;
                                    }
                                    cx.notify();
                                });
                            })
                            .detach();
                        })),
                )
                .into_any_element()
        }
    });

    if let Some(m) = c.action.manifest_preview.as_ref().or(c.action.manifest.as_ref()).filter(|_| matches!(c.action.kind.as_str(), "applyManifest" | "ui:deleteManifest")) {
        body = body.child(sans(11.).text_color(t::fg3()).child("With this manifest on stdin:")).child(
            div()
                .id("confirm-manifest")
                .p(px(12.))
                .rounded(px(6.))
                .bg(t::sunken())
                .border_1()
                .border_color(t::border())
                .max_h(px(220.))
                .overflow_y_scroll()
                .child(mono(11.).text_color(t::fg2()).child(shown_manifest(m))),
        );
    }

    if c.demo {
        body = body.child(sans(12.).text_color(t::warn()).child("Demo mode: there is no cluster, so nothing will run."));
    }
    if let RunState::Done(r) = &c.state {
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(if r.ok { "circle-check" } else { "circle-alert" }, 14., if r.ok { t::ok() } else { t::bad() }))
                .child(sans(12.).font_weight(FontWeight::SEMIBOLD).text_color(if r.ok { t::ok() } else { t::bad() }).child(if r.ok { "Done" } else { "Failed" })),
        );
        if !r.output.is_empty() {
            body = body.child(
                div()
                    .id("confirm-out")
                    .p(px(12.))
                    .rounded(px(6.))
                    .bg(t::sunken())
                    .border_1()
                    .border_color(t::border())
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .child(mono(11.).text_color(t::fg2()).child(r.output.clone())),
            );
        }
    }

    let run_btn = div()
        .id("confirm-run")
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(14.))
        .rounded(px(4.8))
        .bg(if can_run { tone } else { t::white_a(0x0d) })
        .text_color(if can_run { t::inverse() } else { t::fg3() })
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.8))
        .when(can_run, |d| d.cursor_pointer())
        .child(icon(if is_apply { "layers" } else if sudo { "lock" } else { "play" }, 13., if can_run { t::inverse() } else { t::fg3() }))
        .child(if running {
            if is_apply { "Applying…" } else { "Running…" }
        } else if cluster_write {
            if c.action.kind == "ui:clusterCreate" { "Create cluster" } else { "Connect" }
        } else if is_apply {
            "Apply"
        } else if sudo {
            "Run as root"
        } else if interactive {
            "Open session"
        } else {
            "Execute"
        })
        .on_click(cx.listener(|this, _, window, cx| run(this, window, cx)));

    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(18.))
        .py(px(12.))
        .border_t_1()
        .border_color(t::border())
        .child(ui::kbd("esc"))
        .child(sans(11.).text_color(t::fg3()).child(if done { "close" } else { "cancel" }))
        .child(div().flex_1())
        .child(ui::button("confirm-cancel", None, if done { "Close" } else { "Cancel" }).on_click(cx.listener(|this, _, window, cx| close(this, window, cx))))
        .when(!done, |d| d.child(run_btn))
        .when_some(c.action.then.clone().filter(|_| matches!(&c.state, RunState::Done(r) if r.ok)), |d, next| {
            let label = next.title();
            d.child(ui::button("confirm-then", Some("play"), label).on_click(cx.listener(move |this, _, window, cx| {
                this.confirm = None;
                open_confirm(this, (*next).clone(), window, cx);
            })))
        });

    div()
        .id("confirm-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .bg(crate::theme::black_a(0x99))
        .flex()
        .justify_center()
        .items_start()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                close(this, window, cx);
                // A wizard dialog under the sheet must not take this click as its own scrim's.
                cx.stop_propagation();
            }),
        )
        .child(
            div()
                .id("confirm")
                .mt(px(120.))
                .w(px(620.))
                .rounded(px(10.8))
                .bg(t::elevated())
                .border_1()
                .border_color(tone.alpha(0.25))
                .shadow(crate::theme::popover_shadow())
                .flex()
                .flex_col()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(sheet_header(header_icon, title, risk, neutral, tone))
                .child(body)
                .child(footer),
        )
        .into_any_element()
}

/// The debug sheet's image choice: busybox, netshoot, or the custom image saved in Settings.
fn image_picker(c: &Confirm, cx: &mut Context<RigelApp>) -> AnyElement {
    let current = c.action.image.clone().unwrap_or_default();
    let mut options: Vec<(String, String)> = crate::pod_shell::IMAGES.iter().map(|(l, i)| (l.to_string(), i.to_string())).collect();
    if let Some(custom) = crate::pod_shell::custom_image().filter(|ci| !options.iter().any(|(_, i)| i == ci)) {
        options.push((custom.clone(), custom));
    }
    if !current.is_empty() && !options.iter().any(|(_, i)| *i == current) {
        options.push((current.clone(), current.clone()));
    }
    let mut row = div().flex().flex_wrap().items_center().gap(px(6.));
    for (i, (label, image)) in options.into_iter().enumerate() {
        let on = image == current;
        row = row.child(
            div()
                .id(("debug-image", i))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .cursor_pointer()
                .when(on, |d| d.bg(t::accent().alpha(0.14)).border_color(t::accent().alpha(0.5)).text_color(t::fg()))
                .when(!on, |d| d.bg(t::sunken()).border_color(t::border()).text_color(t::fg2()))
                .child(mono(12.).child(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(c) = this.confirm.as_mut() {
                        c.action.image = Some(image.clone());
                    }
                    cx.notify();
                })),
        );
    }
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(sans(12.).text_color(t::fg2()).w(px(70.)).flex_none().child("Image"))
        .child(row)
        .child(div().flex_1())
        .child(sans(11.).text_color(t::fg3()).flex_none().child("Custom: Settings › App defaults"))
        .into_any_element()
}

/// Icon chip, title and risk pill over an accent-tinted wash, like ConfirmSheet.
pub fn sheet_header(icon_name: &'static str, title: String, risk: &'static str, neutral: bool, tone: gpui::Rgba) -> gpui::Div {
    div()
        .flex()
        .items_start()
        .gap(px(14.))
        .px(px(20.))
        .pt(px(20.))
        .pb(px(16.))
        .bg(gpui::linear_gradient(180., gpui::linear_color_stop(tone.alpha(0.1), 0.), gpui::linear_color_stop(tone.alpha(0.), 1.)))
        .border_b_1()
        .border_color(tone.alpha(0.14))
        .child(
            div()
                .mt(px(2.))
                .size(px(36.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.4))
                .bg(tone.alpha(0.13))
                .border_1()
                .border_color(tone.alpha(0.27))
                .child(icon(icon_name, 18., tone)),
        )
        .child(sans(16.).mt(px(8.)).font_weight(FontWeight::SEMIBOLD).flex_1().min_w_0().line_clamp(2).child(title))
        .child(
            div()
                .mt(px(8.))
                .flex_none()
                .px(px(8.))
                .py(px(2.))
                .rounded_full()
                .border_1()
                .when(neutral, |d| d.bg(t::white_a(0x0d)).border_color(t::border()).text_color(t::fg3()))
                .when(!neutral, |d| d.bg(tone.alpha(0.12)).border_color(tone.alpha(0.24)).text_color(tone))
                .child(sans(10.).font_weight(FontWeight::SEMIBOLD).child(risk)),
        )
}

// ── batch confirm ──────────────────────────────────────────────────────────

/// What a batch ran: (exact shell-quoted command, ok, output), in order.
pub type BatchRan = Vec<(String, bool, String)>;
type BatchDone = Box<dyn FnOnce(&mut RigelApp, BatchRan, Vec<String>, &mut Context<RigelApp>)>;

pub enum BatchState {
    Ready,
    Running(usize),
    Done,
}

/// Runs several chat actions after one review, like BatchConfirmSheet.tsx:
/// each command is shown, they run in order and stop at the first failure.
pub struct BatchConfirm {
    pub actions: Vec<Action>,
    pub argvs: Vec<Result<Vec<String>, String>>,
    /// Labels of the actions that can't be batched (they need their own sheet).
    pub skipped: Vec<String>,
    pub ran: BatchRan,
    pub demo: bool,
    pub state: BatchState,
    on_done: Option<BatchDone>,
}

/// Open the batch sheet. Non-batchable kinds (purge, applyManifest,
/// proposeRepoFix, sudo ssh) are left out and reported back as skipped.
/// `on_done` runs once the batch has finished (or stopped at a failure).
pub fn open_batch_confirm(
    app: &mut RigelApp,
    actions: Vec<Action>,
    window: &mut Window,
    cx: &mut Context<RigelApp>,
    on_done: impl FnOnce(&mut RigelApp, BatchRan, Vec<String>, &mut Context<RigelApp>) + 'static,
) {
    let context = app.kube_context();
    let (batch, skip): (Vec<Action>, Vec<Action>) = actions.into_iter().partition(is_batchable);
    let argvs = batch.iter().map(|a| full_argv(a, &context)).collect();
    app.batch = Some(BatchConfirm {
        actions: batch,
        argvs,
        skipped: skip
            .iter()
            .map(|a| match (a.kind.as_str(), a.name.as_deref()) {
                ("proposeRepoFix", Some(n)) => format!("{n}: managed from a git repo, so its change goes through a pull request. Open its row to propose it."),
                _ => a.title(),
            })
            .collect(),
        ran: Vec::new(),
        demo: app.is_demo(),
        state: BatchState::Ready,
        on_done: Some(Box::new(on_done)),
    });
    window.focus(&app.focus_handle(), cx);
    cx.notify();
}

pub fn close_batch(app: &mut RigelApp, window: &mut Window, cx: &mut Context<RigelApp>) {
    if matches!(app.batch.as_ref().map(|b| &b.state), Some(BatchState::Running(_))) {
        return;
    }
    app.batch = None;
    window.focus(&app.focus_handle(), cx);
    cx.notify();
}

pub fn run_batch(app: &mut RigelApp, cx: &mut Context<RigelApp>) {
    let Some(b) = app.batch.as_mut() else { return };
    if !matches!(b.state, BatchState::Ready) || b.demo || b.actions.is_empty() || b.argvs.iter().any(Result::is_err) {
        return;
    }
    let jobs: Vec<(Vec<String>, Option<String>)> =
        b.argvs.iter().zip(&b.actions).map(|(argv, a)| (argv.clone().unwrap(), a.manifest.clone().filter(|_| a.kind == "applyManifest"))).collect();
    b.state = BatchState::Running(0);
    cx.spawn(async move |this, cx| {
        for (i, (argv, stdin)) in jobs.into_iter().enumerate() {
            let shown = shell_quote(&argv);
            let res = cx.background_spawn(async move { execute(&argv, stdin.as_deref()) }).await;
            let ok = res.ok;
            let alive = this.update(cx, |app, cx| {
                if let Some(b) = app.batch.as_mut() {
                    b.ran.push((shown, res.ok, res.output));
                    b.state = BatchState::Running(i + 1);
                }
                cx.notify();
            });
            if alive.is_err() || !ok {
                break;
            }
        }
        let _ = this.update(cx, |app, cx| {
            let Some(b) = app.batch.as_mut() else { return };
            b.state = BatchState::Done;
            let (ran, skipped, done) = (b.ran.clone(), b.skipped.clone(), b.on_done.take());
            if let Some(f) = done {
                f(app, ran, skipped, cx);
            }
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

pub fn render_batch(b: &BatchConfirm, cx: &mut Context<RigelApp>) -> AnyElement {
    let destructive = b.actions.iter().any(Action::destructive);
    let tone = if destructive { t::bad() } else { t::accent() };
    let n = b.actions.len();
    let running = matches!(b.state, BatchState::Running(_));
    let done = matches!(b.state, BatchState::Done);
    let failed = b.ran.iter().any(|r| !r.1);
    let can_run = n > 0 && !b.demo && matches!(b.state, BatchState::Ready) && b.argvs.iter().all(Result::is_ok);
    let mut list = div().id("batch-list").flex().flex_col().gap(px(8.)).max_h(px(360.)).overflow_y_scroll();
    for (i, (a, argv)) in b.actions.iter().zip(&b.argvs).enumerate() {
        let result = b.ran.get(i);
        let status: Option<(Rgba, &str)> = match result {
            Some((_, true, _)) => Some((t::ok(), "done")),
            Some((_, false, _)) => Some((t::bad(), "failed")),
            None if matches!(b.state, BatchState::Running(j) if j == i) => Some((t::accent(), "running")),
            None if failed => Some((t::fg3(), "not run")),
            None => None,
        };
        list = list.child(
            div()
                .flex()
                .flex_col()
                // Without this the cards shrink to nothing once the list scrolls.
                .flex_none()
                .rounded(px(8.4))
                .border_1()
                .border_color(t::border())
                .bg(t::sunken())
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(6.))
                        .border_b_1()
                        .border_color(t::border())
                        .child(icon("terminal", 12., t::fg3()))
                        .child(sans(12.).font_weight(FontWeight::SEMIBOLD).flex_1().truncate().child(a.title()))
                        .when(a.destructive(), |d| d.child(sans(10.).font_weight(FontWeight::SEMIBOLD).text_color(t::bad()).child("DESTRUCTIVE")))
                        .children(status.map(|(c, s)| sans(11.).font_weight(FontWeight::SEMIBOLD).text_color(c).child(s))),
                )
                .child(match argv {
                    Ok(v) => mono(12.).px(px(12.)).py(px(8.)).child(format!("$ {}", shell_quote(v))),
                    Err(e) => sans(12.).px(px(12.)).py(px(8.)).text_color(t::bad()).child(e.clone()),
                })
                .children(
                    result
                        .filter(|r| !r.2.is_empty())
                        .map(|r| mono(11.).px(px(12.)).pb(px(8.)).text_color(if r.1 { t::fg2() } else { t::bad() }).child(r.2.clone())),
                ),
        );
    }
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(18.))
        .child(sans(15.).font_weight(FontWeight::BOLD).child(format!("Run {n} action{}", if n == 1 { "" } else { "s" })))
        .child(sans(12.).text_color(t::fg2()).child("Review each command before it runs. They run in order and stop at the first failure. This cannot be undone."))
        .child(list);
    // One action's notice names its own workload; with several, say it once for all.
    let notices: Vec<&String> = b.actions.iter().filter_map(|a| a.notice.as_ref()).collect();
    let workloads: std::collections::HashSet<String> = b.actions.iter().map(|a| a.target().to_string()).collect();
    let notice = match notices.first() {
        Some(_) if workloads.len() > 1 && b.actions.iter().all(|a| a.kind == "setResources") => {
            Some(format!("Pods in all {} workloads restart with the new settings, one workload at a time.", workloads.len()))
        }
        Some(first) if notices.iter().all(|n| n == first) => Some((*first).clone()),
        Some(_) => Some("Some of these restart pods. Each command above says what it changes.".to_string()),
        None => None,
    };
    if let Some(n) = notice.as_ref() {
        body = body.child(
            div()
                .id("batch-notice")
                .max_h(px(220.))
                .overflow_y_scroll()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.4))
                .bg(t::warn().alpha(0.1))
                .border_1()
                .border_color(t::warn().alpha(0.4))
                .child(sans(12.).line_height(px(18.)).text_color(t::warn()).child(n.clone())),
        );
    }
    if !b.skipped.is_empty() {
        let n = b.skipped.len();
        let mut left = div().flex().flex_col().gap(px(2.)).child(sans(12.).text_color(t::fg2()).child(if n == 1 {
            "Left out of this batch, because it needs its own review. Run it from its own row:".to_string()
        } else {
            format!("{n} left out of this batch, because each needs its own review. Run them from their own rows:")
        }));
        for s in &b.skipped {
            left = left.child(sans(12.).text_color(t::fg3()).child(format!("• {s}")));
        }
        body = body.child(left);
    }
    if b.demo {
        body = body.child(sans(12.).text_color(t::warn()).child("Demo mode: there is no cluster, so nothing will run."));
    }
    let run_btn = div()
        .id("batch-run")
        .flex()
        .items_center()
        .h(px(30.))
        .px(px(14.))
        .rounded(px(4.8))
        .bg(if can_run { tone } else { t::white_a(0x0d) })
        .text_color(if can_run { t::inverse() } else { t::fg3() })
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.8))
        .when(can_run, |d| d.cursor_pointer())
        .child(if running { "Running…".to_string() } else { format!("Run all ({n})") })
        .on_click(cx.listener(|this, _, _, cx| run_batch(this, cx)));
    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(18.))
        .py(px(12.))
        .border_t_1()
        .border_color(t::border())
        .child(ui::kbd("esc"))
        .child(sans(11.).text_color(t::fg3()).child(if done { "close" } else { "cancel" }))
        .child(div().flex_1())
        .child(ui::button("batch-cancel", None, if done { "Close" } else { "Cancel" }).on_click(cx.listener(|this, _, window, cx| close_batch(this, window, cx))))
        .when(!done, |d| d.child(run_btn));
    div()
        .id("batch-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .bg(crate::theme::black_a(0x99))
        .flex()
        .justify_center()
        .items_start()
        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| close_batch(this, window, cx)))
        .child(
            div()
                .id("batch")
                .mt(px(100.))
                .w(px(660.))
                .rounded(px(10.8))
                .bg(t::elevated())
                .border_1()
                .border_color(if destructive { t::bad() } else { t::border_strong() })
                .shadow(crate::theme::popover_shadow())
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(body)
                .child(footer),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_secret_values_on_screen() {
        let m = r#"{"kind":"Secret","stringData":{"token":"ghp_x","login":"me"}}"#;
        let shown = shown_manifest(m);
        assert!(!shown.contains("ghp_x") && shown.contains("token"));
        assert_eq!(shown_manifest("kind: ConfigMap"), "kind: ConfigMap");
    }

    fn a(v: Value) -> Action {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn argv_table() {
        let cases: Vec<(Value, &str)> = vec![
            (json!({"kind":"restart","name":"api","namespace":"web"}), "rollout restart deployment/api -n web"),
            (json!({"kind":"restart","deployment":"api","namespace":"web","resourceKind":"statefulset"}), "rollout restart statefulset/api -n web"),
            (json!({"kind":"scale","name":"api","namespace":"web","replicas":3}), "scale deployment/api --replicas=3 -n web"),
            (json!({"kind":"rollback","name":"api","namespace":"web"}), "rollout undo deployment/api -n web"),
            (json!({"kind":"setEnv","name":"api","namespace":"web","env":{"B":"2","A":"1"},"unsetEnv":["C"]}), "set env deployment/api -n web A=1 B=2 C-"),
            (json!({"kind":"setImage","name":"api","namespace":"web","container":"app","image":"nginx:1.27"}), "set image deployment/api app=nginx:1.27 -n web"),
            (json!({"kind":"setResources","name":"api","namespace":"web","container":"app","requests":"cpu=100m","limits":""}), "set resources deployment/api -c app --requests=cpu=100m -n web"),
            (json!({"kind":"deletePod","pod":"api-1","namespace":"web"}), "delete pod api-1 -n web"),
            (json!({"kind":"cordon","node":"n1"}), "cordon n1"),
            (json!({"kind":"drain","node":"n1"}), "drain n1 --ignore-daemonsets --delete-emptydir-data"),
            (json!({"kind":"suspendCronJob","name":"cj","namespace":"ops"}), r#"patch cronjob cj -n ops --type=merge -p {"spec":{"suspend":true}}"#),
            (json!({"kind":"triggerCronJob","name":"cj","namespace":"ops","pod":"cj-manual-1"}), "create job cj-manual-1 --from=cronjob/cj -n ops"),
            (json!({"kind":"deleteResource","name":"x","namespace":"web","resourceKind":"svc"}), "delete service x -n web"),
            (json!({"kind":"deleteResource","name":"x","namespace":"web","resourceKind":"clusterrole"}), "delete clusterrole x"),
            (json!({"kind":"label","name":"api","namespace":"web","labels":{"b":null,"a":"1"}}), "label deployment/api -n web --overwrite a=1 b-"),
            (json!({"kind":"command","args":["get","pods","","-A"]}), "get pods -A"),
            (json!({"kind":"ui:deleteManifest","manifest":"kind: Namespace"}), "delete -f - --ignore-not-found"),
        ];
        for (v, want) in cases {
            assert_eq!(build_args(&a(v.clone())).unwrap().join(" "), want, "{v}");
        }
    }

    #[test]
    fn guards() {
        assert!(build_args(&a(json!({"kind":"command","args":["--context=prod","delete","ns","x"]}))).is_err());
        assert!(build_args(&a(json!({"kind":"command","args":["kubectl","get","pods"]}))).is_err());
        assert!(build_args(&a(json!({"kind":"scale","name":"api"}))).is_err());
        assert!(build_args(&a(json!({"kind":"purge","name":"api"}))).is_err());
        assert!(build_args(&a(json!({"kind":"bogus"}))).is_err());
        assert!(a(json!({"kind":"deletePod","destructive":false})).destructive());
        assert!(!a(json!({"kind":"restart"})).destructive());
    }

    #[test]
    fn page_dialog_kinds() {
        let ns = |n: &str| Action { name: Some(n.into()), ..Action::new("ui:newNamespace") };
        assert_eq!(build_args(&ns("team-a")).unwrap(), vec!["create", "namespace", "team-a"]);
        assert!(build_args(&ns("Team A")).is_err());
        let grow = |gib: i64| Action { replicas: Some(gib), current_bytes: Some(10 << 30), ..Action::named("ui:expandClaim", "db", "data") };
        assert_eq!(
            shell_quote(&build_args(&grow(15)).unwrap()),
            r#"patch pvc data -n db --type merge -p '{"spec":{"resources":{"requests":{"storage":"15Gi"}}}}'"#
        );
        assert!(build_args(&grow(10)).is_err());
    }

    #[test]
    fn merge_and_adopt_kinds() {
        let m = a(json!({"kind":"mergePullRequest","label":"Merge","prUrl":"https://github.com/o/r/pull/7"}));
        assert_eq!(
            shell_quote(&full_argv(&m, "prod").unwrap()),
            r#"curl -sS -X PUT -H @- -w '\n%{http_code}' --data-binary '{"merge_method":"squash"}' https://api.github.com/repos/o/r/pulls/7/merge"#
        );
        assert!(build_args(&a(json!({"kind":"mergePullRequest","prUrl":"not a url"}))).is_err());
        assert!(!is_batchable(&m));
        assert!(!is_batchable(&a(json!({"kind":"adoptWorkload","name":"api"}))));
    }

    #[test]
    fn streams_lines_and_keeps_the_output() {
        let seen = std::sync::Mutex::new(Vec::new());
        let r = execute_lines(&["sh".into(), "-c".into(), "echo one; echo two >&2; echo three".into()], None, |l| seen.lock().unwrap().push(l.to_string()));
        assert!(r.ok);
        let mut got = seen.into_inner().unwrap();
        got.sort();
        assert_eq!(got, ["one", "three", "two"]);
        assert_eq!(r.output, "one\nthree\ntwo");
    }

    #[test]
    fn cluster_writes_run_their_own_steps() {
        let steps = vec![vec!["az".to_string(), "aks".into(), "get-credentials".into()], vec!["kubelogin".into(), "convert-kubeconfig".into()]];
        let c = Action { steps: Some(steps.clone()), ..Action::new("ui:clusterConnect") };
        // No --context: these run on this machine, not against the active cluster.
        assert_eq!(full_argv(&c, "prod").unwrap(), steps[0]);
        assert!(full_argv(&Action::new("ui:clusterCreate"), "prod").is_err());
        // A chat block can't smuggle steps in.
        assert!(full_argv(&a(json!({"kind":"ui:clusterCreate","steps":[["sh","-c","x"]]})), "prod").is_err());
    }

    #[test]
    fn context_and_quoting() {
        let argv = full_argv(&a(json!({"kind":"suspendCronJob","name":"cj","namespace":"ops"})), "prod").unwrap();
        assert_eq!(shell_quote(&argv), r#"kubectl --context prod patch cronjob cj -n ops --type=merge -p '{"spec":{"suspend":true}}'"#);
    }

    #[test]
    fn ssh_argv_matches_electron() {
        assert_eq!(
            ssh::argv("pi", "uptime", false).join(" "),
            "ssh -T -o BatchMode=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=4 -- pi uptime"
        );
        let v = ssh::argv("pi", "apt-get update", true);
        let want = r#"sh -c 'sudo -S -p '\''[rigel-sudo-prompt]'\'' -v && printf %s '\''[rigel-sudo-ok]'\'' >&2 && exec </dev/null && sudo -n -- sh -c '\''apt-get update'\'''"#;
        assert_eq!(v.last().unwrap(), want);
        let (al, inc) = ssh::parse_config("Host pi nas *.lan\n  HostName 10.0.0.2\nInclude config.d/*\nhost = \"quoted one\" # c\n");
        assert_eq!(al, vec!["pi", "nas", "quoted one"]);
        assert_eq!(inc, vec!["config.d/*"]);
        assert!(build_args(&a(json!({"kind":"sshCommand","host":"pi","command":"sudo ls","sudo":true}))).is_err());
        assert!(build_args(&a(json!({"kind":"sshCommand","host":"pi","command":"-x"}))).is_err());
        assert!(!is_batchable(&a(json!({"kind":"sshCommand","sudo":true}))));
        assert!(!is_batchable(&a(json!({"kind":"applyManifest"}))));
        assert!(is_batchable(&a(json!({"kind":"restart"}))));
    }

    #[test]
    fn extracts_blocks() {
        let md = "Try this:\n```action\n{\"kind\":\"restart\",\"label\":\"Restart api\",\"name\":\"api\",\"namespace\":\"web\"}\n```\n\
                  ```action\n{not json}\n```\n\
                  ```action\n{\"kind\":\"applyManifest\",\"label\":\"Apply\"}\n```\n```yaml\nkind: Namespace\nmetadata:\n  name: x\n```\n\
                  ```action\n{\"kind\":\"restart\",\"name\":\"nolabel\"}\n```\n";
        let v = extract_blocks(md);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name.as_deref(), Some("api"));
        assert_eq!(v[1].manifest.as_deref(), Some("kind: Namespace\nmetadata:\n  name: x"));
    }

    #[test]
    fn pod_file_actions() {
        let up = Action {
            pod: Some("web-1".into()),
            namespace: Some("apps".into()),
            container: Some("app".into()),
            source: Some("/tmp/a.conf".into()),
            file_path: Some("/data/a.conf".into()),
            ..Action::new("ui:podUpload")
        };
        assert_eq!(full_argv(&up, "ctx").unwrap().join(" "), "kubectl --context ctx cp -c app /tmp/a.conf apps/web-1:/data/a.conf");
        assert_eq!(up.title(), "Upload a.conf to web-1");
        let dbg = Action { name: Some("rigel-files-1".into()), source: None, file_path: None, ..up.clone() };
        let dbg = Action { kind: "ui:podDebugFiles".into(), ..dbg };
        assert!(full_argv(&dbg, "").unwrap().join(" ").starts_with("kubectl debug web-1 -n apps --target=app"));
        assert!(!dbg.destructive());
    }
}
