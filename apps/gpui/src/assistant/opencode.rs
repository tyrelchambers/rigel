//! The OpenCode runner, ported from `apps/server/src/opencodeBridge.ts`:
//! `opencode run --format json --thinking --dir <runDir>` with the guarded
//! kubectl/helm/ssh shim first on PATH.
//!
//! OpenCode has no sandbox; the run dir's `opencode.json` allows every tool but
//! denies edit/webfetch/websearch (never "ask", which would stall a headless
//! run). The run dir is stable (`<tmp>/rigel-opencode`) because OpenCode keys
//! sessions by project path, so `-s <sessionId>` only resumes from the same dir.

use serde_json::Value;

use super::agents::{self, OPENCODE_EFFORTS, UserConfig};
use super::bridge::{AgentEvent, Turn, TurnOpts, clip, path_with, stream_process};
use super::{guard, prompt};

pub fn build_args(prompt_text: &str, opts: &TurnOpts, run_dir: &str) -> Vec<String> {
    let full_prompt = format!("{}\n\n# User request\n{prompt_text}", prompt::system_prompt(opts.context.as_deref(), &[], &opts.ssh_hosts, false));
    let mut argv: Vec<String> = ["opencode", "run", "--format", "json", "--thinking", "--dir", run_dir].map(String::from).into();
    if let Some(m) = opts.model.as_deref().filter(|m| !m.is_empty() && !agents::is_claude_model(m)) {
        argv.extend(["-m".into(), m.into()]);
    }
    if let Some(e) = opts.effort.as_deref().filter(|e| OPENCODE_EFFORTS.contains(e)) {
        argv.extend(["--variant".into(), e.into()]);
    }
    if let Some(s) = opts.session_id.as_deref().filter(|s| !s.is_empty()) {
        argv.extend(["-s".into(), s.into()]);
    }
    argv.push(full_prompt);
    argv
}

/// `mapOpencodeEvent`: one `--format json` event to chat events. A finished
/// tool arrives as one `tool_use` event, so it yields both the call and its
/// result.
pub fn map_event(ev: &Value) -> Vec<AgentEvent> {
    if !ev.is_object() {
        return Vec::new();
    }
    let text = || ev["part"]["text"].as_str().filter(|t| !t.is_empty()).map(String::from);
    match ev["type"].as_str() {
        Some("text") => text().map(AgentEvent::Text).into_iter().collect(),
        Some("reasoning") => text().map(AgentEvent::Thinking).into_iter().collect(),
        Some("tool_use") => {
            let part = if ev["part"].is_null() { serde_json::json!({}) } else { ev["part"].clone() };
            let state = &part["state"];
            let output = state["output"].as_str().or(state["error"].as_str()).unwrap_or("");
            let id = part["id"].as_str().unwrap_or("").to_string();
            vec![
                AgentEvent::Tool {
                    id: id.clone(),
                    name: part["tool"].as_str().unwrap_or("").into(),
                    command: state["input"]["command"].as_str().map(String::from),
                    description: None,
                    input: part.to_string(),
                },
                AgentEvent::ToolResult { id, error: state["status"] == "error", output: clip(output) },
            ]
        }
        Some("step_start") => ev["sessionID"].as_str().map(|s| AgentEvent::Session(s.into())).into_iter().collect(),
        Some("error") => {
            let msg = ev["error"]["data"]["message"].as_str().filter(|m| !m.is_empty());
            let text = msg.or(ev["error"]["name"].as_str()).unwrap_or("opencode error");
            vec![AgentEvent::Error(text.into())]
        }
        _ => Vec::new(),
    }
}

const PERMISSIONS: &str = r#"{"permission":{"*":"allow","edit":"deny","webfetch":"deny","websearch":"deny"}}"#;

