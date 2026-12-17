//! Runs one assistant turn through the active agent's CLI, the way
//! `apps/server/src/runAgent.ts` dispatches it: Claude (`claudeBridge.ts`),
//! Codex, Gemini or OpenCode (`codex.rs`, `gemini.rs`, `opencode.rs`), all
//! sharing `agentProcess.ts`'s spawn/stream/stop lifecycle (`stream_process`)
//! and one event type (`AgentEvent`).
//!
//! Claude gets stream-json output, the read-only allowlist and a PreToolUse
//! hook that denies cluster mutations. The hook is this binary itself
//! (`rigel-gpui --pretooluse-hook`), as is the PATH shim the other runners use
//! (`rigel-gpui --guard`), so nothing else has to be installed.

use std::cell::Cell;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use futures::channel::mpsc::UnboundedSender;
use serde_json::Value;

use super::agents::{self, UserConfig};
use super::{codex, gemini, guard, opencode, prompt};

#[derive(Debug, Clone)]
pub enum AgentEvent {
    Session(String),
    Text(String),
    Thinking(String),
    Tool { id: String, name: String, command: Option<String>, description: Option<String>, input: String },
    ToolResult { id: String, error: bool, output: String },
    Done,
    Error(String),
    /// The conversation's running background commands changed (live Claude).
    Background,
}

/// Claude models the picker offers (`ALLOWED_MODELS` in claudeBridge.ts).
pub const MODELS: [(&str, &str); 4] = [
    ("claude-opus-5-5", "Opus 5.5"),
    ("claude-sonnet-5-5", "Sonnet 5.5"),
    ("claude-haiku-4-5-20251001", "Haiku 4.5"),
    ("claude-fable-5-1", "Fable 5.1"),
];
pub const EFFORTS: [&str; 5] = agents::CLAUDE_EFFORTS;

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

/// Claude Code tools that schedule or wait outside the turn (see build_args).
const SCHEDULER_TOOLS: [&str; 6] = ["CronCreate", "CronDelete", "CronList", "ScheduleWakeup", "RemoteTrigger", "Monitor"];

/// One turn's options (`RunClaudeOpts`), shared by every runner.
#[derive(Debug, Clone, Default)]
pub struct TurnOpts {
    pub context: Option<String>,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Contexts the model may run READ-ONLY kubectl against (fan-out),
    /// active-first. Empty = just the active context.
    pub read_contexts: Vec<String>,
    /// SSH aliases enabled for chat (runAgent passes `enabledSshHosts()`);
    /// empty = no ssh access this turn.
    pub ssh_hosts: Vec<String>,
    /// The chat conversation: Claude keeps one live process per conversation.
    pub conversation: Option<String>,
}

/// A running turn. Dropping it does not stop it; call `stop`.
#[derive(Clone)]
pub struct Turn {
    child: Arc<Mutex<Option<Child>>>,
    stopped: Arc<AtomicBool>,
    /// The conversation whose live process runs this turn: Stop interrupts it
    /// instead of killing the process.
    live: Arc<Mutex<Option<String>>>,
}

impl Turn {
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(conv) = self.live.lock().unwrap().as_deref() {
            super::live::control(conv, serde_json::json!({"subtype": "interrupt"}));
            return;
        }
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// A runner that failed before streaming (ws.ts's catch): quiet when the
    /// user stopped the turn.
    pub(super) fn agent_error(&self, msg: &str, emit: &mut dyn FnMut(AgentEvent)) {
        if !self.is_stopped() {
            emit(AgentEvent::Error(format!("Agent error: {msg}")));
        }
    }
}

/// Truncate tool output / errors to 600 characters with an ellipsis.
pub(super) fn clip(s: &str) -> String {
    if s.chars().count() > 600 { format!("{}…", s.chars().take(600).collect::<String>()) } else { s.to_string() }
}

/// JavaScript's `String(value)` for a JSON value.
pub(super) fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Object(_) => "[object Object]".into(),
        Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        other => other.to_string(),
    }
}

/// `<dir>:$PATH` (`;` on Windows), to put a shim dir first on an agent's PATH.
pub(super) fn path_with(dir: &Path) -> String {
    let sep = if crate::platform::WINDOWS { ';' } else { ':' };
    format!("{}{sep}{}", dir.display(), std::env::var("PATH").unwrap_or_default())
}

