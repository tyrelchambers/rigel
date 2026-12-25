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

pub fn system_prompt(context: Option<&str>, read_contexts: &[String], ssh_hosts: &[String]) -> String {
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

    BASE.replacen(NO_CONTEXT, &format!("{ctx_line}{fanout_line}{ssh_line}"), 1) + WATCH_TEXT + DEBUG_TEXT + HELM_TEXT
}

/// Added to a turn's system prompt while the user has "Approve all" on for the
/// chat (`chat/approve.rs`): action blocks then run without a click.
pub const APPROVE_ALL_TEXT: &str = r#"

APPROVE ALL IS ON for this chat. The user asked for their request to be carried out without approving each step, so this overrides the advice above about offering actions for the user to pick. When your reply ends, Rigel runs its action blocks at once, in order, stopping at the first failure, and sends you the results so you can continue. So:
- Raise an action block ONLY for work the user asked for. If you think something else should change, or there are alternatives to choose from, say so in prose or raise a ```question block. Nothing runs from a reply that has a question in it.
- Carry a multi-step request through to the end, for example scale down, back up, upgrade, scale back up. Put steps in one reply only when each can start as soon as the one before it returns. When a step has to finish first (a backup, a rollout), raise it alone, check it with reads, use `rigel watch` if it takes long, and go on once it is done. Never upgrade before the backup has completed.
- Don't ask "shall I go ahead?" and don't tell the user to click anything.
- You still can't change the cluster through Bash; use action blocks. Deletes, drains, Helm chart upgrades, commands inside pods, SSH commands, pull requests and anything that can lose data still wait for the user's click. Never look for another way to do one of those."#;

/// Native-only: the debug container action block (pod_shell.rs).
const DEBUG_TEXT: &str = r#"

DEBUG CONTAINERS. You can't open an interactive shell yourself (kubectl exec, attach and debug are denied). When a diagnosis needs a look inside a running container that your reads can't give (its files, its view of the network, a process's state), and especially when the image has no shell (distroless, scratch), offer the user a session with a ```action block {"kind":"debugContainer","label":"<short label>","pod":"<pod>","namespace":"<ns>","container":"<target container>","image":"busybox:1.37"}. Rigel shows the exact kubectl debug command, adds an ephemeral container that shares the target's processes (its files are under /proc/1/root), and opens it in the user's terminal. Use "image":"nicolaka/netshoot:latest" when the user needs network tools (dig, curl, tcpdump). Say what to run once the session opens. The debug container stays listed on the pod until the pod is replaced, so offer it only when it helps."#;

/// Native-only: the Helm chart upgrade action block (`helm::upgrade_argv`).
const HELM_TEXT: &str = r#"

