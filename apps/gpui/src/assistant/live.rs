//! One long-lived Claude Code process per chat conversation, like Claude Code
//! itself keeps one per session. The CLI runs in stream-json input mode: each
//! user turn is a JSON line on stdin, and the process stays up between turns,
//! so background commands keep running and, when they finish, the CLI starts a
//! turn of its own; that output reaches the chat through the conversation's
//! idle sink. Other agents still run one process per reply (bridge::start).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedSender;
use serde_json::{Value, json};

use super::bridge::{AgentEvent, TurnOpts, map_event};

/// A process that has been idle this long is closed; the next message resumes
/// the conversation in a fresh one.
const IDLE_CLOSE: Duration = Duration::from_secs(15 * 60);

/// What a process was started with; a change means a new process (the flags
/// and the hook's environment are fixed at spawn).
#[derive(Clone, PartialEq, Debug)]
pub struct Key {
    pub context: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub read_contexts: Vec<String>,
    pub ssh_hosts: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl Key {
    pub fn of(opts: &TurnOpts, env: &[(String, String)]) -> Key {
        Key {
            context: opts.context.clone(),
            model: opts.model.clone(),
            effort: opts.effort.clone(),
            read_contexts: opts.read_contexts.clone(),
            ssh_hosts: opts.ssh_hosts.clone(),
            env: env.to_vec(),
        }
    }
}

struct Live {
    key: Key,
    child: Child,
    stdin: ChildStdin,
    /// Where events go: the running turn's sender, else the idle sink.
    route: Arc<Mutex<Route>>,
    last_used: Instant,
}

#[derive(Default)]
struct Route {
    turn: Option<UnboundedSender<AgentEvent>>,
    /// The CLI is mid-turn (ours or one it started for a background task).
    busy: bool,
    /// Background commands still running; the process isn't idle while any are.
    tasks: usize,
}

#[derive(Default)]
struct Registry {
    lives: HashMap<String, Live>,
    /// Per conversation: where output the CLI produces on its own goes.
    idle: HashMap<String, UnboundedSender<AgentEvent>>,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| {
        // Close processes that sat idle too long.
        thread::spawn(|| loop {
            thread::sleep(Duration::from_secs(60));
            let mut r = registry().lock().unwrap();
            let stale: Vec<String> = r
                .lives
                .iter()
                .filter(|(_, l)| {
                    let route = l.route.lock().unwrap();
                    !route.busy && route.tasks == 0 && l.last_used.elapsed() > IDLE_CLOSE
                })
                .map(|(k, _)| k.clone())
                .collect();
            for k in stale {
                if let Some(mut l) = r.lives.remove(&k) {
                    let _ = l.child.kill();
                }
            }
        });
        Mutex::new(Registry::default())
    })
}

/// Where output the CLI starts by itself (a background command finishing) goes
/// for `conversation`. The chat registers one per open conversation.
pub fn set_idle_sink(conversation: &str, tx: UnboundedSender<AgentEvent>) {
    registry().lock().unwrap().idle.insert(conversation.into(), tx);
}

/// End a conversation's process (its chat was deleted or reset).
pub fn close(conversation: &str) {
    let mut r = registry().lock().unwrap();
    r.idle.remove(conversation);
    if let Some(mut l) = r.lives.remove(conversation) {
        let _ = l.child.kill();
    }
}

/// Interrupt the turn running in `conversation`'s process without ending the
/// session (the CLI's `interrupt` control request).
pub fn interrupt(conversation: &str) {
    let mut r = registry().lock().unwrap();
    if let Some(l) = r.lives.get_mut(conversation) {
        let req = json!({"type": "control_request", "request_id": format!("int-{}", now_ms()), "request": {"subtype": "interrupt"}});
        let _ = writeln!(l.stdin, "{req}");
        let _ = l.stdin.flush();
    }
}

/// Whether `conversation`'s process is in the middle of a turn.
pub fn busy(conversation: &str) -> bool {
    registry().lock().unwrap().lives.get(conversation).is_some_and(|l| l.route.lock().unwrap().busy)
}

/// Run one user turn in `conversation`'s process, starting (or restarting) it
/// as needed. Returns once the turn's result arrives; its events go to `tx`.
/// `argv` is the CLI command line for a fresh process (it includes `--resume`
/// when the conversation already has a session).
pub fn turn(conversation: &str, prompt: &str, key: Key, argv: Vec<String>, cwd: Option<PathBuf>, tx: UnboundedSender<AgentEvent>) -> Result<(), String> {
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    // A turn the CLI started itself (a background command finished) runs to
    // its end first, so its output isn't taken for this turn's.
    while busy(conversation) {
        thread::sleep(Duration::from_millis(200));
    }
    {
        let mut r = registry().lock().unwrap();
        let alive = r.lives.get_mut(conversation).is_some_and(|l| l.key == key && l.child.try_wait().ok().flatten().is_none());
        if !alive {
            if let Some(mut old) = r.lives.remove(conversation) {
                let _ = old.child.kill();
            }
            let live = spawn(conversation, key, &argv, cwd)?;
            r.lives.insert(conversation.into(), live);
        }
        let l = r.lives.get_mut(conversation).expect("just inserted");
        l.last_used = Instant::now();
        {
            let mut route = l.route.lock().unwrap();
            route.turn = Some(forward_until_end(tx, done_tx));
            route.busy = true;
        }
        let msg = json!({"type": "user", "message": {"role": "user", "content": prompt}});
        let written = writeln!(l.stdin, "{msg}").and_then(|_| l.stdin.flush()).is_ok();
        if !written {
            {
                let mut route = l.route.lock().unwrap();
                route.turn = None;
                route.busy = false;
            }
            if let Some(mut dead) = r.lives.remove(conversation) {
                let _ = dead.child.kill();
            }
            return Err("The assistant process stopped unexpectedly. Send your message again.".into());
        }
    }
    let _ = done_rx.recv();
    if let Some(l) = registry().lock().unwrap().lives.get_mut(conversation) {
        l.last_used = Instant::now();
    }
    Ok(())
}

