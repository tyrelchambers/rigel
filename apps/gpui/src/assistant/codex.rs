//! The Codex (OpenAI) runner, ported from `apps/server/src/codexBridge.ts`:
//! `codex exec --json` in a throwaway workspace dir, with the guarded
//! kubectl/helm/ssh shim first on PATH (Codex has no PreToolUse hook).
//!
//! Everything is `-c` config rather than `-s`/`-C`, because `codex exec resume`
//! rejects those: workspace-write with network (so kubectl reaches the API
//! server), never ask for approval, and the cwd is the workspace dir.

use serde_json::Value;

use super::agents::{self, CODEX_EFFORTS, UserConfig};
use super::bridge::{AgentEvent, Turn, TurnOpts, clip, path_with, stream_process};
use super::{guard, prompt};

pub fn build_args(prompt_text: &str, opts: &TurnOpts) -> Vec<String> {
    // No append-system-prompt flag, so the system prompt is prepended.
    let full_prompt = format!("{}\n\n# User request\n{prompt_text}", prompt::system_prompt(opts.context.as_deref(), &[], &opts.ssh_hosts, false));
    let mut flags: Vec<String> = [
        "--json",
        "-c",
        "sandbox_mode=workspace-write",
        "-c",
        "sandbox_workspace_write.network_access=true",
        "-c",
        "approval_policy=never",
        "--skip-git-repo-check",
    ]
    .map(String::from)
    .into();
    if let Some(m) = opts.model.as_deref().filter(|m| !m.is_empty() && !agents::is_claude_model(m)) {
        flags.extend(["-m".into(), m.into()]);
    }
    if let Some(e) = opts.effort.as_deref().filter(|e| CODEX_EFFORTS.contains(e)) {
        flags.extend(["-c".into(), format!("model_reasoning_effort={e}")]);
    }
    let mut argv: Vec<String> = vec!["codex".into(), "exec".into()];
    if let Some(s) = opts.session_id.as_deref().filter(|s| !s.is_empty()) {
        argv.extend(["resume".into(), s.into()]);
    }
    argv.extend(flags);
    argv.push(full_prompt);
    argv
}

/// `stringifyError`: a structured codex error as text.
fn stringify_error(err: &Value) -> String {
    match err {
        Value::Null => "Codex turn failed".into(),
        Value::String(s) => s.clone(),
        _ => err["message"].as_str().map(String::from).unwrap_or_else(|| err.to_string()),
    }
}

