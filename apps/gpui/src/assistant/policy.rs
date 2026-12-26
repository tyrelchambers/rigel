//! The assistant's Bash permission policy, ported from `packages/k8s/src`
//! (`shellWords.ts`, `kubectlPolicy.ts`, `commandPolicy.ts`). The GPUI binary
//! runs itself as Claude Code's PreToolUse hook (`rigel-gpui --pretooluse-hook`),
//! so reads run unattended and anything that changes the cluster is denied and
//! steered to an approve-and-run action block.
//!
//! False positives (denying a read) only cost an approval; false negatives
//! (auto-running a mutation) are the danger, so this keeps the TypeScript
//! behaviour verb for verb. ssh segments go through `ssh.rs` (`sshPolicy.ts`)
//! against the hosts enabled for chat (`RIGEL_SSH_HOSTS`).

use std::collections::HashSet;
use std::sync::LazyLock;

use super::ssh;

// ── shell words ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word { value: String, glob: bool, expands: bool },
    Op(&'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Redirect {
    pub op: &'static str,
    pub target: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub struct Segment {
    pub words: Vec<String>,
    pub globs: Vec<bool>,
    pub expands: Vec<bool>,
    pub redirects: Vec<Redirect>,
}

pub struct Parsed {
    pub segments: Vec<Segment>,
    pub substitution: bool,
}

const OPS: [&str; 18] = ["&>>", "<<<", "||", "&&", "|&", ";;", ">>", ">|", "&>", ">&", "<<", "<&", "<>", "|", ";", "&", ">", "<"];
const CONTROL_OPS: [&str; 7] = ["||", "&&", "|", "|&", ";", ";;", "&"];

fn tokenize(input: &str) -> Option<(Vec<Token>, bool)> {
    let s: Vec<char> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut substitution = false;
    let mut buf = String::new();
    let (mut in_word, mut quoted, mut glob, mut expands) = (false, false, false, false);
    macro_rules! flush {
        () => {
            if in_word {
                tokens.push(Token::Word { value: std::mem::take(&mut buf), glob, expands });
            }
            buf.clear();
            in_word = false;
            quoted = false;
            glob = false;
            expands = false;
        };
    }
    let starts = |i: usize, op: &str| op.chars().enumerate().all(|(k, c)| s.get(i + k) == Some(&c));
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c == '\'' {
            let end = (i + 1..s.len()).find(|&j| s[j] == '\'')?;
            buf.extend(&s[i + 1..end]);
            in_word = true;
            quoted = true;
            i = end + 1;
            continue;
        }
        if c == '"' {
            i += 1;
            in_word = true;
            quoted = true;
            loop {
                let d = *s.get(i)?;
                if d == '"' {
                    i += 1;
                    break;
                }
                if d == '\\' && i + 1 < s.len() && "\"\\$`\n".contains(s[i + 1]) {
                    buf.push(s[i + 1]);
                    i += 2;
                    continue;
                }
                if d == '`' || (d == '$' && s.get(i + 1) == Some(&'(')) {
                    substitution = true;
                }
                if d == '$' {
                    expands = true;
                }
                buf.push(d);
                i += 1;
            }
            continue;
        }
        if c == '\\' {
            let next = *s.get(i + 1)?;
            if next != '\n' {
                buf.push(next);
                in_word = true;
            }
            i += 2;
            continue;
        }
        if c == '`' || (c == '$' && s.get(i + 1) == Some(&'(')) || ((c == '<' || c == '>') && s.get(i + 1) == Some(&'(')) {
            substitution = true;
        }
        if c == '\n' {
            flush!();
            tokens.push(Token::Op(";"));
            i += 1;
            continue;
        }
        if c == ' ' || c == '\t' || c == '\r' {
            flush!();
            i += 1;
            continue;
        }
        if c == '#' && !in_word {
            i = (i..s.len()).find(|&j| s[j] == '\n').unwrap_or(s.len());
            continue;
        }
        if let Some(op) = OPS.iter().find(|o| starts(i, o)) {
            let fd = in_word && !quoted && !buf.is_empty() && buf.chars().all(|c| c.is_ascii_digit());
            if fd && (op.starts_with('>') || op.starts_with('<')) {
                buf.clear();
                in_word = false;
            } else {
                flush!();
            }
            tokens.push(Token::Op(op));
            i += op.chars().count();
            continue;
        }
        buf.push(c);
        in_word = true;
        if "*?[]{}~".contains(c) {
            glob = true;
        }
        if c == '$' {
            expands = true;
        }
        i += 1;
    }
    flush!();
    Some((tokens, substitution))
}

