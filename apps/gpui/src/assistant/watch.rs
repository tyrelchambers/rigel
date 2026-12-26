//! Watches: the app keeps checking something for the assistant after its turn
//! has ended. A turn is one CLI run that exits when the reply ends, so the
//! model can't keep watching anything itself. Instead it writes a ```watch
//! block (a read-only command, the outputs that mean done or failed, an
//! interval and a time limit) and the app runs it: the chat shows a live card,
//! and when the watch ends the user is notified and the result goes back to the
//! same conversation so the assistant can report on it.
//!
//! A block with no command is a reminder instead: at a set time the app wakes
//! the assistant with the note it left itself ("check whether the backup got
//! past 19:53"), so it can look again and report.
//!
//! This module is the logic (spec, matching, the check itself, persistence
//! shape); `chat.rs` owns the schedule and the UI.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT_EVERY: u64 = 30;
pub const DEFAULT_TIMEOUT_MIN: u64 = 60;
/// A check that hangs longer than this counts as an error.
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
/// Consecutive failed checks before the watch gives up.
pub const MAX_ERRORS_IN_ROW: u32 = 5;
const KEEP_CHECKS: usize = 30;

/// The longest a reminder may wait.
const MAX_REMINDER_MIN: u64 = 12 * 60;

/// A ```watch block, validated and clamped. With no `command` it's a reminder:
/// `in_minutes` or `at` (local "HH:MM") say when, `note` says what to do then.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spec {
    pub label: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub done: Vec<String>,
    #[serde(default)]
    pub failed: Vec<String>,
    pub every_seconds: u64,
    pub timeout_minutes: u64,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub in_minutes: Option<u64>,
    #[serde(default)]
    pub at: Option<String>,
}

/// "HH:MM" (or "HH:MM:SS") as (hour, minute).
fn parse_hhmm(s: &str) -> Option<(u32, u32)> {
    let mut it = s.trim().split(':');
    let h: u32 = it.next()?.trim().parse().ok()?;
    let m: u32 = it.next()?.trim().parse().ok()?;
    (h < 24 && m < 60).then_some((h, m))
}

fn str_list(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.trim().to_string()],
        Value::Array(a) => a.iter().filter_map(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        _ => Vec::new(),
    }
}

impl Spec {
    pub fn from_json(j: &Value) -> Option<Spec> {
        let label = j["label"].as_str()?.trim().to_string();
        let command = j["command"].as_str().unwrap_or("").trim().to_string();
        let done = str_list(&j["done"]);
        let failed = str_list(&j["failed"]);
        let note = j["note"].as_str().unwrap_or("").trim().to_string();
        let in_minutes = j["inMinutes"].as_u64().map(|m| m.clamp(1, MAX_REMINDER_MIN));
        let at = j["at"].as_str().filter(|a| parse_hhmm(a).is_some()).map(String::from);
        if label.is_empty() {
            return None;
        }
        if command.is_empty() {
            // A reminder: needs a time and something to do then.
            if note.is_empty() || (in_minutes.is_none() && at.is_none()) {
                return None;
            }
        } else if done.is_empty() {
            return None;
        }
        let every_seconds = j["everySeconds"].as_u64().unwrap_or(DEFAULT_EVERY).clamp(10, 600);
        let timeout_minutes = j["timeoutMinutes"].as_u64().unwrap_or(DEFAULT_TIMEOUT_MIN).clamp(1, 720);
        Some(Spec { label, command, done, failed, every_seconds, timeout_minutes, note, in_minutes, at })
    }

    pub fn is_reminder(&self) -> bool {
        self.command.is_empty()
    }

