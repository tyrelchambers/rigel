//! The AI agents Rigel can drive and their per-cluster auth config, ported from
//! `apps/server/src/agentRegistry.ts`, `agentModels.ts` and the read side of
//! `agentConfig.ts`.
//!
//! The config lives in the cluster's `rigel-user-config` Secret (namespace
//! $HELMSMAN_NAMESPACE or "default"): `agents.json` holds the active agent and
//! any API keys, `claude-oauth-token` the Claude subscription token. Provider
//! logins (codex/gemini/opencode auth files) stay with the vendor CLIs.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

// ── registry (agentRegistry.ts) ────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStatus {
    Available,
    ComingSoon,
}

#[derive(Debug, Clone, Copy)]
pub struct AgentDescriptor {
    pub id: &'static str,
    /// Product name, e.g. "Claude Code".
    pub label: &'static str,
    pub vendor: &'static str,
    pub status: AgentStatus,
    /// "subscription" | "apiKey", in display order.
    pub auth_methods: &'static [&'static str],
    pub install_url: &'static str,
    pub install_label: &'static str,
}

const AGENTS: [AgentDescriptor; 4] = [
    AgentDescriptor {
        id: "claude",
        label: "Claude Code",
        vendor: "Anthropic",
        status: AgentStatus::Available,
        auth_methods: &["subscription", "apiKey"],
        install_url: "https://docs.anthropic.com/en/docs/claude-code/overview",
        install_label: "Install Claude Code",
    },
    AgentDescriptor {
        id: "codex",
        label: "Codex",
        vendor: "OpenAI",
        status: AgentStatus::Available,
        auth_methods: &["subscription", "apiKey"],
        install_url: "https://github.com/openai/codex",
        install_label: "Install Codex",
    },
    AgentDescriptor {
        id: "gemini",
        label: "Gemini",
        vendor: "Google",
        status: AgentStatus::Available,
        auth_methods: &["subscription", "apiKey"],
        install_url: "https://github.com/google-gemini/gemini-cli",
        install_label: "Install Gemini CLI",
    },
    AgentDescriptor {
        id: "opencode",
        label: "OpenCode",
        vendor: "OpenCode",
        status: AgentStatus::Available,
        // Login-managed (`opencode providers login`): no Rigel-managed key.
        auth_methods: &["subscription"],
        install_url: "https://opencode.ai",
        install_label: "Install OpenCode",
    },
];

pub fn list_agents() -> &'static [AgentDescriptor] {
    &AGENTS
}

pub fn get_agent(id: &str) -> Option<&'static AgentDescriptor> {
    AGENTS.iter().find(|a| a.id == id)
}

// ── models (agentModels.ts) ────────────────────────────────────────────────

/// Claude model ids (`ALLOWED_MODELS`) and the bare aliases the CLI accepts.
pub const CLAUDE_MODELS: [&str; 4] = ["claude-opus-5-6", "claude-sonnet-5-6", "claude-haiku-5-5", "claude-fable-5-2"];
const CLAUDE_ALIASES: [&str; 4] = ["opus", "sonnet", "haiku", "fable"];
pub const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
/// Curated: the codex CLI has no list-models command.
pub const CODEX_MODELS: [&str; 4] = ["gpt-6.2-sol", "gpt-6.3-astra", "gpt-6.1-terra", "gpt-6-luna"];
pub const CODEX_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
/// Curated: gemini-cli has no list-models command (and no effort lever).
pub const GEMINI_MODELS: [&str; 5] = ["gemini-helium", "gemini-4-neon", "gemini-4-carbon", "gemini-3.8-flash", "gemini-3.5-flash-lite"];
/// OpenCode `--variant` levels.
pub const OPENCODE_EFFORTS: [&str; 3] = ["low", "medium", "high"];

/// A model string the `claude` CLI accepts. The other runners use it to skip a
/// stale Claude selection rather than pass it as their own `-m`.
pub fn is_claude_model(model: &str) -> bool {
    // Any Claude id, so a choice saved before a newer model shipped keeps working.
    model.starts_with("claude-") || CLAUDE_ALIASES.contains(&model)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentModels {
    pub models: Vec<String>,
    pub efforts: Vec<String>,
}

/// `parseOpencodeModels`: deduped, sorted `provider/model` lines.
pub fn parse_opencode_models(stdout: &str) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for raw in stdout.split('\n') {
        let line = super::policy::js_trim(raw);
        if line.is_empty() || line.contains(super::policy::js_space) {
            continue;
        }
        let parts: Vec<&str> = line.split('/').collect();
        if parts.len() != 2 || parts[0].is_empty() || parts[1].is_empty() {
            continue;
        }
        if !seen.iter().any(|s| s == line) {
            seen.push(line.to_string());
        }
    }
    // JS sort: by UTF-16 code units.
    seen.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    seen
}

