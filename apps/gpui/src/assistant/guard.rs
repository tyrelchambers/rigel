//! The guarded kubectl/helm/ssh PATH shim, ported from
//! `apps/server/src/guardedKubectl.ts`, for the agent CLIs that have no
//! PreToolUse hook (Codex, Gemini, OpenCode).
//!
//! `provision_guard_bin` writes wrapper scripts named `kubectl`, `helm`, `ssh`
//! and the ssh transfer tools into a fresh temp dir that the runner puts first
//! on the agent's PATH. Each wrapper execs `rigel-gpui --guard <logicalName>
//! <realBinaryPath> <sshHosts> "$@"`, which applies the same command policy as
//! the hook: reads exec the real binary, mutations are denied with the
//! steering hint on stderr and exit 1 without running anything. On Windows
//! each tool also gets a `<name>.cmd` twin, which cmd.exe and PowerShell pick
//! over the real `<name>.exe` further down PATH (Git Bash uses the sh script).

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::policy::{self, Verdict};
use super::ssh::{self, SSH_BATCH_ARGS, SSH_INDIRECT_HINT, SSH_TRANSFER_TOOLS, SshDecision};

/// `guardVerdict`: ssh is classified on its exact argv, the transfer tools are
/// always denied, and kubectl/helm go through the shared command policy.
/// Cross-context denial is out of scope here, as in the TypeScript.
pub fn guard_verdict(logical_name: &str, user_args: &[String], ssh_hosts: &[String]) -> Verdict {
    if SSH_TRANSFER_TOOLS.contains(&logical_name) {
        return Verdict { allow: false, reason: SSH_INDIRECT_HINT.into() };
    }
    if logical_name == "ssh" {
        let v = ssh::classify_ssh(user_args, ssh_hosts);
        return Verdict { allow: v.decision == SshDecision::Read, reason: v.reason };
    }
    let cmd = std::iter::once(logical_name).chain(user_args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ");
    policy::classify_command(&cmd, None, &[])
}

/// `guardExecArgs`: ssh always runs in batch mode with no tty.
pub fn guard_exec_args(logical_name: &str, user_args: &[String]) -> Vec<String> {
    if logical_name == "ssh" {
        SSH_BATCH_ARGS.iter().map(|s| s.to_string()).chain(user_args.iter().cloned()).collect()
    } else {
        user_args.to_vec()
    }
}

/// Node's spawn error text (`spawn <path> ENOENT`) for the common errnos.
pub(super) fn spawn_error(path: &str, e: &std::io::Error) -> String {
    let code = match e.raw_os_error() {
        Some(2) => "ENOENT",
        Some(13) => "EACCES",
        Some(20) => "ENOTDIR",
        Some(8) => "ENOEXEC",
        _ => return e.to_string(),
    };
    format!("spawn {path} {code}")
}

/// Entry for `rigel-gpui --guard <logicalName> <realBinaryPath> <sshHosts> [args…]`
/// (`runGuard`). Returns the process exit code.
pub fn run_guard(argv: &[String]) -> i32 {
    let (Some(logical), Some(real), Some(hosts)) = (argv.first(), argv.get(1), argv.get(2)) else {
        eprint!("guarded-kubectl: usage: <logicalName> <realBinaryPath> <sshHosts> [args…]\n");
        return 2;
    };
    if logical.is_empty() || real.is_empty() {
        eprint!("guarded-kubectl: usage: <logicalName> <realBinaryPath> <sshHosts> [args…]\n");
        return 2;
    }
    let user_args = &argv[3..];
    let verdict = guard_verdict(logical, user_args, &ssh::parse_ssh_hosts_env(Some(hosts)));
    if !verdict.allow {
        eprint!("{}\n", verdict.reason);
        return 1;
    }
    match Command::new(real).args(guard_exec_args(logical, user_args)).status() {
        Err(e) => {
            eprint!("guarded-kubectl: failed to exec {real}: {}\n", spawn_error(real, &e));
            127
        }
        #[cfg(unix)]
        Ok(status) => {
            use std::os::unix::process::ExitStatusExt;
            match status.signal() {
                // Map a fatal signal to the conventional 128+n (best-effort table).
                Some(sig) => 128 + if [2, 3, 9, 15].contains(&sig) { sig } else { 0 },
                None => status.code().unwrap_or(0),
            }
        }
        #[cfg(not(unix))]
        Ok(status) => status.code().unwrap_or(0),
    }
}

// ── provisioning ───────────────────────────────────────────────────────────

pub(super) fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// A fresh private temp dir `<tmp>/<prefix>XXXXXX`, like `mkdtemp`.
pub(super) fn make_temp_dir(prefix: &str) -> std::io::Result<PathBuf> {
    use rand::Rng;
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut rng = rand::rng();
    loop {
        let suffix: String = (0..6).map(|_| CHARS[rng.random_range(0..CHARS.len())] as char).collect();
        let dir = std::env::temp_dir().join(format!("{prefix}{suffix}"));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        match builder.create(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            r => return r.map(|_| dir),
        }
    }
}

/// This binary, which runs the guard in `--guard` mode (the TS uses
/// `node --import tsx guardedKubectl.ts` or RIGEL_GUARD_CMD).
fn guard_exe() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("guarded-kubectl: {e}"))?;
    Ok(exe.to_string_lossy().into_owned())
}

