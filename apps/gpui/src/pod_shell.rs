//! Pod shell and debug containers. Both run kubectl in a terminal drawer
//! session (`Terminal::run`), so kubectl handles resize, auth plugins and
//! proxies:
//! - Shell: `kubectl exec -it` with bash when the image has it, else sh.
//! - Debug: `kubectl debug -it --target=<container>` adds an ephemeral
//!   container that shares the target's process namespace, for images with
//!   no shell (distroless). It changes the pod, so it goes through the confirm
//!   sheet first (`debugContainer`, also an Ask Rigel action block).
//! - Attach: a running debug container is reattached, not added again.
//! - Node shell: `kubectl debug node/<name>` (`ui:debugNode`).
//!
//! Everything here is pure so it can be tested; the UI lives in the pod and
//! node drawers and in terminal.rs.

use serde_json::Value;

use crate::actions::Action;

/// The pod container a shell or debug session is for.
#[derive(Clone, Debug, PartialEq)]
pub struct PodTarget {
    pub namespace: String,
    pub pod: String,
    pub container: String,
}

/// Run bash when the image has it, sh otherwise.
pub const SHELL_PROBE: &str = "command -v bash >/dev/null 2>&1 && exec bash || exec sh";

/// The debug images the sheet offers: (label, image).
pub const IMAGES: [(&str, &str); 2] = [("busybox", "busybox:1.37"), ("netshoot", "nicolaka/netshoot:latest")];
pub const DEFAULT_IMAGE: &str = IMAGES[0].1;

fn kubectl(context: &str) -> Vec<String> {
    let mut v = vec!["kubectl".to_string()];
    if !context.is_empty() {
        v.extend(["--context".to_string(), context.to_string()]);
    }
    v
}

/// `kubectl exec -it` into a container, with bash or sh.
pub fn exec_argv(context: &str, t: &PodTarget) -> Vec<String> {
    let mut v = kubectl(context);
    v.extend(["exec", "-it", "-n", &t.namespace, &t.pod, "-c", &t.container, "--", "sh", "-c", SHELL_PROBE].map(String::from));
    v
}

/// `kubectl attach -it` to a debug container that is still running.
pub fn attach_argv(context: &str, namespace: &str, pod: &str, container: &str) -> Vec<String> {
    let mut v = kubectl(context);
    v.extend(["attach", "-it", "-n", namespace, pod, "-c", container].map(String::from));
    v
}

/// The confirm sheet's action for a debug container on `t`.
pub fn debug_action(t: &PodTarget, image: &str) -> Action {
    Action {
        kind: "debugContainer".into(),
        pod: Some(t.pod.clone()),
        namespace: Some(t.namespace.clone()),
        container: Some(t.container.clone()),
        image: Some(image.to_string()),
        ..Default::default()
    }
}

/// The confirm sheet's action for a shell on a node (Radar has no such thing).
pub fn node_debug_action(node: &str, image: &str) -> Action {
    Action { kind: "ui:debugNode".into(), node: Some(node.to_string()), image: Some(image.to_string()), ..Default::default() }
}

/// Whether the confirm sheet's action opens a terminal session instead of running in the background.
pub fn is_interactive(kind: &str) -> bool {
    matches!(kind, "debugContainer" | "ui:debugNode")
}

fn arg(v: Option<&str>, what: &str) -> Result<String, String> {
    match v.map(str::trim) {
        Some(s) if !s.is_empty() && !s.starts_with('-') && !s.chars().any(char::is_whitespace) => Ok(s.to_string()),
        Some(s) if !s.is_empty() => Err(format!("invalid {what}: {s}")),
        _ => Err(format!("missing {what}")),
    }
}

/// kubectl args (verb onward) for `debugContainer` and `ui:debugNode`.
/// `--profile=general` for a pod keeps the container's defaults; a node gets
/// the host's namespaces and its filesystem at /host.
pub fn debug_args(a: &Action) -> Result<Vec<String>, String> {
    let image = arg(a.image.as_deref(), "image")?;
    if a.kind == "ui:debugNode" {
        let node = arg(a.node.as_deref(), "node")?;
        return Ok(vec!["debug".into(), format!("node/{node}"), "-it".into(), format!("--image={image}"), "--profile=general".into()]);
    }
    let pod = arg(a.pod.as_deref().or(a.name.as_deref()), "pod")?;
    let container = arg(a.container.as_deref(), "container")?;
    let mut v = vec!["debug".into(), "-it".into(), pod, format!("--target={container}"), format!("--image={image}"), "--profile=general".into()];
    if let Some(ns) = a.namespace.as_deref().filter(|n| !n.is_empty()) {
        v.extend(["-n".into(), arg(Some(ns), "namespace")?]);
    }
    Ok(v)
}

/// What the sheet says before a debug container is added.
pub fn debug_notice(kind: &str) -> &'static str {
    if kind == "ui:debugNode" {
        "This starts a pod on the node with the host's network and processes, and the node's files at /host (run chroot /host for its own tools). The pod is left behind when the session ends; delete it from Pods."
    } else {
        "This adds an ephemeral container to the pod. It shares the target's processes, so the target's files are at /proc/1/root. The debug container stays listed on the pod until the pod is replaced."
    }
}

