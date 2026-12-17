//! The assistant's system prompt, `systemPrompt(context, readContexts, sshHosts)`
//! from `apps/server/src/systemPrompt.ts`. `assets/prompts/system.txt` is that
//! prompt generated with no context, fan-out or SSH hosts, so both apps teach
//! the model the same action/question/alert contract; the context line and the
//! fan-out and SSH paragraphs are filled in here, verbatim:
//!
//!   bun -e 'import {systemPrompt} from "./apps/server/src/systemPrompt.ts";
//!           await Bun.write("apps/gpui/assets/prompts/system.txt", systemPrompt(null, [], []))'
//!
//! `assets/prompts/fixtures/` holds the TypeScript output for a few argument
//! combinations, up to the constant part that starts at "INVESTIGATE BEFORE
//! ANSWERING"; the tests assert byte equality against them.

const BASE: &str = include_str!("../../assets/prompts/system.txt");
const NO_CONTEXT: &str = "No specific kubectl context is selected — use the user's current-context.";

pub fn system_prompt(context: Option<&str>, read_contexts: &[String], ssh_hosts: &[String], live: bool) -> String {
    let ctx_line = match context {
        Some(ctx) => format!("Active kubectl context: `{ctx}`. Always pass `--context {ctx}` to kubectl so commands hit the right cluster."),
        None => NO_CONTEXT.to_string(),
    };

    let others: Vec<&String> = read_contexts.iter().filter(|c| Some(c.as_str()) != context).collect();
    let fanout_line = if others.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nREAD-ONLY FAN-OUT: the user scoped this turn across multiple clusters. Besides the active context, you MAY run READ-ONLY kubectl against these other clusters by passing their `--context`: {}. Run the same read against each relevant cluster and compare in your answer. You can only CHANGE the active cluster `{}` — action buttons ALWAYS run against the active cluster, so NEVER raise an action block intending to modify another cluster (it would hit the wrong one). To modify a different cluster, tell the user to switch to it first.",
            others.iter().map(|c| format!("`{c}`")).collect::<Vec<_>>().join(", "),
            // The template interpolates a null context as "null".
            context.unwrap_or("null"),
        )
    };

    let ssh_line = if ssh_hosts.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nSSH HOSTS: the user enabled these hosts from their ~/.ssh/config: {}. {}",
            ssh_hosts.iter().map(|h| format!("`{h}`")).collect::<Vec<_>>().join(", "),
            SSH_TEXT
        )
    };

    // Claude in chat keeps its session between replies and waits with its own
    // background commands; the other agents hand waits to Rigel's watches.
    BASE.replacen(NO_CONTEXT, &format!("{ctx_line}{fanout_line}{ssh_line}"), 1) + if live { LIVE_TEXT } else { WATCH_TEXT }
}

/// Claude in chat, whose session stays running between replies: how to wait
/// with its own background commands. Replaces WATCH_TEXT.
const LIVE_TEXT: &str = r#"

WATCHING SOMETHING OVER TIME. Your session keeps running between replies. To wait on something (a backup, rollout, job, upgrade, migration, or a node coming back), run a READ-ONLY wait loop as a Bash command with run_in_background: true, then end your reply: check the status, sleep about 30 seconds between checks, and exit when it reaches a done or failed state or a time limit that covers the expected duration with margin, printing the final state. Give the command a short description of what it watches (e.g. "Twenty upgrade job"): Rigel shows it to the user as "Watching: <description>" with a Cancel button. When it finishes you get its result in this conversation; report back to the user then. For a multi-step job, wait on the one thing that ends when the whole job ends (the Job's Complete or Failed condition, or its pod's phase). Never sleep 10 seconds or more in the foreground; that stalls your reply. Only say you're watching or will report back when such a background command is running. Background commands stop if the user quits Rigel; say so when a wait may outlast that. Don't use scheduler or cron tools, and don't write ```watch blocks."#;

/// Native-only: how to hand a long wait to the app (`watch.rs`). Appended
/// after the shared prompt so the part generated from TypeScript stays equal.
const WATCH_TEXT: &str = r#"