/// `command -v <name>`: the binary on the current PATH (with PATHEXT on Windows).
fn which_binary(name: &str) -> Option<String> {
    crate::platform::find_in(crate::platform::path_dirs(), name).map(|p| p.to_string_lossy().into_owned())
}

/// One wrapper script (`wrapperScript`): exec the guard with (logicalName,
/// realBinaryPath, sshHosts, "$@"). Hosts with a comma are dropped.
pub fn wrapper_script(runner: &str, logical_name: &str, real_binary_path: &str, ssh_hosts: &[String]) -> String {
    let hosts = shell_quote(&ssh_hosts.iter().filter(|h| !h.contains(',')).cloned().collect::<Vec<_>>().join(","));
    format!(
        "#!/bin/sh\n# Auto-generated guarded shim for `{logical_name}` — routes through Rigel's command\n# policy (apps/server/src/guardedKubectl.ts). Reads run; cluster mutations are denied.\nexec {runner} '{logical_name}' '{real_binary_path}' {hosts} \"$@\"\n"
    )
}

/// The Windows twin of `wrapper_script`, a batch file for cmd.exe/PowerShell.
pub fn wrapper_cmd(exe: &str, logical_name: &str, real_binary_path: &str, ssh_hosts: &[String]) -> String {
    let hosts = ssh_hosts.iter().filter(|h| !h.contains([',', '"'])).cloned().collect::<Vec<_>>().join(",").replace('%', "%%");
    format!(
        "@echo off\r\nrem Auto-generated guarded shim for `{logical_name}`: routes through Rigel's command policy.\r\n\"{exe}\" --guard \"{logical_name}\" \"{real_binary_path}\" \"{hosts}\" %*\r\n"
    )
}

fn write_wrapper(dir: &Path, exe: &str, logical_name: &str, real: &str, ssh_hosts: &[String]) -> Result<(), String> {
    let path = dir.join(logical_name);
    let runner = format!("{} --guard", shell_quote(exe));
    std::fs::write(&path, wrapper_script(&runner, logical_name, real, ssh_hosts)).map_err(|e| e.to_string())?;
    if crate::platform::WINDOWS {
        std::fs::write(dir.join(format!("{logical_name}.cmd")), wrapper_cmd(exe, logical_name, real, ssh_hosts)).map_err(|e| e.to_string())?;
    }
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    Ok(())
}

/// A dir holding the agent's commands, which run this binary's `--rigel` mode:
/// `rigel` (`rigel watch`, `rigel remind`, `rigel changes`), `rigel-pr` and
/// `rigel-audit`.
/// Rewritten each time so they follow the installed app.
pub fn rigel_bin() -> Option<PathBuf> {
    let dir = crate::prefs::data_file("bin")?;
    std::fs::create_dir_all(&dir).ok()?;
    let exe = guard_exe().ok()?;
    for (name, mode) in [("rigel", "--rigel"), ("rigel-pr", "--rigel pr"), ("rigel-audit", "--rigel audit")] {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n# Rigel's `{name}` command for agents.\nexec {} {mode} \"$@\"\n", shell_quote(&exe))).ok()?;
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).ok()?;
        if crate::platform::WINDOWS {
            std::fs::write(dir.join(format!("{name}.cmd")), format!("@echo off\r\n\"{exe}\" {mode} %*\r\n")).ok()?;
        }
    }
    Some(dir)
}