fn split_segments(tokens: Vec<Token>) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut cur = Segment::default();
    let mut it = tokens.into_iter().peekable();
    while let Some(t) = it.next() {
        match t {
            Token::Op(op) if CONTROL_OPS.contains(&op) => {
                if !cur.words.is_empty() || !cur.redirects.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            Token::Op(op) => {
                // A redirect: its target word is not part of the command.
                let target = match it.peek() {
                    Some(Token::Word { value, .. }) => Some(value.clone()),
                    _ => None,
                };
                if target.is_some() {
                    it.next();
                }
                cur.redirects.push(Redirect { op, target });
            }
            Token::Word { value, glob, expands } => {
                cur.words.push(value);
                cur.globs.push(glob);
                cur.expands.push(expands);
            }
        }
    }
    if !cur.words.is_empty() || !cur.redirects.is_empty() {
        out.push(cur);
    }
    out
}

pub fn parse_shell(input: &str) -> Option<Parsed> {
    let (tokens, substitution) = tokenize(input)?;
    Some(Parsed { segments: split_segments(tokens), substitution })
}

/// `ASSIGNMENT` in shellWords.ts: `NAME=` at the start of a word.
pub(super) fn is_assignment(w: &str) -> bool {
    let mut cs = w.chars();
    match cs.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    for c in cs {
        if c == '=' {
            return true;
        }
        if !(c.is_ascii_alphanumeric() || c == '_') {
            return false;
        }
    }
    false
}

pub(super) fn split_head(word: &str) -> (Option<&str>, &str) {
    match word.rfind('/') {
        None => (None, word),
        Some(i) => (Some(&word[..i]), &word[i + 1..]),
    }
}

pub(super) fn flag_values(tokens: &[String], names: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        match t.find('=') {
            None => {
                if names.contains(&t.as_str()) && i + 1 < tokens.len() {
                    out.push(tokens[i + 1].clone());
                }
            }
            Some(eq) => {
                if names.contains(&&t[..eq]) && eq + 1 < t.len() {
                    out.push(t[eq + 1..].to_string());
                }
            }
        }
    }
    out
}

/// Value-taking flags for the command prefixes `commandIndex` looks through.
fn prefix_flags(w: &str) -> Option<(&'static str, &'static [&'static str])> {
    Some(match w {
        "do" | "then" | "else" | "elif" | "if" | "while" | "until" | "!" | "nohup" | "command" | "builtin" | "setsid" => ("", &[]),
        "time" => ("fo", &["--format", "--output"]),
        "exec" => ("a", &[]),
        "env" => ("uC", &["--unset", "--chdir"]),
        "sudo" => (
            "CDghprRtTUu",
            &["--close-from", "--chdir", "--group", "--host", "--prompt", "--chroot", "--role", "--type", "--command-timeout", "--other-user", "--user"],
        ),
        "nice" => ("n", &["--adjustment"]),
        "timeout" => ("sk", &["--signal", "--kill-after"]),
        "stdbuf" => ("ioe", &["--input", "--output", "--error"]),
        "xargs" => ("ILnPsdEa", &["--max-args", "--max-procs", "--delimiter", "--arg-file", "--max-chars"]),
        _ => return None,
    })
}

fn is_duration(w: &str) -> bool {
    let w = w.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(w);
    let mut parts = w.splitn(2, '.');
    let a = parts.next().unwrap_or("");
    let ok = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit());
    ok(a) && parts.next().is_none_or(ok)
}