    /// When a reminder fires, given the time it was set: `in_minutes` from
    /// then, or the next local `at` (a time a few minutes past means now).
    pub fn wake_ms(&self, now: u64) -> u64 {
        if let Some(m) = self.in_minutes {
            return now + m * 60_000;
        }
        let Some((h, m)) = self.at.as_deref().and_then(parse_hhmm) else { return now };
        use chrono::{Local, TimeZone, Timelike};
        let Some(base) = Local.timestamp_millis_opt(now as i64).single() else { return now };
        let Some(today) = base.with_hour(h).and_then(|d| d.with_minute(m)).and_then(|d| d.with_second(0)) else { return now };
        let mut at = today.timestamp_millis() as u64;
        if at + 5 * 60_000 < now {
            at += 24 * 3_600_000;
        }
        at.max(now).min(now + MAX_REMINDER_MIN * 60_000)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Running,
    Done,
    Failed,
    TimedOut,
    Stopped,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Running => "Watching",
            State::Done => "Done",
            State::Failed => "Failed",
            State::TimedOut => "Timed out",
            State::Stopped => "Stopped",
        }
    }
}

/// What one check's output means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Done,
    Failed,
    Pending,
}

/// Case-insensitive match of the whole trimmed output (or any one line of it)
/// against the done and failed values. Failed wins a tie.
pub fn evaluate(spec: &Spec, output: &str) -> Verdict {
    let out = output.trim().to_lowercase();
    let hit = |vals: &[String]| vals.iter().any(|v| {
        let v = v.to_lowercase();
        out == v || out.lines().any(|l| l.trim() == v)
    });
    if hit(&spec.failed) {
        Verdict::Failed
    } else if hit(&spec.done) {
        Verdict::Done
    } else {
        Verdict::Pending
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub at_ms: u64,
    pub ok: bool,
    pub output: String,
}

/// One watch, as shown in the chat and saved to `gpui-watches.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Watch {
    /// `<message id>#<block index>`: the block it came from.
    pub id: String,
    pub conversation_id: String,
    pub spec: Spec,
    /// The kubectl context active when it started, for the policy check.
    #[serde(default)]
    pub context: Option<String>,
    pub state: State,
    /// Why it ended, in a few words ("phase is completed", "stopped by you").
    #[serde(default)]
    pub reason: String,
    pub started_ms: u64,
    #[serde(default)]
    pub ended_ms: Option<u64>,
    #[serde(default)]
    pub next_ms: u64,
    #[serde(default)]
    pub checks: Vec<Check>,
    #[serde(default)]
    pub check_count: u32,
    #[serde(default)]
    pub errors_in_row: u32,
    /// The result has gone back to the assistant (or doesn't need to).
    #[serde(default)]
    pub reported: bool,
    /// Picked back up after Rigel restarted.
    #[serde(default)]
    pub resumed: bool,
}

impl Watch {
    pub fn new(id: String, conversation_id: String, spec: Spec, context: Option<String>, now: u64) -> Watch {
        Watch {
            id,
            conversation_id,
            spec,
            context,
            state: State::Running,
            reason: String::new(),
            started_ms: now,
            ended_ms: None,
            next_ms: now,
            checks: Vec::new(),
            check_count: 0,
            errors_in_row: 0,
            reported: false,
            resumed: false,
        }
        .scheduled(now)
    }

    fn scheduled(mut self, now: u64) -> Watch {
        if self.spec.is_reminder() {
            self.next_ms = self.spec.wake_ms(now);
        }
        self
    }

    pub fn running(&self) -> bool {
        self.state == State::Running
    }

    pub fn last_check(&self) -> Option<&Check> {
        self.checks.last()
    }

    pub fn deadline_ms(&self) -> u64 {
        if self.spec.is_reminder() {
            return self.next_ms;
        }
        self.started_ms + self.spec.timeout_minutes * 60_000
    }

    /// Running, but the last check (or the start) is well past due: the
    /// schedule has stalled, which the card shows in amber.
    pub fn overdue(&self, now: u64) -> bool {
        if self.spec.is_reminder() {
            return self.running() && now > self.next_ms + 60_000;
        }
        let last = self.last_check().map_or(self.started_ms, |c| c.at_ms);
        self.running() && now > last + self.spec.every_seconds * 2_000 + 30_000
    }

