//! The in-cluster assistant's install manifests, RBAC policy, credential
//! resolution and state decoding. Port of packages/k8s/src/assistant.ts,
//! rbacPolicy.ts and actionLevels.ts (the parts the Assistant page uses), and
//! of the pure request builders in apps/server/src/assistant.ts.
//!
//! Nothing here runs a command: builders return YAML, JSON or kubectl argv,
//! which the page hands to the confirm sheet.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Value, json};

// ── names ────────────────────────────────────────────────────────────────

pub const DEPLOYMENT_NAME: &str = "rigel-assistant";
pub const SECRET_NAME: &str = "rigel-assistant-token";
pub const ISSUED_AT_ANNOTATION: &str = "rigel.assistant/token-issued-at";
pub const CREDENTIALS_SECRET_NAME: &str = "rigel-assistant-credentials";
pub const AGENT_TOKEN_SECRET_KEY: &str = "RIGEL_AGENT_TOKEN";
pub const CREDENTIAL_STORE_LABEL: &str = "rigel.assistant/credential-store";
pub const CREDENTIAL_ANNOTATION_PREFIX: &str = "rigel.assistant/credential.";
pub const MANAGED_BY: &str = "app.kubernetes.io/managed-by";
pub const POD_LABEL: &str = "app.kubernetes.io/name";

/// True when labels mark an object as managed by the assistant.
pub fn is_managed(labels: &Value) -> bool {
    labels[MANAGED_BY].as_str() == Some("rigel-assistant")
}

// ── install config ─────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Role {
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
}

impl Role {
    fn new(provider: &str, model: &str, effort: Option<&str>) -> Self {
        Role { provider: provider.into(), model: model.into(), effort: effort.map(String::from) }
    }
}

pub fn default_worker() -> Role {
    Role::new("claude", "claude-sonnet-5-5", Some("high"))
}
pub fn default_supervisor() -> Role {
    Role::new("claude", "claude-opus-5-5", Some("high"))
}

#[derive(Clone, Debug)]
pub struct InstallConfig {
    pub image: String,
    pub install_namespace: String,
    /// Comma-separated namespaces to scope remediation to; empty = all.
    pub namespaces: String,
    pub worker_model: String,
    pub supervisor_model: String,
    pub poll_interval_ms: i64,
    pub max_per_resource_per_hour: i64,
    pub max_per_night: i64,
    pub max_attempts_per_incident: i64,
    pub confirm_polls: i64,
    pub worker: Option<Role>,
    pub supervisor: Option<Role>,
}

impl Default for InstallConfig {
    fn default() -> Self {
        InstallConfig {
            image: "ghcr.io/tyrelchambers/rigel-assistant:latest".into(),
            install_namespace: "default".into(),
            namespaces: String::new(),
            worker_model: "claude-sonnet-5-5".into(),
            supervisor_model: "claude-opus-5-5".into(),
            poll_interval_ms: 30000,
            max_per_resource_per_hour: 3,
            max_per_night: 20,
            max_attempts_per_incident: 3,
            confirm_polls: 2,
            worker: None,
            supervisor: None,
        }
    }
}

// ── credentials ───────────────────────────────────────────────────────────

/// (credential id, env var, default Secret, default key), in Deployment env order.
pub const CREDENTIAL_ENV: [(&str, &str, &str, &str); 7] = [
    ("claudeToken", "CLAUDE_CODE_OAUTH_TOKEN", SECRET_NAME, "token"),
    ("anthropicApiKey", "ANTHROPIC_API_KEY", CREDENTIALS_SECRET_NAME, "anthropicApiKey"),
    ("codexApiKey", "CODEX_API_KEY", CREDENTIALS_SECRET_NAME, "codexApiKey"),
    ("codexAuthContent", "CODEX_AUTH_CONTENT", CREDENTIALS_SECRET_NAME, "codexAuthContent"),
    ("geminiApiKey", "GEMINI_API_KEY", CREDENTIALS_SECRET_NAME, "geminiApiKey"),
    ("opencodeApiKey", "OPENCODE_API_KEY", CREDENTIALS_SECRET_NAME, "opencodeApiKey"),
    ("opencodeAuthContent", "OPENCODE_AUTH_CONTENT", CREDENTIALS_SECRET_NAME, "opencodeAuthContent"),
];

fn env_entry(id: &str) -> Option<&'static (&'static str, &'static str, &'static str, &'static str)> {
    CREDENTIAL_ENV.iter().find(|e| e.0 == id)
}

pub fn env_for(id: &str) -> &'static str {
    env_entry(id).map_or("", |e| e.1)
}

/// Credential values by id (plus "agentToken"). Only non-empty values count.
pub type Creds = BTreeMap<String, String>;

/// How a credential is backed: Secret name, data key, and whether it holds a value.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub secret_name: String,
    pub data_key: String,
    pub has_value: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resolution {
    pub sources: BTreeMap<String, Source>,
    pub conflicts: Vec<String>,
}

fn sname(s: &Value) -> &str {
    s["metadata"]["name"].as_str().unwrap_or("")
}

fn is_store(s: &Value) -> bool {
    s["metadata"]["labels"][CREDENTIAL_STORE_LABEL].as_str() == Some("true")
}

fn has_data(s: &Value, key: &str) -> bool {
    s["data"].get(key).and_then(Value::as_str).is_some_and(|v| !v.is_empty())
}

fn has_key(s: &Value, key: &str) -> bool {
    s["data"].as_object().is_some_and(|o| o.contains_key(key))
}

/// `resolveCredentialSources`: annotations on credential-store Secrets first
/// (alphabetically-first Secret wins, later claimants are conflicts), then the
/// legacy default Secret + key. Never reads a value, only its presence.
pub fn resolve_sources(secrets: &[&Value]) -> Resolution {
    let mut r = Resolution::default();
    let mut stores: Vec<&Value> = secrets.iter().copied().filter(|s| is_store(s)).collect();
    stores.sort_by(|a, b| sname(a).cmp(sname(b)));
    for s in stores {
        for (ann, key) in s["metadata"]["annotations"].as_object().into_iter().flatten() {
            let Some(id) = ann.strip_prefix(CREDENTIAL_ANNOTATION_PREFIX) else { continue };
            if env_entry(id).is_none() {
                continue;
            }
            if r.sources.contains_key(id) {
                if !r.conflicts.iter().any(|c| c == id) {
                    r.conflicts.push(id.into());
                }
                continue;
            }
            let key = key.as_str().unwrap_or("").to_string();
            r.sources.insert(id.into(), Source { secret_name: sname(s).into(), has_value: has_data(s, &key), data_key: key });
        }
    }
    for (id, _, def_secret, def_key) in CREDENTIAL_ENV {
        if r.sources.contains_key(id) {
            continue;
        }
        let Some(s) = secrets.iter().find(|s| sname(s) == def_secret) else { continue };
        if !has_key(s, def_key) {
            continue;
        }
        r.sources.insert(id.into(), Source { secret_name: def_secret.into(), data_key: def_key.into(), has_value: has_data(s, def_key) });
    }
    r
}