/// Index of the command word in a segment, skipping assignments, groups and
/// prefixes like `sudo -u x`, `timeout 5`, `xargs -n1`. With `prefixes`, only
/// those prefix words are looked through (and assignments/groups are not).
pub(super) fn command_index(words: &[String], prefixes: Option<&[&str]>) -> Option<usize> {
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        if prefixes.is_none() && (is_assignment(w) || w == "(" || w == "{") {
            i += 1;
            continue;
        }
        let flags = if prefixes.is_none_or(|p| p.contains(&w)) { prefix_flags(w) } else { None };
        if let Some((short, long)) = flags {
            i += 1;
            while i < words.len() && words[i].starts_with('-') {
                let f = &words[i];
                i += 1;
                if f.starts_with("--") {
                    if !f.contains('=') && long.contains(&f.as_str()) {
                        i += 1;
                    }
                    continue;
                }
                let letters: Vec<char> = f[1..].chars().collect();
                if let Some(at) = letters.iter().position(|c| short.contains(*c)) {
                    if at == letters.len() - 1 {
                        i += 1;
                    }
                }
            }
            if (w == "timeout" || w == "nice") && i < words.len() && is_duration(&words[i]) {
                i += 1;
            }
            continue;
        }
        return Some(i);
    }
    None
}

// ── kubectl / helm tiers ───────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    Read = 0,
    Blocked = 1,
    Reversible = 2,
    Destructive = 3,
}

static VALUE_FLAGS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    [
        "--context", "--namespace", "-n", "--kubeconfig", "--cluster", "--user", "--as", "--as-group", "--as-uid", "--token", "-s",
        "--server", "--tls-server-name", "--certificate-authority", "--client-certificate", "--client-key", "--request-timeout",
        "--cache-dir", "-o", "--output", "--chunk-size", "--profile", "--profile-output", "--log-flush-frequency", "--kube-context",
        "--kube-apiserver", "--kube-token", "--kube-as-user", "--kube-as-group", "--kube-ca-file", "--registry-config",
        "--repository-config", "--repository-cache", "--burst-limit", "-v", "--v", "--vmodule",
    ]
    .into_iter()
    .collect()
});
pub(super) const KUBECTL_BOOLEANS: [&str; 6] = ["--insecure-skip-tls-verify", "--match-server-version", "--warnings-as-errors", "--disable-compression", "-h", "--help"];
const HELM_BOOLEANS: [&str; 3] = ["--debug", "-h", "--help"];

const KUBECTL_REVERSIBLE: [&str; 19] = [
    "apply", "create", "patch", "edit", "replace", "scale", "annotate", "label", "set", "expose", "autoscale", "run", "cordon",
    "uncordon", "taint", "rollout", "certificate", "approve", "deny",
];
const KUBECTL_DESTRUCTIVE: [&str; 4] = ["delete", "drain", "evict", "delete-context"];
const KUBECTL_POD_EXEC: [&str; 4] = ["exec", "cp", "attach", "debug"];
const KUBECTL_BLOCKED: [&str; 2] = ["port-forward", "proxy"];
const HELM_REVERSIBLE: [&str; 3] = ["install", "upgrade", "rollback"];
const HELM_DESTRUCTIVE: [&str; 2] = ["uninstall", "delete"];

enum Next {
    At(usize),
    None,
    UnknownFlag,
}

/// The next non-flag token, skipping value flags. Strict mode fails closed on
/// an unknown flag, because cobra reads `--flag next` as flag plus value.
/// `any_assignment` accepts every `--flag=value`; without it only value flags.
fn next_word(tokens: &[String], from: usize, booleans: &[&str], any_assignment: bool) -> Next {
    let mut i = from;
    while i < tokens.len() {
        let t = tokens[i].as_str();
        if !t.starts_with('-') {
            return Next::At(i);
        }
        if VALUE_FLAGS.contains(t) {
            i += 2;
            continue;
        }
        let known = booleans.contains(&t) || t.find('=').is_some_and(|eq| eq > 0 && (any_assignment || VALUE_FLAGS.contains(&t[..eq])));
        if !known {
            return Next::UnknownFlag;
        }
        i += 1;
    }
    Next::None
}

/// `findVerb`: the verb and first subcommand of one kubectl/helm invocation;
/// `Err` when an unknown flag comes first.
pub(super) fn find_verb<'a>(tokens: &'a [String], booleans: &[&str], any_assignment: bool) -> Result<(Option<&'a str>, Option<&'a str>), ()> {
    match next_word(tokens, 0, booleans, any_assignment) {
        Next::UnknownFlag => Err(()),
        Next::None => Ok((None, None)),
        Next::At(vi) => {
            let sub = match next_word(tokens, vi + 1, booleans, any_assignment) {
                Next::At(si) => Some(tokens[si].as_str()),
                _ => None,
            };
            Ok((Some(tokens[vi].as_str()), sub))
        }
    }
}