/// `formatProcessError`: a failed agent subprocess as a short chat error.
fn format_process_error(binary: &str, stderr: &str, code: Option<i32>) -> String {
    let text = stderr.trim();
    let enoent = text.match_indices("ENOENT").any(|(i, _)| {
        let wc = |c: char| c.is_ascii_alphanumeric() || c == '_';
        text[..i].chars().last().is_none_or(|c| !wc(c)) && text[i + 6..].chars().next().is_none_or(|c| !wc(c))
    });
    if enoent {
        return format!("The \"{binary}\" CLI failed to start: its executable could not be found (ENOENT). Make sure it's installed and not blocked or quarantined by antivirus.");
    }
    if text.is_empty() {
        return format!("{binary} exited with code {}", code.map_or("null".into(), |c| c.to_string()));
    }
    clip(text)
}

/// `streamAgentProcess`: spawn `argv`, map each stdout JSON line to events,
/// and end with Done when stopped, or an Error when it exits non-zero before
/// the mapper ended the turn itself.
pub(super) fn stream_process(
    argv: &[String],
    env: &[(String, String)],
    cwd: Option<&Path>,
    turn: &Turn,
    map: &mut dyn FnMut(&Value) -> Vec<AgentEvent>,
    emit: &mut dyn FnMut(AgentEvent),
) {
    let mut cmd = Command::new(crate::platform::resolve(&argv[0]));
    cmd.args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.envs(env.iter().map(|(k, v)| (k, v)));
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut ended = false;
    let (code, stderr_text) = match cmd.spawn() {
        Err(e) => (Some(-1), guard::spawn_error(&argv[0], &e)),
        Ok(mut child) => {
            let stdout = child.stdout.take().unwrap();
            let mut stderr = child.stderr.take().unwrap();
            let err_thread = thread::spawn(move || {
                let mut b = Vec::new();
                let _ = stderr.read_to_end(&mut b);
                String::from_utf8_lossy(&b).into_owned()
            });
            *turn.child.lock().unwrap() = Some(child);
            if turn.is_stopped() {
                turn.stop();
            }
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            while reader.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
                let line = String::from_utf8_lossy(&buf).into_owned();
                buf.clear();
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(ev) = serde_json::from_str::<Value>(&line) else { continue };
                for e in map(&ev) {
                    if matches!(e, AgentEvent::Done | AgentEvent::Error(_)) {
                        ended = true;
                    }
                    emit(e);
                }
                // The turn is over once it has a result. A CLI that stays up
                // after that (Claude Code waits on background commands the
                // model started, then runs another turn by itself) would
                // otherwise end a later turn early with its own result, so
                // nothing it does after this point reaches the chat.
                if ended {
                    if let Some(c) = turn.child.lock().unwrap().as_mut() {
                        let _ = c.kill();
                    }
                    break;
                }
            }
            let code = turn.child.lock().unwrap().take().and_then(|mut c| c.wait().ok()).and_then(|s| s.code());
            // After an early result its children may still hold stderr open,
            // and it isn't needed then.
            (code, if ended { String::new() } else { err_thread.join().unwrap_or_default() })
        }
    };
    if turn.is_stopped() {
        emit(AgentEvent::Done);
        return;
    }
    if code != Some(0) && !ended {
        emit(AgentEvent::Error(format_process_error(&argv[0], &stderr_text, code)));
    }
}

// ── Claude (claudeBridge.ts) ───────────────────────────────────────────────

/// Inline `--settings` registering the PreToolUse Bash hook (this binary).
fn hook_settings() -> String {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "rigel-gpui".into());
    serde_json::json!({
        "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": format!("{} --pretooluse-hook", crate::platform::quote_path(&exe))}]}]}
    })
    .to_string()
}

/// `readAllowlist`: the read-only patterns, plus each kubectl pattern with
/// `--context <ctx>` in front of the verb for every read context.
pub fn read_allowlist(contexts: &[String]) -> Vec<String> {
    let mut allow: Vec<String> = READ_ONLY_ALLOWLIST.iter().map(|s| s.to_string()).collect();
    for ctx in contexts {
        allow.extend(
            READ_ONLY_ALLOWLIST
                .iter()
                .filter(|p| p.starts_with("Bash(kubectl "))
                .map(|p| p.replacen("Bash(kubectl ", &format!("Bash(kubectl --context {ctx} "), 1)),
        );
    }
    allow
}

/// The read contexts for a turn: as given, else just the active context.
fn read_contexts(opts: &TurnOpts) -> Vec<String> {
    if opts.read_contexts.is_empty() { opts.context.iter().cloned().collect() } else { opts.read_contexts.clone() }
}

