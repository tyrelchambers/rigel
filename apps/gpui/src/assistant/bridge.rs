//! Runs one assistant turn through the `claude` CLI, the same way
//! `apps/server/src/claudeBridge.ts` + `agentProcess.ts` do: stream-json output,
//! the read-only allowlist, and a PreToolUse hook that denies cluster mutations.
//! The hook is this binary itself (`rigel-gpui --pretooluse-hook`), so nothing
//! else has to be installed.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use futures::channel::mpsc::UnboundedSender;
use serde_json::Value;

use super::prompt;

#[derive(Debug, Clone)]
pub enum AgentEvent {
    Session(String),
    Text(String),
    Thinking(String),
    Tool { id: String, name: String, command: Option<String>, description: Option<String>, input: String },
    ToolResult { id: String, error: bool, output: String },
    Done,
    Error(String),
}

/// Claude models the picker offers (`ALLOWED_MODELS` in claudeBridge.ts).
pub const MODELS: [(&str, &str); 4] = [
    ("claude-opus-5-5", "Opus 5.5"),
    ("claude-sonnet-5-5", "Sonnet 5.5"),
    ("claude-haiku-4-5-20251001", "Haiku 4.5"),
    ("claude-fable-5-1", "Fable 5.1"),
];
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

const READ_ONLY_ALLOWLIST: [&str; 25] = [
    "Bash(kubectl get *)",
    "Bash(kubectl describe *)",
    "Bash(kubectl logs *)",
    "Bash(kubectl top *)",
    "Bash(kubectl events *)",
    "Bash(kubectl explain *)",
    "Bash(kubectl version*)",
    "Bash(kubectl cluster-info*)",
    "Bash(kubectl api-resources*)",
    "Bash(kubectl api-versions*)",
    "Bash(kubectl auth can-i *)",
    "Bash(kubectl config get-contexts*)",
    "Bash(kubectl config current-context*)",
    "Bash(kubectl config view*)",
    "Bash(awk *)",
    "Bash(sed *)",
    "Bash(cut *)",
    "Bash(sort *)",
    "Bash(uniq *)",
    "Bash(column *)",
    "Bash(tr *)",
    "Bash(jq *)",
    "Bash(yq *)",
    "Bash(echo *)",
    "Bash(cat *)",
];

pub struct TurnOpts {
    pub context: Option<String>,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// A running turn. Dropping it does not stop it; call `stop`.
#[derive(Clone)]
pub struct Turn {
    child: Arc<Mutex<Option<Child>>>,
    stopped: Arc<std::sync::atomic::AtomicBool>,
}

impl Turn {
    pub fn stop(&self) {
        self.stopped.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn hook_settings() -> String {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "rigel-gpui".into());
    serde_json::json!({
        "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": format!("{} --pretooluse-hook", shell_quote(&exe))}]}]}
    })
    .to_string()
}

pub fn build_args(prompt_text: &str, opts: &TurnOpts) -> Vec<String> {
    let mut argv: Vec<String> = ["claude", "-p", prompt_text, "--output-format", "stream-json", "--verbose"].map(String::from).into();
    argv.push("--append-system-prompt".into());
    argv.push(prompt::system_prompt(opts.context.as_deref()));
    argv.extend(["--disallowedTools".into(), "AskUserQuestion".into()]);
    argv.extend(["--settings".into(), hook_settings()]);
    if let Some(m) = opts.model.as_deref().filter(|m| MODELS.iter().any(|(id, _)| id == m) || ["opus", "sonnet", "haiku", "fable"].contains(m)) {
        argv.extend(["--model".into(), m.into()]);
    }
    if let Some(e) = opts.effort.as_deref().filter(|e| EFFORTS.contains(e)) {
        argv.extend(["--effort".into(), e.into()]);
    }
    if let Some(s) = &opts.session_id {
        argv.extend(["--resume".into(), s.clone()]);
    }
    let mut allow: Vec<String> = READ_ONLY_ALLOWLIST.iter().map(|s| s.to_string()).collect();
    if let Some(ctx) = &opts.context {
        allow.extend(
            READ_ONLY_ALLOWLIST
                .iter()
                .filter(|p| p.starts_with("Bash(kubectl "))
                .map(|p| p.replacen("Bash(kubectl ", &format!("Bash(kubectl --context {ctx} "), 1)),
        );
    }
    for t in allow {
        argv.extend(["--allowedTools".into(), t]);
    }
    argv
}

