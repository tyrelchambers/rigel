//! Notification channels (Settings → Channels) and alert rules: the domain logic
//! and the cluster/HTTP calls behind them.
//!
//! Ports, in one place:
//!  - packages/k8s/src/channels.ts, signal.ts, matrix.ts, alerts.ts (pure helpers
//!    over the `assistant-config` ConfigMap data),
//!  - the server's `setSignal` / `setMatrix` / `setChannel` / `saveAlert` writes
//!    (apps/server/src/assistant.ts: read-modify-write of `assistant-config`),
//!  - POST /api/channels (Discord/Slack test send), /api/signal (bridge proxy
//!    over a short-lived port-forward) and /api/matrix (homeserver calls).
//!
//! Everything here is blocking: call it from a background task.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

use crate::actions::find_program;

// ── channel descriptors (channels.ts) ────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChannelId {
    Signal,
    Matrix,
    Discord,
    Slack,
    Webhook,
}

/// CHANNEL_ORDER: the stable order every list and the allowlist value use.
pub const CHANNEL_ORDER: [ChannelId; 5] = [ChannelId::Signal, ChannelId::Matrix, ChannelId::Discord, ChannelId::Slack, ChannelId::Webhook];

pub const NOTIFY_CHANNELS_KEY: &str = "notifyChannels";
const SIGNAL_KEYS: [&str; 3] = ["signalApiUrl", "signalNumber", "signalRecipients"];
const MATRIX_KEYS: [&str; 4] = ["matrixHomeserverUrl", "matrixUserId", "matrixRoomId", "matrixAllowedSenders"];

pub type ConfigData = BTreeMap<String, String>;

impl ChannelId {
    pub fn id(self) -> &'static str {
        match self {
            ChannelId::Signal => "signal",
            ChannelId::Matrix => "matrix",
            ChannelId::Discord => "discord",
            ChannelId::Slack => "slack",
            ChannelId::Webhook => "webhook",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        CHANNEL_ORDER.into_iter().find(|c| c.id() == s)
    }
    pub fn label(self) -> &'static str {
        match self {
            ChannelId::Signal => "Signal",
            ChannelId::Matrix => "Matrix",
            ChannelId::Discord => "Discord",
            ChannelId::Slack => "Slack",
            ChannelId::Webhook => "Generic webhook",
        }
    }
    /// Two-way chat channels keep their own connect flows (setSignal/setMatrix).
    pub fn chat(self) -> bool {
        matches!(self, ChannelId::Signal | ChannelId::Matrix)
    }
    pub fn config_keys(self) -> &'static [&'static str] {
        match self {
            ChannelId::Signal => &SIGNAL_KEYS,
            ChannelId::Matrix => &MATRIX_KEYS,
            ChannelId::Discord => &["discordWebhookUrl"],
            ChannelId::Slack => &["slackWebhookUrl"],
            ChannelId::Webhook => &["webhookUrl"],
        }
    }
    pub fn is_configured(self, d: &ConfigData) -> bool {
        match self {
            ChannelId::Signal => has_saved_number(d),
            ChannelId::Matrix => matrix_connected(d),
            _ => non_empty(d, self.config_keys()[0]),
        }
    }
    /// Clears every key the channel owns.
    pub fn disconnect_updates(self) -> ConfigData {
        self.config_keys().iter().map(|k| (k.to_string(), String::new())).collect()
    }
}

fn get<'a>(d: &'a ConfigData, k: &str) -> &'a str {
    d.get(k).map(String::as_str).unwrap_or("")
}

fn non_empty(d: &ConfigData, k: &str) -> bool {
    !get(d, k).trim().is_empty()
}

pub fn connected_channels(d: &ConfigData) -> Vec<ChannelId> {
    CHANNEL_ORDER.into_iter().filter(|c| c.is_configured(d)).collect()
}

/// `notifyChannels`, or None when the key is absent (a legacy install).
pub fn parse_notify_allowlist(d: &ConfigData) -> Option<Vec<ChannelId>> {
    let raw = d.get(NOTIFY_CHANNELS_KEY)?;
    let seen: Vec<ChannelId> = raw.split(',').filter_map(|s| ChannelId::parse(s.trim())).collect();
    Some(CHANNEL_ORDER.into_iter().filter(|c| seen.contains(c)).collect())
}

/// The channels that get alert/remediation broadcasts.
pub fn notify_enabled_channels(d: &ConfigData) -> Vec<ChannelId> {
    let complete = connected_channels(d);
    match parse_notify_allowlist(d) {
        None => complete,
        Some(allow) => complete.into_iter().filter(|c| allow.contains(c)).collect(),
    }
}

/// The `notifyChannels` patch for toggling one channel, materializing the
/// current effective set first when the key is still absent.
pub fn set_notify_allowlist(d: &ConfigData, channel: ChannelId, enabled: bool) -> ConfigData {
    let mut next = parse_notify_allowlist(d).unwrap_or_else(|| connected_channels(d));
    if enabled {
        if !next.contains(&channel) {
            next.push(channel);
        }
    } else {
        next.retain(|c| *c != channel);
    }
    let value = CHANNEL_ORDER.into_iter().filter(|c| next.contains(c)).map(ChannelId::id).collect::<Vec<_>>().join(",");
    ConfigData::from([(NOTIFY_CHANNELS_KEY.to_string(), value)])
}