    pub fn end(&mut self, state: State, reason: impl Into<String>, now: u64) {
        self.state = state;
        self.reason = reason.into();
        self.ended_ms = Some(now);
    }

    /// Record one check's result and move the state on.
    pub fn record(&mut self, result: Result<String, String>, now: u64) {
        self.check_count += 1;
        let (ok, output) = match &result {
            Ok(o) => (true, o.trim().to_string()),
            Err(e) => (false, e.trim().to_string()),
        };
        self.checks.push(Check { at_ms: now, ok, output: clip(&output, 400) });
        if self.checks.len() > KEEP_CHECKS {
            self.checks.remove(0);
        }
        if !self.running() {
            return;
        }
        match result {
            Ok(out) => {
                self.errors_in_row = 0;
                let shown = short(&out);
                match evaluate(&self.spec, &out) {
                    Verdict::Done => return self.end(State::Done, format!("returned {shown}"), now),
                    Verdict::Failed => return self.end(State::Failed, format!("returned {shown}"), now),
                    Verdict::Pending => {}
                }
            }
            Err(e) => {
                self.errors_in_row += 1;
                if self.errors_in_row >= MAX_ERRORS_IN_ROW {
                    return self.end(State::Failed, format!("the check failed {MAX_ERRORS_IN_ROW} times in a row: {}", short(&e)), now);
                }
            }
        }
        if now >= self.deadline_ms() {
            return self.end(State::TimedOut, format!("no result after {} min", self.spec.timeout_minutes), now);
        }
        self.next_ms = now + self.spec.every_seconds * 1_000;
    }
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() > n { format!("{}…", s.chars().take(n).collect::<String>()) } else { s.to_string() }
}

/// An output as one short quoted phrase for status lines.
pub fn short(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.is_empty() { "nothing".into() } else { format!("\"{}\"", clip(&one, 60)) }
}

/// Whether the command may run unattended: the assistant's own read policy.
pub fn check_allowed(spec: &Spec, context: Option<&str>) -> Result<(), String> {
    if spec.is_reminder() {
        return Ok(());
    }
    let v = super::policy::classify_command(&spec.command, context, &crate::actions::ssh::enabled_hosts());
    if v.allow { Ok(()) } else { Err("its check isn't a read-only command, so Rigel won't run it unattended".into()) }
}

