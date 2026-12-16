//! Port-forwards: one `kubectl port-forward` child per forward, bound to
//! 127.0.0.1 on a free local port from 8000 up. Mirrors
//! apps/server/src/portForward.ts. Children are killed when stopped and when
//! the app exits.

use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::Context;

pub const START_PORT: u16 = 8000;

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Starting,
    Running,
    Failed(String),
}

pub struct Forward {
    pub id: u64,
    pub namespace: String,
    /// "svc" or "pod"
    pub target_kind: &'static str,
    pub name: String,
    pub local: u16,
    pub remote: u16,
    pub status: Status,
    child: Arc<Mutex<Option<Child>>>,
}

impl Forward {
    pub fn url(&self) -> String {
        format!("http://localhost:{}", self.local)
    }
}

/// kubectl args after the binary, same order as buildPortForwardArgs.
pub fn args(context: &str, kind: &str, name: &str, ns: &str, local: u16, remote: u16) -> Vec<String> {
    let mut v = Vec::new();
    if !context.is_empty() {
        v.extend(["--context".to_string(), context.to_string()]);
    }
    v.extend(["port-forward".into(), format!("{kind}/{name}"), format!("{local}:{remote}"), "-n".into(), ns.to_string()]);
    v
}

/// What the port-forward dialog forwards to (PortForwardTarget).
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub namespace: String,
    /// "svc" or "pod"
    pub kind: &'static str,
    pub name: String,
    pub remote: u16,
}

/// The local port the dialog suggests: the remote port itself
/// (buildLocalPortDefault).
pub fn default_local(remote: u16) -> u16 {
    if remote >= 1 { remote } else { START_PORT }
}

/// The dialog's local-port check (validateLocalPort): required, a number,
/// 1-65535 and not held by a forward that hasn't failed.
pub fn validate_local(value: &str, forwards: &[Forward]) -> Result<u16, String> {
    let v = value.trim();
    if v.is_empty() {
        return Err("Local port is required".into());
    }
    if !v.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Local port must be a number".into());
    }
    let port = v.parse::<u64>().unwrap_or(u64::MAX);
    if !(1..=65535).contains(&port) {
        return Err("Local port must be between 1 and 65535".into());
    }
    if forwards.iter().any(|f| !matches!(f.status, Status::Failed(_)) && u64::from(f.local) == port) {
        return Err(format!("Port {port} is already in use by another forward"));
    }
    Ok(port as u16)
}

/// First port from `start` that no live forward holds and that the OS lets us bind.
pub fn free_port(held: &[u16], start: u16) -> Option<u16> {
    (start..=u16::MAX).find(|p| !held.contains(p) && TcpListener::bind(("127.0.0.1", *p)).is_ok())
}

enum Msg {
    Status(u64, Status),
}

/// The open port-forward dialog (PortForwardDialog.tsx).
pub struct Dialog {
    pub target: Target,
    pub input: gpui::Entity<crate::input::TextInput>,
    /// Start was pressed: the dialog follows the forward's status.
    pub started: bool,
    pub _sub: gpui::Subscription,
}

pub struct Forwards {
    pub list: Vec<Forward>,
    pub dialog: Option<Dialog>,
    next: u64,
    tx: UnboundedSender<Msg>,
    _quit: gpui::Subscription,
}