/// Server `setChannelUpdates`: the channel's own config keys (url channels
/// only) and/or its notify toggle.
pub fn set_channel_updates(channel: ChannelId, data: &ConfigData, notify: Option<bool>, existing: &ConfigData) -> Result<ConfigData, String> {
    if !data.is_empty() && channel.chat() {
        return Err("setChannel cannot write config for signal/matrix; use setSignal/setMatrix".into());
    }
    let allowed = channel.config_keys();
    let mut out: ConfigData = data.iter().filter(|(k, _)| allowed.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    if let Some(on) = notify {
        out.extend(set_notify_allowlist(existing, channel, on));
    }
    Ok(out)
}

// ── Signal (signal.ts) ──────────────────────────────────────────────────────

pub const SIGNAL_BRIDGE_NAME: &str = "signal-cli-rest";
pub const SIGNAL_BRIDGE_PORT: u16 = 8080;
pub const SIGNAL_DEVICE_NAME: &str = "rigel";
/// Local tunnel port (avoids the 8080 collision).
const SIGNAL_LOCAL_PORT: u16 = 18099;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalStatus {
    NotDeployed,
    Deploying,
    Starting,
    Ready,
    Linked,
}

impl SignalStatus {
    pub fn derive(bridge_ready_replicas: Option<i64>, has_saved_number: bool, applying: bool) -> Self {
        if applying {
            return SignalStatus::Deploying;
        }
        match bridge_ready_replicas {
            None => SignalStatus::NotDeployed,
            Some(n) if n < 1 => SignalStatus::Starting,
            _ if has_saved_number => SignalStatus::Linked,
            _ => SignalStatus::Ready,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            SignalStatus::NotDeployed => "Bridge not deployed",
            SignalStatus::Deploying => "Deploying bridge…",
            SignalStatus::Starting => "Bridge starting…",
            SignalStatus::Ready => "Bridge ready — link a phone",
            SignalStatus::Linked => "Linked",
        }
    }
    /// gray / amber / blue / green.
    pub fn color(self) -> &'static str {
        match self {
            SignalStatus::NotDeployed => "gray",
            SignalStatus::Deploying | SignalStatus::Starting => "amber",
            SignalStatus::Ready => "blue",
            SignalStatus::Linked => "green",
        }
    }
}

pub fn has_saved_number(d: &ConfigData) -> bool {
    non_empty(d, "signalNumber")
}

