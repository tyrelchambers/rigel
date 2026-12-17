//! Getting a cluster into the kubeconfig without pasting one: the cloud
//! provider connect flows (EKS, GKE, AKS, DigitalOcean) and creating a local
//! kind / k3d cluster. Ports packages/cloud-connect (descriptors.ts, wizard.ts,
//! types.ts) and apps/server/src/cloudConnect.ts, clusterCreate.ts,
//! clusterCreateManager.ts and clusterTools.ts, plus the install tables in
//! CreateClusterBody.tsx.
//!
//! Everything here drives the provider's own CLI. The reads (version, auth,
//! list) run as soon as the wizard needs them; the writes (connect, create)
//! are built as exact argvs that the confirm sheet shows before anything runs,
//! and they run against one explicit kubeconfig through `KUBECONFIG=<path>`,
//! backed up first (crate::clusters::backup).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

// ── descriptors (packages/cloud-connect/src/descriptors.ts) ─────────────────

/// The OS the install commands are for (`detectOS` / `ClusterOS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Linux,
    Windows,
}

impl Os {
    pub fn current() -> Os {
        if crate::platform::MAC {
            Os::Mac
        } else if crate::platform::WINDOWS {
            Os::Windows
        } else {
            Os::Linux
        }
    }
    /// `OS_LABEL`.
    pub fn label(self) -> &'static str {
        match self {
            Os::Mac => "macOS",
            Os::Linux => "Linux",
            Os::Windows => "Windows",
        }
    }
}

/// A required connect param rendered as a dropdown (AWS region, GCP project).
#[derive(Debug)]
pub struct ParamSpec {
    pub key: &'static str,
    pub label: &'static str,
    /// Built-in option list (AWS regions).
    pub static_options: &'static [&'static str],
    /// CLI args that print options, one per line.
    pub options_args: &'static [&'static str],
    /// CLI args that print the configured default (one line).
    pub default_args: &'static [&'static str],
}

/// Install help for an extra runtime binary (GKE auth plugin, AKS kubelogin).
#[derive(Debug)]
pub struct ExtraInstall {
    pub binary: &'static str,
    pub command: &'static str,
    pub docs_url: &'static str,
}

/// Maps a recognizable CLI error to friendly guidance.
#[derive(Debug)]
pub struct ErrorHint {
    /// Lowercased substrings; any one present matches.
    pub matches: &'static [&'static str],
    pub title: &'static str,
    pub steps: &'static [&'static str],
    pub docs_url: &'static str,
    pub docs_label: &'static str,
}

/// How the cluster list and the account parse, per provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderId {
    DigitalOcean,
    Aws,
    Gcp,
    Azure,
}

#[derive(Debug)]
pub struct Descriptor {
    pub id: ProviderId,
    /// The tile icon (clusterIcons' brand marks).
    pub icon: &'static str,
    pub display_name: &'static str,
    pub binary: &'static str,
    pub extra_binaries: &'static [&'static str],
    /// (macOS, Linux, Windows) install one-liners.
    pub install: [&'static str; 3],
    pub install_docs: &'static str,
    pub extra_install: Option<ExtraInstall>,
    pub version_args: &'static [&'static str],
    pub auth_check_args: &'static [&'static str],
    pub login_command: &'static str,
    pub login_explanation: &'static str,
    pub required_params: &'static [ParamSpec],
    pub console_url: &'static str,
    pub error_hints: &'static [ErrorHint],
}

impl Descriptor {
    pub fn install_for(&self, os: Os) -> &'static str {
        match os {
            Os::Mac => self.install[0],
            Os::Linux => self.install[1],
            Os::Windows => self.install[2],
        }
    }
}

/// Standard AWS commercial regions (stable; avoids needing ec2:DescribeRegions).
pub const AWS_REGIONS: &[&str] = &[
    "us-east-1", "us-east-2", "us-west-1", "us-west-2",
    "af-south-1", "ap-east-1", "ap-south-1", "ap-south-2",
    "ap-southeast-1", "ap-southeast-2", "ap-southeast-3", "ap-southeast-4",
    "ap-northeast-1", "ap-northeast-2", "ap-northeast-3",
    "ca-central-1", "ca-west-1",
    "eu-central-1", "eu-central-2", "eu-west-1", "eu-west-2", "eu-west-3",
    "eu-south-1", "eu-south-2", "eu-north-1",
    "me-south-1", "me-central-1", "il-central-1", "sa-east-1",
];

