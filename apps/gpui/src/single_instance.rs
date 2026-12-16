//! One running Rigel at a time (Electron's requestSingleInstanceLock): the first
//! instance listens on a loopback port it records in Rigel's data folder; a later
//! launch connects, asks it to come forward and exits. Loopback TCP works the same
//! on macOS, Linux and Windows.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::App;

const PORT_FILE: &str = "gpui.port";

/// This instance's claim; it holds the listener when the socket could be bound.
pub struct Claim(Option<TcpListener>);

/// None when another instance is running (it was asked to show its window).
pub fn claim() -> Option<Claim> {
    let Some(path) = crate::prefs::data_file(PORT_FILE) else {
        return Some(Claim(None));
    };
    let recorded = std::fs::read_to_string(&path).ok().and_then(|s| s.trim().parse::<u16>().ok());
    if let Some(port) = recorded {
        let addr = (Ipv4Addr::LOCALHOST, port).into();
        if let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
            let _ = s.write_all(b"show\n");
            return None;
        }
    }
    // Nobody answered: a stale port from an instance that didn't exit cleanly.
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|l| Ok((l.local_addr()?.port(), l))) {
        Ok((port, l)) => {
            let _ = std::fs::write(&path, port.to_string());
            Some(Claim(Some(l)))
        }
        Err(e) => {
            log::warn!("single-instance port: {e}");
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
        if let Some(p) = crate::prefs::data_file(PORT_FILE) {
            let _ = std::fs::remove_file(p);
        }
    })
    .detach();
}