/// "+1555, , +1666" → ["+1555", "+1666"].
pub fn parse_recipients(raw: &str) -> Vec<String> {
    raw.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

fn ns_or_default(ns: &str) -> &str {
    let t = ns.trim();
    if t.is_empty() { "default" } else { t }
}

pub fn signal_api_url(ns: &str) -> String {
    format!("http://signal-cli-rest.{}.svc.cluster.local:8080", ns_or_default(ns))
}

/// The bridge manifest (PVC + Deployment + Service), byte-identical to signal.ts.
pub fn signal_bridge_manifest(namespace: &str) -> String {
    let ns = ns_or_default(namespace);
    format!(
        "apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: signal-cli-data
  namespace: {ns}
  labels:
    app.kubernetes.io/managed-by: rigel-assistant
spec:
  accessModes: [ReadWriteOnce]
  resources:
    requests:
      storage: 1Gi
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: signal-cli-rest
  namespace: {ns}
  labels:
    app.kubernetes.io/name: signal-cli-rest
    app.kubernetes.io/managed-by: rigel-assistant
spec:
  replicas: 1
  strategy:
    type: Recreate
  selector:
    matchLabels:
      app.kubernetes.io/name: signal-cli-rest
  template:
    metadata:
      labels:
        app.kubernetes.io/name: signal-cli-rest
    spec:
      containers:
        - name: signal-cli-rest-api
          image: bbernhard/signal-cli-rest-api:latest
          imagePullPolicy: IfNotPresent
          env:
            - name: MODE
              value: native
          ports:
            - containerPort: 8080
          volumeMounts:
            - name: data
              mountPath: /home/.local/share/signal-cli
          resources:
            requests:
              cpu: 25m
              memory: 128Mi
            limits:
              memory: 512Mi
      volumes:
        - name: data
          persistentVolumeClaim:
            claimName: signal-cli-data
---
apiVersion: v1
kind: Service
metadata:
  name: signal-cli-rest
  namespace: {ns}
  labels:
    app.kubernetes.io/managed-by: rigel-assistant
spec:
  selector:
    app.kubernetes.io/name: signal-cli-rest
  ports:
    - port: 8080
      targetPort: 8080
"
    )
}

/// setSignal: only the provided fields.
pub fn signal_config_updates(api_url: &str, number: &str, recipients: &str) -> ConfigData {
    ConfigData::from([
        ("signalApiUrl".to_string(), api_url.to_string()),
        ("signalNumber".to_string(), number.to_string()),
        ("signalRecipients".to_string(), recipients.to_string()),
    ])
}

// ── Matrix (matrix.ts) ──────────────────────────────────────────────────────

pub const MATRIX_SECRET_NAME: &str = "rigel-matrix-token";
pub const MATRIX_ACCESS_TOKEN_KEY: &str = "accessToken";

pub fn matrix_connected(d: &ConfigData) -> bool {
    non_empty(d, "matrixHomeserverUrl") && non_empty(d, "matrixUserId") && non_empty(d, "matrixRoomId")
}

/// Comma/newline separated → trimmed list.
pub fn parse_allowed_senders(raw: &str) -> Vec<String> {
    raw.split([',', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

pub fn matrix_config_updates(homeserver: &str, user_id: &str, room_id: &str, allowed: &str) -> ConfigData {
    ConfigData::from([
        ("matrixHomeserverUrl".to_string(), homeserver.to_string()),
        ("matrixUserId".to_string(), user_id.to_string()),
        ("matrixRoomId".to_string(), room_id.to_string()),
        ("matrixAllowedSenders".to_string(), allowed.to_string()),
    ])
}

pub fn normalize_homeserver(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_string()
}

/// "https://matrix.example.com/" → "matrix.example.com/"; as the web's
/// `.replace(/^https?:\/\//, "")`.
pub fn strip_scheme(url: &str) -> &str {
    url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url)
}

/// encodeURIComponent, plus '!' → %21 (room ids start with '!').
pub fn encode_room_id(room: &str) -> String {
    let mut out = String::new();
    for b in room.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'*' | b'\'' | b'(' | b')' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PollResult {
    pub user_messaged: bool,
    pub bot_replied: bool,
}

/// `evaluatePoll`: a user (allowed, not the bot) spoke, and the bot replied after.
pub fn evaluate_poll(events: &[Value], bot: &str, allowed: &[String]) -> PollResult {
    let msgs: Vec<(&str, f64)> = events
        .iter()
        .filter(|e| e["type"] == "m.room.message")
        .filter_map(|e| Some((e["sender"].as_str()?, e["origin_server_ts"].as_f64()?)))
        .collect();
    let first_user = msgs.iter().filter(|(s, _)| allowed.iter().any(|a| a == s) && *s != bot).map(|(_, ts)| *ts).fold(None, |m: Option<f64>, t| Some(m.map_or(t, |m| m.min(t))));
    let Some(first) = first_user else { return PollResult::default() };
    PollResult { user_messaged: true, bot_replied: msgs.iter().any(|(s, ts)| *s == bot && *ts > first) }
}

/// The wizard's error frames (classifyError in MatrixConnectModal.tsx).
#[derive(Clone, Debug, PartialEq)]
pub struct ErrInfo {
    pub title: &'static str,
    pub icon: &'static str,
    pub lead: &'static str,
    pub cause: String,
    pub detail: String,
}

pub fn classify_error(message: &str, homeserver: &str) -> ErrInfo {
    let m = message.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| m.contains(w));
    let token_invalid = m.contains("token") && m.contains("invalid");
    if token_invalid || has(&["forbidden", "unauthor", "m_forbidden", "access token", "password", "login", "auth"]) {
        return ErrInfo {
            title: "Authentication failed",
            icon: "lock",
            lead: "Rigel couldn't sign in as @rigel.",
            cause: "The homeserver rejected the credentials. Generate a fresh access token, or switch to username and password.".into(),
            detail: message.into(),
        };
    }
    if has(&["timeout", "timed out", "dial", "econn", "enotfound", "unreachable", "network", "fetch failed", "getaddrinfo", "refused", "resolve host", "connect to", "could not reach", "tunnel failed"]) {
        let hs = if homeserver.is_empty() { "The homeserver" } else { homeserver };
        return ErrInfo {
            title: "Homeserver unreachable",
            icon: "wifi-off",
            lead: "Rigel can't reach the homeserver.",
            cause: format!("{hs} didn't respond. Check the URL and that the homeserver is reachable from this machine."),
            detail: message.into(),
        };
    }
    ErrInfo {
        title: "Couldn't connect",
        icon: "triangle-alert",
        lead: "Rigel couldn't finish connecting.",
        cause: "The homeserver returned an unexpected error. Review the details below and try again.".into(),
        detail: message.into(),
    }
}

// ── HTTP (curl; credentials and bodies on stdin, never argv) ─────────────────

/// Quote a value for a curl config file.
fn curl_quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// The curl config the request is sent with (`curl -K -`).
pub fn curl_config(method: &str, url: &str, headers: &[(&str, String)], body: Option<&Value>) -> String {
    let mut cfg = format!("request = {}\nurl = {}\n", curl_quote(method), curl_quote(url));
    for (k, v) in headers {
        cfg.push_str(&format!("header = {}\n", curl_quote(&format!("{k}: {v}"))));
    }
    if let Some(b) = body {
        cfg.push_str("header = \"Content-Type: application/json\"\n");
        cfg.push_str(&format!("data-binary = {}\n", curl_quote(&b.to_string())));
    }
    cfg
}

pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).trim().to_string()
    }
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

/// One HTTP request. Err is a transport failure (DNS, refused, timeout).
pub fn http(method: &str, url: &str, headers: &[(&str, String)], body: Option<&Value>) -> Result<HttpResponse, String> {
    let mut child = Command::new(find_program("curl"))
        .args(["-sS", "--max-time", "20", "-A", "rigel", "-K", "-", "-w", "\n%{http_code}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start curl: {e}"))?;
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(curl_config(method, url, headers, body).as_bytes());
    }
    let o = child.wait_with_output().map_err(|e| e.to_string())?;
    let mut out = o.stdout;
    // `-w "\n%{http_code}"` puts the status on the last line.
    let code: u16 = match out.iter().rposition(|b| *b == b'\n') {
        Some(nl) => {
            let c = String::from_utf8_lossy(&out[nl + 1..]).trim().parse().unwrap_or(0);
            out.truncate(nl);
            c
        }
        None => 0,
    };
    if code == 0 {
        let err = String::from_utf8_lossy(&o.stderr).trim().trim_start_matches("curl: ").to_string();
        return Err(if err.is_empty() { "request failed".into() } else { err });
    }
    Ok(HttpResponse { status: code, body: out })
}

fn bearer(token: &str) -> (&'static str, String) {
    ("Authorization", format!("Bearer {token}"))
}

// ── /api/channels: Discord/Slack test send ───────────────────────────────────

pub fn channel_test_body(channel: ChannelId) -> Option<Value> {
    let msg = |l: &str| format!("👋 Test from Rigel — your {l} channel is connected.");
    match channel {
        ChannelId::Discord => Some(json!({ "content": msg("Discord") })),
        ChannelId::Slack => Some(json!({ "text": msg("Slack") })),
        _ => None,
    }
}

pub fn send_channel_test(channel: ChannelId, url: &str) -> Result<(), String> {
    let body = channel_test_body(channel).ok_or_else(|| format!("unsupported channel: {}", channel.id()))?;
    let url = url.trim();
    if url.is_empty() {
        return Err("Paste the webhook URL first.".into());
    }
    let r = http("POST", url, &[], Some(&body)).map_err(|e| format!("Send test failed: {e}"))?;
    if !r.ok() {
        return Err(format!("Send test failed: HTTP {}", r.status));
    }
    Ok(())
}

// ── /api/matrix ──────────────────────────────────────────────────────────────