/// `runOpencode`. OpenCode emits no completion event, so a clean finish ends
/// with a synthesized Done. Only the guard dir is removed afterwards.
pub(super) fn run(prompt_text: &str, opts: &TurnOpts, config: &UserConfig, turn: &Turn, emit: &mut dyn FnMut(AgentEvent)) {
    let run_dir = std::env::temp_dir().join("rigel-opencode");
    if let Err(e) = std::fs::create_dir_all(&run_dir).and_then(|_| std::fs::write(run_dir.join("opencode.json"), PERMISSIONS)) {
        return turn.agent_error(&e.to_string(), emit);
    }
    let guard_bin = match guard::provision_guard_bin(&opts.ssh_hosts) {
        Ok(d) => d,
        Err(e) => return turn.agent_error(&e, emit),
    };
    let mut env = Vec::new();
    if let Some(ctx) = &opts.context {
        env.push(("KUBECONFIG_CONTEXT".into(), ctx.clone()));
    }
    env.extend(agents::auth_env("opencode", config));
    env.push(("PATH".into(), path_with(&guard_bin)));
    let argv = build_args(prompt_text, opts, &run_dir.to_string_lossy());
    stream_process(&argv, &env, None, turn, &mut map_event, emit);
    if !turn.is_stopped() {
        emit(AgentEvent::Done);
    }
    let _ = std::fs::remove_dir_all(&guard_bin);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn args() {
        let a = build_args("list pods", &TurnOpts { context: Some("prod".into()), ..Default::default() }, "/tmp/run");
        assert_eq!(&a[..7], ["opencode", "run", "--format", "json", "--thinking", "--dir", "/tmp/run"]);
        assert_eq!(a.len(), 8);
        assert!(a[7].starts_with(&prompt::system_prompt(Some("prod"), &[], &[], false)) && a[7].ends_with("# User request\nlist pods"));
        let a = build_args("hi", &TurnOpts { model: Some("anthropic/claude-x".into()), ..Default::default() }, "/d");
        assert!(a.windows(2).any(|w| w[0] == "-m" && w[1] == "anthropic/claude-x"));
        assert!(!build_args("hi", &TurnOpts { model: Some("sonnet".into()), ..Default::default() }, "/d").iter().any(|x| x == "-m"));
        let a = build_args("hi", &TurnOpts { effort: Some("high".into()), ..Default::default() }, "/d");
        assert!(a.windows(2).any(|w| w[0] == "--variant" && w[1] == "high"));
        assert!(!build_args("hi", &TurnOpts { effort: Some("max".into()), ..Default::default() }, "/d").iter().any(|x| x == "--variant"));
        let a = build_args("hi", &TurnOpts { session_id: Some("ses_1".into()), ..Default::default() }, "/d");
        assert!(a.windows(2).any(|w| w[0] == "-s" && w[1] == "ses_1"));
        assert!(a.last().unwrap().contains("# User request"));
    }

    #[test]
    fn events() {
        assert!(matches!(&map_event(&json!({"type":"text","part":{"text":"hi"}}))[..], [AgentEvent::Text(t)] if t == "hi"));
        assert!(map_event(&json!({"type":"text","part":{}})).is_empty());
        assert!(matches!(&map_event(&json!({"type":"reasoning","part":{"text":"hm"}}))[..], [AgentEvent::Thinking(t)] if t == "hm"));
        assert!(map_event(&json!({"type":"reasoning","part":{"text":""}})).is_empty());
        let ev = json!({"type":"tool_use","part":{"id":"p1","tool":"bash","state":{"status":"completed","input":{"command":"kubectl get pods"},"output":"ok"}}});
        match &map_event(&ev)[..] {
            [AgentEvent::Tool { id, name, command, input, .. }, AgentEvent::ToolResult { id: rid, error: false, output }] => {
                assert_eq!((id.as_str(), name.as_str(), command.as_deref(), rid.as_str(), output.as_str()), ("p1", "bash", Some("kubectl get pods"), "p1", "ok"));
                assert_eq!(input, &ev["part"].to_string());
            }
            e => panic!("{e:?}"),
        }
        let ev = json!({"type":"tool_use","part":{"id":"p2","tool":"bash","state":{"status":"error","error":"denied"}}});
        assert!(matches!(&map_event(&ev)[..], [_, AgentEvent::ToolResult { error: true, output, .. }] if output == "denied"));
        assert!(matches!(&map_event(&json!({"type":"tool_use"}))[..], [AgentEvent::Tool { command: None, input, .. }, _] if input == "{}"));
        assert!(matches!(&map_event(&json!({"type":"step_start","sessionID":"ses"}))[..], [AgentEvent::Session(s)] if s == "ses"));
        assert!(map_event(&json!({"type":"step_finish"})).is_empty());
        assert!(matches!(&map_event(&json!({"type":"error","error":{"name":"E","data":{"message":"boom"}}}))[..], [AgentEvent::Error(t)] if t == "boom"));
        assert!(matches!(&map_event(&json!({"type":"error","error":{"name":"ProviderAuthError"}}))[..], [AgentEvent::Error(t)] if t == "ProviderAuthError"));
        assert!(matches!(&map_event(&json!({"type":"error"}))[..], [AgentEvent::Error(t)] if t == "opencode error"));
        for ev in [json!(null), json!({}), json!({"type":"x"})] {
            assert!(map_event(&ev).is_empty());
        }
    }
}