/// Map one stream-json object to events (`mapClaudeEvent`).
pub fn map_event(ev: &Value) -> Vec<AgentEvent> {
    let clip = |s: &str| if s.chars().count() > 600 { format!("{}…", s.chars().take(600).collect::<String>()) } else { s.to_string() };
    let ty = ev["type"].as_str().unwrap_or("");
    let mut out = Vec::new();
    match ty {
        "system" if ev["subtype"] == "init" => {
            if let Some(s) = ev["session_id"].as_str() {
                out.push(AgentEvent::Session(s.into()));
            }
        }
        "assistant" => {
            for b in ev["message"]["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") => out.push(AgentEvent::Text(b["text"].as_str().unwrap_or("").into())),
                    Some("thinking") => out.push(AgentEvent::Thinking(b["thinking"].as_str().unwrap_or("").into())),
                    Some("tool_use") => out.push(AgentEvent::Tool {
                        id: b["id"].as_str().unwrap_or("").into(),
                        name: b["name"].as_str().unwrap_or("").into(),
                        command: b["input"]["command"].as_str().map(String::from),
                        description: b["input"]["description"].as_str().map(String::from),
                        input: b["input"].to_string(),
                    }),
                    _ => {}
                }
            }
        }
        "user" => {
            for b in ev["message"]["content"].as_array().into_iter().flatten() {
                if b["type"] != "tool_result" {
                    continue;
                }
                let raw = match &b["content"] {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"),
                    _ => String::new(),
                };
                out.push(AgentEvent::ToolResult {
                    id: b["tool_use_id"].as_str().unwrap_or("").into(),
                    error: b["is_error"] == true,
                    output: clip(&raw),
                });
            }
        }
        "result" => {
            for d in ev["permission_denials"].as_array().into_iter().flatten() {
                out.push(AgentEvent::ToolResult {
                    id: d["tool_use_id"].as_str().unwrap_or("").into(),
                    error: true,
                    output: "Denied — not pre-approved (needs a confirm button, or isn't in the read allowlist)".into(),
                });
            }
            if ev["is_error"] == true && ev["subtype"] != "success" {
                out.push(AgentEvent::Error(result_error(ev)));
            } else {
                out.push(AgentEvent::Done);
            }
        }
        _ => {}
    }
    out
}

fn result_error(ev: &Value) -> String {
    let errors: Vec<&str> = ev["errors"].as_array().into_iter().flatten().filter_map(|e| e.as_str()).filter(|e| !e.trim().is_empty()).collect();
    if !errors.is_empty() {
        return errors.join("\n");
    }
    if let Some(r) = ev["result"].as_str().filter(|r| !r.trim().is_empty()) {
        return r.into();
    }
    if ev["subtype"] == "error_max_turns" {
        return "Claude stopped: it hit the turn limit before finishing.".into();
    }
    format!("Claude stopped without replying ({}).", ev["subtype"].as_str().unwrap_or("unknown error"))
}

/// The token to launch `claude` with, as the Electron app picks it: the
/// CLAUDE_CODE_OAUTH_TOKEN env var wins, else the one saved in Settings, which
/// lives in the cluster's `rigel-user-config` Secret. With neither, the CLI
/// uses its own login.
fn auth_env(context: Option<&str>) -> Vec<(String, String)> {
    if std::env::var("CLAUDE_CODE_OAUTH_TOKEN").is_ok_and(|t| !t.trim().is_empty()) {
        return Vec::new();
    }
    match saved_token(context) {
        Some(t) => vec![("CLAUDE_CODE_OAUTH_TOKEN".into(), t)],
        None => Vec::new(),
    }
}

fn saved_token(context: Option<&str>) -> Option<String> {
    use k8s_openapi::api::core::v1::Secret;
    use kube::config::KubeConfigOptions;
    let ns = std::env::var("HELMSMAN_NAMESPACE").unwrap_or_else(|_| "default".into());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    rt.block_on(async {
        let opts = KubeConfigOptions { context: context.map(String::from), ..Default::default() };
        let config = kube::Config::from_kubeconfig(&opts).await.ok()?;
        let client = kube::Client::try_from(config).ok()?;
        let secret = kube::Api::<Secret>::namespaced(client, &ns).get_opt("rigel-user-config").await.ok()??;
        let raw = secret.data?.get("claude-oauth-token")?.0.clone();
        let token = String::from_utf8(raw).ok()?.trim().to_string();
        (!token.is_empty()).then_some(token)
    })
}