/// `captureCliStdout`: a short-lived listing command's stdout, "" when it
/// can't start; killed after 10 s.
fn capture_cli_stdout(cmd: &str, args: &[&str]) -> String {
    let Ok(mut child) = Command::new(crate::platform::resolve(cmd)).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
        return String::new();
    };
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().ok().flatten().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.wait();
    String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned()
}

/// `agentModels`: what the composer's picker offers for an agent. opencode's
/// models are discovered live (`opencode models`), so this can block.
pub fn agent_models(id: &str) -> AgentModels {
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    match id {
        "claude" => AgentModels { models: v(&CLAUDE_MODELS), efforts: v(&CLAUDE_EFFORTS) },
        "codex" => AgentModels { models: v(&CODEX_MODELS), efforts: v(&CODEX_EFFORTS) },
        "gemini" => AgentModels { models: v(&GEMINI_MODELS), efforts: Vec::new() },
        "opencode" => AgentModels { models: parse_opencode_models(&capture_cli_stdout("opencode", &["models"])), efforts: v(&OPENCODE_EFFORTS) },
        _ => AgentModels::default(),
    }
}

// ── per-cluster config (agentConfig.ts) ────────────────────────────────────

pub const USER_CONFIG_SECRET: &str = "rigel-user-config";
const AGENTS_CONFIG_KEY: &str = "agents.json";
pub const CLAUDE_TOKEN_KEY: &str = "claude-oauth-token";

/// The `rigel-user-config` Secret's keys, decoded. Empty when the cluster
/// can't be read or the Secret doesn't exist.
#[derive(Debug, Clone, Default)]
pub struct UserConfig {
    pub data: HashMap<String, String>,
}

impl UserConfig {
    fn get(&self, key: &str) -> &str {
        self.data.get(key).map_or("", String::as_str)
    }

    pub fn agents(&self) -> AgentsConfig {
        parse_agents_config(self.get(AGENTS_CONFIG_KEY))
    }
}

/// Read `rigel-user-config` through the kubeconfig `context` (`readUserConfig`).
pub fn read_user_config(context: Option<&str>) -> UserConfig {
    UserConfig { data: read_user_config_secret(context).ok().flatten().unwrap_or_default() }
}

/// The Secret's data: Ok(None) when the cluster answered and it doesn't exist
/// yet, Err when nothing could be read.
pub fn read_user_config_secret(context: Option<&str>) -> Result<Option<HashMap<String, String>>, String> {
    use k8s_openapi::api::core::v1::Secret;
    use kube::config::KubeConfigOptions;
    let ns = user_config_namespace();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let opts = KubeConfigOptions { context: context.map(String::from), ..Default::default() };
        let config = kube::Config::from_kubeconfig(&opts).await.map_err(|e| e.to_string())?;
        let client = kube::Client::try_from(config).map_err(|e| e.to_string())?;
        let secret = kube::Api::<Secret>::namespaced(client, &ns).get_opt(USER_CONFIG_SECRET).await.map_err(|e| e.to_string())?;
        Ok(secret.map(|s| s.data.unwrap_or_default().into_iter().map(|(k, v)| (k, String::from_utf8_lossy(&v.0).into_owned())).collect()))
    })
}