pub fn matrix_login(homeserver: &str, user: &str, password: &str) -> Result<(String, String), String> {
    let hs = normalize_homeserver(homeserver);
    if hs.is_empty() {
        return Err("Enter your homeserver URL.".into());
    }
    if user.trim().is_empty() || password.is_empty() {
        return Err("Enter the bot username and password.".into());
    }
    let body = json!({ "type": "m.login.password", "identifier": { "type": "m.id.user", "user": user.trim() }, "password": password });
    let r = http("POST", &format!("{hs}/_matrix/client/v3/login"), &[], Some(&body)).map_err(|e| format!("Could not reach the homeserver: {e}"))?;
    if !r.ok() {
        let t = r.text();
        return Err(format!("Login failed: {}", if t.is_empty() { format!("HTTP {}", r.status) } else { t }));
    }
    let v = r.json();
    let token = v["access_token"].as_str().filter(|s| !s.is_empty()).ok_or("Login succeeded but no access token was returned.")?;
    Ok((token.to_string(), v["user_id"].as_str().unwrap_or_default().to_string()))
}

pub fn matrix_validate(homeserver: &str, token: &str) -> Result<String, String> {
    let hs = normalize_homeserver(homeserver);
    if hs.is_empty() {
        return Err("Enter your homeserver URL.".into());
    }
    if token.trim().is_empty() {
        return Err("Paste the bot access token.".into());
    }
    let r = http("GET", &format!("{hs}/_matrix/client/v3/account/whoami"), &[bearer(token.trim())], None).map_err(|e| format!("Could not reach the homeserver: {e}"))?;
    if !r.ok() {
        return Err(format!("Token check failed: HTTP {}", r.status));
    }
    Ok(r.json()["user_id"].as_str().unwrap_or_default().to_string())
}

/// An UNENCRYPTED private room inviting the allowed senders.
pub fn create_room_body(name: &str, invite: &[String]) -> Value {
    json!({ "preset": "private_chat", "name": name, "invite": invite, "is_direct": false })
}

pub fn matrix_create_room(homeserver: &str, token: &str, name: &str, invite: &[String]) -> Result<String, String> {
    let hs = normalize_homeserver(homeserver);
    if hs.is_empty() {
        return Err("Enter your homeserver URL.".into());
    }
    if token.trim().is_empty() {
        return Err("Connect the bot account first.".into());
    }
    let name = if name.trim().is_empty() { "Rigel" } else { name.trim() };
    let r = http("POST", &format!("{hs}/_matrix/client/v3/createRoom"), &[bearer(token.trim())], Some(&create_room_body(name, invite))).map_err(|e| format!("Could not reach the homeserver: {e}"))?;
    if !r.ok() {
        let t = r.text();
        return Err(format!("Could not create the room: {}", if t.is_empty() { format!("HTTP {}", r.status) } else { t }));
    }
    r.json()["room_id"].as_str().filter(|s| !s.is_empty()).map(String::from).ok_or_else(|| "Room created but no room id was returned.".into())
}

pub fn matrix_poll(homeserver: &str, token: &str, room: &str, bot: &str, allowed: &[String]) -> Result<PollResult, String> {
    let hs = normalize_homeserver(homeserver);
    let url = format!("{hs}/_matrix/client/v3/rooms/{}/messages?dir=b&limit=50", encode_room_id(room.trim()));
    let r = http("GET", &url, &[bearer(token.trim())], None).map_err(|e| format!("Poll failed: {e}"))?;
    if !r.ok() {
        return Err(format!("Poll failed: HTTP {}", r.status));
    }
    let v = r.json();
    let chunk = v["chunk"].as_array().cloned().unwrap_or_default();
    Ok(evaluate_poll(&chunk, bot.trim(), allowed))
}

pub fn matrix_send_test(homeserver: &str, token: &str, room: &str) -> Result<(), String> {
    let hs = normalize_homeserver(homeserver);
    let txn = format!("rigel-test-{}-{:x}", chrono::Utc::now().timestamp_millis(), rand::random::<u64>());
    let url = format!("{hs}/_matrix/client/v3/rooms/{}/send/m.room.message/{txn}", encode_room_id(room.trim()));
    let body = json!({ "msgtype": "m.text", "body": "👋 Test from Rigel — your Matrix channel is connected. Text me \"status\" any time." });
    let r = http("PUT", &url, &[bearer(token.trim())], Some(&body)).map_err(|e| format!("Send test failed: {e}"))?;
    if !r.ok() {
        return Err(format!("Send test failed: HTTP {}", r.status));
    }
    Ok(())
}

// ── /api/signal: bridge calls over a short-lived port-forward ────────────────

fn kubectl_args(context: &str, rest: &[&str]) -> Vec<String> {
    let mut v = Vec::new();
    if !context.is_empty() {
        v.push("--context".to_string());
        v.push(context.to_string());
    }
    v.extend(rest.iter().map(|s| s.to_string()));
    v
}

/// The port-forward argv (program excluded).
pub fn signal_forward_args(context: &str, ns: &str) -> Vec<String> {
    kubectl_args(context, &["port-forward", &format!("svc/{SIGNAL_BRIDGE_NAME}"), &format!("{SIGNAL_LOCAL_PORT}:{SIGNAL_BRIDGE_PORT}"), "-n", ns_or_default(ns)])
}