/// `buildClaudeArgs`.
pub fn build_args(prompt_text: &str, opts: &TurnOpts) -> Vec<String> {
    let mut argv: Vec<String> = ["claude", "-p", prompt_text].map(String::from).into();
    argv.extend(claude_flags(opts));
    argv
}

/// The command line for a live process: prompts arrive on stdin, one JSON
/// line per user turn, and the process stays up between turns.
pub fn live_args(opts: &TurnOpts) -> Vec<String> {
    let mut argv: Vec<String> = ["claude", "-p", "--input-format", "stream-json"].map(String::from).into();
    argv.extend(claude_flags(opts));
    argv
}

/// Everything after the prompt, shared by one-shot and live runs.
fn claude_flags(opts: &TurnOpts) -> Vec<String> {
    let reads = read_contexts(opts);
    let mut argv: Vec<String> = ["--output-format", "stream-json", "--verbose"].map(String::from).into();
    argv.push("--append-system-prompt".into());
    argv.push(prompt::system_prompt(opts.context.as_deref(), &reads, &opts.ssh_hosts, opts.conversation.is_some()));
    argv.extend(["--disallowedTools".into(), "AskUserQuestion".into()]);
    // Claude Code's own schedulers and background waits die with this run or
    // stay invisible to Rigel; long waits go through a ```watch block instead.
    for t in SCHEDULER_TOOLS {
        argv.extend(["--disallowedTools".into(), t.into()]);
    }
    argv.extend(["--settings".into(), hook_settings()]);
    // Load only the MCP servers Rigel passes (none), not the user's personal
    // Claude Code config: Rigel's assistant never uses them, and each turn
    // would otherwise start every one of them.
    argv.push("--strict-mcp-config".into());
    if let Some(m) = opts.model.as_deref().filter(|m| agents::is_claude_model(m)) {
        argv.extend(["--model".into(), m.into()]);
    }
    if let Some(e) = opts.effort.as_deref().filter(|e| EFFORTS.contains(e)) {
        argv.extend(["--effort".into(), e.into()]);
    }
    if let Some(s) = opts.session_id.as_deref().filter(|s| !s.is_empty()) {
        argv.extend(["--resume".into(), s.into()]);
    }
    for t in read_allowlist(&reads) {
        argv.extend(["--allowedTools".into(), t]);
    }
    for t in ["Skill", "Bash(rigel-audit *)", "Bash(rigel-pr *)"] {
        argv.extend(["--allowedTools".into(), t.into()]);
    }
    argv
}