fn kubectl_tier(rest: &[String]) -> Option<Tier> {
    let Ok((verb, sub)) = find_verb(rest, &KUBECTL_BOOLEANS, true) else { return Some(Tier::Destructive) };
    let verb = verb?;
    if KUBECTL_BLOCKED.contains(&verb) {
        return Some(Tier::Blocked);
    }
    if verb == "auth" {
        return if matches!(sub, Some("can-i" | "whoami")) { None } else { Some(Tier::Reversible) };
    }
    if verb == "rollout" {
        return if matches!(sub, Some("status" | "history")) { None } else { Some(Tier::Reversible) };
    }
    if KUBECTL_DESTRUCTIVE.contains(&verb) || KUBECTL_POD_EXEC.contains(&verb) {
        return Some(Tier::Destructive);
    }
    KUBECTL_REVERSIBLE.contains(&verb).then_some(Tier::Reversible)
}

fn helm_tier(rest: &[String]) -> Option<Tier> {
    let Ok((verb, _)) = find_verb(rest, &HELM_BOOLEANS, true) else { return Some(Tier::Destructive) };
    let verb = verb?;
    if HELM_DESTRUCTIVE.contains(&verb) {
        return Some(Tier::Destructive);
    }
    HELM_REVERSIBLE.contains(&verb).then_some(Tier::Reversible)
}

fn unquote(t: &str) -> String {
    t.trim_start_matches(['\'', '"']).trim_end_matches(['\'', '"']).to_string()
}

/// JavaScript's `\s` (and what `String.prototype.trim` strips).
pub(super) fn js_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

/// JavaScript's `String.prototype.trim`.
pub(super) fn js_trim(s: &str) -> &str {
    s.trim_matches(js_space)
}

fn seg_tokens(segment: &str) -> Vec<String> {
    segment.split(js_space).filter(|t| !t.is_empty()).map(unquote).collect()
}

/// Highest tier across every kubectl/helm invocation anywhere in one segment
/// (so `xargs kubectl delete` and `sh -c 'kubectl …'` are caught).
pub fn segment_tier(segment: &str) -> Tier {
    let tokens = seg_tokens(segment);
    let mut tier = Tier::Read;
    for (i, t) in tokens.iter().enumerate() {
        let c = match t.as_str() {
            "kubectl" | "k" => kubectl_tier(&tokens[i + 1..]),
            "helm" => helm_tier(&tokens[i + 1..]),
            _ => None,
        };
        if let Some(c) = c {
            tier = tier.max(c);
        }
    }
    tier
}

fn segment_contexts(segment: &str) -> Vec<String> {
    flag_values(&seg_tokens(segment), &["--context", "--kube-context"]).iter().map(|s| unquote(s)).collect()
}