/// Open the tunnel, run `f` against it, always tear it down.
fn with_port_forward<T>(context: &str, ns: &str, f: impl FnOnce(&str) -> Result<T, String>) -> Result<T, String> {
    let mut child = Command::new(find_program("kubectl"))
        .args(signal_forward_args(context, ns))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Port-forward failed: kubectl not found: {e}"))?;
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let out = child.stdout.take();
    let err = child.stderr.take();
    let err_text = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let et = err_text.clone();
    std::thread::spawn(move || {
        if let Some(e) = err {
            for l in BufReader::new(e).lines().map_while(Result::ok) {
                if let Ok(mut s) = et.lock() {
                    s.push_str(&l);
                    s.push('\n');
                }
            }
        }
    });
    let tx2 = tx.clone();
    std::thread::spawn(move || {
        if let Some(o) = out {
            for l in BufReader::new(o).lines().map_while(Result::ok) {
                if l.contains("Forwarding from") {
                    let _ = tx2.send(Ok(()));
                }
            }
        }
        let _ = tx2.send(Err("port-forward exited".into()));
    });
    let ready = rx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| Err("port-forward timed out".into()));
    let result = match ready {
        Ok(()) => f(&format!("http://127.0.0.1:{SIGNAL_LOCAL_PORT}")),
        Err(e) => {
            std::thread::sleep(Duration::from_millis(100));
            let stderr = err_text.lock().map(|s| s.trim().to_string()).unwrap_or_default();
            Err(format!("Port-forward failed: {}", if stderr.is_empty() { e } else { stderr }))
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn bridge_err(e: String) -> String {
    if e.starts_with("Port-forward failed") { e } else { format!("Could not reach bridge: {e}") }
}

/// The link QR (PNG bytes).
pub fn signal_qr(context: &str, ns: &str) -> Result<Vec<u8>, String> {
    with_port_forward(context, ns, |base| {
        let r = http("GET", &format!("{base}/v1/qrcodelink?device_name={SIGNAL_DEVICE_NAME}"), &[], None)?;
        if !r.ok() {
            return Err(format!("Could not load QR code: bridge returned {}", r.status));
        }
        Ok(r.body)
    })
    .map_err(bridge_err)
}

/// Numbers registered on the bridge (the device's own number once linked).
pub fn signal_accounts(context: &str, ns: &str) -> Result<Vec<String>, String> {
    with_port_forward(context, ns, |base| {
        let r = http("GET", &format!("{base}/v1/accounts"), &[], None)?;
        if !r.ok() {
            return Err(format!("bridge accounts {}", r.status));
        }
        Ok(r.json().as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default())
    })
    .map_err(bridge_err)
}

pub fn signal_send_test(context: &str, ns: &str, number: &str, recipients: &[String]) -> Result<(), String> {
    if number.trim().is_empty() {
        return Err("No linked sender number — link your phone first.".into());
    }
    if recipients.is_empty() {
        return Err("Add at least one recipient (then Save) before sending a test.".into());
    }
    with_port_forward(context, ns, |base| {
        let body = json!({ "message": "✅ Rigel test notification — Signal is wired up.", "number": number.trim(), "recipients": recipients });
        let r = http("POST", &format!("{base}/v2/send"), &[], Some(&body))?;
        if !r.ok() {
            let t = r.text();
            return Err(format!("Test send failed: {}", if t.is_empty() { format!("HTTP {}", r.status) } else { t }));
        }
        Ok(())
    })
    .map_err(|e| if e.starts_with("Test send failed") { e } else { bridge_err(e) })
}

// ── cluster reads and writes (assistant-config) ──────────────────────────────

/// Everything the Channels tab derives from the cluster (useSettings.ts).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// The assistant's namespace, or "default".
    pub namespace: String,
    pub config: ConfigData,
    /// signal-cli-rest readyReplicas, None when the Deployment is missing.
    pub bridge_ready: Option<i64>,
}

impl Snapshot {
    pub fn webhook_url(&self, c: ChannelId) -> String {
        get(&self.config, c.config_keys()[0]).to_string()
    }
}

fn block_on<T>(f: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?.block_on(f)
}

async fn client(context: &str) -> Result<kube::Client, String> {
    let opts = kube::config::KubeConfigOptions { context: (!context.is_empty()).then(|| context.to_string()), ..Default::default() };
    let config = kube::Config::from_kubeconfig(&opts).await.map_err(|e| format!("no cluster: {e}"))?;
    kube::Client::try_from(config).map_err(|e| e.to_string())
}

async fn read_config(c: &kube::Client, ns: &str) -> Result<Option<ConfigData>, String> {
    use k8s_openapi::api::core::v1::ConfigMap;
    let api = kube::Api::<ConfigMap>::namespaced(c.clone(), ns);
    let cm = api.get_opt("assistant-config").await.map_err(|e| e.to_string())?;
    Ok(cm.map(|cm| cm.data.unwrap_or_default().into_iter().collect()))
}

pub fn load_snapshot(context: &str) -> Result<Snapshot, String> {
    use k8s_openapi::api::apps::v1::Deployment;
    block_on(async {
        let c = client(context).await?;
        let all = kube::Api::<Deployment>::all(c.clone());
        let lp = kube::api::ListParams::default().fields("metadata.name=rigel-assistant");
        let agents = all.list(&lp).await.map_err(|e| e.to_string())?;
        let namespace = agents.items.first().and_then(|d| d.metadata.namespace.clone()).unwrap_or_else(|| "default".into());
        let bridge = kube::Api::<Deployment>::namespaced(c.clone(), &namespace).get_opt(SIGNAL_BRIDGE_NAME).await.map_err(|e| e.to_string())?;
        let bridge_ready = bridge.map(|d| d.status.and_then(|s| s.ready_replicas).unwrap_or(0) as i64);
        let config = read_config(&c, &namespace).await?.unwrap_or_default();
        Ok(Snapshot { namespace, config, bridge_ready })
    })
}

/// Read-modify-write `assistant-config` (server `patchConfig`). `edit` sees the
/// current data and returns the keys to merge in.
pub fn patch_config(context: &str, ns: &str, edit: impl FnOnce(&ConfigData) -> Result<ConfigData, String>) -> Result<(), String> {
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Patch, PatchParams};
    block_on(async {
        let c = client(context).await?;
        let existing = read_config(&c, ns).await?;
        let updates = edit(existing.as_ref().unwrap_or(&ConfigData::new()))?;
        if updates.is_empty() {
            return Ok(());
        }
        let api = kube::Api::<ConfigMap>::namespaced(c, ns);
        if existing.is_some() {
            api.patch("assistant-config", &PatchParams::default(), &Patch::Merge(&json!({ "data": updates }))).await.map_err(|e| format!("Failed to update config: {e}"))?;
        } else {
            let cm: ConfigMap = serde_json::from_value(json!({
                "metadata": { "name": "assistant-config", "namespace": ns, "labels": { "app.kubernetes.io/managed-by": "rigel-assistant" } },
                "data": updates,
            }))
            .map_err(|e| e.to_string())?;
            api.create(&Default::default(), &cm).await.map_err(|e| format!("Failed to update config: {e}"))?;
        }
        Ok(())
    })
}

