//! The assistant's SSH policy, ported from `packages/k8s/src/sshPolicy.ts`.
//! The enabled host list is always a parameter (see `actions::ssh` for where
//! it comes from).
//!
//! `classify_ssh` judges one ssh argv: the destination must be an enabled
//! alias, only a short list of options is allowed, and the remote command runs
//! unattended only when every segment is on the read-only list. Anything else
//! is steered to an approve-and-run `sshCommand` action block.

use super::policy::{
    KUBECTL_BOOLEANS, Parsed, Segment, classify_tier, command_index, find_verb, flag_values, is_assignment, js_space, js_trim,
    parse_shell, prints_secret_values, split_head, Tier,
};

// ── policy ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshDecision {
    Read,
    Approve,
    Deny,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SshVerdict {
    pub decision: SshDecision,
    pub reason: String,
}

pub const SSH_BATCH_ARGS: [&str; 7] = ["-T", "-o", "BatchMode=yes", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4"];

pub const SSH_TRANSFER_TOOLS: [&str; 7] = ["scp", "sftp", "rsync", "sshfs", "sshpass", "autossh", "mosh"];

/// `SSH_FAMILY.test(text)`: ssh or a transfer tool as a bare word, i.e.
/// `(?:^|[\s;|&(`'"/=])(?:ssh|scp|…)(?=$|[\s;|&)`'"])`.
pub fn ssh_family(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let before = |c: char| js_space(c) || ";|&(`'\"/=".contains(c);
    let after = |c: char| js_space(c) || ";|&)`'\"".contains(c);
    std::iter::once("ssh").chain(SSH_TRANSFER_TOOLS).any(|tool| {
        let t: Vec<char> = tool.chars().collect();
        (0..chars.len()).any(|i| {
            chars[i..].starts_with(&t)
                && (i == 0 || before(chars[i - 1]))
                && chars.get(i + t.len()).is_none_or(|&c| after(c))
        })
    })
}

const SSH_VALUE_FLAGS: &str = "BbcDEeFIiJLlmOopQRSWw";
const SSH_BOOL_FLAGS: &str = "46aCgGKknqTVvxy";
const SSH_DENY_FLAGS: &str = "ADEFfIJLMNORSstWwXY";
const SSH_ALLOWED_OPTIONS: [&str; 12] = [
    "connecttimeout", "serveraliveinterval", "serveralivecountmax", "batchmode", "loglevel",
    "port", "user", "identityfile", "identitiesonly", "connectionattempts", "compression", "addressfamily",
];

pub const SSH_INDIRECT_HINT: &str = "SSH has to be the first word of its own command: `ssh <alias> '<remote command>'`. It can't be wrapped (sh -c, xargs, a variable, a full path) and scp, sftp and rsync aren't available. Do NOT retry a variation; run it directly in that form. If ssh is only text you are searching for, write the pattern so it isn't a bare word, e.g. `grep -r 'sshd' /etc` or `grep 'ssh[ :]'`.";

const INTERACTIVE_HINT: &str = "Interactive SSH sessions (no remote command, -t, -N) can't run in this chat. Pass the command to run: `ssh <alias> '<command>'`.";

fn host_hint(host: &str, enabled: &[String]) -> String {
    if enabled.is_empty() {
        "No SSH hosts are enabled for chat. Tell the user they can enable hosts from their ~/.ssh/config in Settings > AI agents > SSH hosts.".into()
    } else {
        format!(
            "`{host}` isn't an SSH host the user enabled for chat. Enabled hosts: {}. Do NOT retry; tell the user to enable it in Settings > AI agents > SSH hosts if they want you to use it.",
            enabled.join(", ")
        )
    }
}

fn approval_hint(host: &str) -> String {
    format!(
        "This command changes {host} or isn't on the read-only list, so it can't run unattended. Do NOT retry it via Bash. \
Emit a ```action block {{\"kind\":\"sshCommand\",\"label\":\"<short label>\",\"host\":\"{host}\",\"command\":\"<the exact remote command>\"}} \
so the user gets an approve-and-run button. Set \"destructive\":true only when it removes data. \
If it needs root, set \"sudo\":true and write the command without the sudo prefix; the user types their sudo password when they approve. \
If you only need to slice a read's output, pipe it into local tools instead: ssh {host} 'journalctl -u x -n 500' | grep error."
    )
}

/// `parseSshHostsEnv`: the comma-joined `RIGEL_SSH_HOSTS` list.
pub fn parse_ssh_hosts_env(value: Option<&str>) -> Vec<String> {
    value.unwrap_or("").split(',').map(|h| js_trim(h).to_string()).filter(|h| !h.is_empty()).collect()
}

fn has_flag(args: &[String], short: &[char], long: &[&str]) -> bool {
    args.iter().any(|a| {
        if a.starts_with("--") {
            let name = a.split('=').next().unwrap_or("");
            return name.chars().count() > 2 && long.iter().any(|l| l.starts_with(name));
        }
        if a.starts_with('-') && a.chars().count() > 1 {
            return short.iter().any(|s| a[1..].contains(*s));
        }
        false
    })
}

fn positionals(args: &[String]) -> Vec<&str> {
    let end = args.iter().position(|a| a == "--");
    let (before, after) = match end {
        Some(e) => (&args[..e], &args[e + 1..]),
        None => (args, &args[args.len()..]),
    };
    before.iter().filter(|a| *a == "-" || !a.starts_with('-')).chain(after).map(String::as_str).collect()
}

fn has_required_short_flag(args: &[String], letter: char, value_letters: &str) -> bool {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            return false;
        }
        if a.starts_with('-') && !a.starts_with("--") && a != "-" {
            let cs: Vec<char> = a.chars().collect();
            for j in 1..cs.len() {
                if cs[j] == letter {
                    return true;
                }
                if value_letters.contains(cs[j]) {
                    if j == cs.len() - 1 {
                        i += 1;
                    }
                    break;
                }
            }
        }
        i += 1;
    }
    false
}