/// Where the Secret lives (the server's STATE_NAMESPACE).
pub fn user_config_namespace() -> String {
    std::env::var("HELMSMAN_NAMESPACE").unwrap_or_else(|_| "default".into())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentAuthEntry {
    /// "subscription" | "apiKey"
    pub auth_method: Option<String>,
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentsConfig {
    pub active_agent_id: String,
    pub agents: HashMap<String, AgentAuthEntry>,
}

/// `parseAgentsConfig`: unparseable or missing = Claude, no keys.
pub fn parse_agents_config(blob: &str) -> AgentsConfig {
    let default = || AgentsConfig { active_agent_id: "claude".into(), agents: HashMap::new() };
    let blob = if blob.is_empty() { "{}" } else { blob };
    let Ok(parsed) = serde_json::from_str::<Value>(blob) else { return default() };
    if parsed.is_null() {
        return default();
    }
    let active_agent_id = match &parsed["activeAgentId"] {
        Value::Null => "claude".to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let agents = parsed["agents"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(id, e)| {
            let s = |k: &str| e[k].as_str().map(String::from);
            (id.clone(), AgentAuthEntry { auth_method: s("authMethod"), api_key: s("apiKey") })
        })
        .collect();
    AgentsConfig { active_agent_id, agents }
}

/// The env vars to launch an agent's CLI with, per its active auth method
/// (`claudeAuthEnv` / `codexAuthEnv` / `geminiAuthEnv` / `opencodeAuthEnv`).
/// Subscriptions read the vendor CLI's own login, except Claude's token, where
/// CLAUDE_CODE_OAUTH_TOKEN wins over the one saved in the Secret.
pub fn auth_env(agent_id: &str, config: &UserConfig) -> Vec<(String, String)> {
    let cfg = config.agents();
    let api_key = cfg
        .agents
        .get(agent_id)
        .filter(|e| e.auth_method.as_deref() == Some("apiKey"))
        .and_then(|e| e.api_key.clone())
        .filter(|k| !k.is_empty());
    let var = match agent_id {
        "claude" => "ANTHROPIC_API_KEY",
        // `codex exec` reads CODEX_API_KEY, not OPENAI_API_KEY.
        "codex" => "CODEX_API_KEY",
        "gemini" => "GEMINI_API_KEY",
        _ => return Vec::new(),
    };
    if let Some(key) = api_key {
        return vec![(var.into(), key)];
    }
    if agent_id != "claude" {
        return Vec::new();
    }
    let env_token = std::env::var("CLAUDE_CODE_OAUTH_TOKEN").ok().map(|t| super::policy::js_trim(&t).to_string()).filter(|t| !t.is_empty());
    let token = env_token.or_else(|| Some(super::policy::js_trim(config.get(CLAUDE_TOKEN_KEY)).to_string()).filter(|t| !t.is_empty()));
    token.map(|t| vec![("CLAUDE_CODE_OAUTH_TOKEN".into(), t)]).unwrap_or_default()
}

/// `AgentConnection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    Connected,
    NotInstalled,
    NotSignedIn,
    ComingSoon,
}

fn command_on_path(bin: &str) -> bool {
    crate::platform::find_in(crate::platform::path_dirs(), bin).is_some()
}

use crate::platform::home_dir as home;

fn auth_method_for(cfg: &AgentsConfig, id: &str) -> String {
    cfg.agents
        .get(id)
        .and_then(|e| e.auth_method.clone())
        .or_else(|| get_agent(id).and_then(|d| d.auth_methods.first()).map(|m| m.to_string()))
        .unwrap_or_else(|| "subscription".into())
}

/// `agentConnection`: coming soon, CLI missing from PATH, no credential, or connected.
pub fn agent_connection(id: &str, user: &UserConfig) -> Connection {
    let Some(desc) = get_agent(id) else { return Connection::ComingSoon };
    if desc.status != AgentStatus::Available {
        return Connection::ComingSoon;
    }
    if !command_on_path(id) {
        return Connection::NotInstalled;
    }
    let cfg = user.agents();
    let api_key = || cfg.agents.get(id).and_then(|e| e.api_key.clone()).is_some_and(|k| !k.is_empty());
    let has = match id {
        "claude" if auth_method_for(&cfg, id) == "apiKey" => api_key(),
        "claude" => !auth_env("claude", user).is_empty(),
        "codex" if auth_method_for(&cfg, id) == "apiKey" => api_key(),
        "codex" => std::env::var_os("CODEX_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| home().join(".codex")).join("auth.json").exists(),
        "gemini" if auth_method_for(&cfg, id) == "apiKey" => api_key(),
        "gemini" => home().join(".gemini/oauth_creds.json").exists(),
        "opencode" => {
            let data = std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| home().join(".local/share"));
            std::fs::read_to_string(data.join("opencode/auth.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .is_some_and(|v| v.as_object().is_some_and(|o| !o.is_empty()))
        }
        _ => false,
    };
    if has { Connection::Connected } else { Connection::NotSignedIn }
}

/// `setActiveAgent`: write `activeAgentId` into agents.json in the cluster's
/// `rigel-user-config` Secret (as `JSON.stringify({activeAgentId, agents})`).
/// Only that key of the Secret is patched.
pub fn set_active_agent(context: Option<&str>, id: &str) -> Result<(), String> {
    use k8s_openapi::api::core::v1::Secret;
    use k8s_openapi::ByteString;
    use kube::api::{Patch, PatchParams};
    let desc = get_agent(id).ok_or_else(|| format!("unknown agent: {id}"))?;
    if desc.status != AgentStatus::Available {
        return Err(format!("agent not available: {id}"));
    }
    let ns = std::env::var("HELMSMAN_NAMESPACE").unwrap_or_else(|_| "default".into());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let opts = kube::config::KubeConfigOptions { context: context.map(String::from), ..Default::default() };
        let config = kube::Config::from_kubeconfig(&opts).await.map_err(|e| format!("no cluster to save to: {e}"))?;
        let client = kube::Client::try_from(config).map_err(|e| e.to_string())?;
        let api = kube::Api::<Secret>::namespaced(client, &ns);
        let current = api.get_opt(USER_CONFIG_SECRET).await.map_err(|e| format!("no cluster to save to: {e}"))?;
        let blob = current
            .as_ref()
            .and_then(|s| s.data.as_ref())
            .and_then(|d| d.get(AGENTS_CONFIG_KEY))
            .map(|v| String::from_utf8_lossy(&v.0).into_owned())
            .unwrap_or_default();
        // parseAgentsConfig keeps the agents map as-is; only activeAgentId changes.
        let agents = serde_json::from_str::<Value>(if blob.is_empty() { "{}" } else { &blob })
            .ok()
            .and_then(|v| v.get("agents").cloned())
            .filter(|a| !a.is_null())
            .unwrap_or_else(|| serde_json::json!({}));
        let next = serde_json::json!({ "activeAgentId": id, "agents": agents }).to_string();
        let data = serde_json::json!({ "data": { AGENTS_CONFIG_KEY: ByteString(next.into_bytes()) } });
        if current.is_some() {
            api.patch(USER_CONFIG_SECRET, &PatchParams::default(), &Patch::Merge(&data)).await.map_err(|e| e.to_string())?;
        } else {
            let mut secret: Secret = serde_json::from_value(serde_json::json!({
                "metadata": { "name": USER_CONFIG_SECRET, "namespace": ns, "labels": { "app.kubernetes.io/managed-by": "rigel" } },
                "type": "Opaque"
            }))
            .map_err(|e| e.to_string())?;
            secret.data = serde_json::from_value(data["data"].clone()).ok();
            api.create(&Default::default(), &secret).await.map_err(|e| e.to_string())?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry() {
        let ids: Vec<&str> = list_agents().iter().map(|a| a.id).collect();
        assert_eq!(ids, ["claude", "codex", "gemini", "opencode"]);
        assert!(list_agents().iter().all(|a| a.status == AgentStatus::Available && !a.auth_methods.is_empty()));
        assert_eq!(get_agent("gemini").unwrap().auth_methods, ["subscription", "apiKey"]);
        assert_eq!(get_agent("opencode").unwrap().auth_methods, ["subscription"]);
        assert!(get_agent("openrouter").is_none());
    }

    #[test]
    fn opencode_models() {
        let out = "anthropic/claude-opus-4\n\nopenai/gpt-5\nanthropic/claude-opus-4\nSome header\nbad/two/slashes\n/x\ny/\n  openai/gpt-4o  \n";
        assert_eq!(parse_opencode_models(out), ["anthropic/claude-opus-4", "openai/gpt-4o", "openai/gpt-5"]);
        assert!(parse_opencode_models("\n  \n\t\n").is_empty());
    }

    #[test]
    fn models_per_agent() {
        assert_eq!(agent_models("claude").efforts, ["low", "medium", "high", "xhigh", "max"]);
        assert_eq!(agent_models("codex").models, ["gpt-6.2-sol", "gpt-6.3-astra", "gpt-6.1-terra", "gpt-6-luna"]);
        assert!(agent_models("gemini").efforts.is_empty());
        assert_eq!(agent_models("nope"), AgentModels::default());
    }

    #[test]
    fn agents_config_and_auth_env() {
        assert_eq!(parse_agents_config("").active_agent_id, "claude");
        assert_eq!(parse_agents_config("{").active_agent_id, "claude");
        assert_eq!(parse_agents_config("null").active_agent_id, "claude");
        let cfg = UserConfig {
            data: [(
                AGENTS_CONFIG_KEY.to_string(),
                r#"{"activeAgentId":"codex","agents":{"codex":{"authMethod":"apiKey","apiKey":"sk-1"},"gemini":{"authMethod":"subscription","apiKey":"g"}}}"#.to_string(),
            )]
            .into(),
        };
        assert_eq!(cfg.agents().active_agent_id, "codex");
        assert_eq!(auth_env("codex", &cfg), vec![("CODEX_API_KEY".to_string(), "sk-1".to_string())]);
        assert!(auth_env("gemini", &cfg).is_empty());
        assert!(auth_env("opencode", &cfg).is_empty());
    }
}