/// `provisionGuardBin`: a fresh temp dir holding a `kubectl` wrapper, plus
/// `helm`, `ssh` and the ssh transfer tools when installed. Errors when kubectl
/// isn't on PATH, since there is then nothing to guard.
pub fn provision_guard_bin(ssh_hosts: &[String]) -> Result<PathBuf, String> {
    let dir = make_temp_dir("rigel-guard-").map_err(|e| e.to_string())?;
    let result = (|| {
        let runner = guard_exe()?;
        let kubectl = which_binary("kubectl")
            .ok_or("guarded-kubectl: `kubectl` was not found on PATH — cannot provision the guarded shim.")?;
        write_wrapper(&dir, &runner, "kubectl", &kubectl, ssh_hosts)?;
        if let Some(helm) = which_binary("helm") {
            write_wrapper(&dir, &runner, "helm", &helm, ssh_hosts)?;
        }
        for name in std::iter::once("ssh").chain(SSH_TRANSFER_TOOLS) {
            if let Some(real) = which_binary(name) {
                write_wrapper(&dir, &runner, name, &real, ssh_hosts)?;
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(dir),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(a: &[&str]) -> Vec<String> {
        a.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn verdicts() {
        assert!(guard_verdict("kubectl", &s(&["get", "pods"]), &[]).allow);
        assert!(guard_verdict("kubectl", &s(&["rollout", "status", "deploy/x"]), &[]).allow);
        let v = guard_verdict("kubectl", &s(&["delete", "pod", "x"]), &[]);
        assert!(!v.allow && v.reason.contains("action block"));
        assert!(!guard_verdict("helm", &s(&["install", "affine", "./chart"]), &[]).allow);
        let v = guard_verdict("kubectl", &s(&["--context", "other-cluster", "delete", "pod", "x"]), &[]);
        assert!(!v.allow && v.reason.contains("action block"));
    }

    #[test]
    fn ssh_verdicts() {
        let web = s(&["web-1"]);
        assert!(guard_verdict("ssh", &s(&["web-1", "uptime"]), &web).allow);
        assert!(!guard_verdict("ssh", &s(&["web-1", "cat x > /etc/y"]), &web).allow);
        assert!(!guard_verdict("ssh", &s(&["web-1", "uptime"]), &[]).allow);
        for name in ["scp", "sftp", "rsync", "sshfs", "sshpass", "autossh", "mosh"] {
            assert!(!guard_verdict(name, &s(&["web-1:/x", "."]), &web).allow, "{name}");
        }
    }

    #[test]
    fn exec_args() {
        assert_eq!(
            guard_exec_args("ssh", &s(&["web-1", "uptime"])),
            s(&["-T", "-o", "BatchMode=yes", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4", "web-1", "uptime"])
        );
        assert_eq!(guard_exec_args("kubectl", &s(&["get", "pods"])), s(&["get", "pods"]));
    }

    #[cfg(unix)]
    #[test]
    fn dispatch() {
        assert_eq!(run_guard(&s(&["kubectl"])), 2);
        assert_eq!(run_guard(&s(&["kubectl", "/bin/echo"])), 2);
        // The "real binary" is true or false: nothing touches a cluster.
        assert_eq!(run_guard(&s(&["kubectl", "/usr/bin/true", "", "get", "pods"])), 0);
        assert_eq!(run_guard(&s(&["kubectl", "/usr/bin/false", "", "get", "pods"])), 1);
        assert_eq!(run_guard(&s(&["kubectl", "/usr/bin/true", "", "delete", "pod", "x"])), 1);
        assert_eq!(run_guard(&s(&["ssh", "/usr/bin/true", "web-1", "web-1", "uptime"])), 0);
        assert_eq!(run_guard(&s(&["ssh", "/usr/bin/true", "web-1", "web-1", "rm x"])), 1);
        assert_eq!(run_guard(&s(&["ssh", "/usr/bin/true", "web-1", "not-enabled", "uptime"])), 1);
        assert_eq!(run_guard(&s(&["kubectl", "/nonexistent/kubectl", "", "get", "pods"])), 127);
    }

    #[cfg(unix)]
    #[test]
    fn provisions_wrappers() {
        match provision_guard_bin(&s(&["web-1", "nas"])) {
            Ok(dir) => {
                let path = dir.join("kubectl");
                assert!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o111 != 0);
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(text.contains(" --guard 'kubectl' '/") && text.contains("kubectl' 'web-1,nas' \"$@\""), "{text}");
                assert_eq!(dir.join("helm").exists(), which_binary("helm").is_some());
                std::fs::remove_dir_all(&dir).unwrap();
            }
            Err(e) => assert!(which_binary("kubectl").is_none() && e.contains("was not found on PATH"), "{e}"),
        }
    }

    #[test]
    fn wrapper_quoting() {
        let spaced = "/Applications/My App.app/Contents/Resources/kubectl";
        let text = wrapper_script("'/x/rigel-gpui' --guard", "kubectl", spaced, &[]);
        assert!(text.contains(&format!("'kubectl' '{spaced}' ''")));
        assert!(text.trim_end().ends_with("\"$@\""));
        let text = wrapper_script("r", "ssh", "/usr/bin/ssh", &s(&["web-1", "o'brien", "a,b"]));
        assert!(text.contains(r#"'ssh' '/usr/bin/ssh' 'web-1,o'\''brien' "$@""#));
    }

    #[test]
    fn cmd_wrapper() {
        let text = wrapper_cmd(r"C:\Program Files\Rigel\rigel-gpui.exe", "kubectl", r"C:\bin\kubectl.exe", &s(&["web-1", "a,b", "50%"]));
        assert!(text.starts_with("@echo off\r\n"));
        assert!(text.contains(r#""C:\Program Files\Rigel\rigel-gpui.exe" --guard "kubectl" "C:\bin\kubectl.exe" "web-1,50%%" %*"#), "{text}");
    }
}
