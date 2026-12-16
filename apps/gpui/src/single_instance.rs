//! One running Rigel at a time (Electron's requestSingleInstanceLock): the first
//! instance listens on a socket in Rigel's data folder; a later launch connects,
//! asks it to come forward and exits.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::App;

const SOCKET: &str = "gpui.sock";

/// This instance's claim; it holds the listener when the socket could be bound.
pub struct Claim(Option<UnixListener>);

/// None when another instance is running (it was asked to show its window).
pub fn claim() -> Option<Claim> {
    let Some(path) = crate::prefs::data_file(SOCKET) else {
        return Some(Claim(None));
    };
    if let Ok(mut s) = UnixStream::connect(&path) {
        let _ = s.write_all(b"show\n");
        return None;
    }
    // Nobody answered: a stale socket from an instance that didn't exit cleanly.
    let _ = std::fs::remove_file(&path);
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    match UnixListener::bind(&path) {
        Ok(l) => Some(Claim(Some(l))),
        Err(e) => {
            log::warn!("single-instance socket: {e}");
            Some(Claim(None))
        }
    }
}

/// Call `show` on the main thread each time a later launch knocks (second-instance).
pub fn listen(claim: Claim, show: fn(&mut App), cx: &mut App) {
    let Some(listener) = claim.0 else { return };
    let (tx, mut rx) = unbounded::<()>();
    std::thread::spawn(move || {
        for mut conn in listener.incoming().flatten() {
            let mut buf = [0u8; 16];
            let _ = conn.read(&mut buf);
            if tx.unbounded_send(()).is_err() {
                return;
            }
        }
    });
    cx.spawn(async move |cx| {
        while rx.next().await.is_some() {
            let _ = cx.update(show);
        }
    })
    .detach();
    cx.on_app_quit(|_| async {
        if let Some(p) = crate::prefs::data_file(SOCKET) {
            let _ = std::fs::remove_file(p);
        }
    })
    .detach();
}