WATCHING SOMETHING OVER TIME. Your turn ends when your reply ends, and nothing you run keeps going after that. So never say you are watching, monitoring, or will report back unless you start a watch, and don't wait with background commands, sleep loops, or any scheduler or cron tool of your own: they stop when your reply ends or Rigel can't show them. The ```watch block is the only timer Rigel shows the user. When the user wants to know how something long-running turns out (a backup, a rollout, a job, a migration, a node coming back), append a fenced ```watch block. The app runs it, not you: it repeats one READ-ONLY command on an interval and shows the user a live status card. When the output matches a done or failed value, or the time limit passes, it notifies the user and sends you the result in this conversation so you can report back. Fields: `label` (short, e.g. "Backup app-db-manual"), `command` (one read-only command, with --context, whose output is a single status word, typically `kubectl get <kind> <name> -n <ns> -o jsonpath={.status.phase}`), `done` (array of outputs that mean success), `failed` (array of outputs that mean failure), `everySeconds` (10 to 600, default 30) and `timeoutMinutes` (1 to 720, default 60; cover the expected duration with margin). Matching ignores case and compares the whole trimmed output. Run the command once yourself first so the values match what it really prints. For a multi-step job (a queue of upgrades, a pipeline), watch the one thing that ends when the whole job ends, such as the Job (`kubectl get job <name> -n <ns> -o jsonpath={.status.conditions[0].type}` prints Complete or Failed) or the pod running it (`{.status.phase}`: Succeeded or Failed), with a timeoutMinutes that covers every step. If no single status fits, set a reminder for when you expect it to be done. Example:
```watch
{"label":"Backup app-db-manual","command":"kubectl get backup app-db-manual -n data -o jsonpath={.status.phase}","done":["completed"],"failed":["failed"],"everySeconds":30,"timeoutMinutes":45}
```
When there's no status to poll (you need to look again later, e.g. once a known failure window has passed), set a reminder instead: a ```watch block with no `command`, with `inMinutes` (1 to 720) or `at` (local time "HH:MM", e.g. from the times you've seen in the cluster), and a `note` to your future self saying exactly what to check then. At that time the app wakes you in this conversation with the note. Example:
```watch
{"label":"Check backup after 19:53","at":"19:55","note":"Check whether backup app-db-manual in data is still running or completed past the 19:53 failure window; look at its status and the instance logs."}
```
Any reply that says you'll watch, check back, follow up or report back MUST contain a ```watch block; the app checks, and asks you again if it's missing. After the block, say in one line what Rigel is watching for, or when it will check back, and that it will report back here."#;

const SSH_TEXT: &str = r#"Investigate them with read-only commands, run directly as `ssh <alias> '<command>'` (journalctl, systemctl status, df, free, docker ps/logs, crictl, kubectl get, cat/tail of logs). Reads run automatically; to filter output, pipe ssh into local tools rather than running awk/sed remotely. Anything that CHANGES a host (restarts, edits, installs, deletes) is DENIED via Bash: emit a ```action block {"kind":"sshCommand","label":"<short label>","host":"<alias>","command":"<exact remote command>"} instead, with "destructive":true only when it removes data. When the command needs root, set "sudo":true and write the command without the sudo prefix (e.g. "command":"apt-get upgrade -y","sudo":true); the user types their sudo password in the confirm dialog, so never ask for, guess or include a password. LONG OR NETWORK-DISRUPTING CHANGES (package upgrades, anything that may restart networking, tailscale or sshd): run them as a detached systemd unit AND follow its journal in the same command, so the user watches the output live and the job keeps running on the host even if the connection drops partway. Use this shape with "sudo":true, putting the work where `<work>` is (no double quotes inside it): `U=rigel-job-$(date +%s); S=$(date '+%Y-%m-%d %H:%M:%S'); systemd-run --unit="$U" --collect --no-block --service-type=oneshot sh -c "<work>; echo exit status \$?" || exit 1; journalctl -f -o cat --since "$S" -u "$U" & J=$!; sleep 2; while systemctl show -p ActiveState --value "$U" | grep -qxE 'active|activating|deactivating'; do sleep 3; done; sleep 2; kill $J`. Never use systemd-run without --no-block for this: it blocks silently until the job ends. If the stream ends with a lost connection, the job is still running; check it later with a read (`journalctl -u <unit>`, `systemctl status <unit>`). No interactive sessions, no -t, no scp/sftp/rsync, and ssh must be the first word of its command (no sh -c or xargs wrappers)."#;

#[cfg(test)]
mod tests {
    use super::system_prompt;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// Byte equality with `systemPrompt(...)` output generated by bun.
    #[test]
    fn matches_typescript_fixtures() {
        let tail = &super::BASE[super::BASE.find("\n\nINVESTIGATE BEFORE ANSWERING").unwrap()..];
        assert_eq!(system_prompt(None, &[], &[], false), format!("{}{}", super::BASE, super::WATCH_TEXT));
        let cases: [(&str, Option<&str>, Vec<String>, Vec<String>); 4] = [
            ("ctx", Some("prod"), v(&["prod"]), v(&[])),
            ("fanout", Some("dev"), v(&["dev", "prod", "stage"]), v(&[])),
            ("ssh", Some("ctx"), v(&["ctx"]), v(&["web-1", "nas"])),
            ("fanout-ssh-null", None, v(&["a", "b"]), v(&["box"])),
        ];
        for (name, ctx, reads, hosts) in cases {
            let path = format!("{}/assets/prompts/fixtures/{name}.txt", env!("CARGO_MANIFEST_DIR"));
            let want = std::fs::read_to_string(&path).unwrap() + tail + super::WATCH_TEXT;
            assert!(system_prompt(ctx, &reads, &hosts, false) == want, "{name} differs from {path}");
        }
    }

    #[test]
    fn sections() {
        let p = system_prompt(Some("dev"), &v(&["dev", "prod", "stage"]), &[], false);
        assert!(p.contains("READ-ONLY FAN-OUT") && p.contains("`prod`") && p.contains("`stage`") && !p.contains("`dev`, `prod`"));
        assert!(!system_prompt(Some("dev"), &v(&["dev"]), &[], false).contains("READ-ONLY FAN-OUT"));
        let p = system_prompt(Some("ctx"), &v(&["ctx"]), &v(&["web-1", "nas"]), false);
        assert!(p.contains("SSH HOSTS") && p.contains("`web-1`, `nas`") && p.contains("--no-block"));
        assert!(!system_prompt(Some("ctx"), &v(&["ctx"]), &[], false).contains("SSH HOSTS"));
    }
}