HELM CHART UPGRADES. To move a Helm release to another chart version or change its values, raise a ```action block {"kind":"helmUpgrade","label":"<short label>","name":"<release>","namespace":"<ns>","repo":"<chart repo https URL>","chart":"<chart name>","version":"<exact chart version>","values":{...}}. Rigel shows the exact `helm upgrade` command and runs it. The release keeps its own values on top of the new chart's defaults; put in "values" only the settings to change, and null to drop one the new chart no longer accepts, or leave it out. Check the target version first with `helm show chart` / `helm show values` / `helm template` and --repo and --version. Never change the images of a Helm-managed workload directly, and never print secret values from `helm get values`. If a change isn't possible with this block (removing a hook, --force), say so and give the user the command."#;

/// Native-only: how to hand a long wait to the app (`watch.rs`). Appended
/// after the shared prompt so the part generated from TypeScript stays equal.
const WATCH_TEXT: &str = r#"

WATCHING SOMETHING OVER TIME. Your turn ends when your reply ends, and nothing you run keeps going after that: Rigel does the watching. Don't wait with sleep, background commands, wait loops, or any scheduler or cron tool of your own (they're blocked): use `rigel` straight away. When the user wants to know how something long-running turns out (a backup, a rollout, a job, an upgrade, a migration, a node coming back), hand it to Rigel with the `rigel` command, then end your reply:
- `rigel watch --label "<short label>" --check '<one READ-ONLY command, with --context, whose output is a single status word>' --done <value>... --failed <value>... --every <seconds 10-600, default 30> --timeout <minutes 1-720, default 60>`. Rigel runs the check on that interval, shows the user a live "Watching" row, and when the output matches a done or failed value, or the time limit passes, it notifies the user and wakes you in this conversation with the result so you can report back. Matching ignores case and compares the whole trimmed output. Run the check once yourself first so the values match what it really prints, and set --timeout to cover the expected duration with margin.
- `rigel remind --label "<a few words the user sees>" --in <minutes> | --at HH:MM --note "<what to check then>"`, when there's no status to poll and you need to look again later: Rigel wakes you here at that time with your note.
Always give it a short name with --label (two to five words, like "Twenty server ready" or "Check the nodes"): that name is all the user sees in the list of timers. The command prints "Watch started" or "Reminder set" when it worked, or why it didn't (fix it and run it again). For a multi-step job (a queue of upgrades, a pipeline), watch the one thing that ends when the whole job ends, for example:
`rigel watch --label "App upgrade job" --check 'kubectl --context prod get job app-upgrade -n app -o jsonpath={.status.conditions[0].type}' --done Complete --failed Failed --every 60 --timeout 180`
Never say you are watching, checking back, or will report back unless `rigel watch` or `rigel remind` said it started; Rigel checks, and asks you again if nothing was started. After it starts, say in one line what Rigel is watching for (or when it will check back) and that you'll report back here.

WHAT CHANGED. Rigel records every spec change to this cluster's workloads, config and nodes while it runs (who made it, and a diff), plus Warning events past the hour Kubernetes keeps them. When something broke or behaves differently, ask it first: `rigel changes --since 2h --namespace <ns> --name <name>` lists changes newest first (add `--kind <kind>` to narrow, `--diff` for the YAML diffs, `--since 1d` to go further back). A change shortly before a problem started is the first suspect. Secret values are never recorded, only which keys changed."#;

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
        assert_eq!(system_prompt(None, &[], &[]), format!("{}{}{}{}", super::BASE, super::WATCH_TEXT, super::DEBUG_TEXT, super::HELM_TEXT));
        let cases: [(&str, Option<&str>, Vec<String>, Vec<String>); 4] = [
            ("ctx", Some("prod"), v(&["prod"]), v(&[])),
            ("fanout", Some("dev"), v(&["dev", "prod", "stage"]), v(&[])),
            ("ssh", Some("ctx"), v(&["ctx"]), v(&["web-1", "nas"])),
            ("fanout-ssh-null", None, v(&["a", "b"]), v(&["box"])),
        ];
        for (name, ctx, reads, hosts) in cases {
            let path = format!("{}/assets/prompts/fixtures/{name}.txt", env!("CARGO_MANIFEST_DIR"));
            let want = std::fs::read_to_string(&path).unwrap() + tail + super::WATCH_TEXT + super::DEBUG_TEXT + super::HELM_TEXT;
            assert!(system_prompt(ctx, &reads, &hosts) == want, "{name} differs from {path}");
        }
    }

    #[test]
    fn sections() {
        let p = system_prompt(Some("dev"), &v(&["dev", "prod", "stage"]), &[]);
        assert!(p.contains("READ-ONLY FAN-OUT") && p.contains("`prod`") && p.contains("`stage`") && !p.contains("`dev`, `prod`"));
        assert!(!system_prompt(Some("dev"), &v(&["dev"]), &[]).contains("READ-ONLY FAN-OUT"));
        let p = system_prompt(Some("ctx"), &v(&["ctx"]), &v(&["web-1", "nas"]));
        assert!(p.contains("SSH HOSTS") && p.contains("`web-1`, `nas`") && p.contains("--no-block"));
        assert!(!system_prompt(Some("ctx"), &v(&["ctx"]), &[]).contains("SSH HOSTS"));
    }
}