/// Every provider, DigitalOcean first (`listCloudProviders`).
pub static PROVIDERS: [Descriptor; 4] = [
    Descriptor {
        id: ProviderId::DigitalOcean,
        icon: "brand-digitalocean",
        display_name: "DigitalOcean",
        binary: "doctl",
        extra_binaries: &[],
        install: ["brew install doctl", "snap install doctl", "scoop install doctl   # or: choco install doctl"],
        install_docs: "https://docs.digitalocean.com/reference/doctl/how-to/install/",
        extra_install: None,
        version_args: &["version"],
        auth_check_args: &["account", "get", "-o", "json"],
        login_command: "doctl auth init",
        login_explanation: "Paste a DigitalOcean Personal Access Token (with the kubernetes:read scope) when prompted.",
        required_params: &[],
        console_url: "https://cloud.digitalocean.com/kubernetes/clusters",
        error_hints: &[],
    },
    Descriptor {
        id: ProviderId::Aws,
        icon: "brand-aws",
        display_name: "Amazon EKS",
        binary: "aws",
        extra_binaries: &[],
        install: [
            "brew install awscli",
            "curl 'https://awscli.amazonaws.com/awscli-exe-linux-x86_64.zip' -o awscliv2.zip && unzip awscliv2.zip && sudo ./aws/install",
            "msiexec.exe /i https://awscli.amazonaws.com/AWSCLIV2.msi",
        ],
        install_docs: "https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html",
        extra_install: None,
        version_args: &["--version"],
        auth_check_args: &["sts", "get-caller-identity", "--output", "json"],
        login_command: "aws configure",
        login_explanation: "Set up AWS credentials (access key + secret), or run `aws configure sso` for SSO. The IAM principal must also be granted access on the cluster (an EKS access entry) or kubectl will be RBAC-denied.",
        required_params: &[ParamSpec { key: "region", label: "Region", static_options: AWS_REGIONS, options_args: &[], default_args: &["configure", "get", "region"] }],
        console_url: "https://console.aws.amazon.com/eks/home",
        error_hints: &[
            ErrorHint {
                matches: &["not authorized to perform", "accessdenied", "access denied", "is not authorized"],
                title: "Your AWS identity can't access EKS",
                steps: &[
                    "Attach an IAM policy that allows eks:ListClusters and eks:DescribeCluster (for example the managed AmazonEKSClusterPolicy).",
                    "To use a cluster, add an EKS access entry mapping your IAM principal to a Kubernetes group.",
                ],
                docs_url: "https://docs.aws.amazon.com/eks/latest/userguide/security-iam.html",
                docs_label: "EKS permissions docs",
            },
            ErrorHint {
                matches: &["expiredtoken", "the security token included in the request is expired", "token has expired"],
                title: "Your AWS session expired",
                steps: &["Re-authenticate with the AWS CLI: run aws sso login, or aws configure for static keys.", "Then try again."],
                docs_url: "https://docs.aws.amazon.com/cli/latest/userguide/cli-authentication-user.html",
                docs_label: "AWS CLI auth docs",
            },
        ],
    },
    Descriptor {
        id: ProviderId::Gcp,
        icon: "brand-gcp",
        display_name: "Google GKE",
        binary: "gcloud",
        extra_binaries: &["gke-gcloud-auth-plugin"],
        install: [
            "brew install --cask google-cloud-sdk",
            "curl https://sdk.cloud.google.com | bash",
            "(New-Object Net.WebClient).DownloadFile('https://dl.google.com/dl/cloudsdk/channels/rapid/GoogleCloudSDKInstaller.exe', \"$env:Temp\\gcloud.exe\"); & \"$env:Temp\\gcloud.exe\"",
        ],
        install_docs: "https://cloud.google.com/sdk/docs/install",
        extra_install: Some(ExtraInstall {
            binary: "gke-gcloud-auth-plugin",
            command: "gcloud components install gke-gcloud-auth-plugin",
            docs_url: "https://cloud.google.com/kubernetes-engine/docs/how-to/cluster-access-for-kubectl#install_plugin",
        }),
        version_args: &["--version"],
        auth_check_args: &["config", "get-value", "account"],
        login_command: "gcloud auth login",
        login_explanation: "Sign in to Google Cloud in your browser.",
        required_params: &[ParamSpec { key: "project", label: "Project", static_options: &[], options_args: &["projects", "list", "--format=value(projectId)"], default_args: &["config", "get-value", "project"] }],
        console_url: "https://console.cloud.google.com/kubernetes/list",
        error_hints: &[
            ErrorHint {
                matches: &["api has not been used", "is not enabled", "accessnotconfigured", "container.googleapis.com"],
                title: "The Kubernetes Engine API isn't enabled",
                steps: &["Enable the Kubernetes Engine API for this project in the Google Cloud console.", "Wait a minute for it to propagate, then try again."],
                docs_url: "https://console.cloud.google.com/apis/library/container.googleapis.com",
                docs_label: "Enable the API",
            },
            ErrorHint {
                matches: &["permission denied", "caller does not have permission", "permission_denied", "does not have permission"],
                title: "Your Google account can't list GKE clusters",
                steps: &[
                    "Grant your account container.clusters.list and container.clusters.get (for example the Kubernetes Engine Viewer role).",
                    "Confirm the Kubernetes Engine API is enabled on the project.",
                ],
                docs_url: "https://cloud.google.com/kubernetes-engine/docs/how-to/iam",
                docs_label: "GKE IAM docs",
            },
        ],
    },
    Descriptor {
        id: ProviderId::Azure,
        icon: "brand-azure",
        display_name: "Azure AKS",
        binary: "az",
        extra_binaries: &["kubelogin"],
        install: ["brew install azure-cli", "curl -sL https://aka.ms/InstallAzureCLIDeb | sudo bash", "winget install --id Microsoft.AzureCLI"],
        install_docs: "https://learn.microsoft.com/cli/azure/install-azure-cli",
        extra_install: Some(ExtraInstall { binary: "kubelogin", command: "az aks install-cli", docs_url: "https://azure.github.io/kubelogin/install.html" }),
        version_args: &["--version"],
        auth_check_args: &["account", "show", "--output", "json"],
        login_command: "az login",
        login_explanation: "Sign in to Azure in your browser.",
        required_params: &[],
        console_url: "https://portal.azure.com",
        error_hints: &[
            ErrorHint {
                matches: &["authorizationfailed", "does not have authorization to perform", "not authorized"],
                title: "Your Azure account can't list AKS clusters",
                steps: &[
                    "Ask an admin to grant your account the Azure Kubernetes Service Cluster User (or Reader) role on the subscription or resource group.",
                    "Then try again.",
                ],
                docs_url: "https://learn.microsoft.com/azure/aks/control-kubeconfig-access",
                docs_label: "AKS access docs",
            },
            ErrorHint {
                matches: &["no subscription found", "no subscriptions found", "please run 'az login'"],
                title: "No active Azure subscription",
                steps: &["Run az login and select a subscription that has AKS clusters.", "Then try again."],
                docs_url: "https://learn.microsoft.com/cli/azure/authenticate-azure-cli",
                docs_label: "Azure CLI auth docs",
            },
        ],
    },
];