/// setChannel (connect/disconnect a url channel, and/or its notify toggle).
pub fn set_channel(context: &str, ns: &str, channel: ChannelId, data: ConfigData, notify: Option<bool>) -> Result<(), String> {
    patch_config(context, ns, |existing| set_channel_updates(channel, &data, notify, existing))
}

/// setSignal.
pub fn set_signal(context: &str, ns: &str, api_url: &str, number: &str, recipients: &str) -> Result<(), String> {
    let u = signal_config_updates(api_url, number, recipients);
    patch_config(context, ns, move |_| Ok(u))
}

/// setMatrix: the token goes to the `rigel-matrix-token` Secret (and rolls the
/// agent, which reads it from env); the rest into assistant-config.
pub fn set_matrix(context: &str, ns: &str, homeserver: &str, user_id: &str, token: &str, room: &str, allowed: &str) -> Result<(), String> {
    let token = token.trim().to_string();
    if !token.is_empty() {
        write_matrix_secret(context, ns, &token)?;
    }
    let u = matrix_config_updates(homeserver, user_id, room, allowed);
    patch_config(context, ns, move |_| Ok(u))?;
    if !token.is_empty() {
        restart_agent(context, ns)?;
    }
    Ok(())
}

fn write_matrix_secret(context: &str, ns: &str, token: &str) -> Result<(), String> {
    use k8s_openapi::api::core::v1::Secret;
    use kube::api::{Patch, PatchParams};
    block_on(async {
        let c = client(context).await?;
        let api = kube::Api::<Secret>::namespaced(c, ns);
        let body = json!({ "stringData": { MATRIX_ACCESS_TOKEN_KEY: token } });
        let err = |e: kube::Error| format!("Failed to write the Matrix token Secret: {e}");
        if api.get_opt(MATRIX_SECRET_NAME).await.map_err(err)?.is_some() {
            api.patch(MATRIX_SECRET_NAME, &PatchParams::default(), &Patch::Merge(&body)).await.map_err(err)?;
        } else {
            let s: Secret = serde_json::from_value(json!({
                "metadata": { "name": MATRIX_SECRET_NAME, "namespace": ns, "labels": { "app.kubernetes.io/managed-by": "rigel-assistant" } },
                "type": "Opaque",
                "stringData": { MATRIX_ACCESS_TOKEN_KEY: token },
            }))
            .map_err(|e| e.to_string())?;
            api.create(&Default::default(), &s).await.map_err(err)?;
        }
        Ok(())
    })
}