impl Forwards {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = unbounded::<Msg>();
        cx.spawn(async move |this, cx| {
            while let Some(Msg::Status(id, st)) = rx.next().await {
                if this
                    .update(cx, |f, cx| {
                        if let Some(fw) = f.list.iter_mut().find(|x| x.id == id) {
                            fw.status = st;
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        // Quit doesn't drop entities, so stop the children explicitly.
        let quit = cx.on_app_quit(|this: &mut Forwards, _| {
            for f in this.list.drain(..) {
                kill(&f.child);
            }
            async {}
        });
        Forwards { list: Vec::new(), dialog: None, next: 1, tx, _quit: quit }
    }

    pub fn find(&self, ns: &str, kind: &str, name: &str, remote: u16) -> Option<&Forward> {
        self.list.iter().find(|f| f.namespace == ns && f.target_kind == kind && f.name == name && f.remote == remote)
    }

    pub fn live(&self) -> usize {
        self.list.iter().filter(|f| !matches!(f.status, Status::Failed(_))).count()
    }

    /// Starts a forward on `local`, or on the first free port from 8000 when None.
    pub fn start(&mut self, context: &str, ns: &str, kind: &'static str, name: &str, remote: u16, local: Option<u16>, cx: &mut Context<Self>) {
        // A failed forward for the same target is replaced.
        self.list.retain(|f| !(f.namespace == ns && f.target_kind == kind && f.name == name && f.remote == remote));
        let held: Vec<u16> = self.list.iter().filter(|f| !matches!(f.status, Status::Failed(_))).map(|f| f.local).collect();
        let id = self.next;
        self.next += 1;
        let Some(local) = local.or_else(|| free_port(&held, START_PORT)) else {
            self.list.push(Forward { id, namespace: ns.into(), target_kind: kind, name: name.into(), local: 0, remote, status: Status::Failed("no free local port".into()), child: Default::default() });
            cx.notify();
            return;
        };
        let child_slot: Arc<Mutex<Option<Child>>> = Default::default();
        self.list.push(Forward { id, namespace: ns.into(), target_kind: kind, name: name.into(), local, remote, status: Status::Starting, child: child_slot.clone() });
        let argv = args(context, kind, name, ns, local, remote);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let spawned = crate::actions::command("kubectl")
                .args(&argv)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();
            let mut child = match spawned {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.unbounded_send(Msg::Status(id, Status::Failed(format!("could not start kubectl: {e}"))));
                    return;
                }
            };
            let stdout = child.stdout.take();
            let mut stderr = child.stderr.take();
            *child_slot.lock().unwrap() = Some(child);
            if let Some(out) = stdout {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if line.starts_with("Forwarding from") {
                        let _ = tx.unbounded_send(Msg::Status(id, Status::Running));
                    }
                }
            }
            // stdout closed: kubectl exited (or was stopped).
            let mut err = String::new();
            if let Some(e) = stderr.as_mut() {
                let _ = e.read_to_string(&mut err);
            }
            let stopped = child_slot.lock().unwrap().take().map(|mut c| c.wait().ok()).is_none();
            if !stopped {
                let msg = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("kubectl port-forward exited").to_string();
                let _ = tx.unbounded_send(Msg::Status(id, Status::Failed(msg)));
            }
        });
        cx.notify();
    }

    pub fn stop(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(i) = self.list.iter().position(|f| f.id == id) {
            let f = self.list.remove(i);
            kill(&f.child);
        }
        cx.notify();
    }
}

fn kill(slot: &Arc<Mutex<Option<Child>>>) {
    if let Some(mut c) = slot.lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

impl Drop for Forwards {
    fn drop(&mut self) {
        for f in &self.list {
            kill(&f.child);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_matches_electron() {
        assert_eq!(args("prod", "svc", "web", "shop", 8000, 80).join(" "), "--context prod port-forward svc/web 8000:80 -n shop");
        assert_eq!(args("", "pod", "web-1", "shop", 8001, 8080).join(" "), "port-forward pod/web-1 8001:8080 -n shop");
    }

    fn held(local: u16, status: Status) -> Forward {
        Forward { id: 1, namespace: "ns".into(), target_kind: "svc", name: "web".into(), local, remote: 80, status, child: Default::default() }
    }

    #[test]
    fn local_port_rules_match_electron() {
        let live = [held(8080, Status::Running), held(9000, Status::Failed("x".into()))];
        assert_eq!(validate_local(" 3000 ", &live), Ok(3000));
        assert_eq!(validate_local("", &live).unwrap_err(), "Local port is required");
        assert_eq!(validate_local("80a", &live).unwrap_err(), "Local port must be a number");
        assert_eq!(validate_local("0", &live).unwrap_err(), "Local port must be between 1 and 65535");
        assert_eq!(validate_local("70000", &live).unwrap_err(), "Local port must be between 1 and 65535");
        assert_eq!(validate_local("8080", &live).unwrap_err(), "Port 8080 is already in use by another forward");
        assert_eq!(validate_local("9000", &live), Ok(9000));
        assert_eq!(default_local(5432), 5432);
    }

    #[test]
    fn skips_held_ports() {
        let p = free_port(&[START_PORT, START_PORT + 1], START_PORT).unwrap();
        assert!(p >= START_PORT + 2);
    }
}