/// A cluster as listed from a provider, normalized across providers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CloudCluster {
    pub id: String,
    pub name: String,
    pub region: String,
    /// GKE: the cluster's location, needed by connect.
    pub location: Option<String>,
    /// AKS: the cluster's resource group, needed by connect.
    pub resource_group: Option<String>,
}

pub type Params = std::collections::BTreeMap<String, String>;

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn param<'a>(p: &'a Params, k: &str) -> &'a str {
    p.get(k).map(String::as_str).unwrap_or("")
}

/// `listClustersArgs`.
pub fn list_args(d: &Descriptor, p: &Params) -> Vec<String> {
    match d.id {
        ProviderId::DigitalOcean => strs(&["kubernetes", "cluster", "list", "-o", "json"]),
        ProviderId::Aws => strs(&["eks", "list-clusters", "--region", param(p, "region"), "--output", "json"]),
        ProviderId::Gcp => strs(&["container", "clusters", "list", "--project", param(p, "project"), "--format=json"]),
        ProviderId::Azure => strs(&["aks", "list", "--output", "json"]),
    }
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

/// `parseClusterList`.
pub fn parse_clusters(d: &Descriptor, stdout: &str) -> Result<Vec<CloudCluster>, String> {
    let v: Value = serde_json::from_str(stdout).map_err(|e| e.to_string())?;
    let arr = || v.as_array().cloned().ok_or_else(|| "expected a list".to_string());
    Ok(match d.id {
        ProviderId::DigitalOcean => arr()?.iter().map(|c| CloudCluster { id: s(c, "id"), name: s(c, "name"), region: s(c, "region"), ..Default::default() }).collect(),
        ProviderId::Aws => v["clusters"].as_array().into_iter().flatten().filter_map(|n| n.as_str()).map(|n| CloudCluster { id: n.into(), name: n.into(), ..Default::default() }).collect(),
        ProviderId::Gcp => arr()?.iter().map(|c| CloudCluster { id: s(c, "name"), name: s(c, "name"), region: s(c, "location"), location: Some(s(c, "location")), ..Default::default() }).collect(),
        ProviderId::Azure => arr()?
            .iter()
            .map(|c| CloudCluster { id: s(c, "name"), name: s(c, "name"), region: s(c, "location"), location: Some(s(c, "location")), resource_group: Some(s(c, "resourceGroup")) })
            .collect(),
    })
}

/// `parseAccount`: who the CLI is signed in as, for display.
pub fn parse_account(d: &Descriptor, stdout: &str) -> Option<String> {
    let str_of = |v: &Value| v.as_str().map(String::from);
    match d.id {
        ProviderId::Gcp => Some(stdout.trim()).filter(|s| !s.is_empty() && *s != "(unset)").map(String::from),
        _ => {
            let v: Value = serde_json::from_str(stdout).ok()?;
            let v = if v.is_array() { v[0].clone() } else { v };
            match d.id {
                ProviderId::DigitalOcean => str_of(&v["email"]),
                ProviderId::Aws => str_of(&v["Arn"]).or_else(|| str_of(&v["Account"])),
                ProviderId::Azure => str_of(&v["user"]["name"]),
                ProviderId::Gcp => None,
            }
        }
    }
}

/// The connect command plus its post-connect steps, program first. AKS adds
/// `kubelogin convert-kubeconfig -l azurecli` so the non-interactive kubectl
/// uses the token `az login` cached instead of a device-code prompt.
pub fn connect_steps(d: &Descriptor, c: &CloudCluster, p: &Params) -> Vec<Vec<String>> {
    let main: Vec<&str> = match d.id {
        ProviderId::DigitalOcean => vec!["kubernetes", "cluster", "kubeconfig", "save", &c.id],
        ProviderId::Aws => vec!["eks", "update-kubeconfig", "--region", param(p, "region"), "--name", &c.name],
        ProviderId::Gcp => vec!["container", "clusters", "get-credentials", &c.name, "--location", c.location.as_deref().unwrap_or(""), "--project", param(p, "project")],
        ProviderId::Azure => vec!["aks", "get-credentials", "--resource-group", c.resource_group.as_deref().unwrap_or(""), "--name", &c.name],
    };
    let mut first = vec![d.binary.to_string()];
    first.extend(strs(&main));
    let mut steps = vec![first];
    if d.id == ProviderId::Azure {
        steps.push(strs(&["kubelogin", "convert-kubeconfig", "-l", "azurecli"]));
    }
    steps
}

/// `diagnoseError`.
pub fn diagnose(d: &Descriptor, stderr: &str) -> Option<&'static ErrorHint> {
    let lc = stderr.to_lowercase();
    d.error_hints.iter().find(|h| h.matches.iter().any(|m| lc.contains(m)))
}

// ── the wizard's steps (wizard.ts) ──────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CheckResult {
    pub cli_installed: bool,
    pub extra_installed: bool,
    pub authenticated: bool,
    pub account: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardStep {
    NeedsCli,
    NeedsExtra,
    NeedsLogin,
    Ready,
}

/// `nextStepFromCheck`.
pub fn next_step(c: &CheckResult) -> WizardStep {
    if !c.cli_installed {
        WizardStep::NeedsCli
    } else if !c.extra_installed {
        WizardStep::NeedsExtra
    } else if !c.authenticated {
        WizardStep::NeedsLogin
    } else {
        WizardStep::Ready
    }
}