fn claimants(secrets: &[&Value], id: &str) -> Vec<String> {
    let ann = format!("{CREDENTIAL_ANNOTATION_PREFIX}{id}");
    let mut v: Vec<String> = secrets
        .iter()
        .filter(|s| is_store(s) && s["metadata"]["annotations"].get(&ann).is_some())
        .map(|s| sname(s).to_string())
        .collect();
    v.sort();
    v
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// `credentialSourceCommands`: point `id` at `secret`/`key`, single owner.
pub fn source_commands(id: &str, secret: &str, key: &str, current: &[&Value], ns: &str) -> Vec<Vec<String>> {
    let ann = format!("{CREDENTIAL_ANNOTATION_PREFIX}{id}");
    let mut cmds = vec![
        strs(&["label", "secret", secret, &format!("{CREDENTIAL_STORE_LABEL}=true"), "--overwrite", "-n", ns]),
        strs(&["annotate", "secret", secret, &format!("{ann}={key}"), "--overwrite", "-n", ns]),
    ];
    for other in claimants(current, id) {
        if other != secret {
            cmds.push(strs(&["annotate", "secret", &other, &format!("{ann}-"), "-n", ns]));
        }
    }
    cmds
}

/// `clearCredentialSourceCommands`: drop the annotation from every claimant but
/// the managed default.
pub fn clear_source_commands(id: &str, current: &[&Value], ns: &str) -> Vec<Vec<String>> {
    let ann = format!("{CREDENTIAL_ANNOTATION_PREFIX}{id}");
    let managed = env_entry(id).map(|e| e.2);
    claimants(current, id)
        .into_iter()
        .filter(|n| Some(n.as_str()) != managed)
        .map(|n| strs(&["annotate", "secret", &n, &format!("{ann}-"), "-n", ns]))
        .collect()
}

/// `reconcileCommands`: stamp a legacy install's fallback sources explicitly.
pub fn reconcile_commands(secrets: &[&Value], ns: &str) -> Vec<Vec<String>> {
    let mut claimed: BTreeSet<String> = BTreeSet::new();
    for s in secrets.iter().filter(|s| is_store(s)) {
        for ann in s["metadata"]["annotations"].as_object().into_iter().flatten().map(|(k, _)| k) {
            if let Some(id) = ann.strip_prefix(CREDENTIAL_ANNOTATION_PREFIX).filter(|id| env_entry(id).is_some()) {
                claimed.insert(id.into());
            }
        }
    }
    let mut labelled: BTreeSet<&str> = BTreeSet::new();
    let mut cmds = Vec::new();
    for (id, _, def_secret, def_key) in CREDENTIAL_ENV {
        if claimed.contains(id) {
            continue;
        }
        let Some(s) = secrets.iter().find(|s| sname(s) == def_secret) else { continue };
        if !has_key(s, def_key) {
            continue;
        }
        if labelled.insert(def_secret) {
            cmds.push(strs(&["label", "secret", def_secret, &format!("{CREDENTIAL_STORE_LABEL}=true"), "--overwrite", "-n", ns]));
        }
        cmds.push(strs(&["annotate", "secret", def_secret, &format!("{CREDENTIAL_ANNOTATION_PREFIX}{id}={def_key}"), "--overwrite", "-n", ns]));
    }
    cmds
}

/// `credentialEnvPatch`: repoint one credential's env var (strategic merge by name).
pub fn credential_env_patch(id: &str, secret: &str, key: &str) -> String {
    let env = env_for(id);
    json!({"spec": {"template": {"spec": {"containers": [{"name": "agent", "env": [
        {"name": env, "valueFrom": {"secretKeyRef": {"name": secret, "key": key, "optional": true}}}
    ]}]}}}})
    .to_string()
}

/// The managed default (Secret, key) for a credential id.
pub fn default_source(id: &str) -> (&'static str, &'static str) {
    env_entry(id).map_or(("", ""), |e| (e.2, e.3))
}

// ── manifests (byte-for-byte with assistant.ts) ────────────────────────────

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn namespace_yaml(ns: &str) -> String {
    format!("apiVersion: v1\nkind: Namespace\nmetadata:\n  name: {ns}\n  labels:\n    app.kubernetes.io/managed-by: rigel-assistant")
}

/// The token Secret. `token` None renders a placeholder for the confirm sheet.
pub fn secret_yaml(token: Option<&str>, issued_at: &str, ns: &str) -> String {
    let value = token.map_or_else(hidden, escape);
    format!(
        "apiVersion: v1\nkind: Secret\nmetadata:\n  name: {SECRET_NAME}\n  namespace: {ns}\n  labels:\n    app.kubernetes.io/managed-by: rigel-assistant\n    {CREDENTIAL_STORE_LABEL}: \"true\"\n  annotations:\n    {ISSUED_AT_ANNOTATION}: \"{issued_at}\"\n    {CREDENTIAL_ANNOTATION_PREFIX}claudeToken: \"token\"\ntype: Opaque\nstringData:\n  token: \"{value}\""
    )
}

fn hidden() -> String {
    "•••••• (hidden)".into()
}

/// The multi-key credentials Secret: only the non-empty keys. `redact` swaps
/// every value for a placeholder (what the confirm sheet shows).
pub fn credentials_secret_yaml(creds: &Creds, ns: &str, redact: bool) -> String {
    let val = |v: &str| if redact { hidden() } else { escape(v) };
    let mut lines = Vec::new();
    let mut anns = Vec::new();
    for (id, ..) in CREDENTIAL_ENV {
        if let Some(v) = creds.get(id).filter(|v| !v.trim().is_empty()) {
            lines.push(format!("  {id}: \"{}\"", val(v)));
            anns.push(format!("    {CREDENTIAL_ANNOTATION_PREFIX}{id}: \"{id}\""));
        }
    }
    if let Some(v) = creds.get("agentToken").filter(|v| !v.trim().is_empty()) {
        lines.push(format!("  {AGENT_TOKEN_SECRET_KEY}: \"{}\"", val(v)));
    }
    let string_data = if lines.is_empty() { "stringData: {}".to_string() } else { format!("stringData:\n{}", lines.join("\n")) };
    let ann_block = if anns.is_empty() { String::new() } else { format!("\n  annotations:\n{}", anns.join("\n")) };
    format!(
        "apiVersion: v1\nkind: Secret\nmetadata:\n  name: {CREDENTIALS_SECRET_NAME}\n  namespace: {ns}\n  labels:\n    app.kubernetes.io/managed-by: rigel-assistant\n    {CREDENTIAL_STORE_LABEL}: \"true\"{ann_block}\ntype: Opaque\n{string_data}"
    )
}

/// The assistant's ClusterRole: full access. Its limits are its judgment and
/// the fixed floor in the agent, not RBAC.
const FULL_ACCESS_RULES: &str = "  - apiGroups: [\"*\"]\n    resources: [\"*\"]\n    verbs: [\"*\"]\n  - nonResourceURLs: [\"*\"]\n    verbs: [\"*\"]";

pub fn rbac(ns: &str) -> String {
    let rules = FULL_ACCESS_RULES;
    format!(
        r#"apiVersion: v1
kind: ServiceAccount
metadata:
  name: rigel-assistant
  namespace: {ns}
  labels:
    app.kubernetes.io/managed-by: rigel-assistant
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: rigel-assistant
  labels:
    app.kubernetes.io/managed-by: rigel-assistant
rules:
{rules}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata:
  name: rigel-assistant
  labels:
    app.kubernetes.io/managed-by: rigel-assistant
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: ClusterRole
  name: rigel-assistant
subjects:
  - kind: ServiceAccount
    name: rigel-assistant
    namespace: {ns}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: rigel-assistant-state
  namespace: {ns}
  labels:
    app.kubernetes.io/managed-by: rigel-assistant
rules:
  - apiGroups: [""]
    resources: [configmaps]
    resourceNames: [assistant-config, assistant-state, assistant-backups]
    verbs: [get, update, patch]
  - apiGroups: [""]
    resources: [configmaps]
    verbs: [create, delete]
  - apiGroups: ["batch"]
    resources: [jobs]
    verbs: [create, delete, get, list, watch]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: RoleBinding
metadata:
  name: rigel-assistant-state
  namespace: {ns}
  labels:
    app.kubernetes.io/managed-by: rigel-assistant
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: Role
  name: rigel-assistant-state
subjects:
  - kind: ServiceAccount
    name: rigel-assistant
    namespace: {ns}
---
apiVersion: v1
kind: ServiceAccount
metadata:
  name: rigel-fix-runner
  namespace: {ns}
  labels:
    app.kubernetes.io/name: rigel-fix-runner
    app.kubernetes.io/managed-by: rigel-assistant
automountServiceAccountToken: false"#
    )
}

pub fn config_maps(c: &InstallConfig) -> String {
    let ns = &c.install_namespace;
    let worker = c.worker.clone().unwrap_or_else(|| Role::new("claude", &c.worker_model, None));
    let supervisor = c.supervisor.clone().unwrap_or_else(|| Role::new("claude", &c.supervisor_model, None));
    let mut role_lines = vec![format!("  workerProvider: {}", worker.provider), format!("  workerModel: {}", worker.model)];
    if let Some(e) = worker.effort.as_ref().filter(|e| !e.is_empty()) {
        role_lines.push(format!("  workerEffort: {e}"));
    }
    role_lines.push(format!("  supervisorProvider: {}", supervisor.provider));
    role_lines.push(format!("  supervisorModel: {}", supervisor.model));
    if let Some(e) = supervisor.effort.as_ref().filter(|e| !e.is_empty()) {
        role_lines.push(format!("  supervisorEffort: {e}"));
    }
    let ns_list = c.namespaces.split(',').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
    let limit_lines = [
        format!("  pollIntervalMs: \"{}\"", c.poll_interval_ms),
        format!("  maxPerResourcePerHour: \"{}\"", c.max_per_resource_per_hour),
        format!("  maxPerNight: \"{}\"", c.max_per_night),
        format!("  maxAttemptsPerIncident: \"{}\"", c.max_attempts_per_incident),
        format!("  confirmPolls: \"{}\"", c.confirm_polls),
        format!("  namespaces: \"{ns_list}\""),
    ]
    .join("\n");
    let role_lines = role_lines.join("\n");
    format!(
        r#"apiVersion: v1
kind: ConfigMap
metadata:
  name: assistant-config
  namespace: {ns}
  labels:
    app.kubernetes.io/managed-by: rigel-assistant
data:
  enabled: "true"
  # Seed advisory (observe + queue + notify, no autonomous action). Turning on
  # autonomy is only ever reachable through setMode, which is Pro-gated — so a
  # fresh install never grants autonomous remediation without an entitled opt-in.
  mode: "advisory"
{role_lines}
{limit_lines}
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: assistant-state
  namespace: {ns}
  labels:
    app.kubernetes.io/managed-by: rigel-assistant
data: {{}}
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: assistant-backups
  namespace: {ns}
  labels:
    app.kubernetes.io/managed-by: rigel-assistant
data: {{}}"#
    )
}

fn credential_env_yaml() -> String {
    let comment = "            # Provider API keys from the multi-key credentials Secret. Each is\n            # optional so a missing credential never blocks startup; the matching\n            # bridge fails closed at run time if its role's provider has no key.";
    CREDENTIAL_ENV
        .iter()
        .enumerate()
        .map(|(i, (_, env, secret, key))| {
            let block = format!("            - name: {env}\n              valueFrom:\n                secretKeyRef:\n                  name: {secret}\n                  key: {key}\n                  optional: true");
            if i == 1 { format!("{comment}\n{block}") } else { block }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn deployment(c: &InstallConfig) -> String {
    let env = credential_env_yaml();
    let (img, ns) = (&c.image, &c.install_namespace);
    format!(
        r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: rigel-assistant
  namespace: {ns}
  labels:
    app.kubernetes.io/name: rigel-assistant
    app.kubernetes.io/managed-by: rigel-assistant
spec:
  replicas: 1
  strategy:
    type: Recreate
  selector:
    matchLabels:
      app.kubernetes.io/name: rigel-assistant
  template:
    metadata:
      labels:
        app.kubernetes.io/name: rigel-assistant
    spec:
      serviceAccountName: rigel-assistant
      securityContext:
        runAsNonRoot: true
        runAsUser: 1000
        runAsGroup: 1000
        fsGroup: 1000
        # Unconfined is required: Claude Code's Bun runtime crashes during
        # GC under RuntimeDefault on kernel 6.17 (it needs thread-suspension
        # syscalls the default profile filters). The container still runs
        # non-root with every capability dropped.
        seccompProfile:
          type: Unconfined
      containers:
        - name: agent
          image: "{img}"
          imagePullPolicy: IfNotPresent
          env:
{env}
            - name: HOME
              value: /home/agent
            # Notes, sessions and the change journal live on the data volume.
            - name: RIGEL_WORKDIR
              value: /home/agent/workspace
            - name: RIGEL_SPOOL
              value: /home/agent/spool
            - name: RIGEL_API_PORT
              value: "8080"
            - name: WORKER_MODEL
              value: "{wm}"
            - name: SUPERVISOR_MODEL
              value: "{sm}"
            - name: POLL_INTERVAL_MS
              value: "{poll}"
            - name: MAX_PER_RESOURCE_PER_HOUR
              value: "{mprh}"
            - name: MAX_PER_NIGHT
              value: "{mpn}"
            - name: MAX_ATTEMPTS_PER_INCIDENT
              value: "{mapi}"
            - name: CONFIRM_POLLS
              value: "{cp}"
            - name: NAMESPACES
              value: "{nss}"
            # The one-shot fix-runner Job runs the SAME image as the agent so an
            # approved fix PR is opened by the exact reviewed code (CI pins the
            # immutable per-sha tag via kubectl set image — see agent-build.yml).
            - name: RIGEL_FIX_RUNNER_IMAGE
              value: "{img}"
            # State/config/backups live in the install namespace (that's where
            # the RBAC Role and the pre-created ConfigMaps are, and where the web
            # panel reads them). Without this the agent defaults to "default" and,
            # when installed elsewhere, can never write its state — leaving the
            # panel stuck on "Setting up the assistant…".
            - name: STATE_NAMESPACE
              value: "{ns}"
            - name: MATRIX_ACCESS_TOKEN
              valueFrom:
                secretKeyRef:
                  name: rigel-matrix-token
                  key: accessToken
                  optional: true
            - name: {AGENT_TOKEN_SECRET_KEY}
              valueFrom:
                secretKeyRef:
                  name: {CREDENTIALS_SECRET_NAME}
                  key: {AGENT_TOKEN_SECRET_KEY}
                  optional: true
          ports:
            - name: api
              containerPort: 8080
          securityContext:
            allowPrivilegeEscalation: false
            capabilities:
              drop: ["ALL"]
          volumeMounts:
            - name: agent-home
              mountPath: /home/agent
          resources:
            requests:
              cpu: 50m
              memory: 256Mi
            limits:
              cpu: "2"
              memory: 2Gi
      volumes:
        - name: agent-home
          persistentVolumeClaim:
            claimName: rigel-assistant-data"#,
        wm = c.worker_model,
        sm = c.supervisor_model,
        poll = c.poll_interval_ms,
        mprh = c.max_per_resource_per_hour,
        mpn = c.max_per_night,
        mapi = c.max_attempts_per_incident,
        cp = c.confirm_polls,
        nss = c.namespaces,
    )
}

pub fn pvc(c: &InstallConfig) -> String {
    format!(
        "apiVersion: v1\nkind: PersistentVolumeClaim\nmetadata:\n  name: rigel-assistant-data\n  namespace: {}\n  labels:\n    app.kubernetes.io/name: rigel-assistant\n    app.kubernetes.io/managed-by: rigel-assistant\nspec:\n  accessModes:\n    - ReadWriteOnce\n  resources:\n    requests:\n      storage: 1Gi",
        c.install_namespace
    )
}

/// The in-cluster API the app talks to (chat, cases, notes) and Alertmanager posts to.
pub fn service(c: &InstallConfig) -> String {
    format!(
        "apiVersion: v1\nkind: Service\nmetadata:\n  name: rigel-assistant\n  namespace: {}\n  labels:\n    app.kubernetes.io/name: rigel-assistant\n    app.kubernetes.io/managed-by: rigel-assistant\nspec:\n  selector:\n    app.kubernetes.io/name: rigel-assistant\n  ports:\n    - name: api\n      port: 8080\n      targetPort: api",
        c.install_namespace
    )
}

/// The previewable manifest: RBAC + ConfigMaps + PVC + Deployment + Service (no Secret).
pub fn manifest_yaml(c: &InstallConfig) -> String {
    [rbac(&c.install_namespace), config_maps(c), pvc(c), deployment(c), service(c)].join("\n---\n")
}

/// Brings an older install up to date without re-applying its ConfigMaps or
/// Deployment (which would reset settings and credential wiring): the RBAC
/// and Service are applied, and the Deployment gets a patch.
pub fn upgrade_action(ns: &str, container: &str) -> crate::actions::Action {
    let c = InstallConfig { install_namespace: ns.to_string(), ..Default::default() };
    let patch = json!({"spec": {"template": {"spec": {"containers": [{
        "name": container,
        "env": [
            {"name": "RIGEL_WORKDIR", "value": "/home/agent/workspace"},
            {"name": "RIGEL_SPOOL", "value": "/home/agent/spool"},
            {"name": "RIGEL_API_PORT", "value": "8080"},
        ],
        "ports": [{"name": "api", "containerPort": 8080}],
        "resources": {"requests": {"cpu": "50m", "memory": "256Mi"}, "limits": {"cpu": "2", "memory": "2Gi"}},
    }]}}}})
    .to_string();
    let mut dep = crate::actions::Action::new("command");
    dep.args = Some(strs(&["patch", "deployment", DEPLOYMENT_NAME, "-n", ns, "--type=strategic", "-p", &patch]));
    dep.label = Some("Point the assistant at its volume and open its API port".into());
    // A manifest apply can't share a batch, so the patch follows it as the
    // sheet's next step.
    crate::actions::Action {
        kind: "applyManifest".into(),
        label: Some("Upgrade the assistant: full access and its API".into()),
        manifest: Some([rbac(ns), service(&c)].join("\n---\n")),
        notice: Some("Step 1 of 2. After this applies, the sheet offers step 2, which restarts the assistant with its volume paths and API port.".into()),
        then: Some(Box::new(dep)),
        ..Default::default()
    }
}

/// Everything `installAssistant` applies, in its order, as one stream: the
/// namespace, the token Secret (when a Claude token is set), the credentials
/// Secret and the manifests. `redact` hides the Secret values.
pub fn install_stream(c: &InstallConfig, creds: &Creds, issued_at: &str, redact: bool) -> String {
    let ns = &c.install_namespace;
    let mut docs = vec![namespace_yaml(ns)];
    if let Some(t) = creds.get("claudeToken").filter(|t| !t.trim().is_empty()) {
        docs.push(secret_yaml((!redact).then_some(t.as_str()), issued_at, ns));
    }
    docs.push(credentials_secret_yaml(creds, ns, redact));
    docs.push(manifest_yaml(c));
    docs.join("\n---\n")
}

/// `setCredentialsSecrets`: the credentials Secret, plus the legacy token Secret
/// (re-stamped) when a Claude token is supplied.
pub fn credentials_stream(creds: &Creds, ns: &str, issued_at: &str, redact: bool) -> String {
    let mut docs = Vec::new();
    if let Some(t) = creds.get("claudeToken").filter(|t| !t.trim().is_empty()) {
        docs.push(secret_yaml((!redact).then_some(t.as_str()), issued_at, ns));
    }
    docs.push(credentials_secret_yaml(creds, ns, redact));
    docs.join("\n---\n")
}

/// Every object `uninstallAssistant` deletes: the manifests, then both Secrets.
pub fn uninstall_args(ns: &str) -> Vec<String> {
    let mut v = strs(&["delete", "-n", ns]);
    for r in [
        "serviceaccount/rigel-assistant",
        "clusterrole/rigel-assistant",
        "clusterrolebinding/rigel-assistant",
        "role/rigel-assistant-state",
        "rolebinding/rigel-assistant-state",
        "serviceaccount/rigel-fix-runner",
        "configmap/assistant-config",
        "configmap/assistant-state",
        "configmap/assistant-backups",
        "persistentvolumeclaim/rigel-assistant-data",
        "deployment/rigel-assistant",
        "service/rigel-assistant",
        "secret/rigel-assistant-api",
    ] {
        v.push(r.into());
    }
    v.push(format!("secret/{SECRET_NAME}"));
    v.push(format!("secret/{CREDENTIALS_SECRET_NAME}"));
    v.push("--ignore-not-found=true".into());
    v
}

/// `kubectl patch` args that merge `updates` into assistant-config's data.
/// Server side this is a read-modify-write apply; a merge patch writes the same
/// keys and leaves the others alone.
pub fn config_patch_args(ns: &str, updates: &BTreeMap<String, String>) -> Vec<String> {
    let p = json!({ "data": updates }).to_string();
    strs(&["patch", "configmap", "assistant-config", "-n", ns, "--type=merge", "-p", &p])
}

/// `clearedStateConfigMapJSON`: assistant-state with `patch` merged into state.json.
pub fn cleared_state_args(ns: &str, state_json: &str, patch: Value) -> Option<Vec<String>> {
    let mut obj: Value = serde_json::from_str(state_json).ok()?;
    let o = obj.as_object_mut()?;
    for (k, v) in patch.as_object()? {
        o.insert(k.clone(), v.clone());
    }
    let p = json!({ "data": { "state.json": obj.to_string() } }).to_string();
    Some(strs(&["patch", "configmap", "assistant-state", "-n", ns, "--type=merge", "-p", &p]))
}

// ── access ───────────────────────────────────────────────────────────────

/// The live ClusterRole grants everything (a rule with `*` groups, resources
/// and verbs). False on an install from before the assistant had full access.
pub fn has_full_access(applied_rules: &[Value]) -> bool {
    let star = |r: &Value, k: &str| r[k].as_array().is_some_and(|a| a.iter().any(|x| x == "*"));
    applied_rules.iter().any(|r| star(r, "apiGroups") && star(r, "resources") && star(r, "verbs"))
}

// ── action levels (actionLevels.ts) ──────────────────────────────────────

pub fn tier_label(tier: &str) -> String {
    match tier {
        "auto" => "Auto".into(),
        "review" => "Review".into(),
        "ask" => "Ask me".into(),
        "off" => "Off".into(),
        t => t.into(),
    }
}

// ── agent state (state.json) ─────────────────────────────────────────────

#[derive(Clone, Debug, Default)]
pub struct AuditEntry {
    pub at: String,
    pub fingerprint: String,
    pub incident: String,
    pub proposal: Option<String>,
    pub tier: String,
    pub outcome: String,
    pub detail: String,
    pub analysis: Option<String>,
    pub actor: Option<String>,
    pub command: Option<String>,
    /// Key into the assistant-backups ConfigMap (the pre-mutation snapshot).
    pub backup_ref: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Queued {
    pub at: String,
    pub incident: String,
    pub suggestion: String,
    pub reason: String,
    pub fingerprint: Option<String>,
    pub action: Option<Value>,
    pub pending: bool,
    /// The case that asked for it.
    pub case_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ClusterState {
    pub updated_at: Option<String>,
    pub audit: Vec<AuditEntry>,
    pub queue: Vec<Queued>,
    pub report: String,
    pub auto_silenced: Vec<String>,
    pub auto_silenced_reasons: HashMap<String, String>,
    /// When each was last detected (absent from older assistants).
    pub auto_silenced_seen: HashMap<String, String>,
    /// Fix PRs the agent opened (only the count is shown here).
    pub pull_requests: usize,
    /// Per-rule last-fired timestamps (`alertState.lastFiredAt`).
    pub alert_last_fired_at: HashMap<String, String>,
    /// Scheduled-digest send state (`digestState`), absent until one fired.
    pub digest_state: Option<DigestState>,
    /// The problems the assistant is working, newest first.
    pub cases: Vec<Case>,
}

/// One problem the assistant is working (the agent's `CaseRecord`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Case {
    pub id: String,
    pub title: String,
    pub scope: String,
    pub status: String,
    pub updated_at: String,
    pub report: Option<String>,
    pub ask: Option<String>,
    pub check_note: Option<String>,
    pub last_error: Option<String>,
    pub changes: u64,
    pub fingerprints: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DigestState {
    pub last_sent_at: HashMap<String, String>,
    /// (digest id, at, text) of the last generated preview.
    pub last_preview: Option<(String, String, String)>,
}

fn str_map(v: &Value) -> HashMap<String, String> {
    v.as_object().map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect()).unwrap_or_default()
}

fn opt_str(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(String::from)
}
fn req_str(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

/// `decodeClusterState`: None on a missing or unparseable blob.
pub fn decode_state(raw: Option<&str>) -> Option<ClusterState> {
    let v: Value = serde_json::from_str(raw.filter(|r| !r.is_empty())?).ok()?;
    if !v.is_object() {
        return None;
    }
    let arr = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    Some(ClusterState {
        updated_at: opt_str(&v, "updatedAt"),
        audit: arr("audit")
            .iter()
            .map(|e| AuditEntry {
                at: req_str(e, "at"),
                fingerprint: req_str(e, "fingerprint"),
                incident: req_str(e, "incident"),
                proposal: opt_str(e, "proposal"),
                tier: req_str(e, "tier"),
                outcome: req_str(e, "outcome"),
                detail: req_str(e, "detail"),
                analysis: opt_str(e, "analysis"),
                actor: opt_str(e, "actor"),
                command: opt_str(e, "command"),
                backup_ref: opt_str(e, "backupRef"),
            })
            .collect(),
        queue: arr("queue")
            .iter()
            .map(|q| Queued {
                at: req_str(q, "at"),
                incident: req_str(q, "incident"),
                suggestion: req_str(q, "suggestion"),
                reason: req_str(q, "reason"),
                fingerprint: opt_str(q, "fingerprint"),
                action: q.get("action").filter(|a| a.is_object()).cloned(),
                pending: q["pending"].as_bool() == Some(true),
                case_id: opt_str(q, "caseId"),
            })
            .collect(),
        report: v["report"].as_str().unwrap_or("").to_string(),
        auto_silenced: arr("autoSilenced").iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        auto_silenced_reasons: str_map(&v["autoSilencedReasons"]),
        auto_silenced_seen: str_map(&v["autoSilencedSeen"]),
        pull_requests: arr("pullRequests").len(),
        alert_last_fired_at: str_map(&v["alertState"]["lastFiredAt"]),
        digest_state: v["digestState"].is_object().then(|| {
            let d = &v["digestState"];
            let p = &d["lastPreview"];
            DigestState {
                last_sent_at: str_map(&d["lastSentAt"]),
                last_preview: p.is_object().then(|| (req_str(p, "id"), req_str(p, "at"), req_str(p, "text"))),
            }
        }),
        cases: {
            let mut cases: Vec<Case> = arr("cases")
                .iter()
                .filter(|c| c["id"].is_string())
                .map(|c| Case {
                    id: req_str(c, "id"),
                    title: req_str(c, "title"),
                    scope: req_str(c, "scope"),
                    status: req_str(c, "status"),
                    updated_at: req_str(c, "updatedAt"),
                    report: opt_str(c, "report"),
                    ask: opt_str(c, "ask"),
                    check_note: opt_str(c, "checkNote"),
                    last_error: opt_str(c, "lastError"),
                    changes: c["changes"].as_u64().unwrap_or(0),
                    fingerprints: c["fingerprints"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
                })
                .collect();
            // Open cases first, then the most recently touched.
            cases.sort_by(|a, b| (a.status == "resolved").cmp(&(b.status == "resolved")).then(b.updated_at.cmp(&a.updated_at)));
            cases
        },
    })
}

impl ClusterState {
    /// Drops reviewed issues that are over: no longer detected as of the
    /// assistant's last check, or naming an object that's gone.
    pub fn drop_cleared(&mut self, gone: impl Fn(&Fingerprint) -> bool) {
        let time = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok();
        let checked = self.updated_at.as_deref().and_then(time);
        let seen = &self.auto_silenced_seen;
        self.auto_silenced.retain(|fp| {
            let quiet = matches!((checked, seen.get(fp).and_then(|s| time(s))), (Some(c), Some(s)) if (c - s).num_minutes() >= 15);
            !quiet && !parse_fingerprint(fp).is_some_and(|p| gone(&p))
        });
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fingerprint {
    pub kind: String,
    pub namespace: String,
    pub name: String,
    pub reason: String,
}

/// `parseIncidentFingerprint`: `kind|ns|name|reason`, None without ns/name.
pub fn parse_fingerprint(fp: &str) -> Option<Fingerprint> {
    let p: Vec<&str> = fp.split('|').collect();
    if p.len() < 3 || p[1].is_empty() || p[2].is_empty() {
        return None;
    }
    Some(Fingerprint { kind: p[0].into(), namespace: p[1].into(), name: p[2].into(), reason: p.get(3).unwrap_or(&"").to_string() })
}

// ── assistant-config parsing ──────────────────────────────────────────────

pub type Config = BTreeMap<String, String>;

pub fn is_enabled(c: &Config) -> bool {
    c.get("enabled").map(String::as_str) != Some("false")
}

pub fn silenced(c: &Config) -> BTreeSet<String> {
    c.get("silenced").map(String::as_str).unwrap_or("").split(['\n', ',']).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// `parseRolesFromConfig`: a role with neither provider nor model is the default.
pub fn roles(c: &Config) -> (Role, Role) {
    let role = |p: &str, m: &str, e: &str, fallback: Role| {
        let (p, m, e) = (c.get(p), c.get(m), c.get(e).filter(|e| !e.is_empty()));
        if p.is_none() && m.is_none() {
            return fallback;
        }
        Role { provider: p.cloned().unwrap_or(fallback.provider), model: m.cloned().unwrap_or(fallback.model), effort: e.cloned() }
    };
    (
        role("workerProvider", "workerModel", "workerEffort", default_worker()),
        role("supervisorProvider", "supervisorModel", "supervisorEffort", default_supervisor()),
    )
}

/// Operational limits as shown in the form (strings, defaults applied).
#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    pub poll_interval_ms: String,
    pub max_per_resource_per_hour: String,
    pub max_per_night: String,
    pub max_attempts_per_incident: String,
    pub confirm_polls: String,
    pub namespaces: Vec<String>,
}

pub const LIMIT_FIELDS: [(&str, &str); 5] = [
    ("pollIntervalMs", "Poll interval (ms)"),
    ("maxPerResourcePerHour", "Max per resource / hr"),
    ("maxPerNight", "Max per night"),
    ("maxAttemptsPerIncident", "Attempts per incident"),
    ("confirmPolls", "Confirm polls"),
];

impl Limits {
    pub fn get(&self, key: &str) -> &str {
        match key {
            "pollIntervalMs" => &self.poll_interval_ms,
            "maxPerResourcePerHour" => &self.max_per_resource_per_hour,
            "maxPerNight" => &self.max_per_night,
            "maxAttemptsPerIncident" => &self.max_attempts_per_incident,
            _ => &self.confirm_polls,
        }
    }
    pub fn set(&mut self, key: &str, v: String) {
        match key {
            "pollIntervalMs" => self.poll_interval_ms = v,
            "maxPerResourcePerHour" => self.max_per_resource_per_hour = v,
            "maxPerNight" => self.max_per_night = v,
            "maxAttemptsPerIncident" => self.max_attempts_per_incident = v,
            _ => self.confirm_polls = v,
        }
    }
    /// `limitsConfigUpdates`: blank numbers are omitted; namespaces newline-joined.
    pub fn updates(&self) -> BTreeMap<String, String> {
        let mut u = BTreeMap::new();
        for (k, _) in LIMIT_FIELDS {
            let v = self.get(k).trim();
            if !v.is_empty() {
                u.insert(k.to_string(), v.to_string());
            }
        }
        u.insert("namespaces".into(), self.namespaces.join("\n"));
        u
    }
}

/// `parseLimitsFromConfig` over DEFAULT_LIMITS.
pub fn limits(c: &Config) -> Limits {
    let num = |k: &str, d: &str| c.get(k).map_or(d.to_string(), |v| v.trim().to_string());
    Limits {
        poll_interval_ms: num("pollIntervalMs", "30000"),
        max_per_resource_per_hour: num("maxPerResourcePerHour", "3"),
        max_per_night: num("maxPerNight", "20"),
        max_attempts_per_incident: num("maxAttemptsPerIncident", "3"),
        confirm_polls: num("confirmPolls", "2"),
        namespaces: c.get("namespaces").map(|n| n.split(['\n', ',']).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()).unwrap_or_default(),
    }
}

/// `roleConfigUpdates`.
pub fn role_updates(worker: &Role, supervisor: &Role) -> BTreeMap<String, String> {
    let mut u = BTreeMap::new();
    for (prefix, r) in [("worker", worker), ("supervisor", supervisor)] {
        u.insert(format!("{prefix}Provider"), r.provider.clone());
        u.insert(format!("{prefix}Model"), r.model.clone());
        if let Some(e) = r.effort.as_ref().filter(|e| !e.trim().is_empty()) {
            u.insert(format!("{prefix}Effort"), e.clone());
        }
    }
    u
}

// ── token expiry ─────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TokenLevel {
    Ok,
    Warning,
    Expired,
}

/// `parseTokenExpiry`: (days left, level) from the issued-at stamp.
pub fn token_expiry(issued_at: &str, now: chrono::DateTime<chrono::Utc>) -> Option<(i64, TokenLevel)> {
    let t = chrono::DateTime::parse_from_rfc3339(issued_at.trim()).ok()?.with_timezone(&chrono::Utc);
    let ms = (t + chrono::Duration::days(365) - now).num_milliseconds();
    let days = ms.div_euclid(86_400_000);
    let level = if days <= 0 {
        TokenLevel::Expired
    } else if days <= 30 {
        TokenLevel::Warning
    } else {
        TokenLevel::Ok
    };
    Some((days, level))
}

pub fn token_label(days: i64, level: TokenLevel) -> String {
    match level {
        TokenLevel::Expired => "expired — re-run setup-token".into(),
        _ => format!("{days}d left"),
    }
}

/// `relativeTime`: compact age ("5s", "3m", "2h", "4d"); "" when unparseable.
pub fn relative_time(iso: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    let Ok(t) = chrono::DateTime::parse_from_rfc3339(iso) else { return String::new() };
    let s = (now - t.with_timezone(&chrono::Utc)).num_seconds().max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

pub fn actor_label(actor: Option<&str>) -> Option<&'static str> {
    match actor? {
        "autonomous" => Some("Autonomous"),
        "chat" => Some("Approved by you"),
        "pr" => Some("Opened a PR"),
        "desktop" => Some("Approved on desktop"),
        _ => None,
    }
}

pub fn can_expand(detail: &str, analysis: Option<&str>) -> bool {
    analysis.is_some_and(|a| !a.is_empty()) || detail.chars().count() > 160
}

/// `validateInstall`.
pub fn validate_install(ns: &str, has_cred: bool, image: &str) -> Result<(), String> {
    if !has_cred {
        return Err("Paste the token from `claude setup-token` first.".into());
    }
    let img = image.trim();
    if img.is_empty() {
        return Err("Set a container image first.".into());
    }
    let repo = img.split(':').next().unwrap_or(img);
    if repo != repo.to_lowercase() {
        return Err("Image repository must be lowercase (Kubernetes rejects uppercase as InvalidImageName).".into());
    }
    let ns = ns.trim();
    if ns.is_empty() {
        return Err("Set an install namespace (e.g. default).".into());
    }
    if ns != ns.to_lowercase() {
        return Err("Namespace must be lowercase.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rbac_matches_generated_snapshot() {
        let expected = format!(
            "# GENERATED from packages/k8s rbac() — do not edit by hand.\n# Regenerate: UPDATE_RBAC=1 pnpm -C packages/k8s exec vitest run rbacManifest\n# The assistant has full access; its limits are its judgment and the fixed floor in the agent.\n{}\n",
            rbac("default")
        );
        assert_eq!(include_str!("../../../agent/manifests/rbac.yaml"), expected);
    }

    #[test]
    fn manifest_grants_full_access_and_exposes_the_api() {
        let y = manifest_yaml(&InstallConfig::default());
        assert!(y.contains("  - apiGroups: [\"*\"]\n    resources: [\"*\"]\n    verbs: [\"*\"]"));
        assert!(y.contains("kind: Service\n"));
        assert!(y.contains("name: RIGEL_WORKDIR"));
        assert!(!y.contains("rbacPolicy"));
        assert!(uninstall_args("x").contains(&"service/rigel-assistant".to_string()));
    }

    #[test]
    fn credentials_secret_only_non_empty_and_escaped() {
        let mut c = Creds::new();
        c.insert("geminiApiKey".into(), "g-123".into());
        c.insert("codexApiKey".into(), "".into());
        let y = credentials_secret_yaml(&c, "default", false);
        assert!(y.contains("geminiApiKey: \"g-123\""));
        assert!(!y.contains("codexApiKey"));
        assert!(y.contains("rigel.assistant/credential.geminiApiKey: \"geminiApiKey\""));
        let mut c = Creds::new();
        c.insert("opencodeAuthContent".into(), "a\"b\\c".into());
        assert!(credentials_secret_yaml(&c, "agents", false).contains("opencodeAuthContent: \"a\\\"b\\\\c\""));
        assert!(!credentials_secret_yaml(&c, "agents", true).contains("a\\\"b"));
        assert!(credentials_secret_yaml(&Creds::new(), "x", false).ends_with("stringData: {}"));
    }

    #[test]
    fn install_stream_hides_secrets_when_redacted() {
        let mut c = Creds::new();
        c.insert("claudeToken".into(), "sk-secret".into());
        let cfg = InstallConfig::default();
        let shown = install_stream(&cfg, &c, "2026-01-01T00:00:00.000Z", true);
        assert!(!shown.contains("sk-secret"));
        assert!(shown.starts_with("apiVersion: v1\nkind: Namespace"));
        let real = install_stream(&cfg, &c, "2026-01-01T00:00:00.000Z", false);
        assert!(real.contains("token: \"sk-secret\""));
        assert!(real.contains("kind: Deployment"));
        assert!(real.contains("kind: Service"));
    }

    fn secret(name: &str, labels: Value, anns: Value, data: Value) -> Value {
        json!({"metadata": {"name": name, "labels": labels, "annotations": anns}, "data": data})
    }

    #[test]
    fn resolution_annotations_win_and_conflicts_reported() {
        let a = secret("a-byo", json!({CREDENTIAL_STORE_LABEL: "true"}), json!({"rigel.assistant/credential.geminiApiKey": "k"}), json!({"k": "eA=="}));
        let b = secret("b-byo", json!({CREDENTIAL_STORE_LABEL: "true"}), json!({"rigel.assistant/credential.geminiApiKey": "k2"}), json!({"k2": ""}));
        let legacy = secret(SECRET_NAME, json!({}), json!({}), json!({"token": "dA=="}));
        let r = resolve_sources(&[&b, &a, &legacy]);
        assert_eq!(r.sources["geminiApiKey"].secret_name, "a-byo");
        assert!(r.sources["geminiApiKey"].has_value);
        assert_eq!(r.conflicts, vec!["geminiApiKey".to_string()]);
        assert_eq!(r.sources["claudeToken"], Source { secret_name: SECRET_NAME.into(), data_key: "token".into(), has_value: true });
        // Legacy install: reconcile stamps the default, once per Secret.
        let cmds = reconcile_commands(&[&legacy], "ns");
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0][0], "label");
        assert_eq!(cmds[1][3], "rigel.assistant/credential.claudeToken=token");
        assert!(reconcile_commands(&[&a], "ns").is_empty());
    }

    #[test]
    fn source_commands_strip_other_claimants() {
        let a = secret("a", json!({CREDENTIAL_STORE_LABEL: "true"}), json!({"rigel.assistant/credential.codexApiKey": "x"}), json!({}));
        let cmds = source_commands("codexApiKey", "mine", "key", &[&a], "ns");
        assert_eq!(cmds.len(), 3);
        assert_eq!(cmds[2], strs(&["annotate", "secret", "a", "rigel.assistant/credential.codexApiKey-", "-n", "ns"]));
        let managed = secret(CREDENTIALS_SECRET_NAME, json!({CREDENTIAL_STORE_LABEL: "true"}), json!({"rigel.assistant/credential.codexApiKey": "codexApiKey"}), json!({}));
        let clear = clear_source_commands("codexApiKey", &[&a, &managed], "ns");
        assert_eq!(clear.len(), 1);
        assert_eq!(clear[0][2], "a");
    }

    #[test]
    fn decode_state_defaults_and_fingerprints() {
        assert!(decode_state(None).is_none());
        assert!(decode_state(Some("nope")).is_none());
        let s = decode_state(Some(r#"{"report":"r","audit":[{"at":"x","fingerprint":"unhealthyPod|ns|p|CrashLoopBackOff","incident":"i","tier":"auto","outcome":"success","detail":"d"}]}"#)).unwrap();
        assert_eq!(s.report, "r");
        assert_eq!(s.audit.len(), 1);
        assert!(s.queue.is_empty());
        let fp = parse_fingerprint(&s.audit[0].fingerprint).unwrap();
        assert_eq!((fp.namespace.as_str(), fp.name.as_str(), fp.reason.as_str()), ("ns", "p", "CrashLoopBackOff"));
        assert!(parse_fingerprint("chat|someone").is_none());
    }

    #[test]
    fn config_parsing() {
        let mut c = Config::new();
        assert!(is_enabled(&c));
        assert_eq!(roles(&c).0, default_worker());
        c.insert("enabled".into(), "false".into());
        c.insert("workerProvider".into(), "codex".into());
        c.insert("namespaces".into(), "a\nb".into());
        c.insert("silenced".into(), "x,y\nz".into());
        assert!(!is_enabled(&c));
        assert_eq!(roles(&c).0, Role { provider: "codex".into(), model: "claude-sonnet-5-5".into(), effort: None });
        assert_eq!(limits(&c).namespaces, vec!["a", "b"]);
        assert_eq!(limits(&c).poll_interval_ms, "30000");
        assert_eq!(silenced(&c).len(), 3);
        let u = role_updates(&default_worker(), &Role::new("gemini", "gemini-3-pro", None));
        assert_eq!(u["workerEffort"], "high");
        assert!(!u.contains_key("supervisorEffort"));
    }

    #[test]
    fn token_expiry_levels() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z").unwrap().with_timezone(&chrono::Utc);
        assert_eq!(token_expiry("2026-05-01T00:00:00Z", now), Some((334, TokenLevel::Ok)));
        assert_eq!(token_expiry("2025-06-20T00:00:00Z", now).unwrap().1, TokenLevel::Warning);
        assert_eq!(token_expiry("2025-01-01T00:00:00Z", now).unwrap().1, TokenLevel::Expired);
        assert!(token_expiry("", now).is_none());
    }

    #[test]
    fn validation() {
        assert!(validate_install("default", true, "ghcr.io/x/y:1").is_ok());
        assert!(validate_install("default", false, "ghcr.io/x/y:1").is_err());
        assert!(validate_install("default", true, "ghcr.io/X/y:1").is_err());
        assert!(validate_install("Default", true, "ghcr.io/x/y:1").is_err());
    }

    #[test]
    fn upgrade_keeps_settings_and_decodes_cases() {
        let a = upgrade_action("ops", "agent");
        let manifest = a.manifest.clone().unwrap();
        assert!(manifest.contains("kind: ClusterRole") && manifest.contains("kind: Service"));
        assert!(!manifest.contains("kind: ConfigMap") && !manifest.contains("kind: Deployment"));
        assert!(a.then.as_ref().unwrap().args.as_ref().unwrap().iter().any(|s| s.contains("RIGEL_WORKDIR")));
        assert!(!crate::actions::is_batchable(&a));
        let s = decode_state(Some(r#"{"cases":[{"id":"a","title":"Old","scope":"cluster","status":"resolved","updatedAt":"2026-01-03","changes":1,"fingerprints":[]},{"id":"b","title":"Api down","scope":"ns:web","status":"waiting","updatedAt":"2026-01-02","ask":"Roll back?","changes":0,"fingerprints":["x"]}]}"#)).unwrap();
        assert_eq!(s.cases.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert_eq!(s.cases[0].ask.as_deref(), Some("Roll back?"));
    }

    #[test]
    fn cleared_issues_leave_the_report() {
        let raw = r#"{"updatedAt":"2026-01-02T00:00:00Z","autoSilenced":["unhealthyPod|web|gone|X","unhealthyPod|web|quiet|X","unhealthyPod|web|live|X","unhealthyPod|web|unknown|X"],"autoSilencedSeen":{"unhealthyPod|web|quiet|X":"2026-01-01T20:00:00Z","unhealthyPod|web|live|X":"2026-01-02T00:00:00Z"}}"#;
        let mut s = decode_state(Some(raw)).unwrap();
        s.drop_cleared(|f| f.name == "gone");
        assert_eq!(s.auto_silenced, ["unhealthyPod|web|live|X", "unhealthyPod|web|unknown|X"]);
    }

    #[test]
    fn full_access_detection() {
        assert!(has_full_access(&[json!({"apiGroups": ["*"], "resources": ["*"], "verbs": ["*"]})]));
        assert!(!has_full_access(&[json!({"apiGroups": [""], "resources": ["pods"], "verbs": ["get", "list"]})]));
        assert!(!has_full_access(&[]));
    }
}
