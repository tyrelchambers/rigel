//! Port-forwards: one `kubectl port-forward` child per forward, bound to
//! 127.0.0.1 on a free local port from 8000 up. Mirrors
//! apps/server/src/portForward.ts. Children are killed when stopped and when
//! the app exits.

use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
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

/// First port from `start` that no live forward holds and that the OS lets us bind.
pub fn free_port(held: &[u16], start: u16) -> Option<u16> {
    (start..=u16::MAX).find(|p| !held.contains(p) && TcpListener::bind(("127.0.0.1", *p)).is_ok())
}

enum Msg {
    Status(u64, Status),
}

pub struct Forwards {
    pub list: Vec<Forward>,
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
        Forwards { list: Vec::new(), next: 1, tx, _quit: quit }
    }

    pub fn find(&self, ns: &str, kind: &str, name: &str, remote: u16) -> Option<&Forward> {
        self.list.iter().find(|f| f.namespace == ns && f.target_kind == kind && f.name == name && f.remote == remote)
    }

    pub fn live(&self) -> usize {
        self.list.iter().filter(|f| !matches!(f.status, Status::Failed(_))).count()
    }

    pub fn start(&mut self, context: &str, ns: &str, kind: &'static str, name: &str, remote: u16, cx: &mut Context<Self>) {
        // A failed forward for the same target is replaced.
        self.list.retain(|f| !(f.namespace == ns && f.target_kind == kind && f.name == name && f.remote == remote));
        let held: Vec<u16> = self.list.iter().filter(|f| !matches!(f.status, Status::Failed(_))).map(|f| f.local).collect();
        let id = self.next;
        self.next += 1;
        let Some(local) = free_port(&held, START_PORT) else {
            self.list.push(Forward { id, namespace: ns.into(), target_kind: kind, name: name.into(), local: 0, remote, status: Status::Failed("no free local port".into()), child: Default::default() });
            cx.notify();
            return;
        };
        let child_slot: Arc<Mutex<Option<Child>>> = Default::default();
        self.list.push(Forward { id, namespace: ns.into(), target_kind: kind, name: name.into(), local, remote, status: Status::Starting, child: child_slot.clone() });
        let argv = args(context, kind, name, ns, local, remote);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let spawned = Command::new(crate::actions::find_program("kubectl"))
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

    #[test]
    fn skips_held_ports() {
        let p = free_port(&[START_PORT, START_PORT + 1], START_PORT).unwrap();
        assert!(p >= START_PORT + 2);
    }
}