/// Start a turn on a background thread; events arrive on `tx` and end with
/// `Done` or `Error`. A stale `--resume` id restarts once without it.
pub fn start(prompt_text: String, opts: TurnOpts, tx: UnboundedSender<AgentEvent>) -> Turn {
    let turn = Turn { child: Arc::default(), stopped: Arc::default() };
    let t = turn.clone();
    thread::spawn(move || {
        let env = auth_env(opts.context.as_deref());
        let retried = run_once(&prompt_text, &opts, &env, &t, &tx);
        if retried && !t.stopped.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = tx.unbounded_send(AgentEvent::Text(
                "_I couldn't pick up the earlier conversation, so this reply starts a new one without its history._\n\n".into(),
            ));
            let fresh = TurnOpts { session_id: None, ..opts };
            run_once(&prompt_text, &fresh, &env, &t, &tx);
        }
    });
    turn
}

/// Returns true when the turn failed only because `--resume` named a session
/// the CLI can't find, so the caller should retry fresh.
fn run_once(prompt_text: &str, opts: &TurnOpts, env: &[(String, String)], turn: &Turn, tx: &UnboundedSender<AgentEvent>) -> bool {
    let argv = build_args(prompt_text, opts);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    if let Some(ctx) = &opts.context {
        cmd.env("KUBECONFIG_CONTEXT", ctx);
    }
    cmd.env("RIGEL_SSH_HOSTS", "");
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = if e.kind() == std::io::ErrorKind::NotFound {
                "The \"claude\" CLI failed to start: its executable could not be found. Install Claude Code and make sure `claude` is on your PATH.".to_string()
            } else {
                format!("claude failed to start: {e}")
            };
            let _ = tx.unbounded_send(AgentEvent::Error(msg));
            return false;
        }
    };
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let err_thread = thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    *turn.child.lock().unwrap() = Some(child);

    let mut ended = false;
    let mut resume_missing = false;
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        let Ok(ev) = serde_json::from_str::<Value>(line.trim()) else { continue };
        if opts.session_id.is_some() && ev["type"] == "result" && ev["startup_failure_reason"] == "resume_target_not_found" {
            resume_missing = true;
            continue;
        }
        for e in map_event(&ev) {
            if matches!(e, AgentEvent::Done | AgentEvent::Error(_)) {
                ended = true;
            }
            let _ = tx.unbounded_send(e);
        }
    }
    let code = turn.child.lock().unwrap().take().and_then(|mut c| c.wait().ok()).and_then(|s| s.code());
    let stderr_text = err_thread.join().unwrap_or_default();
    if resume_missing {
        return true;
    }
    if turn.stopped.load(std::sync::atomic::Ordering::SeqCst) {
        if !ended {
            let _ = tx.unbounded_send(AgentEvent::Done);
        }
        return false;
    }
    if !ended {
        let text = stderr_text.trim();
        let msg = if text.is_empty() {
            format!("claude exited with code {}", code.map_or("?".into(), |c| c.to_string()))
        } else if text.chars().count() > 600 {
            format!("{}…", text.chars().take(600).collect::<String>())
        } else {
            text.to_string()
        };
        let _ = tx.unbounded_send(if code == Some(0) { AgentEvent::Done } else { AgentEvent::Error(msg) });
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_stream_json() {
        let e = map_event(&json!({"type":"system","subtype":"init","session_id":"abc"}));
        assert!(matches!(&e[0], AgentEvent::Session(s) if s == "abc"));
        let e = map_event(&json!({"type":"assistant","message":{"content":[
            {"type":"text","text":"hi"},
            {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"kubectl get pods","description":"list"}}]}}));
        assert!(matches!(&e[0], AgentEvent::Text(t) if t == "hi"));
        assert!(matches!(&e[1], AgentEvent::Tool { command: Some(c), .. } if c == "kubectl get pods"));
        let e = map_event(&json!({"type":"result","subtype":"error_max_turns","is_error":true}));
        assert!(matches!(&e[0], AgentEvent::Error(m) if m.contains("turn limit")));
        let e = map_event(&json!({"type":"result","subtype":"success","permission_denials":[{"tool_use_id":"t9"}]}));
        assert!(matches!(&e[0], AgentEvent::ToolResult { error: true, .. }));
        assert!(matches!(e[1], AgentEvent::Done));
    }

    #[test]
    fn args_carry_context_allowlist_and_resume() {
        let a = build_args("hi", &TurnOpts { context: Some("prod".into()), session_id: Some("s1".into()), model: Some("bogus".into()), effort: Some("high".into()) });
        assert!(a.windows(2).any(|w| w[0] == "--resume" && w[1] == "s1"));
        assert!(a.windows(2).any(|w| w[0] == "--effort" && w[1] == "high"));
        assert!(!a.iter().any(|x| x == "--model"));
        assert!(a.iter().any(|x| x == "Bash(kubectl --context prod get *)"));
        assert!(a.iter().any(|x| x.contains("--pretooluse-hook")));
    }
}
