//! One running Rigel at a time (Electron's requestSingleInstanceLock): the first
//! instance listens on a loopback port it records in Rigel's data folder; a later
//! launch connects, asks it to come forward and exits. Loopback TCP works the same
//! on macOS, Linux and Windows.

use std::io::{BufRead, BufReader, Read, Write};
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

/// Send one line to the running instance and return its one-line answer
/// (`rigel watch` hands its watch over this way).
pub fn send(line: &str) -> Result<String, String> {
    let path = crate::prefs::data_file(PORT_FILE).ok_or("no data folder")?;
    let port = std::fs::read_to_string(&path).ok().and_then(|s| s.trim().parse::<u16>().ok()).ok_or("Rigel isn't running")?;
    let mut s = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_secs(2)).map_err(|_| "Rigel isn't running")?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    s.write_all(format!("{line}\n").as_bytes()).map_err(|e| e.to_string())?;
    let mut answer = String::new();
    BufReader::new(s).read_line(&mut answer).map_err(|e| e.to_string())?;
    Ok(answer.trim().to_string())
}

/// Call `show` on the main thread each time a later launch knocks
/// (second-instance); a `watch <json>` line goes to the chat's watch inbox.
pub fn listen(claim: Claim, show: fn(&mut App), cx: &mut App) {
    let Some(listener) = claim.0 else { return };
    let (tx, mut rx) = unbounded::<()>();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
            let mut line = String::new();
            let mut reader = BufReader::new(&conn);
            let _ = reader.by_ref().take(64 * 1024).read_line(&mut line);
            if let Some(json) = line.trim().strip_prefix("watch ") {
                let ok = serde_json::from_str::<serde_json::Value>(json).map(|v| crate::assistant::watch::INBOX.lock().unwrap().push(v)).is_ok();
                let _ = (&conn).write_all(if ok { b"ok\n" } else { b"bad\n" });
                continue;
            }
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