type Group = (&'static str, &'static [&'static str]);

fn group<'a>(groups: &'a [Group], key: &str) -> Option<&'a [&'static str]> {
    groups.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn leading_verb<'a>(args: &'a [String], reads: &[&str], groups: &[Group]) -> Option<&'a str> {
    let first = args.first()?.as_str();
    match group(groups, first) {
        None => reads.contains(&first).then_some(first),
        Some(g) => args.get(1).map(String::as_str).filter(|s| g.contains(s)),
    }
}

fn sub_in(args: &[String], set: &[&str], allow_none: bool) -> bool {
    args.first().map_or(allow_none, |a| set.contains(&a.as_str()))
}

fn counted_sampler(args: &[String]) -> bool {
    positionals(args).len() != 1
}

const SYSTEMCTL_READS: [&str; 11] = [
    "status", "is-active", "is-enabled", "is-failed", "list-units", "list-unit-files",
    "list-timers", "list-sockets", "list-dependencies", "show", "cat",
];
const SYSTEMCTL_BARE_FLAGS: [&str; 6] = ["--failed", "--all", "-a", "--no-pager", "--plain", "--no-legend"];
const HOSTNAME_FLAGS: [&str; 13] = [
    "-f", "-s", "-i", "-I", "-d", "-A", "--fqdn", "--short", "--long", "--all-ip-addresses", "--all-fqdns", "--domain", "--ip-address",
];
const IP_OBJECTS: [&str; 11] = ["addr", "address", "a", "link", "l", "route", "r", "neigh", "n", "rule", "ru"];
const IP_READ_VERBS: [&str; 4] = ["show", "list", "ls", "get"];
const IP_LEADING_FLAGS: [&str; 15] = [
    "-s", "-4", "-6", "-j", "-p", "-br", "-c", "-d", "-o", "-stats", "-brief", "-json", "-details", "-color", "-pretty",
];
const STATUS_READS: [&str; 2] = ["status", "show"];
const ZPOOL_READS: [&str; 2] = ["status", "list"];
const ZFS_READS: [&str; 2] = ["list", "get"];
const PING_VALUE_LETTERS: &str = "CceFiIlmMNpQsStTwW";
const TOP_VALUE_LETTERS: &str = "dEenopUuw";
const FIND_ACTIONS: [&str; 9] = ["-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprint0", "-fprintf", "-fls"];
const CRICTL_READS: [&str; 12] = ["ps", "pods", "logs", "inspect", "inspectp", "inspecti", "images", "img", "stats", "statsp", "info", "version"];
const DOCKER_READS: [&str; 11] = ["ps", "logs", "inspect", "images", "version", "info", "top", "port", "diff", "history", "stats"];
const DOCKER_GROUP_READS: [Group; 6] = [
    ("container", &["ls", "ps", "list", "inspect", "logs", "top", "port", "diff"]),
    ("image", &["ls", "list", "inspect", "history"]),
    ("volume", &["ls", "list", "inspect"]),
    ("network", &["ls", "list", "inspect"]),
    ("system", &["df", "info"]),
    ("compose", &["ps", "logs", "config", "images", "ls", "top", "version"]),
];