/// The session's output says the image has no shell to exec.
pub fn no_shell(output: &str) -> bool {
    let o = output.to_ascii_lowercase();
    o.contains("executable file not found") || o.contains("no such file or directory") || (o.contains("exec failed") && o.contains("sh"))
}

/// A debug container on this pod, targeting `target`, that is still running.
pub fn running_debug(pod: &Value, target: &str) -> Option<String> {
    let specs = pod["spec"]["ephemeralContainers"].as_array()?;
    let statuses = pod["status"]["ephemeralContainerStatuses"].as_array();
    specs.iter().rev().find_map(|c| {
        let name = c["name"].as_str()?;
        if c["targetContainerName"].as_str() != Some(target) {
            return None;
        }
        let running = statuses?.iter().any(|s| s["name"].as_str() == Some(name) && s["state"]["running"].is_object());
        running.then(|| name.to_string())
    })
}

/// Whether the container is running, so a shell can reach it.
pub fn container_running(pod: &Value, container: &str) -> bool {
    pod["status"]["containerStatuses"]
        .as_array()
        .is_some_and(|ss| ss.iter().any(|s| s["name"].as_str() == Some(container) && s["state"]["running"].is_object()))
}

/// The container `kubectl exec` picks: the default-container annotation, else the first.
pub fn default_container(pod: &Value) -> Option<String> {
    pod["metadata"]["annotations"]["kubectl.kubernetes.io/default-container"]
        .as_str()
        .or_else(|| pod["spec"]["containers"][0]["name"].as_str())
        .map(str::to_string)
}

/// The kubelet version of the node a pod runs on, from the node's status.
pub fn kubelet_version(node: &Value) -> Option<&str> {
    node["status"]["nodeInfo"]["kubeletVersion"].as_str()
}

/// Why a debug container can't be added to this pod, if it can't. `kubelet`
/// is the pod's node's kubelet version: ephemeral containers need 1.25 there
/// (and the API server is never older than its kubelets).
pub fn debug_blocked(pod: &Value, kubelet: Option<&str>) -> Option<&'static str> {
    if pod["metadata"]["annotations"]["kubernetes.io/config.mirror"].is_string() {
        return Some("Static pods can't take a debug container.");
    }
    if matches!(pod["status"]["phase"].as_str(), Some("Succeeded" | "Failed")) {
        return Some("The pod has stopped.");
    }
    if kubelet.and_then(minor).is_some_and(|m| m < 25) {
        return Some("Debug containers need Kubernetes 1.25 or later.");
    }
    None
}

/// The minor version of "v1.34.2" or "v1.24.17+k3s1".
fn minor(version: &str) -> Option<u32> {
    let mut parts = version.trim_start_matches('v').split('.');
    (parts.next()? == "1").then_some(())?;
    parts.next()?.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
}

// ── the custom image saved in Settings ─────────────────────────────────────

const IMAGE_FILE: &str = "gpui-debug-image.json";