/// One CLI run: did it exit 0, and what did it print. A missing binary is
/// `ok: false` with the spawn error in `stderr` (runProcess's code -1).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Out {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Run `bin args` (PATH widened like every other command, stdin closed so a
/// CLI can't sit on a prompt), optionally against one kubeconfig.
pub fn run(bin: &str, args: &[String], kubeconfig: Option<&Path>) -> Out {
    let mut cmd = crate::actions::command(bin);
    cmd.args(args).stdin(Stdio::null());
    if let Some(k) = kubeconfig {
        cmd.env("KUBECONFIG", k);
    }
    match cmd.output() {
        Ok(o) => Out { ok: o.status.success(), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() },
        Err(e) => Out { ok: false, stdout: String::new(), stderr: format!("could not start {bin}: {e}") },
    }
}

/// `cloudCheck`: CLI present (+ extras), signed in, as whom.
pub fn check(d: &Descriptor, run: &dyn Fn(&str, &[String]) -> Out) -> CheckResult {
    let cli_installed = run(d.binary, &strs(d.version_args)).ok;
    let extra_installed = d.extra_binaries.iter().all(|b| run(b, &strs(&["--version"])).ok);
    let mut authenticated = false;
    let mut account = None;
    if cli_installed {
        let a = run(d.binary, &strs(d.auth_check_args));
        if a.ok {
            account = parse_account(d, &a.stdout);
            authenticated = account.is_some();
        }
    }
    CheckResult { cli_installed, extra_installed, authenticated, account }
}

/// `cloudListClusters`: Err carries what the error panel shows (stderr, or
/// the unparsable stdout).
pub fn list(d: &Descriptor, p: &Params, run: &dyn Fn(&str, &[String]) -> Out) -> Result<Vec<CloudCluster>, String> {
    let r = run(d.binary, &list_args(d, p));
    if !r.ok {
        return Err(if r.stderr.trim().is_empty() { "failed to list clusters".into() } else { r.stderr });
    }
    let region = p.get("region").cloned().unwrap_or_default();
    match parse_clusters(d, &r.stdout) {
        Ok(cs) => Ok(cs.into_iter().map(|c| if c.region.is_empty() { CloudCluster { region: region.clone(), ..c } } else { c }).collect()),
        Err(_) => Err(if r.stdout.trim().is_empty() { "could not parse cluster list".into() } else { r.stdout }),
    }
}

/// `cloudParamOptions` plus the wizard's merge: the configured default leads
/// the list when it isn't in it. Returns (options, default).
pub fn param_options(d: &Descriptor, spec: &ParamSpec, run: &dyn Fn(&str, &[String]) -> Out) -> (Vec<String>, Option<String>) {
    let mut options = strs(spec.static_options);
    if !spec.options_args.is_empty() {
        let r = run(d.binary, &strs(spec.options_args));
        if r.ok {
            options = r.stdout.lines().map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
        }
    }
    let mut def = None;
    if !spec.default_args.is_empty() {
        let r = run(d.binary, &strs(spec.default_args));
        if r.ok {
            let v = r.stdout.trim();
            if !v.is_empty() && v != "(unset)" {
                def = Some(v.to_string());
            }
        }
    }
    if let Some(d) = def.as_ref().filter(|d| !options.contains(d)) {
        options.insert(0, d.clone());
    }
    (options, def)
}

/// What a connect or create did: the context it left current, the backup.
#[derive(Clone, Debug, PartialEq)]
pub struct WriteDone {
    pub context: Option<String>,
    pub backup: Option<PathBuf>,
}

/// `cloudConnect`: back up, run each step against `kubeconfig`, then read the
/// current-context the CLI set. Err carries (backup, stderr).
pub fn connect(steps: &[Vec<String>], kubeconfig: &Path) -> Result<WriteDone, (Option<PathBuf>, String)> {
    let backup = crate::clusters::backup(kubeconfig);
    for (i, step) in steps.iter().enumerate() {
        let r = run(&step[0], &step[1..], Some(kubeconfig));
        if !r.ok {
            let fallback = if i == 0 { "connect failed" } else { "post-connect failed" };
            return Err((backup, if r.stderr.trim().is_empty() { fallback.to_string() } else { r.stderr.trim().to_string() }));
        }
    }
    let cur = run("kubectl", &strs(&["config", "current-context"]), Some(kubeconfig));
    Ok(WriteDone { context: cur.ok.then(|| cur.stdout.trim().to_string()).filter(|s| !s.is_empty()), backup })
}

/// How the sheet shows a step: exactly what runs, kubeconfig included.
pub fn show_step(kubeconfig: &Path, argv: &[String]) -> String {
    format!("KUBECONFIG={} {}", crate::actions::shell_quote(&[kubeconfig.display().to_string()]), crate::actions::shell_quote(argv))
}

// ── local clusters (clusterCreate.ts, clusterTools.ts) ──────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Kind,
    K3d,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::Kind => "kind",
            Tool::K3d => "k3d",
        }
    }
}

/// (id, form label, kind image, k3d image). "default" lets the tool pick.
pub const K8S_VERSIONS: &[(&str, &str, Option<&str>, Option<&str>)] = &[
    ("default", "Latest", None, None),
    ("v1.31", "v1.31", Some("kindest/node:v1.31.0"), Some("rancher/k3s:v1.31.0-k3s1")),
    ("v1.30", "v1.30", Some("kindest/node:v1.30.0"), Some("rancher/k3s:v1.30.0-k3s1")),
    ("v1.29", "v1.29", Some("kindest/node:v1.29.0"), Some("rancher/k3s:v1.29.0-k3s1")),
];

/// The form's `nameError` (shown under the field as you type).
pub fn name_error(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("Enter a cluster name.");
    }
    if name.len() > 50 {
        return Some("Name is too long (50 max).");
    }
    let b = name.as_bytes();
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    if !alnum(b[0]) || !alnum(b[b.len() - 1]) || !b.iter().all(|&c| alnum(c) || c == b'-') {
        return Some("Lowercase letters, digits, dashes only.");
    }
    None
}