const KUBECTL_REMOTE_READS: [&str; 10] = [
    "get", "describe", "logs", "top", "version", "api-resources", "api-versions", "cluster-info", "explain", "events",
];
const KUBECTL_REMOTE_GROUP_READS: [Group; 3] = [
    ("rollout", &["status", "history"]),
    ("auth", &["can-i", "whoami"]),
    ("config", &["view", "get-contexts", "current-context"]),
];

fn docker_read(args: &[String]) -> bool {
    match leading_verb(args, &DOCKER_READS, &DOCKER_GROUP_READS) {
        None => false,
        Some("stats") => has_flag(args, &[], &["--no-stream"]),
        Some("logs") => !has_flag(args, &['f'], &["--follow"]),
        Some("config") => !has_flag(args, &['o'], &["--output"]),
        Some(_) => true,
    }
}

fn crictl_read(args: &[String]) -> bool {
    if !sub_in(args, &CRICTL_READS, false) {
        return false;
    }
    args[0] != "logs" || !has_flag(args, &['f'], &["--follow"])
}

fn kubectl_read(args: &[String]) -> bool {
    let (verb, sub) = match find_verb(args, &KUBECTL_BOOLEANS, false) {
        Ok((Some(v), sub)) => (v, sub),
        _ => return false,
    };
    let ok = match group(&KUBECTL_REMOTE_GROUP_READS, verb) {
        Some(g) => sub.is_some_and(|s| g.contains(&s)),
        None => KUBECTL_REMOTE_READS.contains(&verb),
    };
    if !ok {
        return false;
    }
    if verb == "cluster-info" && args.iter().any(|a| a == "dump") {
        return false;
    }
    if verb == "config" && has_flag(args, &[], &["--raw"]) {
        return false;
    }
    if flag_values(args, &["--raw"]).iter().any(|p| p.to_lowercase().contains("secret")) {
        return false;
    }
    let cmd = std::iter::once("kubectl").chain(args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ");
    classify_tier(&cmd) == Tier::Read && !prints_secret_values(&cmd) && !has_flag(args, &['w', 'f'], &["--watch", "--watch-only", "--follow"])
}

/// `REMOTE_READS`: the remote commands that run unattended, each with the
/// argument check that keeps it read-only. `None` = not on the list.
fn remote_read(name: &str, a: &[String]) -> Option<bool> {
    let any = true;
    Some(match name {
        "uptime" | "uname" | "whoami" | "id" | "nproc" | "lscpu" | "lsmem" | "lspci" | "lsusb" | "lsblk" | "findmnt" | "df" | "du"
        | "free" | "ps" | "pgrep" | "lsof" | "w" | "who" | "last" | "getent" | "ls" | "cat" | "zcat" | "head" | "wc" | "stat"
        | "readlink" | "realpath" | "grep" | "egrep" | "fgrep" | "cut" | "jq" | "md5sum" | "sha256sum" | "echo" | "true"
        | "false" | "pwd" | "nslookup" | "host" | "netstat" => any,
        "hostname" => a.iter().all(|x| HOSTNAME_FLAGS.contains(&x.as_str())),
        "file" => !has_flag(a, &['C'], &["--compile"]),
        "dig" => !has_flag(a, &['f'], &[]),
        "mount" => a.is_empty(),
        "date" => a.iter().all(|x| x.starts_with('+') || ["-u", "--utc", "-R", "-I", "--iso-8601"].contains(&x.as_str())),
        "vmstat" | "iostat" => counted_sampler(a),
        "tail" => !has_flag(a, &['f', 'F'], &["--follow", "--retry"]),
        "sort" => !has_flag(a, &['o'], &["--output", "--compress-program"]),
        "uniq" => positionals(a).len() <= 1,
        "find" => !a.iter().any(|x| FIND_ACTIONS.contains(&x.as_str())),
        "top" => has_required_short_flag(a, 'b', TOP_VALUE_LETTERS) && has_required_short_flag(a, 'n', TOP_VALUE_LETTERS),
        "ping" => has_required_short_flag(a, 'c', PING_VALUE_LETTERS) && !has_flag(a, &['f'], &[]),
        "ss" => !has_flag(a, &['K', 'D'], &["--kill", "--diag"]),
        "ip" => {
            let i = a.iter().take_while(|x| IP_LEADING_FLAGS.contains(&x.as_str())).count();
            let obj = a.get(i).map(String::as_str);
            let verb = a.get(i + 1).map(String::as_str);
            obj.is_some_and(|o| IP_OBJECTS.contains(&o)) && verb.is_none_or(|v| IP_READ_VERBS.contains(&v))
        }
        "journalctl" => !has_flag(
            a,
            &['f'],
            &[
                "--follow", "--vacuum-size", "--vacuum-time", "--vacuum-files", "--rotate", "--flush", "--sync",
                "--relinquish-var", "--smart-relinquish-var", "--update-catalog", "--setup-keys", "--cursor-file",
            ],
        ),
        "systemctl" => sub_in(a, &SYSTEMCTL_READS, false) || a.iter().all(|x| SYSTEMCTL_BARE_FLAGS.contains(&x.as_str())),
        "timedatectl" | "hostnamectl" => sub_in(a, &STATUS_READS, true),
        "dmesg" => !has_flag(
            a,
            &['c', 'C', 'D', 'E', 'n', 'w', 'W'],
            &["--clear", "--read-clear", "--console-off", "--console-on", "--console-level", "--follow", "--follow-new"],
        ),
        "docker" => docker_read(a),
        "crictl" => crictl_read(a),
        "kubectl" => kubectl_read(a),
        "k3s" => match a.first().map(String::as_str) {
            Some("--version" | "-v" | "check-config") => true,
            Some("kubectl") => kubectl_read(&a[1..]),
            Some("crictl") => crictl_read(&a[1..]),
            _ => false,
        },
        "zpool" => sub_in(a, &ZPOOL_READS, false) && !has_flag(a, &['c'], &[]),
        "zfs" => sub_in(a, &ZFS_READS, false),
        "smartctl" => !has_flag(a, &['t', 's', 'o', 'S', 'X'], &["--test", "--smart", "--offlineauto", "--saveauto", "--abort", "--set"]),
        _ => return None,
    })
}

const SAFE_OUTPUT_OPS: [&str; 5] = [">", ">>", ">|", "&>", "&>>"];

fn redirect_is_safe(op: &str, target: Option<&str>) -> bool {
    let Some(target) = target else { return false };
    if op == "<" {
        return true;
    }
    if op == ">&" || op == "<&" {
        return target == "-" || (!target.is_empty() && target.chars().all(|c| c.is_ascii_digit()));
    }
    SAFE_OUTPUT_OPS.contains(&op) && target == "/dev/null"
}

const READ_HEAD_DIRS: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

fn segment_is_read(seg: &Segment, depth: u32) -> bool {
    if !seg.redirects.iter().all(|r| redirect_is_safe(r.op, r.target.as_deref())) {
        return false;
    }
    let mut words: &[String] = &seg.words;
    if words.first().is_some_and(|w| w == "sudo") {
        words = &words[1..];
        while words.first().is_some_and(|w| w == "-n") {
            words = &words[1..];
        }
    }
    let Some((head, args)) = words.split_first() else { return false };
    if is_assignment(head) {
        return false;
    }
    let (dir, name) = split_head(head);
    if dir.is_some_and(|d| !READ_HEAD_DIRS.contains(&d)) {
        return false;
    }
    if name == "sh" || name == "bash" {
        return args.len() == 2 && args[0] == "-c" && remote_is_read(&args[1], depth + 1);
    }
    remote_read(name, args).unwrap_or(false)
}

fn remote_is_read(command: &str, depth: u32) -> bool {
    if depth > 3 || command.contains(['(', ')']) {
        return false;
    }
    let Some(parsed) = parse_shell(command) else { return false };
    if parsed.substitution {
        return false;
    }
    !parsed.segments.is_empty() && parsed.segments.iter().all(|s| segment_is_read(s, depth))
}

fn option_allowed(value: &str) -> bool {
    let key = value.split(|c: char| c == '=' || js_space(c)).next().unwrap_or("").to_lowercase();
    SSH_ALLOWED_OPTIONS.contains(&key.as_str())
}

fn user_part_ok(user: &str) -> bool {
    !user.is_empty() && user.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// `classifySsh`: the verdict for one ssh invocation (the args after `ssh`).
pub fn classify_ssh(argv: &[String], enabled_hosts: &[String]) -> SshVerdict {
    let deny = |reason: String| SshVerdict { decision: SshDecision::Deny, reason };
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        if a == "--" {
            i += 1;
            break;
        }
        if !a.starts_with('-') || a == "-" {
            break;
        }
        let cs: Vec<char> = a.chars().collect();
        for j in 1..cs.len() {
            let f = cs[j];
            if SSH_DENY_FLAGS.contains(f) {
                return deny(if f == 'N' || f == 't' { INTERACTIVE_HINT.into() } else { format!("ssh -{f} isn't allowed from chat.") });
            }
            if SSH_VALUE_FLAGS.contains(f) {
                let inline: String = cs[j + 1..].iter().collect();
                let value = if inline.is_empty() {
                    i += 1;
                    argv.get(i).cloned()
                } else {
                    Some(inline)
                };
                let Some(value) = value else { return deny(format!("ssh -{f} is missing its value.")) };
                if f == 'o' && !option_allowed(&value) {
                    return deny(format!("ssh -o {value} isn't allowed from chat."));
                }
                break;
            }
            if !SSH_BOOL_FLAGS.contains(f) {
                return deny(format!("Unknown ssh option -{f}."));
            }
        }
        i += 1;
    }
    let Some(dest) = argv.get(i) else { return deny(INTERACTIVE_HINT.into()) };
    if dest.contains("://") {
        return deny("Use the host's alias from ~/.ssh/config, not an ssh:// URL.".into());
    }
    let at = dest.rfind('@');
    if let Some(at) = at {
        if !user_part_ok(&dest[..at]) {
            return deny("The user part of an SSH destination can only contain letters, digits, dots, underscores and hyphens.".into());
        }
    }
    let host = at.map_or(dest.as_str(), |at| &dest[at + 1..]);
    if !enabled_hosts.iter().any(|h| h == host) {
        return deny(host_hint(host, enabled_hosts));
    }
    let remote = argv[i + 1..].join(" ");
    let remote = js_trim(&remote);
    if remote.is_empty() {
        return deny(INTERACTIVE_HINT.into());
    }
    if remote_is_read(remote, 0) {
        SshVerdict { decision: SshDecision::Read, reason: format!("read-only command on {host}") }
    } else {
        SshVerdict { decision: SshDecision::Approve, reason: approval_hint(host) }
    }
}

const SSH_WRAPPERS: [&str; 3] = ["timeout", "nice", "time"];

/// `classifyShellSsh`: every ssh segment must be a direct read on an enabled
/// host. `Ok` carries the local remainder (the other segments joined with
/// ` ; `) for the kubectl policy; `Err` carries the deny reason.
pub fn classify_shell_ssh(parsed: &Parsed, enabled_hosts: &[String]) -> Result<String, String> {
    if parsed.substitution {
        return Err(SSH_INDIRECT_HINT.into());
    }
    let mut local = Vec::new();
    for seg in &parsed.segments {
        if let Some(hi) = command_index(&seg.words, Some(&SSH_WRAPPERS[..])).filter(|&hi| seg.words[hi] == "ssh") {
            let v = classify_ssh(&seg.words[hi + 1..], enabled_hosts);
            if v.decision != SshDecision::Read {
                return Err(v.reason);
            }
            continue;
        }
        if seg.words.iter().zip(&seg.expands).any(|(w, &e)| ssh_family(w) || e) {
            return Err(SSH_INDIRECT_HINT.into());
        }
        local.push(seg.words.join(" "));
    }
    Ok(local.join(" ; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts() -> Vec<String> {
        vec!["web-1".into(), "nas".into()]
    }
    fn argv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }
    fn decide(a: &[&str]) -> SshDecision {
        classify_ssh(&argv(a), &hosts()).decision
    }
    fn remote(cmd: &str) -> SshDecision {
        decide(&["web-1", cmd])
    }

    #[test]
    fn remote_reads() {
        for cmd in [
            "uptime", "df -h", "journalctl -u nginx -n 200 --no-pager", "sudo journalctl -u k3s --since '1 hour ago'",
            "sudo -n systemctl status k3s", "systemctl", "systemctl list-units --failed", "cat /var/log/syslog | grep -i error | tail -n 50",
            "docker ps -a", "docker logs --tail 100 api", "docker compose ps", "docker stats --no-stream", "crictl ps",
            "kubectl get pods -A", "kubectl -n kube-system get pods", "kubectl --insecure-skip-tls-verify get nodes",
            "kubectl get --raw /api/v1/nodes", "kubectl get --raw=/api/v1/nodes", "k3s kubectl get nodes", "ip addr show", "ip route",
            "ss -tlnp", "ping -c 3 1.1.1.1", "top -bn1", "find /var/log -name '*.log' -mtime -1", "zpool status", "zfs list",
            "smartctl -a /dev/nvme0", "ls -la /etc 2>/dev/null", "dmesg -T 2>&1 | tail", "bash -c 'uptime && df -h'", "date +%s",
            "hostname", "vmstat 1 5", "true", "sudo -n true 2>&1 && echo yes || echo no", "false || echo fallback", "/usr/bin/uptime",
            "/bin/df -h", "sudo /usr/sbin/zpool status", "ip -br -c addr", "ip -4 route show", "systemctl --failed --no-pager",
            "hostname -f", "docker container ls -a", "uniq -c", "kubectl auth can-i list pods", "kubectl rollout status deploy/api",
            "kubectl config current-context", "kubectl events -A", "k3s kubectl describe node web-1",
        ] {
            assert_eq!(remote(cmd), SshDecision::Read, "{cmd}");
        }
    }

    #[test]
    fn joins_remote_args_and_accepts_allowed_options() {
        assert_eq!(decide(&["web-1", "journalctl", "-u", "nginx"]), SshDecision::Read);
        assert_eq!(decide(&["-p", "2222", "-i", "~/.ssh/id", "-o", "ConnectTimeout=5", "root@web-1", "uptime"]), SshDecision::Read);
        assert_eq!(decide(&["-vT", "web-1", "uptime"]), SshDecision::Read);
        assert_eq!(decide(&["-oConnectTimeout=5", "web-1", "uptime"]), SshDecision::Read);
    }

    #[test]
    fn needs_approval() {
        for cmd in [
            "systemctl restart k3s", "rm -rf /tmp/x", "sed -i s/a/b/ /etc/hosts", "awk 'BEGIN{system(\"id\")}'", "cat x > /etc/y",
            "echo hi >> /tmp/f", "tee /tmp/f", "echo $(id)", "tail -f /var/log/syslog", "journalctl -fu nginx",
            "journalctl --vacuum-size=100M", "docker restart api", "docker logs -f api", "docker stats", "kubectl delete pod x",
            "kubectl --field-selector get delete pod x", "kubectl --field-selector=x get pods", "kubectl rollout --field-selector status restart deploy/api",
            "ping -Ic 1.1.1.1", "top -bdn", "kubectl get secret s -o yaml", "kubectl get --raw /api/v1/namespaces/default/secrets",
            "kubectl get --raw=/api/v1/namespaces/default/Secrets/x", "kubectl get pods -w", "find / -name x -delete", "find / -exec rm {} ;",
            "sort -o out in", "sort --compress-program=/tmp/x big.txt", "dig -f /tmp/names", "hostname newname", "date -s 2020-01-01",
            "ip link set eth0 down", "ss -K dst 1.2.3.4", "ping 1.1.1.1", "top", "vmstat 1", "FOO=bar uptime", "sudo -E uptime", "bash",
            "bash -c 'rm -rf /'", "cat <<EOF", "smartctl -t long /dev/sda", "zpool scrub tank", "(uptime)", "/usr/local/bin/mystery",
            "sudo systemctl -p status restart nginx", "systemctl --property status restart nginx", "systemctl --reboot-argument status reboot",
            "timedatectl -p status set-timezone UTC", "hostnamectl -p status set-hostname x", "docker --config ps restart api",
            "docker --config stats --no-stream rm -f api", "docker compose --profile ps down", "docker compose config -o /etc/x",
            "docker compose config --output=/etc/x", "crictl -c ps rmp -a", "zpool status -c smart", "sudo ip -b - addr",
            "ip -batch /tmp/cmds addr", "ip -force -b - addr show", "ip -n addr show", "kubectl cnpg destroy pg 1",
            "k3s kubectl cnpg destroy pg 1", "kubectl config set-context x --namespace=y", "kubectl config view --raw", "hostname -F/tmp/x",
            "hostname --file=/tmp/x", "hostname -b", "ss -D /etc/passwd", "ss --diag=/tmp/x", "journalctl --cursor-file=/etc/passwd -n 1",
            "file -C -m /tmp/x", "file --compile -m /tmp/x", "ping -f -c 3 1.1.1.1", "uniq - /tmp/out", "uniq -- in -out", "/tmp/evil/uptime",
            "./uptime", "/usr/local/bin/uptime", "bash -c '/tmp/x/uptime'", "echo (touch /tmp/x)", "ls *(e:'touch /tmp/x':)",
            "sort --compress=/tmp/x big.txt", "sort --out=/etc/x in", "journalctl --vacuum-s=1M", "journalctl --cursor-f=/tmp/x -n 1",
            "dmesg --cle", "ss --dia=/tmp/x", "file --comp -m /tmp/x", "smartctl --sm=off /dev/sda", "toString", "constructor",
            "docker constructor ls", "kubectl cluster-info dump --output-directory=/tmp/x",
        ] {
            assert_eq!(remote(cmd), SshDecision::Approve, "{cmd}");
        }
    }

    #[test]
    fn approval_hint_names_host_and_sudo() {
        let v = classify_ssh(&argv(&["web-1", "systemctl restart nginx"]), &hosts());
        assert!(v.reason.contains("sshCommand") && v.reason.contains("web-1"));
        let v = classify_ssh(&argv(&["web-1", "sudo apt-get upgrade -y"]), &hosts());
        assert!(v.reason.contains("\"sudo\":true") && v.reason.contains("without the sudo prefix"));
    }

    #[test]
    fn denied() {
        for a in [
            &["prod-db", "uptime"][..], &["root@prod-db", "uptime"], &["web-1"], &["-t", "web-1", "uptime"], &["-tt", "web-1", "uptime"],
            &["-L", "8080:localhost:80", "web-1", "uptime"], &["-D", "1080", "web-1", "uptime"], &["-A", "web-1", "uptime"],
            &["-J", "nas", "web-1", "uptime"], &["-F", "/tmp/cfg", "web-1", "uptime"], &["-o", "ProxyCommand=sh -c id", "web-1", "uptime"],
            &["-oLocalCommand=id", "web-1", "uptime"], &["-o", "StrictHostKeyChecking=no", "web-1", "uptime"], &["-N", "web-1"],
            &["ssh://web-1", "uptime"], &["-p"], &["x -oProxyCommand=id@web-1", "uptime"], &["ro;ot@web-1", "uptime"], &["@web-1", "uptime"],
        ] {
            assert_eq!(decide(a), SshDecision::Deny, "{a:?}");
        }
        assert!(classify_ssh(&argv(&["prod-db", "uptime"]), &hosts()).reason.contains("web-1, nas"));
        assert!(classify_ssh(&argv(&["web-1", "uptime"]), &[]).reason.contains("Settings"));
    }

    #[test]
    fn shell_ssh() {
        let shell = |cmd: &str| classify_shell_ssh(&parse_shell(cmd).unwrap(), &hosts());
        assert_eq!(shell("ssh web-1 'journalctl -u x -n 50' | grep err"), Ok("grep err".into()));
        assert!(shell("ssh web-1 'systemctl restart x'").unwrap_err().contains("sshCommand"));
        for cmd in [
            "bash -c \"ssh web-1 rm -rf /\"", "echo web-1 | xargs -I{} ssh {} uptime", "/usr/bin/ssh web-1 uptime", "scp web-1:/etc/hosts .",
            "rsync -a web-1:/x .", "sftp web-1", "S=ssh; $S web-1 rm x", "$(echo ssh) web-1 uptime",
        ] {
            assert!(shell(cmd).is_err(), "{cmd}");
        }
    }

    #[test]
    fn hosts_env() {
        assert_eq!(parse_ssh_hosts_env(Some(" web-1, nas ,,")), vec!["web-1", "nas"]);
        assert!(parse_ssh_hosts_env(None).is_empty());
    }
}