/// The custom debug image saved in Settings, if any.
pub fn custom_image() -> Option<String> {
    crate::prefs::load_json::<String>(IMAGE_FILE).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub fn save_custom_image(image: &str) {
    crate::prefs::save_json(IMAGE_FILE, &image.trim().to_string());
}

/// Whether `image` is a plausible image reference for the Settings field.
pub fn valid_image(image: &str) -> bool {
    let i = image.trim();
    i.is_empty() || (!i.starts_with('-') && !i.chars().any(|c| c.is_whitespace() || c == '\'' || c == '"'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn target() -> PodTarget {
        PodTarget { namespace: "apps".into(), pod: "web-0".into(), container: "app".into() }
    }

    #[test]
    fn exec_runs_bash_or_sh() {
        let v = exec_argv("ctx", &target());
        assert_eq!(v[..3], ["kubectl", "--context", "ctx"]);
        assert_eq!(v[3..11], ["exec", "-it", "-n", "apps", "web-0", "-c", "app", "--"]);
        assert_eq!(v[11..], ["sh", "-c", SHELL_PROBE]);
        assert_eq!(exec_argv("", &target())[1], "exec");
    }

    #[test]
    fn attach_names_the_debug_container() {
        assert_eq!(attach_argv("", "apps", "web-0", "debugger-x1"), ["kubectl", "attach", "-it", "-n", "apps", "web-0", "-c", "debugger-x1"]);
    }

    #[test]
    fn debug_args_target_the_container() {
        let a = debug_action(&target(), "busybox:1.37");
        assert_eq!(debug_args(&a).unwrap(), ["debug", "-it", "web-0", "--target=app", "--image=busybox:1.37", "--profile=general", "-n", "apps"]);
        let full = crate::actions::full_argv(&a, "ctx").unwrap();
        assert_eq!(full[..4], ["kubectl", "--context", "ctx", "debug"]);
        let n = node_debug_action("k3s-1", "busybox:1.37");
        assert_eq!(debug_args(&n).unwrap(), ["debug", "node/k3s-1", "-it", "--image=busybox:1.37", "--profile=general"]);
    }

    #[test]
    fn debug_args_refuse_flags_and_blanks() {
        let mut a = debug_action(&target(), "--privileged");
        assert!(debug_args(&a).is_err());
        a.image = Some("busy box".into());
        assert!(debug_args(&a).is_err());
        a.image = Some("busybox".into());
        a.container = None;
        assert_eq!(debug_args(&a).unwrap_err(), "missing container");
        let mut a = debug_action(&target(), "busybox");
        a.pod = Some("-n".into());
        assert!(debug_args(&a).is_err());
    }

    #[test]
    fn chat_blocks_can_propose_a_debug_container() {
        let md = "x\n```action\n{\"kind\":\"debugContainer\",\"label\":\"Debug web-0\",\"pod\":\"web-0\",\"namespace\":\"apps\",\"container\":\"app\",\"image\":\"busybox:1.37\"}\n```\n";
        let a = &crate::actions::extract_blocks(md)[0];
        assert_eq!(a.kind, "debugContainer");
        assert!(crate::actions::build_args(a).is_ok());
        // The node shell is the app's own button, never a chat block.
        let md = "```action\n{\"kind\":\"ui:debugNode\",\"label\":\"x\",\"node\":\"n\",\"image\":\"busybox\"}\n```\n";
        assert!(crate::actions::extract_blocks(md).is_empty());
    }

    #[test]
    fn detects_a_missing_shell() {
        assert!(no_shell("error: Internal error occurred: error executing command in container: failed to exec in container: failed to start exec \"abc\": OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH: unknown"));
        assert!(no_shell("OCI runtime exec failed: exec failed: container_linux.go:380: starting container process caused: exec: \"sh\": stat sh: no such file or directory: unknown"));
        assert!(!no_shell("command terminated with exit code 1"));
        assert!(!no_shell("Error from server (NotFound): pods \"web-0\" not found"));
    }

    #[test]
    fn finds_a_running_debug_container() {
        let pod = json!({
            "spec": {"ephemeralContainers": [
                {"name": "debugger-old", "targetContainerName": "app"},
                {"name": "debugger-new", "targetContainerName": "app"},
                {"name": "debugger-side", "targetContainerName": "sidecar"},
            ]},
            "status": {"ephemeralContainerStatuses": [
                {"name": "debugger-old", "state": {"terminated": {"exitCode": 0}}},
                {"name": "debugger-new", "state": {"running": {"startedAt": "2026-12-18T00:00:00Z"}}},
                {"name": "debugger-side", "state": {"running": {}}},
            ]},
        });
        assert_eq!(running_debug(&pod, "app").as_deref(), Some("debugger-new"));
        assert_eq!(running_debug(&pod, "sidecar").as_deref(), Some("debugger-side"));
        assert_eq!(running_debug(&pod, "db"), None);
        assert_eq!(running_debug(&json!({}), "app"), None);
    }

    #[test]
    fn blocks_debug_where_it_cannot_work() {
        let running = json!({"status": {"phase": "Running"}});
        assert_eq!(debug_blocked(&running, Some("v1.34.2")), None);
        assert_eq!(debug_blocked(&running, Some("v1.31.4+k3s1")), None);
        assert_eq!(debug_blocked(&running, None), None);
        assert!(debug_blocked(&running, Some("v1.24.17+k3s1")).unwrap().contains("1.25"));
        let mirror = json!({"metadata": {"annotations": {"kubernetes.io/config.mirror": "abc"}}, "status": {"phase": "Running"}});
        assert!(debug_blocked(&mirror, Some("v1.34.2")).unwrap().contains("Static"));
        assert!(debug_blocked(&json!({"status": {"phase": "Succeeded"}}), None).is_some());
    }

    #[test]
    fn container_running_reads_status() {
        let pod = json!({"status": {"containerStatuses": [{"name": "app", "state": {"running": {}}}, {"name": "init", "state": {"waiting": {}}}]}});
        assert!(container_running(&pod, "app"));
        assert!(!container_running(&pod, "init"));
    }

    #[test]
    fn default_container_prefers_the_annotation() {
        let pod = json!({"spec": {"containers": [{"name": "proxy"}, {"name": "app"}]}});
        assert_eq!(default_container(&pod).as_deref(), Some("proxy"));
        let pod = json!({"metadata": {"annotations": {"kubectl.kubernetes.io/default-container": "app"}}, "spec": {"containers": [{"name": "proxy"}, {"name": "app"}]}});
        assert_eq!(default_container(&pod).as_deref(), Some("app"));
    }

    #[test]
    fn image_field_validation() {
        assert!(valid_image(""));
        assert!(valid_image("ghcr.io/me/tools:1.2"));
        assert!(!valid_image("--privileged"));
        assert!(!valid_image("a b"));
    }
}