/// A sender that passes events to `tx` and signals `done` after the turn's
/// last event (Done or Error).
fn forward_until_end(tx: UnboundedSender<AgentEvent>, done: std::sync::mpsc::Sender<()>) -> UnboundedSender<AgentEvent> {
    let (fwd, mut rx) = futures::channel::mpsc::unbounded::<AgentEvent>();
    thread::spawn(move || {
        while let Some(e) = futures::executor::block_on(futures::StreamExt::next(&mut rx)) {
            let last = matches!(e, AgentEvent::Done | AgentEvent::Error(_));
            let _ = tx.unbounded_send(e);
            if last {
                break;
            }
        }
        let _ = done.send(());
    });
    fwd
}

fn spawn(conversation: &str, key: Key, argv: &[String], cwd: Option<PathBuf>) -> Result<Live, String> {
    let mut cmd = Command::new(crate::platform::resolve(&argv[0]));
    cmd.args(&argv[1..]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.envs(key.env.iter().map(|(k, v)| (k, v)));
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd.spawn().map_err(|e| super::guard::spawn_error(&argv[0], &e))?;
    let stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let stderr_text = Arc::new(Mutex::new(String::new()));
    {
        let s = stderr_text.clone();
        thread::spawn(move || {
            let mut b = Vec::new();
            let _ = stderr.read_to_end(&mut b);
            *s.lock().unwrap() = String::from_utf8_lossy(&b).into_owned();
        });
    }
    let route: Arc<Mutex<Route>> = Arc::default();
    let r2 = route.clone();
    let conv = conversation.to_string();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        while reader.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
            let line = String::from_utf8_lossy(&buf).into_owned();
            buf.clear();
            let Ok(ev) = serde_json::from_str::<Value>(line.trim()) else { continue };
            deliver(&conv, &r2, &ev);
        }
        // The process ended: finish any open turn and forget it.
        let open = {
            let mut route = r2.lock().unwrap();
            route.busy = false;
            route.turn.take()
        };
        if let Some(tx) = open {
            let err = stderr_text.lock().unwrap().trim().to_string();
            let msg = if err.is_empty() { "The assistant process stopped unexpectedly.".to_string() } else { super::bridge::clip(&err) };
            let _ = tx.unbounded_send(AgentEvent::Error(msg));
        }
        let mut r = registry().lock().unwrap();
        if r.lives.get(&conv).is_some_and(|l| Arc::ptr_eq(&l.route, &r2)) {
            r.lives.remove(&conv);
        }
    });
    Ok(Live { key, child, stdin, route, last_used: Instant::now() })
}

/// Route one stream-json event to the running turn, or to the idle sink when
/// the CLI started the turn itself.
fn deliver(conversation: &str, route: &Mutex<Route>, ev: &Value) {
    let ty = ev["type"].as_str().unwrap_or("");
    if ty == "system" && ev["subtype"] == "background_tasks_changed" {
        route.lock().unwrap().tasks = ev["tasks"].as_array().map_or(0, Vec::len);
        return;
    }
    // A resume id the CLI can't find: say so once; the process carries on fresh.
    if ty == "result" && ev["startup_failure_reason"] == "resume_target_not_found" {
        return;
    }
    let events = map_event(ev);
    if events.is_empty() && !(ty == "system" && ev["subtype"] == "init") {
        return;
    }
    // Lock order is registry, then route (as in `turn`): read the idle sink first.
    let idle = registry().lock().unwrap().idle.get(conversation).cloned();
    let mut r = route.lock().unwrap();
    // An interrupted turn ends with an error result; that's the user's Stop.
    let interrupted = ty == "result" && ev["subtype"] == "error_during_execution";
    let target = r.turn.clone().or(idle);
    if ty == "system" && ev["subtype"] == "init" {
        r.busy = true;
    }
    let Some(tx) = target else {
        if ty == "result" {
            r.busy = false;
        }
        return;
    };
    for e in events {
        let e = if interrupted && matches!(e, AgentEvent::Error(_)) { AgentEvent::Done } else { e };
        let _ = tx.unbounded_send(e);
    }
    if ty == "result" {
        r.busy = false;
        r.turn = None;
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}