/// `buildKindCreateArgs` / `buildK3dCreateArgs`, program first. Err on a bad
/// name (the server's `validateClusterName` guard).
pub fn create_argv(tool: Tool, name: &str, version: &str) -> Result<Vec<String>, String> {
    if let Some(e) = name_error(name) {
        return Err(e.to_string());
    }
    let v = K8S_VERSIONS.iter().find(|v| v.0 == version).unwrap_or(&K8S_VERSIONS[0]);
    let mut argv = match tool {
        Tool::Kind => strs(&["kind", "create", "cluster", "--name", name]),
        Tool::K3d => strs(&["k3d", "cluster", "create", name]),
    };
    if let Some(img) = if tool == Tool::Kind { v.2 } else { v.3 } {
        argv.extend(["--image".to_string(), img.to_string()]);
    }
    Ok(argv)
}

/// The context a create adds (`${tool}-${name}`).
pub fn created_context(tool: Tool, name: &str) -> String {
    format!("{}-{name}", tool.name())
}

/// The package manager behind a suggested install command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manager {
    Brew,
    Winget,
    Choco,
}

impl Manager {
    pub fn bin(self) -> &'static str {
        match self {
            Manager::Brew => "brew",
            Manager::Winget => "winget",
            Manager::Choco => "choco",
        }
    }
    /// `INSTALLER_HELP`: (label, where to get it).
    pub fn help(self) -> (&'static str, &'static str) {
        match self {
            Manager::Brew => ("Homebrew", "https://brew.sh"),
            Manager::Winget => ("winget (App Installer)", "https://aka.ms/getwinget"),
            Manager::Choco => ("Chocolatey", "https://chocolatey.org/install"),
        }
    }
}

/// `INSTALL[tool]`: (command, manager it needs) on `os`.
pub fn tool_install(tool: Tool, os: Os) -> (&'static str, Option<Manager>) {
    match (tool, os) {
        (Tool::Kind, Os::Mac) => ("brew install kind", Some(Manager::Brew)),
        (Tool::Kind, Os::Windows) => ("winget install Kubernetes.kind", Some(Manager::Winget)),
        (Tool::Kind, Os::Linux) => ("curl -Lo ./kind https://kind.sigs.k8s.io/dl/v0.32.0/kind-linux-amd64 && chmod +x kind && sudo mv kind /usr/local/bin/", None),
        (Tool::K3d, Os::Mac) => ("brew install k3d", Some(Manager::Brew)),
        // k3d publishes no winget package, so Windows goes through Chocolatey.
        (Tool::K3d, Os::Windows) => ("choco install k3d", Some(Manager::Choco)),
        (Tool::K3d, Os::Linux) => ("curl -s https://raw.githubusercontent.com/k3d-io/k3d/main/install.sh | bash", None),
    }
}

pub fn tool_docs(tool: Tool) -> &'static str {
    match tool {
        Tool::Kind => "https://kind.sigs.k8s.io/docs/user/quick-start/#installation",
        Tool::K3d => "https://k3d.io/stable/#installation",
    }
}

/// `DOCKER_START`: Ok(command) or Err(prose) on `os`.
pub fn docker_start(os: Os) -> Result<&'static str, &'static str> {
    match os {
        Os::Mac => Ok("open -a Docker"),
        Os::Linux => Ok("sudo systemctl start docker"),
        Os::Windows => Err("Start Docker Desktop from the Start menu, then re-check."),
    }
}

pub const DOCKER_DOCS: &str = "https://docs.docker.com/desktop/";

/// `ClusterToolStatus`.
#[derive(Clone, Debug, PartialEq)]
pub struct ClusterTools {
    pub kind: bool,
    pub k3d: bool,
    pub docker_running: bool,
    /// The Docker engine's host when it isn't on this machine (a remote Docker
    /// context or DOCKER_HOST): kind/k3d would build the cluster there, and the
    /// kubeconfig they write points at that machine's 127.0.0.1.
    pub remote_docker: Option<String>,
    pub os: Os,
    /// The OS package manager the probe looked for, and whether it's there
    /// (None on Linux, whose recommended path is the binary download).
    pub installer: Option<(Manager, bool)>,
}

impl ClusterTools {
    pub fn has(&self, t: Tool) -> bool {
        match t {
            Tool::Kind => self.kind,
            Tool::K3d => self.k3d,
        }
    }
    /// `clusterToolsReady`: Docker up and at least one of kind/k3d.
    pub fn ready(&self) -> bool {
        self.docker_running && (self.kind || self.k3d)
    }
}

/// `detectClusterTools`.
pub fn detect_tools(os: Os, run: &(dyn Fn(&str, &[String]) -> Out + Sync)) -> ClusterTools {
    let installer = match os {
        Os::Mac => Some(Manager::Brew),
        Os::Windows => Some(Manager::Winget),
        Os::Linux => None,
    };
    let v = |b: &str, a: &[&str]| run(b, &strs(a)).ok;
    let (kind, k3d, docker, inst, endpoint) = std::thread::scope(|sc| {
        let k = sc.spawn(|| v("kind", &["version"]));
        let k3 = sc.spawn(|| v("k3d", &["version"]));
        let d = sc.spawn(|| v("docker", &["info"]));
        // DOCKER_HOST wins over the active context, as in the docker CLI.
        let e = sc.spawn(|| {
            std::env::var("DOCKER_HOST").ok().filter(|h| !h.is_empty()).or_else(|| {
                let o = run("docker", &strs(&["context", "inspect", "--format", "{{.Endpoints.docker.Host}}"]));
                o.ok.then(|| o.stdout.trim().to_string())
            })
        });
        let i = installer.map(|m| v(m.bin(), &["--version"]));
        (k.join().unwrap_or(false), k3.join().unwrap_or(false), d.join().unwrap_or(false), i, e.join().ok().flatten())
    });
    let remote_docker = endpoint.as_deref().and_then(remote_docker_host);
    ClusterTools { kind, k3d, docker_running: docker, remote_docker, os, installer: installer.map(|m| (m, inst.unwrap_or(false))) }
}