/// Map one stream-json object to events (`mapClaudeEvent`).
pub fn map_event(ev: &Value) -> Vec<AgentEvent> {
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
                        input: if b["input"].is_null() { "{}".into() } else { b["input"].to_string() },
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
                    Value::Array(a) => a.iter().map(|c| c["text"].as_str().filter(|t| !t.is_empty()).unwrap_or("")).collect::<Vec<_>>().join("\n"),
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

/// `claudeResultError`: why an error-subtype result ended the turn.
fn result_error(ev: &Value) -> String {
    let errors: Vec<&str> = ev["errors"].as_array().into_iter().flatten().filter_map(|e| e.as_str()).filter(|e| !e.trim().is_empty()).collect();
    if !errors.is_empty() {
        return clip(&errors.join("\n"));
    }
    if let Some(r) = ev["result"].as_str().filter(|r| !r.trim().is_empty()) {
        return r.into();
    }
    if ev["subtype"] == "error_max_turns" {
        return "Claude stopped: it hit the turn limit before finishing.".into();
    }
    format!("Claude stopped without replying ({}).", ev["subtype"].as_str().unwrap_or("unknown error"))
}

/// `runClaude`. A `--resume` id the CLI can't find restarts once without it.
fn claude_env(opts: &TurnOpts, config: &UserConfig) -> (Vec<(String, String)>, Option<std::path::PathBuf>) {
    let mut env = Vec::new();
    if let Some(ctx) = &opts.context {
        env.push(("KUBECONFIG_CONTEXT".into(), ctx.clone()));
    }
    env.extend(agents::auth_env("claude", config));
    // No paid tiers: every audit skill is available.
    let unlocked = crate::assistant_rules::AUDIT_SKILLS.map(|a| a.0).join(",");
    env.push(("RIGEL_UNLOCKED_AUDITS".into(), unlocked));
    env.push(("RIGEL_SSH_HOSTS".into(), opts.ssh_hosts.join(",")));
    if let Some(dir) = std::env::var("RIGEL_AUDIT_BIN_DIR").ok().filter(|d| !d.is_empty()) {
        env.push(("PATH".into(), path_with(Path::new(&dir))));
    }
    let cwd = std::env::var("RIGEL_SKILLS_DIR").ok().filter(|d| !d.is_empty()).map(std::path::PathBuf::from);
    (env, cwd)
}

/// Whether Claude Code still has the transcript for `session` (a resume of a
/// missing one fails at startup).
fn session_exists(session: &str) -> bool {
    let projects = crate::platform::home_dir().join(".claude").join("projects");
    std::fs::read_dir(projects).into_iter().flatten().flatten().any(|d| d.path().join(format!("{session}.jsonl")).exists())
}

/// A Claude turn in the conversation's live process (see `live`).
fn run_claude_live(conversation: &str, prompt_text: &str, opts: &TurnOpts, config: &UserConfig, turn: &Turn, tx: &UnboundedSender<AgentEvent>) {
    let (env, cwd) = claude_env(opts, config);
    let mut opts = opts.clone();
    if opts.session_id.as_deref().is_some_and(|s| !s.is_empty() && !session_exists(s)) {
        let _ = tx.unbounded_send(AgentEvent::Text("_I couldn't pick up the earlier conversation, so this reply starts a new one without its history._".into()));
        opts.session_id = None;
    }
    *turn.live.lock().unwrap() = Some(conversation.to_string());
    let key = super::live::Key::of(&opts, &env);
    if let Err(e) = super::live::turn(conversation, prompt_text, key, live_args(&opts), cwd, tx.clone()) {
        let _ = tx.unbounded_send(AgentEvent::Error(e));
    }
}

/// `runClaude`. A `--resume` id the CLI can't find restarts once without it.
fn run_claude(prompt_text: &str, opts: &TurnOpts, config: &UserConfig, turn: &Turn, emit: &mut dyn FnMut(AgentEvent)) {
    let (env, cwd) = claude_env(opts, config);
    let cwd = cwd.as_deref();

    let resume_missing = Cell::new(false);
    let has_session = opts.session_id.as_deref().is_some_and(|s| !s.is_empty());
    stream_process(
        &build_args(prompt_text, opts),
        &env,
        cwd,
        turn,
        &mut |ev| {
            if has_session && ev["type"] == "result" && ev["startup_failure_reason"] == "resume_target_not_found" {
                resume_missing.set(true);
                return Vec::new();
            }
            map_event(ev)
        },
        // The failed resume exits non-zero; its stderr is the same "not found" line.
        &mut |e| {
            if !(resume_missing.get() && matches!(e, AgentEvent::Error(_))) {
                emit(e);
            }
        },
    );
    if !resume_missing.get() || turn.is_stopped() {
        return;
    }
    emit(AgentEvent::Text("_I couldn't pick up the earlier conversation, so this reply starts a new one without its history._".into()));
    let fresh = TurnOpts { session_id: None, ..opts.clone() };
    stream_process(&build_args(prompt_text, &fresh), &env, cwd, turn, &mut map_event, emit);
}

// ── dispatch (runAgent.ts) ─────────────────────────────────────────────────

/// Start a turn on the cluster's active agent on a background thread. Events
/// arrive on `tx`; the turn always ends with `Done` or `Error` (a stream that
/// ends without either is closed with `Done`).
pub fn start(prompt_text: String, opts: TurnOpts, tx: UnboundedSender<AgentEvent>) -> Turn {
    let turn = Turn { child: Arc::default(), stopped: Arc::default(), live: Arc::default() };
    let t = turn.clone();
    thread::spawn(move || {
        let config = agents::read_user_config(opts.context.as_deref());
        let active = config.agents().active_agent_id;
        let mut ended = false;
        let mut emit = |e: AgentEvent| {
            if matches!(e, AgentEvent::Done | AgentEvent::Error(_)) {
                ended = true;
            }
            let _ = tx.unbounded_send(e);
        };
        match agents::get_agent(&active) {
            Some(a) if a.id == "claude" && opts.conversation.is_some() => {
                let conv = opts.conversation.clone().unwrap_or_default();
                run_claude_live(&conv, &prompt_text, &opts, &config, &t, &tx);
                ended = true;
            }
            Some(a) if a.id == "claude" => run_claude(&prompt_text, &opts, &config, &t, &mut emit),
            Some(a) if a.id == "codex" => codex::run(&prompt_text, &opts, &config, &t, &mut emit),
            Some(a) if a.id == "gemini" => gemini::run(&prompt_text, &opts, &config, &t, &mut emit),
            Some(a) if a.id == "opencode" => opencode::run(&prompt_text, &opts, &config, &t, &mut emit),
            a => emit(AgentEvent::Error(format!(
                "The \"{}\" agent isn't available yet. Open Settings → Agents and connect an available agent.",
                a.map_or(active.as_str(), |a| a.label)
            ))),
        }
        if !ended {
            let _ = tx.unbounded_send(AgentEvent::Done);
        }
    });
    turn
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
            {"type":"thinking","thinking":"hm"},
            {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"kubectl get pods","description":"list"}},
            {"type":"tool_use","id":"t2","name":"Read"}]}}));
        assert!(matches!(&e[0], AgentEvent::Text(t) if t == "hi"));
        assert!(matches!(&e[1], AgentEvent::Thinking(t) if t == "hm"));
        assert!(matches!(&e[2], AgentEvent::Tool { command: Some(c), description: Some(d), input, .. }
            if c == "kubectl get pods" && d == "list" && input == r#"{"command":"kubectl get pods","description":"list"}"#));
        assert!(matches!(&e[3], AgentEvent::Tool { command: None, description: None, input, .. } if input == "{}"));
        let e = map_event(&json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"t1","content":"ok","is_error":false},
            {"type":"tool_result","tool_use_id":"t2","content":[{"type":"text","text":"a"},{"type":"image"},{"type":"text","text":"b"}],"is_error":true},
            {"type":"tool_result","tool_use_id":"t3","content":"z".repeat(700)}]}}));
        assert!(matches!(&e[0], AgentEvent::ToolResult { id, error: false, output } if id == "t1" && output == "ok"));
        assert!(matches!(&e[1], AgentEvent::ToolResult { error: true, output, .. } if output == "a\n\nb"));
        assert!(matches!(&e[2], AgentEvent::ToolResult { output, .. } if *output == format!("{}…", "z".repeat(600))));
        let e = map_event(&json!({"type":"result","subtype":"error_max_turns","is_error":true}));
        assert!(matches!(&e[0], AgentEvent::Error(m) if m.contains("turn limit")));
        let e = map_event(&json!({"type":"result","subtype":"error_during_execution","is_error":true,"errors":["No conversation found"]}));
        assert!(matches!(&e[..], [AgentEvent::Error(m)] if m == "No conversation found"));
        let e = map_event(&json!({"type":"result","subtype":"error_during_execution","is_error":true}));
        assert!(matches!(&e[..], [AgentEvent::Error(m)] if m == "Claude stopped without replying (error_during_execution)."));
        let e = map_event(&json!({"type":"result","subtype":"success","is_error":true,"result":"auth failed"}));
        assert!(matches!(&e[..], [AgentEvent::Done]));
        let e = map_event(&json!({"type":"result","subtype":"success","permission_denials":[{"tool_use_id":"t9"}]}));
        assert!(matches!(&e[0], AgentEvent::ToolResult { error: true, .. }));
        assert!(matches!(e[1], AgentEvent::Done));
        assert!(map_event(&json!({"type":"mystery"})).is_empty());
    }

    #[test]
    fn args_carry_context_allowlist_and_resume() {
        let opts = TurnOpts { context: Some("prod".into()), session_id: Some("s1".into()), model: Some("bogus".into()), effort: Some("high".into()), ..Default::default() };
        let a = build_args("hi", &opts);
        assert!(a.windows(2).any(|w| w[0] == "--resume" && w[1] == "s1"));
        assert!(a.windows(2).any(|w| w[0] == "--effort" && w[1] == "high"));
        assert!(!a.iter().any(|x| x == "--model"));
        assert!(a.iter().any(|x| x == "Bash(kubectl --context prod get *)"));
        assert!(a.iter().any(|x| x.contains("--pretooluse-hook")));
        assert!(a.iter().any(|x| x == "--strict-mcp-config"));
        for t in ["CronCreate", "ScheduleWakeup"] {
            assert!(a.windows(2).any(|w| w[0] == "--disallowedTools" && w[1] == t), "{t}");
        }
        let sys = &a[a.iter().position(|x| x == "--append-system-prompt").unwrap() + 1];
        assert!(sys.contains("```watch") && sys.contains("WATCHING SOMETHING OVER TIME"));
        for t in ["Skill", "Bash(rigel-audit *)", "Bash(rigel-pr *)"] {
            assert!(a.windows(2).any(|w| w[0] == "--allowedTools" && w[1] == t), "{t}");
        }
        let a = build_args("hi", &TurnOpts { model: Some("opus".into()), ..Default::default() });
        assert!(a.windows(2).any(|w| w[0] == "--model" && w[1] == "opus") && !a.iter().any(|x| x == "--resume"));
    }

    #[test]
    fn fan_out_allowlist_and_ssh_prompt() {
        assert_eq!(read_allowlist(&[]), READ_ONLY_ALLOWLIST.map(String::from));
        let a = read_allowlist(&["a".into(), "b".into()]);
        assert!(a.contains(&"Bash(kubectl --context a get *)".into()) && a.contains(&"Bash(kubectl --context b logs *)".into()));
        assert!(!a.iter().any(|p| p.contains("--context a awk")));
        let opts = TurnOpts { context: Some("a".into()), read_contexts: vec!["a".into(), "b".into()], ssh_hosts: vec!["web-1".into()], ..Default::default() };
        let a = build_args("hi", &opts);
        assert!(a.iter().any(|x| x == "Bash(kubectl --context b get *)"));
        let sys = &a[a.iter().position(|x| x == "--append-system-prompt").unwrap() + 1];
        assert!(sys.contains("READ-ONLY FAN-OUT") && sys.contains("SSH HOSTS") && sys.contains("`web-1`"));
    }

    #[cfg(unix)]
    fn run_sh(script: &str, stop_first: bool) -> Vec<AgentEvent> {
        let turn = Turn { child: Arc::default(), stopped: Arc::default(), live: Arc::default() };
        if stop_first {
            turn.stop();
        }
        let mut out = Vec::new();
        let argv: Vec<String> = ["/bin/sh", "-c", script].map(String::from).into();
        let mut map = |ev: &Value| -> Vec<AgentEvent> {
            if ev["end"] == true { vec![AgentEvent::Done] } else { ev["t"].as_str().map(|t| AgentEvent::Text(t.into())).into_iter().collect() }
        };
        stream_process(&argv, &[], None, &turn, &mut map, &mut |e| out.push(e));
        out
    }

    #[cfg(unix)]
    #[test]
    fn process_lifecycle() {
        let e = run_sh(r#"echo '{"t":"a"}'; echo; echo 'not json'; echo '{"t":"b"}'"#, false);
        assert!(matches!(&e[..], [AgentEvent::Text(a), AgentEvent::Text(b)] if a == "a" && b == "b"));
        assert!(matches!(&run_sh("echo boom >&2; exit 3", false)[..], [AgentEvent::Error(m)] if m == "boom"));
        assert!(matches!(&run_sh("exit 2", false)[..], [AgentEvent::Error(m)] if m == "/bin/sh exited with code 2"));
        let e = run_sh("printf 'Error: spawn /opt/x/vendor/bin ENOENT\\n%3000s' y >&2; exit 1", false);
        assert!(matches!(&e[..], [AgentEvent::Error(m)] if m.starts_with("The \"/bin/sh\" CLI failed to start") && m.len() < 300));
        let e = run_sh("head -c 2000 /dev/zero | tr '\\0' z >&2; exit 1", false);
        assert!(matches!(&e[..], [AgentEvent::Error(m)] if m.chars().count() == 601));
        assert!(matches!(&run_sh(r#"echo '{"end":true}'; echo redundant >&2; exit 7"#, false)[..], [AgentEvent::Done]));
        // A CLI that lingers after its result is cut off there.
        let t = std::time::Instant::now();
        assert!(matches!(&run_sh(r#"echo '{"end":true}'; sleep 20; echo '{"t":"late"}'"#, false)[..], [AgentEvent::Done]));
        assert!(t.elapsed().as_secs() < 10);
        assert!(matches!(&run_sh("sleep 5", true)[..], [AgentEvent::Done]));

        let turn = Turn { child: Arc::default(), stopped: Arc::default(), live: Arc::default() };
        let mut out = Vec::new();
        stream_process(&["rigel-no-such-cli-xyz".to_string()], &[], None, &turn, &mut map_event, &mut |e| out.push(e));
        assert!(matches!(&out[..], [AgentEvent::Error(m)] if m == "The \"rigel-no-such-cli-xyz\" CLI failed to start: its executable could not be found (ENOENT). Make sure it's installed and not blocked or quarantined by antivirus."));
    }
}