/// Run the check once, through the shell, with a time limit.
pub fn run_check(command: &str) -> Result<String, String> {
    let mut cmd = if crate::platform::WINDOWS {
        let mut c = Command::new("cmd");
        c.args(["/C", command]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let out_t = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let err_t = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() > CHECK_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("the check took longer than {}s", CHECK_TIMEOUT.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let (stdout, stderr) = (out_t.join().unwrap_or_default(), err_t.join().unwrap_or_default());
    if status.success() {
        Ok(stdout)
    } else {
        let msg = if stderr.trim().is_empty() { stdout } else { stderr };
        Err(if msg.trim().is_empty() { format!("exited with {status}") } else { msg })
    }
}

static CLAIM: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(
        r"(?i)\b(i'?m|i am|i'?ll|i will|i'?ll keep|keep)\s+(?:\w+\s+){0,3}?(watching|monitoring|keep an eye|keeping an eye|checking back)\b|\breport back\b|\b(let|tell) you (know )?(when|once|if) (it|the|this)\b",
    )
    .unwrap()
});

/// Whether a reply promises to keep watching something.
pub fn claims_watching(text: &str) -> bool {
    CLAIM.is_match(&text.replace('’', "'"))
}

/// The turn that hands a finished watch back to the assistant.
pub fn report_prompt(w: &Watch, local_time: &dyn Fn(u64) -> String) -> String {
    if w.spec.is_reminder() {
        return format!(
            "[Rigel reminder] It's {}. At {} you set a reminder, \"{}\", with this note to yourself:\n\n{}\n\nDo what the note says now, checking with read-only commands, then tell the user what you found in a sentence or two. Set another reminder or watch only if more waiting is clearly needed.",
            local_time(w.ended_ms.unwrap_or(w.next_ms)),
            local_time(w.started_ms),
            w.spec.label,
            w.spec.note,
        );
    }
    let last = w.last_check().map(|c| c.output.as_str()).unwrap_or("");
    let mins = w.ended_ms.unwrap_or(w.started_ms).saturating_sub(w.started_ms) / 60_000;
    format!(
        "[Rigel watch ended] The watch \"{}\" that you started ended: {} ({}) at {}, after {} min and {} checks.\nCheck: `{}`\nLast output: {}\n\nTell the user the outcome in a sentence or two. If it failed or timed out, look into why with read-only commands and say what to do next. Only start another watch if more waiting is clearly needed.",
        w.spec.label,
        w.state.word().to_uppercase(),
        w.reason,
        local_time(w.ended_ms.unwrap_or(w.started_ms)),
        mins,
        w.check_count,
        w.spec.command,
        if last.is_empty() { "(none)".into() } else { format!("```\n{last}\n```") },
    )
}

/// Sent once, automatically, after a reply that promised to watch but wrote
/// no ```watch block.
pub const NUDGE_PROMPT: &str = "[Rigel] Your last reply says you're watching or will report back, but you didn't start a watch, so nothing is watching: your turn has ended. Run `rigel watch` (a status check) or `rigel remind` (a note to yourself at a time) now, without repeating the rest of your answer, or say plainly that you won't be watching.";

/// Watches handed over by `rigel watch` / `rigel remind` (through the
/// single-instance socket), waiting for the chat to pick them up:
/// `{"conversation", "context", "spec"}`.
pub static INBOX: std::sync::Mutex<Vec<Value>> = std::sync::Mutex::new(Vec::new());

const CLI_USAGE: &str = "usage:
  rigel watch --label <text> --check '<read-only command>' --done <value>... [--failed <value>...] [--every <seconds>] [--timeout <minutes>]
  rigel remind --label <text> (--in <minutes>|--at HH:MM) --note '<what to do then>'
  rigel changes [--since <30m|2h|1d>] [--namespace <ns>] [--name <name>] [--kind <kind>] [--diff]";

/// `rigel watch …` / `rigel remind …` (run by the agent through its shell):
/// validate the watch, hand it to the running app for this conversation, and
/// say what started. Exit 0 when it started, 1 with the reason when not.
pub fn run_cli(args: &[String]) -> i32 {
    let result = match args.split_first() {
        Some((sub, rest)) if sub == "changes" => crate::timeline_cli::run(rest),
        Some((sub, rest)) if sub == "pr" => crate::repo_fix::record_cli(rest),
        Some((sub, rest)) if sub == "audit" => crate::audit::run_cli(rest),
        _ => cli_watch(args),
    };
    match result {
        Ok(msg) => {
            println!("{msg}");
            0
        }
        Err(e) => {
            eprintln!("rigel: {e}");
            1
        }
    }
}

fn cli_watch(args: &[String]) -> Result<String, String> {
    let (sub, rest) = args.split_first().ok_or(CLI_USAGE)?;
    // Each flag with the values after it, up to the next flag.
    let mut flags: std::collections::HashMap<&str, Vec<String>> = std::collections::HashMap::new();
    let mut cur: Option<&str> = None;
    for a in rest {
        if let Some(name) = a.strip_prefix("--") {
            cur = Some(name);
            flags.entry(name).or_default();
        } else {
            let name = cur.ok_or_else(|| format!("unexpected `{a}`\n{CLI_USAGE}"))?;
            flags.entry(name).or_default().push(a.clone());
        }
    }
    let one = |name: &str| flags.get(name).map(|v| v.join(" ")).filter(|v| !v.trim().is_empty());
    let num = |name: &str| -> Result<Option<u64>, String> {
        one(name).map(|v| v.trim_end_matches(['m', 's']).parse::<u64>().map_err(|_| format!("--{name} needs a number, got `{v}`"))).transpose()
    };
    let j = match sub.as_str() {
        "watch" => {
            let check = one("check").ok_or(format!("--check is required: the read-only command whose output says the status\n{CLI_USAGE}"))?;
            if flags.get("done").is_none_or(|d| d.is_empty()) {
                return Err(format!("--done is required: the output(s) that mean it finished\n{CLI_USAGE}"));
            }
            serde_json::json!({
                "label": one("label").ok_or(format!("--label is required\n{CLI_USAGE}"))?,
                "command": check,
                "done": flags.get("done").cloned().unwrap_or_default(),
                "failed": flags.get("failed").cloned().unwrap_or_default(),
                "everySeconds": num("every")?,
                "timeoutMinutes": num("timeout")?,
            })
        }
        "remind" => {
            let note = one("note").ok_or(format!("--note is required: what to do when it's due\n{CLI_USAGE}"))?;
            let at = one("at");
            if at.as_deref().is_some_and(|a| parse_hhmm(a).is_none()) {
                return Err("--at needs a local time as HH:MM".into());
            }
            let in_minutes = num("in")?;
            if at.is_none() && in_minutes.is_none() {
                return Err(format!("say when with --in <minutes> or --at HH:MM\n{CLI_USAGE}"));
            }
            serde_json::json!({
                "label": one("label").ok_or(format!("--label is required: a few words the user sees, e.g. \"Check the nodes\"\n{CLI_USAGE}"))?,
                "note": note,
                "inMinutes": in_minutes,
                "at": at,
            })
        }
        _ => return Err(CLI_USAGE.into()),
    };
    let spec = Spec::from_json(&j).ok_or(CLI_USAGE)?;
    let context = std::env::var("RIGEL_CONTEXT").ok().filter(|c| !c.is_empty());
    check_allowed(&spec, context.as_deref()).map_err(|e| format!("not started: {e}"))?;
    let conversation = std::env::var("RIGEL_CONVERSATION_ID").ok().filter(|c| !c.is_empty()).ok_or("not started: this command only works inside a Rigel chat")?;
    let msg = serde_json::json!({"conversation": conversation, "context": context, "spec": spec});
    crate::single_instance::send(&format!("watch {msg}")).map_err(|e| format!("not started: couldn't reach Rigel ({e})"))?;
    Ok(if spec.is_reminder() {
        format!("Reminder set: {}. Rigel will wake you in this chat when it's due; end your reply now.", spec.label)
    } else {
        format!(
            "Watch started: {}. Rigel checks every {}s for up to {} min and wakes you in this chat when it ends; end your reply now.",
            spec.label, spec.every_seconds, spec.timeout_minutes
        )
    })
}

/// Best-effort desktop notification. From the macOS app bundle it goes through
/// the app's own notification center (UNUserNotificationCenter), so it carries
/// Rigel's name and icon; osascript would post it as Script Editor.
pub fn os_notify(tag: &str, title: &str, body: &str, cx: &gpui::App) {
    if cfg!(target_os = "macos") && in_app_bundle() {
        cx.show_system_notification(gpui::SystemNotification {
            tag: format!("rigel-watch-{tag}").into(),
            title: title.to_string().into(),
            body: body.to_string().into(),
            actions: Vec::new(),
        });
        return;
    }
    let (title, body) = (title.to_string(), body.to_string());
    std::thread::spawn(move || {
        if cfg!(target_os = "macos") {
            let q = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
            let script = format!("display notification \"{}\" with title \"{}\"", q(&body), q(&title));
            let _ = Command::new("osascript").args(["-e", &script]).stdout(Stdio::null()).stderr(Stdio::null()).status();
        } else if cfg!(target_os = "linux") {
            let _ = Command::new("notify-send").args(["-a", "Rigel", &title, &body]).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    });
}

/// True when running as `Something.app/Contents/MacOS/<exe>`; outside a bundle
/// UserNotifications refuses to work (a bare `cargo run`).
fn in_app_bundle() -> bool {
    std::env::current_exe().is_ok_and(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec() -> Spec {
        Spec::from_json(&json!({"label":"Backup","command":"kubectl get backup b -o jsonpath={.status.phase}","done":["completed"],"failed":["failed"],"everySeconds":5,"timeoutMinutes":10})).unwrap()
    }

    #[test]
    fn parses_and_clamps() {
        let s = spec();
        assert_eq!((s.every_seconds, s.timeout_minutes), (10, 10));
        assert!(Spec::from_json(&json!({"label":"x","command":"kubectl get po"})).is_none());
        let s = Spec::from_json(&json!({"label":"x","command":"c","done":"Ready"})).unwrap();
        assert_eq!((s.done, s.every_seconds, s.timeout_minutes), (vec!["Ready".to_string()], 30, 60));
    }

    #[test]
    fn reminders() {
        let r = Spec::from_json(&json!({"label":"Check backup","inMinutes":20,"note":"See if the backup passed 19:53"})).unwrap();
        assert!(r.is_reminder());
        let w = Watch::new("m#0".into(), "c".into(), r, None, 0);
        assert_eq!((w.next_ms, w.deadline_ms()), (20 * 60_000, 20 * 60_000));
        assert!(!w.overdue(20 * 60_000 + 1) && w.overdue(22 * 60_000));
        assert!(Spec::from_json(&json!({"label":"x","inMinutes":5})).is_none());
        assert!(Spec::from_json(&json!({"label":"x","note":"n"})).is_none());
        let at = Spec::from_json(&json!({"label":"x","at":"19:55","note":"n"})).unwrap();
        let now = 1_700_000_000_000;
        let wake = at.wake_ms(now);
        assert!(wake >= now && wake <= now + 24 * 3_600_000);
        assert!(check_allowed(&at, None).is_ok());
        assert!(Spec::from_json(&json!({"label":"x","at":"25:00","note":"n"})).is_none());
    }

    #[test]
    fn matching() {
        let s = spec();
        assert_eq!(evaluate(&s, "Completed\n"), Verdict::Done);
        assert_eq!(evaluate(&s, "failed"), Verdict::Failed);
        assert_eq!(evaluate(&s, "running"), Verdict::Pending);
        assert_eq!(evaluate(&s, "not-completed"), Verdict::Pending);
    }

    #[test]
    fn lifecycle() {
        let mut w = Watch::new("m#0".into(), "c".into(), spec(), None, 0);
        w.record(Ok("running".into()), 1_000);
        assert!(w.running() && w.next_ms == 11_000);
        for i in 0..MAX_ERRORS_IN_ROW {
            assert!(w.running());
            w.record(Err("boom".into()), 2_000 + i as u64);
        }
        assert_eq!(w.state, State::Failed);
        let mut w = Watch::new("m#0".into(), "c".into(), spec(), None, 0);
        w.record(Ok("running".into()), 10 * 60_000);
        assert_eq!(w.state, State::TimedOut);
        let mut w = Watch::new("m#0".into(), "c".into(), spec(), None, 0);
        w.record(Ok("completed".into()), 5_000);
        assert_eq!((w.state, w.reason.as_str()), (State::Done, "returned \"completed\""));
        assert!(!w.overdue(1_000_000));
        let w = Watch::new("m#0".into(), "c".into(), spec(), None, 0);
        assert!(w.overdue(60_000) && !w.overdue(40_000));
    }

    #[test]
    fn claims() {
        assert!(claims_watching("I'm watching it and will report when it completes or fails."));
        assert!(claims_watching("I’ll keep monitoring the rollout."));
        assert!(claims_watching("I'll report back once it's done."));
        assert!(claims_watching("I'll let you know when it finishes."));
        assert!(!claims_watching("The backup completed at 19:40."));
        assert!(!claims_watching("Watch the logs with the Logs tab."));
    }

    #[test]
    fn checks_run() {
        if crate::platform::WINDOWS {
            return;
        }
        assert_eq!(run_check("echo completed").unwrap().trim(), "completed");
        assert!(run_check("echo nope >&2; exit 3").unwrap_err().contains("nope"));
    }
}