/// The host of a Docker endpoint that isn't on this machine (ssh:// or tcp://
/// to anything but localhost), without any user name; None for local sockets.
pub fn remote_docker_host(endpoint: &str) -> Option<String> {
    let (scheme, rest) = endpoint.split_once("://")?;
    if !matches!(scheme, "ssh" | "tcp" | "http" | "https") {
        return None;
    }
    let host = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
    let host = host.split(['/', '?']).next().unwrap_or_default();
    let name = host.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map_or(host, |(h, _)| h);
    let name = name.trim_start_matches('[').trim_end_matches(']');
    (!name.is_empty() && !matches!(name, "localhost" | "127.0.0.1" | "::1")).then(|| name.to_string())
}

/// Run a create, handing each output line to `on_line` and killing it when
/// `cancel` is set (closing the dialog mid-create, `sendClusterStop`).
/// Backs the kubeconfig up first. Err carries (backup, message).
pub fn create(argv: &[String], kubeconfig: &Path, cancel: Arc<AtomicBool>, on_line: impl Fn(&str) + Send + Sync) -> Result<WriteDone, (Option<PathBuf>, String)> {
    use std::io::{BufRead, BufReader};
    let backup = crate::clusters::backup(kubeconfig);
    let mut cmd = crate::actions::command(&argv[0]);
    cmd.args(&argv[1..]).env("KUBECONFIG", kubeconfig).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Err((backup, format!("could not start {}: {e}", argv[0]))),
    };
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let status = std::thread::scope(|sc| {
        let pump = |r: Box<dyn std::io::Read + Send>| {
            for line in BufReader::new(r).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line).trim_end_matches('\r').to_string();
                if !line.is_empty() {
                    on_line(&line);
                }
            }
        };
        if let Some(o) = out {
            sc.spawn(move || pump(Box::new(o)));
        }
        if let Some(e) = err {
            sc.spawn(move || pump(Box::new(e)));
        }
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
            }
            match child.try_wait() {
                Ok(Some(s)) => break Ok(s),
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
                Err(e) => break Err(e),
            }
        }
    });
    match status {
        Ok(s) if s.success() => Ok(WriteDone { context: None, backup }),
        Ok(_) if cancel.load(Ordering::Relaxed) => Err((backup, "Cancelled.".into())),
        Ok(s) => Err((backup, format!("{} exited with code {}", argv[0], s.code().unwrap_or(-1)))),
        Err(e) => Err((backup, e.to_string())),
    }
}

// ── the install hints' small helpers (ConnectWizard.tsx) ────────────────────

/// `pkgLabel`: the package manager a command leans on.
pub fn pkg_label(command: &str) -> &str {
    let first = command.split_whitespace().next().unwrap_or("");
    match first {
        "brew" => "Homebrew",
        "snap" => "Snap",
        "scoop" => "Scoop",
        "apt" => "APT",
        "choco" => "Chocolatey",
        "winget" => "winget",
        f => f,
    }
}