fn split_shell_segments(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        let two = &b[i..(i + 2).min(b.len())];
        if two == b"&&" || two == b"||" {
            out.push(&text[start..i]);
            i += 2;
            start = i;
        } else if b[i] == b';' || b[i] == b'|' || b[i] == b'\n' {
            out.push(&text[start..i]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push(&text[start..]);
    out
}

/// Highest tier across all segments and command substitutions.
pub fn classify_tier(command: &str) -> Tier {
    let mut tier = Tier::Read;
    let mut scan = |text: &str| {
        for seg in split_shell_segments(text) {
            tier = tier.max(segment_tier(seg));
        }
    };
    scan(command);
    if command.contains('`') || command.contains('$') {
        for inner in substitutions(command) {
            scan(&inner);
        }
    }
    tier
}

/// `$(...)` (no nested parens) and backtick spans, as the TS regex finds them.
fn substitutions(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = command;
    while let Some(p) = rest.find(['$', '`']) {
        let tail = &rest[p..];
        if let Some(body) = tail.strip_prefix("$(") {
            if let Some(end) = body.find(')') {
                out.push(body[..end].to_string());
                rest = &body[end + 1..];
                continue;
            }
        } else if let Some(body) = tail.strip_prefix('`') {
            if let Some(end) = body.find('`') {
                out.push(body[..end].to_string());
                rest = &body[end + 1..];
                continue;
            }
        }
        rest = &tail[1..];
    }
    out
}

// ── verdicts ───────────────────────────────────────────────────────────────

pub struct Verdict {
    pub allow: bool,
    pub reason: String,
}

fn deny(reason: impl Into<String>) -> Verdict {
    Verdict { allow: false, reason: reason.into() }
}

const APPROVAL_HINT: &str = "This changes the cluster, so it can't run unattended. Do NOT retry it via Bash. Instead emit a ```action block so the user gets an approve-and-run button — use a specific kind when one fits, or {\"kind\":\"command\",\"args\":[<kubectl args WITHOUT the binary or --context>],\"destructive\":true} for anything else.";
const PARSE_HINT: &str = "This command couldn't be parsed (an unbalanced quote or a trailing backslash). Fix the quoting and run it again; avoid heredocs and $'...' quoting here.";
const DYNAMIC_HEAD_HINT: &str = "A command here can't start with a variable, a glob or a brace expansion (bash would expand `ss[h]`, `s{s,x}h`, `$cmd` or `{ssh,}` before this check sees it). Write the command name out literally, e.g. `kubectl get pods`.";
const PATH_TOOL_HINT: &str = "Call `kubectl`, `k` and `helm` by their bare name, not a full path, so the policy can classify them.";
const BLOCKED_HINT: &str = "kubectl port-forward / proxy can't run in this chat — they block with no terminal. Do NOT retry it. Tell the user to use Rigel's built-in port-forward feature instead.";
/// Background commands die when the reply ends (each turn is its own agent
/// process), so a "watcher" started that way silently stops.
pub const BACKGROUND_HINT: &str = "denied: background commands and wait loops stop when your reply ends, so nothing would keep watching. Hand the wait to Rigel instead: `rigel watch --label <label> --check '<read-only status command>' --done <value> --failed <value>` (or `rigel remind --in <minutes> --note <note>`), then end your reply; Rigel checks and wakes you in this conversation when it ends.";

/// Whether a Bash tool call asks to keep running in the background.
pub fn runs_in_background(tool_input: &serde_json::Value) -> bool {
    tool_input["run_in_background"].as_bool().unwrap_or(false)
}

/// Whether a command waits on a timer: any `sleep` of 10 seconds or more
/// (which is how wait loops look). Polling belongs in a ```watch block.
pub fn waits_on_timer(command: &str) -> bool {
    let words: Vec<&str> = command.split(|c: char| c.is_whitespace() || ";&|()".contains(c)).filter(|w| !w.is_empty()).collect();
    words.windows(2).any(|w| {
        w[0] == "sleep" && {
            let n = w[1].trim_end_matches(|c: char| c.is_ascii_alphabetic());
            let secs = n.parse::<f64>().unwrap_or(0.0);
            let mult = match w[1].chars().last() {
                Some('m') => 60.0,
                Some('h') => 3600.0,
                _ => 1.0,
            };
            secs * mult >= 10.0
        }
    })
}

pub const SECRET_VALUES_HINT: &str = "denied: that would print a Secret's values into the transcript. Use `kubectl describe secret <name> -n <ns>`, which gives you the keys, their types and their sizes without the values.";

fn cross_context_hint(active: &str) -> String {
    format!(
        "This command targets a DIFFERENT cluster than the active one (`{active}`). You can only modify the active cluster. Do NOT retry it via Bash and do NOT raise an action block for it. Tell the user to switch to that cluster first if they want to modify it."
    )
}

fn safe_head(w: &str) -> bool {
    !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || "._/+-".contains(c))
}

fn head_verdict(segments: &[Segment]) -> Option<Verdict> {
    for seg in segments {
        let into_bin = seg.words.iter().zip(&seg.globs).any(|(w, &g)| {
            g && split_head(w).0.is_some_and(|d| d.split('/').any(|s| s == "bin" || s == "sbin"))
        });
        if into_bin {
            return Some(deny(DYNAMIC_HEAD_HINT));
        }
        let Some(hi) = command_index(&seg.words, None) else { continue };
        let head = seg.words[hi].as_str();
        if ["[", "[[", ":", ")", "}"].contains(&head) {
            continue;
        }
        if seg.globs[hi] || !safe_head(head) {
            return Some(deny(DYNAMIC_HEAD_HINT));
        }
        let (dir, name) = split_head(head);
        if dir.is_some() && ["kubectl", "k", "helm"].contains(&name) {
            return Some(deny(PATH_TOOL_HINT));
        }
    }
    None
}

fn mentions_ssh(command: &str, segments: &[Segment]) -> bool {
    ssh::ssh_family(command) || segments.iter().any(|s| s.words.iter().any(|w| ssh::ssh_family(w)))
}

/// The assistant's 2-tier verdict: reads run, mutations are routed to an
/// approve-and-run action block. ssh segments are routed through the SSH policy
/// against `ssh_hosts`, and only the local remainder is tiered here.
pub fn classify_command(command: &str, active_context: Option<&str>, ssh_hosts: &[String]) -> Verdict {
    let Some(parsed) = parse_shell(command) else { return deny(PARSE_HINT) };
    if let Some(v) = head_verdict(&parsed.segments) {
        return v;
    }
    let mut scanned = command.to_string();
    if mentions_ssh(command, &parsed.segments) {
        match ssh::classify_shell_ssh(&parsed, ssh_hosts) {
            Err(reason) => return deny(reason),
            Ok(local) => scanned = local,
        }
    }
    let active_context = active_context.filter(|c| !c.is_empty());
    match classify_tier(&scanned) {
        Tier::Read => Verdict { allow: true, reason: "non-mutating — read/investigation command".into() },
        Tier::Blocked => deny(BLOCKED_HINT),
        Tier::Reversible | Tier::Destructive => {
            if let Some(active) = active_context {
                for seg in split_shell_segments(&scanned) {
                    if segment_tier(seg) >= Tier::Reversible && segment_contexts(seg).iter().any(|c| c != active) {
                        return deny(cross_context_hint(active));
                    }
                }
            }
            deny(APPROVAL_HINT)
        }
    }
}

/// `\bword\b` with JavaScript's ASCII word characters.
fn has_word(text: &str, w: &str) -> bool {
    let wc = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(w).any(|(i, _)| {
        text[..i].chars().last().is_none_or(|c| !wc(c)) && text[i + w.len()..].chars().next().is_none_or(|c| !wc(c))
    })
}

/// A read that would print a Secret's values rather than its shape
/// (`printsSecretValues`).
pub fn prints_secret_values(command: &str) -> bool {
    if !has_word(command, "kubectl") || !(has_word(command, "secret") || has_word(command, "secrets")) || !has_word(command, "get") {
        return false;
    }
    // /-o[= ]?\s*(yaml|json|jsonpath|go-template|custom-columns)/
    command.match_indices("-o").any(|(i, _)| {
        let rest = &command[i + 2..];
        let rest = rest.strip_prefix(['=', ' ']).unwrap_or(rest).trim_start_matches(js_space);
        ["yaml", "json", "jsonpath", "go-template", "custom-columns"].iter().any(|f| rest.starts_with(f))
    })
}

/// Entry point for `rigel-gpui --pretooluse-hook`: read the tool call JSON on
/// stdin, print a PreToolUse decision. Anything unexpected defers to Claude
/// Code's normal permission flow (no output), where the read allowlist applies.
pub fn run_hook() {
    use std::io::Read;
    let mut raw = String::new();
    if std::io::stdin().read_to_string(&mut raw).is_err() {
        return;
    }
    let Ok(input) = serde_json::from_str::<serde_json::Value>(&raw) else { return };
    if input["tool_name"] != "Bash" {
        return;
    }
    let command = input["tool_input"]["command"].as_str().unwrap_or("");
    let verdict = if runs_in_background(&input["tool_input"]) || waits_on_timer(command) {
        deny(BACKGROUND_HINT)
    } else if js_trim(command).is_empty() {
        Verdict { allow: true, reason: "no command".into() }
    } else if prints_secret_values(command) {
        deny(SECRET_VALUES_HINT)
    } else {
        let ctx = std::env::var("KUBECONFIG_CONTEXT").ok();
        let hosts = ssh::parse_ssh_hosts_env(std::env::var("RIGEL_SSH_HOSTS").ok().as_deref());
        classify_command(command, ctx.as_deref(), &hosts)
    };
    print!(
        "{}",
        serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": if verdict.allow { "allow" } else { "deny" },
                "permissionDecisionReason": verdict.reason,
            }
        })
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn rigels_own_reads_are_allowed() {
        assert!(super::classify_command("rigel changes --since 2h --namespace apps --name web --diff", Some("ctx"), &[]).allow);
        assert!(super::classify_command("rigel-audit security --namespace apps --json | jq .counts", Some("ctx"), &[]).allow);
    }

    use super::*;

    #[test]
    fn background_bash_is_denied() {
        assert!(runs_in_background(&serde_json::json!({"command": "kubectl get pods -w", "run_in_background": true})));
        assert!(!runs_in_background(&serde_json::json!({"command": "kubectl get pods"})));
    }

    #[test]
    fn wait_loops_are_denied() {
        assert!(waits_on_timer("until kubectl get job j -o name; do sleep 30; done"));
        assert!(waits_on_timer("sleep 45 && kubectl get pods"));
        assert!(waits_on_timer("sleep 2m"));
        assert!(!waits_on_timer("sleep 2; kubectl get pods"));
        assert!(!waits_on_timer("kubectl logs deploy/sleep-api"));
    }

    fn allowed(c: &str) -> bool {
        classify_command(c, Some("prod"), &[]).allow
    }

    #[test]
    fn reads_run() {
        for c in [
            "kubectl get pods -A",
            "kubectl --context prod get pods -n x -o json | jq '.items | length'",
            "kubectl describe deploy api -n prod",
            "kubectl logs -n prod api-1 --tail=50 | grep -i error | head",
            "kubectl rollout status deploy/api -n prod",
            "kubectl auth can-i list pods",
            "helm list -A",
            "kubectl get pods; echo \"exit: $?\"",
            "kubectl top pods -A | sort -k3 -h | tail",
        ] {
            assert!(allowed(c), "{c}");
        }
    }

    #[test]
    fn mutations_are_denied() {
        for c in [
            "kubectl delete pod x",
            "kubectl -n prod scale deploy/api --replicas=3",
            "kubectl rollout restart deploy/api",
            "kubectl get pods -o name | xargs kubectl delete",
            "sh -c 'kubectl apply -f x.yaml'",
            "echo $(kubectl delete pod x)",
            "kubectl exec -it x -- sh",
            "helm upgrade x y",
            "helm uninstall x",
            "kubectl --weird-flag delete pod x",
            "kubectl port-forward svc/x 8080",
            "/usr/local/bin/kubectl get pods",
            "$K delete pod x",
            "ssh host 'reboot'",
            "kubectl auth reconcile -f x",
        ] {
            assert!(!allowed(c), "{c}");
        }
    }

    #[test]
    fn unparseable_is_denied() {
        assert!(!allowed("kubectl get pods 'oops"));
        assert!(!allowed("kubectl get pods \\"));
    }

    #[test]
    fn cross_context_mutation_is_called_out() {
        let v = classify_command("kubectl --context other delete pod x", Some("prod"), &[]);
        assert!(!v.allow && v.reason.contains("DIFFERENT cluster"));
    }

    #[test]
    fn ssh_segments_are_routed_through_the_ssh_policy() {
        let hosts = vec!["web-1".to_string()];
        let run = |c: &str, h: &[String]| classify_command(c, Some("ctx"), h);
        assert!(!run("ssh web-1 'df -h'", &[]).allow);
        assert!(run("ssh web-1 'docker ps' | grep api", &hosts).allow);
        assert!(run("timeout -s KILL 20 ssh web-1 uptime", &hosts).allow);
        assert!(run("grep -r 'ssh[ :]' /etc", &hosts).allow);
        let v = run("ssh web-1 'kubectl delete pod x'", &hosts);
        assert!(!v.allow && v.reason.contains("sshCommand"));
        // The local remainder is still tiered.
        let v = run("ssh web-1 uptime && kubectl --context other delete pod x", &hosts);
        assert!(!v.allow && v.reason.contains("DIFFERENT cluster"));
        for c in ["sudo ssh web-1 uptime", "grep -r ssh /etc", "ssh web-1 uptime; eval $CMD", "{ssh,} web-1 uptime"] {
            assert!(!run(c, &hosts).allow, "{c}");
        }
    }

    #[test]
    fn secret_values() {
        assert!(prints_secret_values("kubectl get secret db -o yaml"));
        assert!(prints_secret_values("kubectl get secrets -n x -o=jsonpath='{.data}'"));
        assert!(!prints_secret_values("kubectl describe secret db"));
        assert!(!prints_secret_values("kubectl get secrets -n x"));
        assert!(prints_secret_values("kubectl get secret/db -o yaml"));
        assert!(!prints_secret_values("kubectl get mysecret/db -o yaml"));
        assert!(!prints_secret_values("kubectl get secret db -o==yaml"));
    }
}