/// `mapCodexEvent`: one `--json` event to chat events.
pub fn map_event(ev: &Value) -> Vec<AgentEvent> {
    if !ev.is_object() {
        return Vec::new();
    }
    let ty = ev["type"].as_str().unwrap_or("");
    if ty == "thread.started" {
        if let Some(id) = ev["thread_id"].as_str() {
            return vec![AgentEvent::Session(id.into())];
        }
    }
    match ty {
        "turn.completed" => vec![AgentEvent::Done],
        "turn.failed" => {
            let text = ev["error"]["message"].as_str().map(String::from).unwrap_or_else(|| stringify_error(&ev["error"]));
            vec![AgentEvent::Error(text)]
        }
        "error" => {
            let text = ev["message"].as_str().map(String::from).unwrap_or_else(|| stringify_error(&ev["message"]));
            // Codex emits a "Reconnecting… N/5" error per retry; the fatal one
            // still surfaces through the non-zero exit.
            if text.get(..12).is_some_and(|p| p.eq_ignore_ascii_case("reconnecting")) {
                return Vec::new();
            }
            vec![AgentEvent::Error(text)]
        }
        "item.started" | "item.completed" => {
            let item = &ev["item"];
            if !item.is_object() {
                return Vec::new();
            }
            let completed = ty == "item.completed";
            match item["type"].as_str() {
                Some("agent_message") if completed => item["text"].as_str().map(|t| AgentEvent::Text(t.into())).into_iter().collect(),
                Some("reasoning") if completed => item["text"].as_str().map(|t| AgentEvent::Thinking(t.into())).into_iter().collect(),
                Some("command_execution") if !completed => vec![AgentEvent::Tool {
                    id: item["id"].as_str().unwrap_or("").into(),
                    name: "shell".into(),
                    command: item["command"].as_str().map(String::from),
                    description: None,
                    input: item.to_string(),
                }],
                Some("command_execution") => {
                    let exit_ok = match &item["exit_code"] {
                        Value::Null => true,
                        v => v.as_f64() == Some(0.0),
                    };
                    vec![AgentEvent::ToolResult {
                        id: item["id"].as_str().unwrap_or("").into(),
                        error: !exit_ok || item["status"] == "failed",
                        output: clip(item["aggregated_output"].as_str().unwrap_or("")),
                    }]
                }
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// `runCodex`. The workspace and guard dirs are removed when the turn ends.
pub(super) fn run(prompt_text: &str, opts: &TurnOpts, config: &UserConfig, turn: &Turn, emit: &mut dyn FnMut(AgentEvent)) {
    let workspace = match guard::make_temp_dir("rigel-codex-") {
        Ok(d) => d,
        Err(e) => return turn.agent_error(&e.to_string(), emit),
    };
    match guard::provision_guard_bin(&opts.ssh_hosts) {
        Err(e) => turn.agent_error(&e, emit),
        Ok(guard_bin) => {
            let mut env = Vec::new();
            if let Some(ctx) = &opts.context {
                env.push(("KUBECONFIG_CONTEXT".into(), ctx.clone()));
            }
            env.extend(agents::auth_env("codex", config));
            env.push(("PATH".into(), path_with(&guard_bin)));
            stream_process(&build_args(prompt_text, opts), &env, Some(&workspace), turn, &mut map_event, emit);
            let _ = std::fs::remove_dir_all(&guard_bin);
        }
    }
    let _ = std::fs::remove_dir_all(&workspace);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn opts() -> TurnOpts {
        TurnOpts::default()
    }

    #[test]
    fn args() {
        let a = build_args("list pods", &TurnOpts { context: Some("prod".into()), ..opts() });
        assert_eq!(&a[..2], ["codex", "exec"]);
        for f in ["--json", "approval_policy=never", "sandbox_mode=workspace-write", "sandbox_workspace_write.network_access=true", "--skip-git-repo-check"] {
            assert!(a.iter().any(|x| x == f), "{f}");
        }
        for f in ["-a", "-s", "-C", "-m", "--model", "resume"] {
            assert!(!a.iter().any(|x| x == f), "{f}");
        }
        let last = a.last().unwrap();
        assert!(last.starts_with(&prompt::system_prompt(Some("prod"), &[], &[], false)) && last.ends_with("\n\n# User request\nlist pods"));

        let a = build_args("hi", &TurnOpts { model: Some("gpt-5-codex".into()), ..opts() });
        assert!(a.windows(2).any(|w| w[0] == "-m" && w[1] == "gpt-5-codex"));
        for alias in ["opus", "sonnet", "haiku"] {
            assert!(!build_args("hi", &TurnOpts { model: Some(alias.into()), ..opts() }).iter().any(|x| x == "-m"));
        }
        let a = build_args("hi", &TurnOpts { effort: Some("high".into()), ..opts() });
        assert!(a.windows(2).any(|w| w[0] == "-c" && w[1] == "model_reasoning_effort=high"));
        assert!(!build_args("hi", &TurnOpts { effort: Some("nope".into()), ..opts() }).iter().any(|x| x.starts_with("model_reasoning_effort=")));
        let a = build_args("continue", &TurnOpts { session_id: Some("thread_abc".into()), ..opts() });
        assert_eq!(&a[..4], ["codex", "exec", "resume", "thread_abc"]);
        let a = build_args("x", &TurnOpts { ssh_hosts: vec!["web-1".into()], ..opts() });
        assert!(a.last().unwrap().contains("SSH HOSTS") && a.last().unwrap().contains("`web-1`"));
    }

    #[test]
    fn events() {
        assert!(matches!(&map_event(&json!({"type":"thread.started","thread_id":"t"}))[..], [AgentEvent::Session(s)] if s == "t"));
        assert!(matches!(&map_event(&json!({"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"hi"}}))[..], [AgentEvent::Text(t)] if t == "hi"));
        assert!(map_event(&json!({"type":"item.started","item":{"id":"i1","type":"agent_message","text":"p"}})).is_empty());
        assert!(matches!(&map_event(&json!({"type":"item.completed","item":{"id":"i2","type":"reasoning","text":"hm"}}))[..], [AgentEvent::Thinking(t)] if t == "hm"));
        let item = json!({"id":"c1","type":"command_execution","command":"kubectl get pods"});
        match &map_event(&json!({"type":"item.started","item":item}))[..] {
            [AgentEvent::Tool { id, name, command, input, .. }] => {
                assert_eq!((id.as_str(), name.as_str(), command.as_deref()), ("c1", "shell", Some("kubectl get pods")));
                assert_eq!(input, r#"{"id":"c1","type":"command_execution","command":"kubectl get pods"}"#);
            }
            e => panic!("{e:?}"),
        }
        let r = |item: Value| map_event(&json!({"type":"item.completed","item":item}));
        assert!(matches!(&r(json!({"id":"c1","type":"command_execution","exit_code":0,"status":"completed","aggregated_output":"ok"}))[..], [AgentEvent::ToolResult { error: false, output, .. }] if output == "ok"));
        assert!(matches!(&r(json!({"id":"c2","type":"command_execution","exit_code":1,"aggregated_output":"boom"}))[..], [AgentEvent::ToolResult { error: true, .. }]));
        assert!(matches!(&r(json!({"id":"c3","type":"command_execution","exit_code":0,"status":"failed"}))[..], [AgentEvent::ToolResult { error: true, .. }]));
        assert!(matches!(&r(json!({"id":"c4","type":"command_execution","exit_code":0,"aggregated_output":"x".repeat(700)}))[..], [AgentEvent::ToolResult { output, .. }] if *output == format!("{}…", "x".repeat(600))));
        assert!(matches!(&map_event(&json!({"type":"turn.completed","usage":{}}))[..], [AgentEvent::Done]));
        assert!(matches!(&map_event(&json!({"type":"turn.failed","error":{"message":"rate limited"}}))[..], [AgentEvent::Error(t)] if t == "rate limited"));
        assert!(matches!(&map_event(&json!({"type":"error","message":"stream broke"}))[..], [AgentEvent::Error(t)] if t == "stream broke"));
        assert!(map_event(&json!({"type":"error","message":"Reconnecting... 2/5 (401)"})).is_empty());
        for ev in [json!({"type":"turn.started"}), json!(null), json!({}), json!({"type":"item.completed","item":{"id":"f","type":"file_change"}})] {
            assert!(map_event(&ev).is_empty());
        }
    }
}