/// `kubectl rollout restart deployment/rigel-assistant` (no-op when the agent
/// isn't installed).
fn restart_agent(context: &str, ns: &str) -> Result<(), String> {
    use k8s_openapi::api::apps::v1::Deployment;
    use kube::api::{Patch, PatchParams};
    block_on(async {
        let c = client(context).await?;
        let api = kube::Api::<Deployment>::namespaced(c, ns);
        if api.get_opt("rigel-assistant").await.map_err(|e| e.to_string())?.is_none() {
            return Ok(());
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let body = json!({ "spec": { "template": { "metadata": { "annotations": { "kubectl.kubernetes.io/restartedAt": now } } } } });
        api.patch("rigel-assistant", &PatchParams::default(), &Patch::Merge(&body)).await.map_err(|e| e.to_string())?;
        Ok(())
    })
}

// ── alert rules (alerts.ts + server mutateAlerts) ────────────────────────────

const SCOPES: [&str; 6] = ["cluster", "namespace", "workload", "pod", "database", "node"];
const CONDITIONS: [&str; 7] = ["podRestarts", "crashLoop", "oomKilled", "pendingTooLong", "notReady", "deploymentDegraded", "metricThreshold"];

fn num(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(f64::NAN)
}

fn validate_target(t: &Value) -> Result<(), String> {
    let scope = t["scope"].as_str().unwrap_or("");
    if !SCOPES.contains(&scope) {
        return Err(format!("invalid alert target scope: {}", if scope.is_empty() { "undefined" } else { scope }));
    }
    let has = |k: &str| t[k].as_str().is_some_and(|s| !s.is_empty());
    if !matches!(scope, "cluster" | "namespace" | "node") && !has("name") {
        return Err(format!("alert target scope \"{scope}\" requires a name"));
    }
    if scope == "namespace" && !has("namespace") {
        return Err("namespace scope requires a namespace".into());
    }
    if matches!(scope, "workload" | "pod" | "database") && !has("namespace") {
        return Err(format!("alert target scope \"{scope}\" requires a namespace"));
    }
    Ok(())
}

fn validate_condition(c: &Value) -> Result<(), String> {
    let ty = c["type"].as_str().unwrap_or("");
    if !CONDITIONS.contains(&ty) {
        return Err(format!("invalid alert condition: {c}"));
    }
    if ty == "podRestarts" && !(num(c, "threshold") > 0. && num(c, "windowMinutes") > 0.) {
        return Err("podRestarts needs threshold>0 and windowMinutes>0".into());
    }
    if ty == "metricThreshold" {
        if !matches!(c["metric"].as_str(), Some("cpuPercent" | "memoryPercent")) {
            return Err("metricThreshold needs a valid metric".into());
        }
        if !matches!(c["comparator"].as_str(), Some("above" | "below")) {
            return Err("metricThreshold needs a valid comparator".into());
        }
        let t = num(c, "threshold");
        if !(t > 0. && t <= 100.) {
            return Err("metricThreshold needs threshold in (0,100]".into());
        }
    }
    if c.get("minutes").is_some() && !(num(c, "minutes") >= 0.) {
        return Err(format!("{ty} needs minutes>=0"));
    }
    Ok(())
}

fn window_minutes(c: &Value) -> f64 {
    match c["type"].as_str().unwrap_or("") {
        "podRestarts" => num(c, "windowMinutes"),
        "pendingTooLong" | "notReady" | "deploymentDegraded" | "metricThreshold" => num(c, "minutes"),
        _ => 0.,
    }
}

fn js_num(n: f64) -> Value {
    if n.fract() == 0. && n.abs() < 1e15 { json!(n as i64) } else { json!(n) }
}

/// `normalizeAlertRule`: a model-emitted ```alert block → a stored rule.
pub fn normalize_alert_rule(block: &Value, id: &str, now: chrono::DateTime<chrono::Utc>) -> Result<Value, String> {
    let text = block["text"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("alert needs text")?;
    let (target, cond) = (&block["target"], &block["condition"]);
    validate_target(target)?;
    validate_condition(cond)?;
    let (scope, ty) = (target["scope"].as_str().unwrap_or(""), cond["type"].as_str().unwrap_or(""));
    if ty == "deploymentDegraded" && matches!(scope, "pod" | "database") {
        return Err("deploymentDegraded alerts require a cluster, namespace, or workload target".into());
    }
    if ty == "metricThreshold" && scope != "node" {
        return Err("metricThreshold alerts require a node target".into());
    }
    if scope == "node" && !matches!(ty, "metricThreshold" | "notReady") {
        return Err("node-scoped alerts support only a not-ready or metric-threshold condition".into());
    }
    let cd = block["cooldownMinutes"].as_f64().filter(|n| *n > 0.).unwrap_or_else(|| window_minutes(cond).max(5.));
    Ok(json!({
        "id": id,
        "enabled": true,
        "text": text,
        "target": target,
        "condition": cond,
        "cooldownMinutes": js_num(cd),
        "createdAt": now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    }))
}

/// Tolerant parse of `alertRules`; drops anything malformed (parseAlertRules).
pub fn parse_alert_rules(raw: Option<&str>) -> Vec<Value> {
    let Some(arr) = raw.and_then(|s| serde_json::from_str::<Value>(s).ok()).and_then(|v| v.as_array().cloned()) else { return Vec::new() };
    arr.into_iter()
        .filter(|r| r["id"].is_string() && r["text"].is_string() && r["target"].is_object() && r["condition"].is_object())
        .filter(|r| validate_target(&r["target"]).is_ok() && validate_condition(&r["condition"]).is_ok())
        .map(|mut r| {
            r["enabled"] = json!(r["enabled"] != json!(false));
            if !r["cooldownMinutes"].as_f64().is_some_and(|n| n > 0.) {
                r["cooldownMinutes"] = js_num(window_minutes(&r["condition"]).max(5.));
            }
            if !r["createdAt"].is_string() {
                r["createdAt"] = json!("");
            }
            r
        })
        .collect()
}

/// A random v4 UUID (crypto.randomUUID).
pub fn uuid_v4() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// saveAlert: append (or replace by id) a rule in `alertRules`.
pub fn save_alert(context: &str, ns: &str, block: &Value) -> Result<(), String> {
    let rule = normalize_alert_rule(block, &uuid_v4(), chrono::Utc::now())?;
    patch_config(context, ns, move |existing| {
        let mut rules = parse_alert_rules(existing.get("alertRules").map(String::as_str));
        rules.retain(|r| r["id"] != rule["id"]);
        rules.push(rule);
        Ok(ConfigData::from([("alertRules".to_string(), Value::Array(rules).to_string())]))
    })
}

/// The assistant namespace the chat's alert buttons write to (the
/// rigel-assistant Deployment's, else "default").
pub fn assistant_namespace(context: &str) -> String {
    load_snapshot(context).map(|s| s.namespace).unwrap_or_else(|_| "default".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(pairs: &[(&str, &str)]) -> ConfigData {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn connected_and_notify_sets() {
        let d = cfg(&[("signalNumber", "+1"), ("discordWebhookUrl", "https://d"), ("slackWebhookUrl", " ")]);
        assert_eq!(connected_channels(&d), vec![ChannelId::Signal, ChannelId::Discord]);
        // Legacy install (no key) → everything configured gets broadcasts.
        assert_eq!(notify_enabled_channels(&d), vec![ChannelId::Signal, ChannelId::Discord]);
        let mut d2 = d.clone();
        d2.insert("notifyChannels".into(), "discord, bogus ,slack".into());
        assert_eq!(parse_notify_allowlist(&d2), Some(vec![ChannelId::Discord, ChannelId::Slack]));
        assert_eq!(notify_enabled_channels(&d2), vec![ChannelId::Discord]);
    }

    #[test]
    fn notify_toggle_materializes_then_edits() {
        let d = cfg(&[("signalNumber", "+1"), ("discordWebhookUrl", "https://d")]);
        assert_eq!(set_notify_allowlist(&d, ChannelId::Signal, false)["notifyChannels"], "discord");
        assert_eq!(set_notify_allowlist(&d, ChannelId::Slack, true)["notifyChannels"], "signal,discord,slack");
        let d2 = cfg(&[("notifyChannels", "")]);
        assert_eq!(set_notify_allowlist(&d2, ChannelId::Matrix, true)["notifyChannels"], "matrix");
    }

    #[test]
    fn set_channel_filters_and_guards() {
        let data = cfg(&[("discordWebhookUrl", "https://x"), ("signalNumber", "+1")]);
        let out = set_channel_updates(ChannelId::Discord, &data, None, &ConfigData::new()).unwrap();
        assert_eq!(out, cfg(&[("discordWebhookUrl", "https://x")]));
        assert!(set_channel_updates(ChannelId::Signal, &cfg(&[("signalNumber", "+1")]), None, &ConfigData::new()).is_err());
        let notify = set_channel_updates(ChannelId::Signal, &ConfigData::new(), Some(true), &ConfigData::new()).unwrap();
        assert_eq!(notify, cfg(&[("notifyChannels", "signal")]));
        assert_eq!(ChannelId::Slack.disconnect_updates(), cfg(&[("slackWebhookUrl", "")]));
    }

    #[test]
    fn signal_status_machine() {
        assert_eq!(SignalStatus::derive(None, false, true), SignalStatus::Deploying);
        assert_eq!(SignalStatus::derive(None, true, false), SignalStatus::NotDeployed);
        assert_eq!(SignalStatus::derive(Some(0), true, false), SignalStatus::Starting);
        assert_eq!(SignalStatus::derive(Some(1), false, false), SignalStatus::Ready);
        assert_eq!(SignalStatus::derive(Some(1), true, false), SignalStatus::Linked);
        assert_eq!(SignalStatus::Ready.label(), "Bridge ready — link a phone");
        assert_eq!(parse_recipients("+1555, , +1666"), vec!["+1555", "+1666"]);
        assert_eq!(signal_api_url(" "), "http://signal-cli-rest.default.svc.cluster.local:8080");
        let m = signal_bridge_manifest("ops");
        assert!(m.contains("namespace: ops") && m.matches("---").count() == 2 && m.contains("claimName: signal-cli-data"));
    }

    #[test]
    fn matrix_helpers() {
        assert!(matrix_connected(&cfg(&[("matrixHomeserverUrl", "h"), ("matrixUserId", "u"), ("matrixRoomId", "r")])));
        assert!(!matrix_connected(&cfg(&[("matrixHomeserverUrl", "h"), ("matrixUserId", "u")])));
        assert_eq!(parse_allowed_senders("@a:x, @b:y\n@c:z,,"), vec!["@a:x", "@b:y", "@c:z"]);
        assert_eq!(normalize_homeserver(" https://m.org// "), "https://m.org");
        assert_eq!(strip_scheme("https://m.org"), "m.org");
        assert_eq!(encode_room_id("!abc:m.org"), "%21abc%3Am.org");
    }

    #[test]
    fn poll_evaluation() {
        let ev = |s: &str, ts: i64| json!({"type":"m.room.message","sender":s,"origin_server_ts":ts});
        let allowed = vec!["@me:x".to_string()];
        assert_eq!(evaluate_poll(&[ev("@bot:x", 1)], "@bot:x", &allowed), PollResult::default());
        assert_eq!(evaluate_poll(&[ev("@bot:x", 1), ev("@me:x", 5)], "@bot:x", &allowed), PollResult { user_messaged: true, bot_replied: false });
        assert_eq!(evaluate_poll(&[ev("@me:x", 5), ev("@bot:x", 6), json!({"type":"m.room.member"})], "@bot:x", &allowed), PollResult { user_messaged: true, bot_replied: true });
    }

    #[test]
    fn error_classification() {
        assert_eq!(classify_error("Login failed: M_FORBIDDEN", "").title, "Authentication failed");
        assert_eq!(classify_error("Token check failed: HTTP 401 unauthorized", "").title, "Authentication failed");
        let e = classify_error("Could not resolve host: nope.example", "https://nope.example");
        assert_eq!(e.title, "Homeserver unreachable");
        assert!(e.cause.starts_with("https://nope.example didn't respond"));
        assert_eq!(classify_error("Room created but no room id was returned.", "").title, "Couldn't connect");
    }

    #[test]
    fn curl_config_escapes_and_keeps_secrets_off_argv() {
        let c = curl_config("POST", "https://h/x", &[("Authorization", "Bearer t\"k".into())], Some(&json!({"a":"b\\c"})));
        assert!(c.contains("request = \"POST\"\n"));
        assert!(c.contains("header = \"Authorization: Bearer t\\\"k\"\n"));
        assert!(c.contains(r#"data-binary = "{\"a\":\"b\\\\c\"}""#));
    }

    #[test]
    fn channel_test_payloads() {
        assert_eq!(channel_test_body(ChannelId::Discord).unwrap()["content"], "👋 Test from Rigel — your Discord channel is connected.");
        assert_eq!(channel_test_body(ChannelId::Slack).unwrap()["text"], "👋 Test from Rigel — your Slack channel is connected.");
        assert!(channel_test_body(ChannelId::Signal).is_none());
        assert_eq!(create_room_body("Rigel", &["@a:x".into()]), json!({"preset":"private_chat","name":"Rigel","invite":["@a:x"],"is_direct":false}));
    }

    #[test]
    fn alert_rule_normalize_and_parse() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z").unwrap().with_timezone(&chrono::Utc);
        let block = json!({"label":"x","text":" web restarts ","target":{"scope":"workload","namespace":"prod","kind":"Deployment","name":"web"},"condition":{"type":"podRestarts","threshold":3,"windowMinutes":10}});
        let r = normalize_alert_rule(&block, "id1", now).unwrap();
        assert_eq!(r["text"], "web restarts");
        assert_eq!(r["cooldownMinutes"], 10);
        assert_eq!(r["createdAt"], "2026-01-02T03:04:05.000Z");
        let crash = json!({"text":"t","target":{"scope":"cluster"},"condition":{"type":"crashLoop"}});
        assert_eq!(normalize_alert_rule(&crash, "i", now).unwrap()["cooldownMinutes"], 5);
        let bad = json!({"text":"t","target":{"scope":"pod","namespace":"a"},"condition":{"type":"crashLoop"}});
        assert!(normalize_alert_rule(&bad, "i", now).is_err());
        let bad2 = json!({"text":"t","target":{"scope":"cluster"},"condition":{"type":"metricThreshold","metric":"cpuPercent","comparator":"above","threshold":90,"minutes":5}});
        assert_eq!(normalize_alert_rule(&bad2, "i", now).unwrap_err(), "metricThreshold alerts require a node target");
        let raw = json!([r, {"id":"bad"}, {"id":"z","text":"t","target":{"scope":"cluster"},"condition":{"type":"oomKilled"},"enabled":false}]).to_string();
        let parsed = parse_alert_rules(Some(&raw));
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1]["enabled"], false);
        assert_eq!(parsed[1]["cooldownMinutes"], 5);
        assert!(parse_alert_rules(Some("nope")).is_empty());
        let u = uuid_v4();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
    }
}