/// `splitCommand`: "primary   # or: alt" → (primary, alt).
pub fn split_command(command: &str) -> (String, Option<String>) {
    match command.find('#') {
        None => (command.trim().to_string(), None),
        Some(i) => {
            let primary = command[..i].trim().to_string();
            let mut alt = command[i + 1..].trim();
            let lc = alt.to_lowercase();
            if lc.starts_with("or:") {
                alt = alt[3..].trim_start();
            } else if lc.starts_with("or ") {
                alt = alt[3..].trim_start();
            }
            let alt = alt.trim();
            (primary, (!alt.is_empty()).then(|| alt.to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn p(pairs: &[(&str, &str)]) -> Params {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }
    fn d(id: ProviderId) -> &'static Descriptor {
        PROVIDERS.iter().find(|d| d.id == id).unwrap()
    }
    /// A fake runner: "bin arg arg" → Out; anything else is "not found".
    fn fake(table: &[(&str, bool, &str)]) -> impl Fn(&str, &[String]) -> Out + Sync {
        let m: HashMap<String, (bool, String)> = table.iter().map(|(k, ok, out)| (k.to_string(), (*ok, out.to_string()))).collect();
        move |bin: &str, args: &[String]| {
            let key = std::iter::once(bin.to_string()).chain(args.iter().cloned()).collect::<Vec<_>>().join(" ");
            match m.get(&key) {
                Some((ok, out)) => Out { ok: *ok, stdout: if *ok { out.clone() } else { String::new() }, stderr: if *ok { String::new() } else { out.clone() } },
                None => Out { ok: false, stdout: String::new(), stderr: format!("could not start {bin}") },
            }
        }
    }

    #[test]
    fn providers_in_electrons_order() {
        let names: Vec<_> = PROVIDERS.iter().map(|d| d.display_name).collect();
        assert_eq!(names, ["DigitalOcean", "Amazon EKS", "Google GKE", "Azure AKS"]);
        for d in &PROVIDERS {
            assert_ne!(crate::assets::icon_path(d.icon), "icons/x.svg", "{}", d.icon);
        }
    }

    #[test]
    fn connect_commands_match_the_descriptors() {
        let c = CloudCluster { id: "abc-123".into(), name: "prod".into(), region: "nyc1".into(), ..Default::default() };
        let j = |v: Vec<Vec<String>>| v.iter().map(|s| s.join(" ")).collect::<Vec<_>>();
        assert_eq!(j(connect_steps(d(ProviderId::DigitalOcean), &c, &p(&[]))), ["doctl kubernetes cluster kubeconfig save abc-123"]);
        assert_eq!(j(connect_steps(d(ProviderId::Aws), &c, &p(&[("region", "eu-west-1")]))), ["aws eks update-kubeconfig --region eu-west-1 --name prod"]);
        let g = CloudCluster { location: Some("us-central1".into()), ..c.clone() };
        assert_eq!(j(connect_steps(d(ProviderId::Gcp), &g, &p(&[("project", "my-proj")]))), ["gcloud container clusters get-credentials prod --location us-central1 --project my-proj"]);
        let a = CloudCluster { resource_group: Some("rg-1".into()), ..c };
        assert_eq!(
            j(connect_steps(d(ProviderId::Azure), &a, &p(&[]))),
            ["az aks get-credentials --resource-group rg-1 --name prod", "kubelogin convert-kubeconfig -l azurecli"]
        );
        let shown = show_step(Path::new("/tmp/kube config"), &connect_steps(d(ProviderId::DigitalOcean), &CloudCluster { id: "x".into(), ..Default::default() }, &p(&[]))[0]);
        assert_eq!(shown, "KUBECONFIG='/tmp/kube config' doctl kubernetes cluster kubeconfig save x");
    }

    #[test]
    fn list_args_and_parsing() {
        assert_eq!(list_args(d(ProviderId::Aws), &p(&[("region", "us-east-1")])).join(" "), "eks list-clusters --region us-east-1 --output json");
        assert_eq!(list_args(d(ProviderId::Gcp), &p(&[("project", "x")])).join(" "), "container clusters list --project x --format=json");
        let doo = parse_clusters(d(ProviderId::DigitalOcean), r#"[{"id":"i1","name":"n1","region":"fra1"}]"#).unwrap();
        assert_eq!(doo, [CloudCluster { id: "i1".into(), name: "n1".into(), region: "fra1".into(), ..Default::default() }]);
        let az = parse_clusters(d(ProviderId::Azure), r#"[{"name":"a","location":"eastus","resourceGroup":"rg"}]"#).unwrap();
        assert_eq!(az[0].resource_group.as_deref(), Some("rg"));
        assert!(parse_clusters(d(ProviderId::Gcp), "not json").is_err());
        // EKS lists names only; the wizard fills the region from the param.
        let run = fake(&[("aws eks list-clusters --region eu-west-1 --output json", true, r#"{"clusters":["a","b"]}"#)]);
        let got = list(d(ProviderId::Aws), &p(&[("region", "eu-west-1")]), &run).unwrap();
        assert_eq!(got.iter().map(|c| (c.name.as_str(), c.region.as_str())).collect::<Vec<_>>(), [("a", "eu-west-1"), ("b", "eu-west-1")]);
        let run = fake(&[("aws eks list-clusters --region x --output json", false, "AccessDenied")]);
        assert_eq!(list(d(ProviderId::Aws), &p(&[("region", "x")]), &run).unwrap_err(), "AccessDenied");
    }

    #[test]
    fn accounts_parse_like_electron() {
        assert_eq!(parse_account(d(ProviderId::DigitalOcean), r#"{"email":"a@b.c"}"#).as_deref(), Some("a@b.c"));
        assert_eq!(parse_account(d(ProviderId::Aws), r#"{"Account":"1","Arn":"arn:aws:iam::1:user/x"}"#).as_deref(), Some("arn:aws:iam::1:user/x"));
        assert_eq!(parse_account(d(ProviderId::Gcp), "(unset)\n"), None);
        assert_eq!(parse_account(d(ProviderId::Gcp), "me@x.com\n").as_deref(), Some("me@x.com"));
        assert_eq!(parse_account(d(ProviderId::Azure), r#"{"user":{"name":"me"}}"#).as_deref(), Some("me"));
        assert_eq!(parse_account(d(ProviderId::Azure), "garbage"), None);
    }

    #[test]
    fn check_decides_the_next_step() {
        let none = fake(&[]);
        let c = check(d(ProviderId::DigitalOcean), &none);
        assert_eq!(next_step(&c), WizardStep::NeedsCli);
        let no_plugin = fake(&[("gcloud --version", true, "Google Cloud SDK")]);
        assert_eq!(next_step(&check(d(ProviderId::Gcp), &no_plugin)), WizardStep::NeedsExtra);
        let logged_out = fake(&[("doctl version", true, "doctl 1"), ("doctl account get -o json", false, "401")]);
        assert_eq!(next_step(&check(d(ProviderId::DigitalOcean), &logged_out)), WizardStep::NeedsLogin);
        let ready = fake(&[("doctl version", true, ""), ("doctl account get -o json", true, r#"{"email":"me@x"}"#)]);
        let c = check(d(ProviderId::DigitalOcean), &ready);
        assert_eq!((next_step(&c), c.account.as_deref()), (WizardStep::Ready, Some("me@x")));
        // An auth call that succeeds but names nobody is not signed in.
        let empty = fake(&[("gcloud --version", true, ""), ("gke-gcloud-auth-plugin --version", true, ""), ("gcloud config get-value account", true, "(unset)")]);
        assert_eq!(next_step(&check(d(ProviderId::Gcp), &empty)), WizardStep::NeedsLogin);
    }

    #[test]
    fn param_options_lead_with_the_default() {
        let aws = d(ProviderId::Aws);
        let run = fake(&[("aws configure get region", true, "eu-west-1\n")]);
        let (opts, def) = param_options(aws, &aws.required_params[0], &run);
        assert_eq!(def.as_deref(), Some("eu-west-1"));
        assert_eq!(opts.len(), AWS_REGIONS.len());
        let gcp = d(ProviderId::Gcp);
        let run = fake(&[("gcloud projects list --format=value(projectId)", true, "a\nb\n"), ("gcloud config get-value project", true, "c")]);
        assert_eq!(param_options(gcp, &gcp.required_params[0], &run), (vec!["c".to_string(), "a".into(), "b".into()], Some("c".into())));
    }

    #[test]
    fn error_hints() {
        assert_eq!(diagnose(d(ProviderId::Aws), "An error occurred (AccessDenied) when calling").unwrap().title, "Your AWS identity can't access EKS");
        assert_eq!(diagnose(d(ProviderId::Gcp), "Kubernetes Engine API has not been used in project").unwrap().title, "The Kubernetes Engine API isn't enabled");
        assert!(diagnose(d(ProviderId::DigitalOcean), "anything").is_none());
    }

    #[test]
    fn install_helpers() {
        assert_eq!(pkg_label("brew install doctl"), "Homebrew");
        assert_eq!(pkg_label("msiexec.exe /i x"), "msiexec.exe");
        assert_eq!(split_command("scoop install doctl   # or: choco install doctl"), ("scoop install doctl".into(), Some("choco install doctl".into())));
        assert_eq!(split_command("brew install x"), ("brew install x".into(), None));
    }

    #[test]
    fn local_cluster_commands() {
        assert_eq!(create_argv(Tool::Kind, "dev", "default").unwrap().join(" "), "kind create cluster --name dev");
        assert_eq!(create_argv(Tool::Kind, "dev", "v1.30").unwrap().join(" "), "kind create cluster --name dev --image kindest/node:v1.30.0");
        assert_eq!(create_argv(Tool::K3d, "dev", "default").unwrap().join(" "), "k3d cluster create dev");
        assert_eq!(create_argv(Tool::K3d, "dev", "v1.29").unwrap().join(" "), "k3d cluster create dev --image rancher/k3s:v1.29.0-k3s1");
        assert_eq!(create_argv(Tool::Kind, "dev", "bogus").unwrap().join(" "), "kind create cluster --name dev");
        assert!(create_argv(Tool::Kind, "Dev", "default").is_err());
        assert_eq!(created_context(Tool::K3d, "dev"), "k3d-dev");
        assert_eq!(name_error(""), Some("Enter a cluster name."));
        assert_eq!(name_error("-a"), Some("Lowercase letters, digits, dashes only."));
        assert_eq!(name_error("a-"), Some("Lowercase letters, digits, dashes only."));
        assert_eq!(name_error(&"a".repeat(51)), Some("Name is too long (50 max)."));
        assert_eq!(name_error("a"), None);
        assert_eq!(name_error("my-dev-2"), None);
    }

    #[test]
    fn tool_detection() {
        let run = fake(&[("kind version", true, "kind v0.32"), ("docker info", false, "Cannot connect"), ("brew --version", true, "Homebrew")]);
        let t = detect_tools(Os::Mac, &run);
        assert_eq!(t, ClusterTools { kind: true, k3d: false, docker_running: false, remote_docker: None, os: Os::Mac, installer: Some((Manager::Brew, true)) });
        assert!(!t.ready());
        let run = fake(&[("k3d version", true, ""), ("docker info", true, "")]);
        let t = detect_tools(Os::Linux, &run);
        assert!(t.ready() && t.has(Tool::K3d) && !t.has(Tool::Kind) && t.installer.is_none());
        let t = detect_tools(Os::Windows, &fake(&[]));
        assert_eq!(t.installer, Some((Manager::Winget, false)));
        assert_eq!(tool_install(Tool::K3d, Os::Windows), ("choco install k3d", Some(Manager::Choco)));
        assert_eq!(docker_start(Os::Linux), Ok("sudo systemctl start docker"));
    }

    #[test]
    fn remote_docker_endpoints() {
        assert_eq!(remote_docker_host("unix:///var/run/docker.sock"), None);
        assert_eq!(remote_docker_host("npipe:////./pipe/docker_engine"), None);
        assert_eq!(remote_docker_host("tcp://127.0.0.1:2375"), None);
        assert_eq!(remote_docker_host("tcp://localhost:2375"), None);
        assert_eq!(remote_docker_host("ssh://builder"), Some("builder".into()));
        assert_eq!(remote_docker_host("ssh://me@10.0.0.5:22"), Some("10.0.0.5".into()));
        assert_eq!(remote_docker_host("tcp://docker.internal:2376/"), Some("docker.internal".into()));
        assert!(docker_start(Os::Windows).is_err());
    }

    /// Runs real processes against a temp kubeconfig only (never ~/.kube/config).
    #[cfg(unix)]
    #[test]
    fn create_streams_lines_backs_up_and_cancels() {
        let dir = std::env::temp_dir().join(format!("rigel-cc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let kc = dir.join("config");
        std::fs::write(&kc, "apiVersion: v1\nkind: Config\n").unwrap();
        let seen = std::sync::Mutex::new(Vec::new());
        let argv = strs(&["sh", "-c", "echo \"$KUBECONFIG\"; echo two >&2"]);
        let r = create(&argv, &kc, Arc::new(AtomicBool::new(false)), |l| seen.lock().unwrap().push(l.to_string())).unwrap();
        let mut got = seen.into_inner().unwrap();
        got.sort();
        assert_eq!(got, [kc.display().to_string(), "two".into()]);
        assert!(r.backup.as_ref().is_some_and(|b| b.exists()));
        let r = create(&strs(&["sh", "-c", "exit 3"]), &kc, Arc::new(AtomicBool::new(false)), |_| {});
        assert_eq!(r.unwrap_err().1, "sh exited with code 3");
        let cancel = Arc::new(AtomicBool::new(true));
        let r = create(&strs(&["sleep", "30"]), &kc, cancel, |_| {});
        assert_eq!(r.unwrap_err().1, "Cancelled.");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
