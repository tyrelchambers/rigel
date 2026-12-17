//! The Gemini (Google) runner, ported from `apps/server/src/geminiBridge.ts`:
//! `gemini -p … -o stream-json --approval-mode yolo` in a throwaway workspace
//! dir, with the guarded kubectl/helm/ssh shim first on PATH. No sandbox (it
//! would block kubectl's network), no effort lever and no resume: gemini's
//! `-r` is per-cwd and by index, so every turn starts fresh.

use serde_json::Value;

use super::agents::{self, UserConfig};
use super::bridge::{AgentEvent, Turn, TurnOpts, clip, js_string, path_with, stream_process};
use super::{guard, prompt};

pub fn build_args(prompt_text: &str, opts: &TurnOpts) -> Vec<String> {
    let full_prompt = format!("{}\n\n# User request\n{prompt_text}", prompt::system_prompt(opts.context.as_deref(), &[], &opts.ssh_hosts, false));
    let mut argv: Vec<String> = vec!["gemini".into(), "-p".into(), full_prompt];
    argv.extend(["-o", "stream-json", "--approval-mode", "yolo"].map(String::from));
    if let Some(m) = opts.model.as_deref().filter(|m| !m.is_empty() && !agents::is_claude_model(m)) {
        argv.extend(["-m".into(), m.into()]);
    }
    argv
}

/// `mapGeminiEvent`: one stream-json event to chat events.
pub fn map_event(ev: &Value) -> Vec<AgentEvent> {
    if !ev.is_object() {
        return Vec::new();
    }
    match ev["type"].as_str() {
        Some("init") => ev["session_id"].as_str().map(|s| AgentEvent::Session(s.into())).into_iter().collect(),
        Some("message") => match ev["content"].as_str() {
            Some(c) if ev["role"] == "assistant" => vec![AgentEvent::Text(c.into())],
            _ => Vec::new(),
        },
        Some("tool_use") => {
            let params = if ev["parameters"].is_null() { serde_json::json!({}) } else { ev["parameters"].clone() };
            vec![AgentEvent::Tool {
                id: ev["tool_id"].as_str().unwrap_or("").into(),
                name: ev["tool_name"].as_str().unwrap_or("").into(),
                command: params["command"].as_str().map(String::from),
                description: None,
                input: params.to_string(),
            }]
        }
        Some("tool_result") => {
            let raw = [&ev["output"], &ev["error"]["message"]].into_iter().find(|v| !v.is_null()).map_or(String::new(), js_string);
            vec![AgentEvent::ToolResult { id: ev["tool_id"].as_str().unwrap_or("").into(), error: ev["status"] == "error", output: clip(&raw) }]
        }
        // A "warning" severity must not end the turn.
        Some("error") if ev["severity"] == "error" => vec![AgentEvent::Error(ev["message"].as_str().unwrap_or("Gemini error").into())],
        Some("result") if ev["status"] == "error" => {
            vec![AgentEvent::Error(ev["error"]["message"].as_str().unwrap_or("Gemini turn failed").into()), AgentEvent::Done]
        }
        Some("result") => vec![AgentEvent::Done],
        _ => Vec::new(),
    }
}

/// `runGemini`. Done comes from the `result` event; the workspace and guard
/// dirs are removed when the turn ends.
pub(super) fn run(prompt_text: &str, opts: &TurnOpts, config: &UserConfig, turn: &Turn, emit: &mut dyn FnMut(AgentEvent)) {
    let workspace = match guard::make_temp_dir("rigel-gemini-") {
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
            env.extend(agents::auth_env("gemini", config));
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

    #[test]
    fn args() {
        let a = build_args("list pods", &TurnOpts { context: Some("prod".into()), ..Default::default() });
        assert_eq!(a[0], "gemini");
        assert_eq!(a[1], "-p");
        assert_eq!(&a[3..], ["-o", "stream-json", "--approval-mode", "yolo"]);
        assert!(a[2].starts_with(&prompt::system_prompt(Some("prod"), &[], &[], false)) && a[2].ends_with("# User request\nlist pods"));
        let a = build_args("hi", &TurnOpts { model: Some("gemini-3-pro".into()), ..Default::default() });
        assert!(a.windows(2).any(|w| w[0] == "-m" && w[1] == "gemini-3-pro"));
        assert!(!build_args("hi", &TurnOpts { model: Some("opus".into()), ..Default::default() }).iter().any(|x| x == "-m"));
        let a = build_args("hi", &TurnOpts { effort: Some("high".into()), session_id: Some("s".into()), ..Default::default() });
        assert!(!a.iter().any(|x| x == "-r" || x == "high"));
    }

    #[test]
    fn events() {
        assert!(matches!(&map_event(&json!({"type":"init","session_id":"s1"}))[..], [AgentEvent::Session(s)] if s == "s1"));
        assert!(map_event(&json!({"type":"init","session_id":5})).is_empty());
        assert!(matches!(&map_event(&json!({"type":"message","role":"assistant","content":"hi"}))[..], [AgentEvent::Text(t)] if t == "hi"));
        assert!(map_event(&json!({"type":"message","role":"user","content":"hi"})).is_empty());
        match &map_event(&json!({"type":"tool_use","tool_name":"run_shell_command","tool_id":"t1","parameters":{"command":"kubectl get pods"}}))[..] {
            [AgentEvent::Tool { id, name, command, input, .. }] => {
                assert_eq!((id.as_str(), name.as_str(), command.as_deref()), ("t1", "run_shell_command", Some("kubectl get pods")));
                assert_eq!(input, r#"{"command":"kubectl get pods"}"#);
            }
            e => panic!("{e:?}"),
        }
        assert!(matches!(&map_event(&json!({"type":"tool_use","tool_name":"x","tool_id":"t2"}))[..], [AgentEvent::Tool { command: None, input, .. }] if input == "{}"));
        assert!(matches!(&map_event(&json!({"type":"tool_result","tool_id":"t1","status":"success","output":"ok"}))[..], [AgentEvent::ToolResult { error: false, output, .. }] if output == "ok"));
        assert!(matches!(&map_event(&json!({"type":"tool_result","tool_id":"t1","status":"error","error":{"message":"denied"}}))[..], [AgentEvent::ToolResult { error: true, output, .. }] if output == "denied"));
        assert!(matches!(&map_event(&json!({"type":"tool_result","tool_id":"t","status":"success","output":"y".repeat(700)}))[..], [AgentEvent::ToolResult { output, .. }] if output.chars().count() == 601));
        assert!(matches!(&map_event(&json!({"type":"error","severity":"error","message":"bad"}))[..], [AgentEvent::Error(t)] if t == "bad"));
        assert!(map_event(&json!({"type":"error","severity":"warning","message":"meh"})).is_empty());
        assert!(matches!(&map_event(&json!({"type":"result","status":"success"}))[..], [AgentEvent::Done]));
        assert!(matches!(&map_event(&json!({"type":"result","status":"error","error":{"message":"quota"}}))[..], [AgentEvent::Error(t), AgentEvent::Done] if t == "quota"));
        assert!(matches!(&map_event(&json!({"type":"result","status":"error"}))[..], [AgentEvent::Error(t), AgentEvent::Done] if t == "Gemini turn failed"));
        for ev in [json!(null), json!({}), json!({"type":"weird"}), json!(7)] {
            assert!(map_event(&ev).is_empty());
        }
    }
}
