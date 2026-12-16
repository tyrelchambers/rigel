//! Pure create/edit logic for ConfigMaps, Secrets and Ingresses. Ports of
//! packages/k8s/src/configmapSecretEditor.ts, dockerconfigjson.ts,
//! ingressEditor.ts and secretRedaction.ts, plus the small DER reader the
//! Secrets page uses for TLS certificates (apps/web/src/lib/x509.ts) and the
//! ConfigMaps display helpers (configmapsDisplay.ts). No UI in here.

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;

// ── base64 ─────────────────────────────────────────────────────────────────

pub fn b64_encode(s: &str) -> String {
    B64.encode(s.as_bytes())
}

/// Raw bytes of a base64 value (whitespace tolerated), or None when malformed.
pub fn b64_bytes(s: &str) -> Option<Vec<u8>> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if s.len() % 4 != 0 {
        return None;
    }
    B64.decode(s).ok()
}

/// A base64 value as UTF-8, or None for binary or malformed values.
pub fn decode_secret_value(b64: &str) -> Option<String> {
    String::from_utf8(b64_bytes(b64)?).ok()
}

/// Lenient decode (invalid UTF-8 replaced), for JSON payloads.
fn b64_decode_lossy(s: &str) -> Option<String> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = B64.decode(&s).or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(s.trim_end_matches('='))).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Decoded byte count from the base64 length alone (0 on malformed).
pub fn decoded_byte_length(b64: &str) -> usize {
    let s: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    if s.is_empty() || s.len() % 4 != 0 {
        return 0;
    }
    let pad = if s.ends_with("==") { 2 } else if s.ends_with('=') { 1 } else { 0 };
    s.len() / 4 * 3 - pad
}

// ── secret types ───────────────────────────────────────────────────────────

pub struct SecretType {
    pub id: &'static str,
    pub display: &'static str,
    pub keys: &'static [&'static str],
}

pub const OPAQUE: &str = "Opaque";
pub const DOCKER_TYPE: &str = "kubernetes.io/dockerconfigjson";
pub const DOCKER_KEY: &str = ".dockerconfigjson";

/// The types the New-secret form offers, in display order.
pub const CREATABLE_SECRET_TYPES: [SecretType; 5] = [
    SecretType { id: OPAQUE, display: "Opaque", keys: &[] },
    SecretType { id: DOCKER_TYPE, display: "Docker registry", keys: &[DOCKER_KEY] },
    SecretType { id: "kubernetes.io/tls", display: "TLS", keys: &["tls.crt", "tls.key"] },
    SecretType { id: "kubernetes.io/basic-auth", display: "Basic auth", keys: &["username", "password"] },
    SecretType { id: "kubernetes.io/ssh-auth", display: "SSH auth", keys: &["ssh-privatekey"] },
];

pub fn canonical_keys(id: &str) -> &'static [&'static str] {
    CREATABLE_SECRET_TYPES.iter().find(|t| t.id == id).map_or(&[], |t| t.keys)
}

/// A raw type as a creatable type id; anything else edits as Opaque.
pub fn secret_type_id(raw: &str) -> &'static str {
    CREATABLE_SECRET_TYPES.iter().find(|t| t.id == raw).map_or(OPAQUE, |t| t.id)
}

pub fn secret_type_display(id: &str) -> &'static str {
    CREATABLE_SECRET_TYPES.iter().find(|t| t.id == id).map_or("Opaque", |t| t.display)
}

/// Heading over the type-aware data block.
pub fn data_block_title(id: &str) -> &'static str {
    match id {
        DOCKER_TYPE => "Docker registry",
        "kubernetes.io/tls" => "TLS certificate",
        "kubernetes.io/basic-auth" => "Basic auth",
        "kubernetes.io/ssh-auth" => "SSH key",
        _ => "Data",
    }
}

pub fn type_hint(id: &str) -> Option<&'static str> {
    Some(match id {
        DOCKER_TYPE => "Server, username, password are combined into the canonical .dockerconfigjson JSON payload on submit.",
        "kubernetes.io/tls" => "Paste the certificate and private key in PEM format. Both fields are required by Kubernetes.",
        "kubernetes.io/basic-auth" => "Standard kubernetes.io/basic-auth — fields are 'username' and 'password' on disk.",
        "kubernetes.io/ssh-auth" => "PEM-encoded private key. Kubernetes stores it under the 'ssh-privatekey' key.",
        _ => return None,
    })
}

// ── rows and validation ────────────────────────────────────────────────────

/// One key/value row of an editor. `binary` is a Secret value that isn't
/// UTF-8: carried through unchanged, never re-encoded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KvRow {
    pub key: String,
    pub value: String,
    pub binary: Option<usize>,
}

impl KvRow {
    pub fn new(key: &str, value: &str) -> Self {
        KvRow { key: key.into(), value: value.into(), binary: None }
    }
}

fn unique_nonempty_keys(rows: &[KvRow]) -> Option<usize> {
    let keys: Vec<&str> = rows.iter().map(|r| r.key.trim()).filter(|k| !k.is_empty()).collect();
    let set: std::collections::HashSet<&str> = keys.iter().copied().collect();
    (set.len() == keys.len()).then_some(keys.len())
}

/// Name and namespace set, and no key twice. Values may be empty.
pub fn can_submit_configmap(name: &str, namespace: &str, rows: &[KvRow]) -> bool {
    !name.trim().is_empty() && !namespace.trim().is_empty() && unique_nonempty_keys(rows).is_some()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DockerCreds {
    pub server: String,
    pub username: String,
    pub password: String,
    pub email: String,
}

pub fn can_submit_secret(name: &str, namespace: &str, ty: &str, rows: &[KvRow], docker: &DockerCreds) -> bool {
    if name.trim().is_empty() || namespace.trim().is_empty() {
        return false;
    }
    if ty == DOCKER_TYPE {
        return !docker.server.trim().is_empty() && !docker.username.trim().is_empty() && !docker.password.is_empty();
    }
    let pinned = canonical_keys(ty);
    if !pinned.is_empty() {
        return pinned.iter().all(|k| rows.iter().find(|r| r.key == *k).is_some_and(|r| r.binary.is_some() || !r.value.is_empty()));
    }
    matches!(unique_nonempty_keys(rows), Some(n) if n > 0)
}

/// Rows as a data map: keys trimmed, empty keys dropped, last write wins.
pub fn rows_to_data(rows: &[KvRow]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for r in rows {
        let k = r.key.trim();
        if !k.is_empty() {
            out.insert(k.to_string(), r.value.clone());
        }
    }
    out
}

fn str_map(v: &Value) -> BTreeMap<String, String> {
    v.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect()).unwrap_or_default()
}

/// Edit rows for a live ConfigMap: its plaintext data, sorted (binaryData is
/// carried through separately). One blank row when there is none.
pub fn seed_configmap_rows(cm: &Value) -> Vec<KvRow> {
    let data = str_map(&cm["data"]);
    if data.is_empty() {
        return vec![KvRow::default()];
    }
    data.iter().map(|(k, v)| KvRow::new(k, v)).collect()
}

/// Edit rows for a live Secret: UTF-8 values decoded, binary ones read-only.
pub fn seed_secret_rows(secret: &Value) -> Vec<KvRow> {
    let data = str_map(&secret["data"]);
    if data.is_empty() {
        return vec![KvRow::default()];
    }
    data.iter()
        .map(|(k, b64)| match decode_secret_value(b64) {
            Some(v) => KvRow::new(k, &v),
            None => KvRow { key: k.clone(), value: String::new(), binary: Some(decoded_byte_length(b64)) },
        })
        .collect()
}

/// Rows for a type switch in create mode: the type's canonical keys, or one blank row.
pub fn rows_for_type(id: &str) -> Vec<KvRow> {
    let keys = canonical_keys(id);
    if keys.is_empty() { vec![KvRow::default()] } else { keys.iter().map(|k| KvRow::new(k, "")).collect() }
}

// ── YAML for kubectl apply ─────────────────────────────────────────────────

pub fn yaml_single_quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn configmap_entry(key: &str, value: &str, indent: &str) -> String {
    let qk = yaml_single_quoted(key);
    if !value.contains('\n') {
        return format!("{indent}{qk}: {}", yaml_single_quoted(value));
    }
    let body = value.trim_end_matches('\n');
    let trailing = value.len() - body.len();
    let (indicator, body) = match trailing {
        0 => ("|-", value),
        1 => ("|", body),
        _ => ("|+", body),
    };
    let mut out = vec![format!("{indent}{qk}: {indicator}")];
    out.extend(body.split('\n').map(|l| format!("{indent}  {l}")));
    out.join("\n")
}

fn label_lines(lines: &mut Vec<String>, labels: &BTreeMap<String, String>) {
    if !labels.is_empty() {
        lines.push("  labels:".into());
        for (k, v) in labels {
            lines.push(format!("    {}: {}", yaml_single_quoted(k), yaml_single_quoted(v)));
        }
    }
}

/// ConfigMap manifest: sorted keys, multi-line values as block scalars,
/// binaryData verbatim, empty maps omitted.
pub fn build_configmap_yaml(
    name: &str,
    namespace: &str,
    data: &BTreeMap<String, String>,
    binary: &BTreeMap<String, String>,
    labels: &BTreeMap<String, String>,
) -> String {
    let mut lines: Vec<String> = vec!["apiVersion: v1".into(), "kind: ConfigMap".into(), "metadata:".into()];
    lines.push(format!("  name: {}", yaml_single_quoted(name)));
    if !namespace.trim().is_empty() {
        lines.push(format!("  namespace: {}", yaml_single_quoted(namespace)));
    }
    label_lines(&mut lines, labels);
    if !data.is_empty() {
        lines.push("data:".into());
        for (k, v) in data {
            lines.push(configmap_entry(k, v, "  "));
        }
    }
    if !binary.is_empty() {
        lines.push("binaryData:".into());
        for (k, v) in binary {
            lines.push(format!("  {}: {}", yaml_single_quoted(k), yaml_single_quoted(v)));
        }
    }
    lines.join("\n") + "\n"
}

/// Secret manifest: plaintext values base64-encoded into `data` (never
/// stringData), `pre_encoded` values (binary, docker payload) verbatim.
pub fn build_secret_yaml(
    name: &str,
    namespace: &str,
    ty: &str,
    decoded: &BTreeMap<String, String>,
    pre_encoded: &BTreeMap<String, String>,
    labels: &BTreeMap<String, String>,
) -> String {
    let mut encoded: BTreeMap<String, String> = decoded.iter().map(|(k, v)| (k.clone(), b64_encode(v))).collect();
    encoded.extend(pre_encoded.iter().map(|(k, v)| (k.clone(), v.clone())));
    let mut lines: Vec<String> = vec!["apiVersion: v1".into(), "kind: Secret".into(), "metadata:".into()];
    lines.push(format!("  name: {}", yaml_single_quoted(name)));
    if !namespace.trim().is_empty() {
        lines.push(format!("  namespace: {}", yaml_single_quoted(namespace)));
    }
    label_lines(&mut lines, labels);
    lines.push(format!("type: {}", yaml_single_quoted(ty)));
    if !encoded.is_empty() {
        lines.push("data:".into());
        for (k, v) in &encoded {
            lines.push(format!("  {}: {}", yaml_single_quoted(k), yaml_single_quoted(v)));
        }
    }
    lines.join("\n") + "\n"
}

/// The Secret an editor submits: docker form → payload, plaintext rows
/// encoded, binary rows carried over from the live object.
pub fn secret_manifest(name: &str, namespace: &str, ty: &str, rows: &[KvRow], docker: &DockerCreds, live: Option<&Value>) -> String {
    let mut decoded = BTreeMap::new();
    let mut pre = BTreeMap::new();
    if ty == DOCKER_TYPE {
        pre.insert(DOCKER_KEY.to_string(), encode_docker_config_json(docker));
    } else {
        for r in rows {
            let key = r.key.trim();
            if key.is_empty() {
                continue;
            }
            match r.binary {
                Some(_) => {
                    if let Some(v) = live.and_then(|l| l["data"][key].as_str()) {
                        pre.insert(key.to_string(), v.to_string());
                    }
                }
                None => {
                    decoded.insert(key.to_string(), r.value.clone());
                }
            }
        }
    }
    build_secret_yaml(name.trim(), namespace.trim(), ty, &decoded, &pre, &BTreeMap::new())
}

// ── docker registry credentials ────────────────────────────────────────────

pub const DOCKER_HUB_KEY: &str = "https://index.docker.io/v1/";

/// Docker Hub and its aliases collapse to the canonical Hub key; any other
/// host is used as typed (trimmed).
pub fn normalize_registry_key(registry: &str) -> String {
    let trimmed = registry.trim();
    let bare = trimmed.trim_start_matches("https://").trim_start_matches("http://");
    let bare = bare.split('/').next().unwrap_or_default().to_lowercase();
    if matches!(bare.as_str(), "docker.io" | "index.docker.io" | "registry-1.docker.io") {
        DOCKER_HUB_KEY.into()
    } else {
        trimmed.into()
    }
}

pub struct RegistryCredential<'a> {
    pub registry: &'a str,
    pub username: &'a str,
    pub password: &'a str,
    pub email: Option<&'a str>,
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// The `auths` object as JSON text, keys in the order given (later entries
/// for the same registry win), fields in Docker's order.
pub fn build_auths(creds: &[RegistryCredential]) -> String {
    let mut entries: Vec<(String, String)> = Vec::new();
    for c in creds {
        let key = normalize_registry_key(c.registry);
        let mut e = format!(
            "{{\"username\":{},\"password\":{},\"auth\":{}",
            json_str(c.username),
            json_str(c.password),
            json_str(&b64_encode(&format!("{}:{}", c.username, c.password)))
        );
        if let Some(m) = c.email.filter(|m| !m.trim().is_empty()) {
            e.push_str(&format!(",\"email\":{}", json_str(m)));
        }
        e.push('}');
        match entries.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = e,
            None => entries.push((key, e)),
        }
    }
    format!("{{{}}}", entries.iter().map(|(k, e)| format!("{}:{e}", json_str(k))).collect::<Vec<_>>().join(","))
}

/// base64 of `{"auths":{registry:{username,password,auth}}}` for one login.
pub fn build_docker_config_json(registry: &str, username: &str, password: &str, email: Option<&str>) -> String {
    let auths = build_auths(&[RegistryCredential { registry, username, password, email }]);
    b64_encode(&format!("{{\"auths\":{auths}}}"))
}

pub fn encode_docker_config_json(d: &DockerCreds) -> String {
    let email = d.email.trim();
    build_docker_config_json(d.server.trim(), d.username.trim(), &d.password, (!email.is_empty()).then_some(email))
}

/// A JSON object's entries in document order (serde_json's map sorts).
struct Ordered(Vec<(String, Value)>);

impl<'de> serde::Deserialize<'de> for Ordered {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Ordered;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<Ordered, A::Error> {
                let mut out = Vec::new();
                while let Some((k, v)) = m.next_entry::<String, Value>()? {
                    out.push((k, v));
                }
                Ok(Ordered(out))
            }
        }
        d.deserialize_map(V)
    }
}

/// `auths` entries in document order, or the top-level entries of a legacy
/// `.dockercfg`. None when the text isn't a JSON object.
fn docker_auths(json: &str) -> Option<Vec<(String, Value)>> {
    let Ordered(top) = serde_json::from_str::<Ordered>(json).ok()?;
    match top.iter().find(|(k, _)| k == "auths") {
        Some((_, auths)) => serde_json::from_value::<Ordered>(auths.clone()).ok().map(|o| o.0),
        None => Some(top),
    }
}

/// The four-field form from a decoded payload (first registry), for edit mode.
pub fn parse_docker_creds(payload: &str) -> Option<DockerCreds> {
    let Ordered(top) = serde_json::from_str::<Ordered>(payload).ok()?;
    let auths = &top.iter().find(|(k, _)| k == "auths")?.1;
    let Ordered(entries) = serde_json::from_value::<Ordered>(auths.clone()).ok()?;
    let (server, e) = entries.into_iter().next()?;
    let s = |k: &str| e[k].as_str().unwrap_or_default().to_string();
    Some(DockerCreds { server, username: s("username"), password: s("password"), email: s("email") })
}

/// Hub key shown as docker.io.
pub fn display_registry(key: &str) -> String {
    if key == DOCKER_HUB_KEY { "docker.io".into() } else { key.into() }
}

/// (registry, username) of a dockerconfigjson Secret, never the password.
#[cfg_attr(not(test), allow(dead_code))]
pub fn extract_registry(secret: &Value) -> Option<(String, String)> {
    if secret["type"] != DOCKER_TYPE {
        return None;
    }
    let json = b64_decode_lossy(secret["data"][DOCKER_KEY].as_str()?)?;
    let Ordered(top) = serde_json::from_str::<Ordered>(&json).ok()?;
    let auths = &top.iter().find(|(k, _)| k == "auths")?.1;
    let Ordered(entries) = serde_json::from_value::<Ordered>(auths.clone()).ok()?;
    let (key, e) = entries.into_iter().next()?;
    let mut user = e["username"].as_str().unwrap_or_default().to_string();
    if user.is_empty() {
        if let Some(a) = e["auth"].as_str().and_then(b64_decode_lossy) {
            if let Some((u, _)) = a.split_once(':') {
                user = u.to_string();
            }
        }
    }
    Some((display_registry(&key), user))
}

/// A DNS-1123 subdomain (lowercase alphanumerics, '-' and '.', ≤253 chars).
#[cfg_attr(not(test), allow(dead_code))]
pub fn is_valid_dns1123_subdomain(name: &str) -> bool {
    if name.is_empty() || name.len() > 253 {
        return false;
    }
    name.split('.').all(|label| {
        let b = label.as_bytes();
        !b.is_empty()
            && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
            && b[0] != b'-'
            && b[b.len() - 1] != b'-'
    })
}

/// Decoded value of a Secret key as UTF-8 (None for binary or absent).
pub fn secret_decoded(secret: &Value, key: &str) -> Option<String> {
    decode_secret_value(secret["data"][key].as_str()?)
}

/// Raw byte count of a Secret key's value.
pub fn secret_raw_bytes(secret: &Value, key: &str) -> usize {
    secret["data"][key].as_str().and_then(b64_bytes).map_or(0, |b| b.len())
}

/// Registry hosts a registry-login Secret can pull from.
pub fn registry_hosts(secret: &Value) -> Vec<String> {
    let Some(raw) = secret_decoded(secret, DOCKER_KEY).or_else(|| secret_decoded(secret, ".dockercfg")) else { return vec![] };
    docker_auths(&raw)
        .unwrap_or_default()
        .into_iter()
        .map(|(h, _)| {
            let h = h.trim_start_matches("https://").trim_start_matches("http://");
            h.split('/').next().unwrap_or_default().to_string()
        })
        .collect()
}

/// Plain name for what a Secret holds; unknown types show as they are.
pub fn secret_type_name(raw: &str) -> String {
    match raw {
        "" | "Opaque" => "Values",
        "kubernetes.io/dockerconfigjson" | "kubernetes.io/dockercfg" => "Registry login",
        "kubernetes.io/tls" => "TLS certificate",
        "kubernetes.io/basic-auth" => "Login",
        "kubernetes.io/ssh-auth" => "SSH key",
        "kubernetes.io/service-account-token" => "Service account token",
        "bootstrap.kubernetes.io/token" => "Bootstrap token",
        "helm.sh/release.v1" => "Helm release",
        other => return other.to_string(),
    }
    .to_string()
}

// ── ConfigMap display ──────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Certificate,
    Json,
    Yaml,
    Text,
}

/// What a ConfigMap value looks like, for its badge.
pub fn value_kind(key: &str, value: &str) -> ValueKind {
    if value.contains("-----BEGIN CERTIFICATE-----") {
        return ValueKind::Certificate;
    }
    let t = value.trim_start();
    if (t.starts_with('{') || t.starts_with('[')) && serde_json::from_str::<Value>(value).is_ok() {
        return ValueKind::Json;
    }
    let lower = key.to_lowercase();
    if lower.ends_with(".yaml") || lower.ends_with(".yml") {
        return ValueKind::Yaml;
    }
    ValueKind::Text
}

pub fn kind_label(k: ValueKind) -> &'static str {
    match k {
        ValueKind::Certificate => "CERTIFICATE",
        ValueKind::Json => "JSON",
        ValueKind::Yaml => "YAML",
        ValueKind::Text => "TEXT",
    }
}

/// Lines of a value, a single trailing newline not counting as another line.
pub fn value_lines(value: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = value.split('\n').collect();
    if lines.len() > 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

/// Total keys across data and binaryData.
pub fn configmap_key_count(cm: &Value) -> usize {
    cm["data"].as_object().map_or(0, |m| m.len()) + cm["binaryData"].as_object().map_or(0, |m| m.len())
}

/// Every key across data and binaryData, sorted.
pub fn configmap_keys(cm: &Value) -> Vec<String> {
    let mut keys: Vec<String> = cm["data"].as_object().into_iter().chain(cm["binaryData"].as_object()).flat_map(|m| m.keys().cloned()).collect();
    keys.sort();
    keys.dedup();
    keys
}

/// Decoded size of every value, plaintext and binary.
pub fn configmap_total_bytes(cm: &Value) -> usize {
    let text: usize = cm["data"].as_object().map_or(0, |m| m.values().map(|v| v.as_str().map_or(0, str::len)).sum());
    text + cm["binaryData"].as_object().map_or(0, |m| m.values().map(|v| decoded_byte_length(v.as_str().unwrap_or_default())).sum())
}

// ── Ingress editor ─────────────────────────────────────────────────────────

const LAST_APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";
pub const PATH_TYPES: [&str; 3] = ["Prefix", "Exact", "ImplementationSpecific"];

#[derive(Clone, Debug, PartialEq)]
pub struct PathInput {
    pub path: String,
    pub path_type: String,
    pub service: String,
    pub port: String,
}

impl Default for PathInput {
    fn default() -> Self {
        PathInput { path: "/".into(), path_type: "Prefix".into(), service: String::new(), port: String::new() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RuleInput {
    pub host: String,
    pub paths: Vec<PathInput>,
}

impl Default for RuleInput {
    fn default() -> Self {
        RuleInput { host: String::new(), paths: vec![PathInput::default()] }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TlsInput {
    /// Comma/space separated.
    pub hosts: String,
    pub secret: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct IngressInput {
    pub name: String,
    pub namespace: String,
    pub class: String,
    pub annotations: Vec<(String, String)>,
    pub labels: Vec<(String, String)>,
    pub rules: Vec<RuleInput>,
    pub tls: Vec<TlsInput>,
}

fn port_text(p: &Value) -> String {
    match p["number"].as_i64() {
        Some(n) => n.to_string(),
        None => p["name"].as_str().unwrap_or_default().to_string(),
    }
}

/// The editable fields of a live Ingress (last-applied annotation dropped).
pub fn ingress_to_input(ing: &Value) -> IngressInput {
    let pairs = |v: &Value| -> Vec<(String, String)> { str_map(v).into_iter().collect() };
    let rules = ing["spec"]["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| RuleInput {
            host: r["host"].as_str().unwrap_or_default().into(),
            paths: r["http"]["paths"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| PathInput {
                    path: p["path"].as_str().unwrap_or_default().into(),
                    path_type: p["pathType"].as_str().unwrap_or("Prefix").into(),
                    service: p["backend"]["service"]["name"].as_str().unwrap_or_default().into(),
                    port: port_text(&p["backend"]["service"]["port"]),
                })
                .collect(),
        })
        .collect();
    let tls = ing["spec"]["tls"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| TlsInput {
            hosts: t["hosts"].as_array().into_iter().flatten().filter_map(|h| h.as_str()).collect::<Vec<_>>().join(", "),
            secret: t["secretName"].as_str().unwrap_or_default().into(),
        })
        .collect();
    IngressInput {
        name: ing["metadata"]["name"].as_str().unwrap_or_default().into(),
        namespace: ing["metadata"]["namespace"].as_str().unwrap_or("default").into(),
        class: ing["spec"]["ingressClassName"].as_str().unwrap_or_default().into(),
        annotations: pairs(&ing["metadata"]["annotations"]).into_iter().filter(|(k, _)| k != LAST_APPLIED).collect(),
        labels: pairs(&ing["metadata"]["labels"]),
        rules,
        tls,
    }
}

/// A name, at least one complete path, and no path with only one of service and port.
pub fn can_submit_ingress(i: &IngressInput) -> bool {
    if i.name.trim().is_empty() {
        return false;
    }
    let mut complete = 0;
    for p in i.rules.iter().flat_map(|r| &r.paths) {
        let (s, n) = (!p.service.trim().is_empty(), !p.port.trim().is_empty());
        if s != n {
            return false;
        }
        if s {
            complete += 1;
        }
    }
    complete > 0
}

fn plain_token(v: &str) -> bool {
    let b = v.as_bytes();
    let edge = |c: &u8| c.is_ascii_alphanumeric();
    !b.is_empty() && edge(&b[0]) && edge(&b[b.len() - 1]) && b.iter().all(|c| c.is_ascii_alphanumeric() || b"._/-".contains(c))
}

fn numeric(v: &str) -> bool {
    let v = v.strip_prefix('-').unwrap_or(v);
    let (int, frac) = match v.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (v, None),
    };
    !int.is_empty() && int.bytes().all(|c| c.is_ascii_digit()) && frac.is_none_or(|f| !f.is_empty() && f.bytes().all(|c| c.is_ascii_digit()))
}

/// A YAML scalar, double-quoted when a bare token would be unsafe.
fn scalar(v: &str) -> String {
    const RESERVED: [&str; 8] = ["true", "false", "null", "yes", "no", "on", "off", "~"];
    if plain_token(v) && !RESERVED.contains(&v.to_lowercase().as_str()) && !numeric(v) {
        return v.to_string();
    }
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

fn split_hosts(h: &str) -> Vec<String> {
    h.split(|c: char| c == ',' || c.is_whitespace()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

/// A networking.k8s.io/v1 Ingress for `kubectl apply -f -`. Empty sections
/// are omitted, half-filled paths skipped, empty rules dropped.
pub fn build_ingress_yaml(i: &IngressInput) -> String {
    let ns = i.namespace.trim();
    let mut out: Vec<String> = vec![
        "apiVersion: networking.k8s.io/v1".into(),
        "kind: Ingress".into(),
        "metadata:".into(),
        format!("  name: {}", scalar(i.name.trim())),
        format!("  namespace: {}", scalar(if ns.is_empty() { "default" } else { ns })),
    ];
    let map = |out: &mut Vec<String>, head: &str, m: &[(String, String)]| {
        if !m.is_empty() {
            out.push(head.into());
            out.extend(m.iter().map(|(k, v)| format!("    {}: {}", scalar(k), scalar(v))));
        }
    };
    map(&mut out, "  labels:", &i.labels);
    map(&mut out, "  annotations:", &i.annotations);
    out.push("spec:".into());
    if !i.class.trim().is_empty() {
        out.push(format!("  ingressClassName: {}", scalar(i.class.trim())));
    }
    let tls: Vec<(Vec<String>, String)> =
        i.tls.iter().map(|t| (split_hosts(&t.hosts), t.secret.trim().to_string())).filter(|(h, s)| !h.is_empty() || !s.is_empty()).collect();
    if !tls.is_empty() {
        out.push("  tls:".into());
        for (hosts, secret) in tls {
            if hosts.is_empty() {
                out.push("    - hosts: []".into());
            } else {
                out.push("    - hosts:".into());
                out.extend(hosts.iter().map(|h| format!("        - {}", scalar(h))));
            }
            if !secret.is_empty() {
                out.push(format!("      secretName: {}", scalar(&secret)));
            }
        }
    }
    let rules: Vec<(String, Vec<&PathInput>)> = i
        .rules
        .iter()
        .map(|r| (r.host.trim().to_string(), r.paths.iter().filter(|p| !p.service.trim().is_empty() && !p.port.trim().is_empty()).collect::<Vec<_>>()))
        .filter(|(h, p)| !h.is_empty() || !p.is_empty())
        .collect();
    if !rules.is_empty() {
        out.push("  rules:".into());
        for (host, paths) in rules {
            out.push(if host.is_empty() { "    -".into() } else { format!("    - host: {}", scalar(&host)) });
            out.push("      http:".into());
            out.push("        paths:".into());
            for p in paths {
                let path = p.path.trim();
                let pt = p.path_type.trim();
                out.push(format!("          - path: {}", scalar(if path.is_empty() { "/" } else { path })));
                out.push(format!("            pathType: {}", scalar(if pt.is_empty() { "Prefix" } else { pt })));
                out.push("            backend:".into());
                out.push("              service:".into());
                out.push(format!("                name: {}", scalar(p.service.trim())));
                out.push("                port:".into());
                let port = p.port.trim();
                if port.bytes().all(|c| c.is_ascii_digit()) {
                    out.push(format!("                  number: {port}"));
                } else {
                    out.push(format!("                  name: {}", scalar(port)));
                }
            }
        }
    }
    out.join("\n") + "\n"
}

// ── Secret redaction ───────────────────────────────────────────────────────

/// What replaces a Secret value: deliberate-looking, and not valid base64 so
/// a redacted manifest fails `kubectl apply` instead of overwriting a Secret.
#[cfg_attr(not(test), allow(dead_code))]
pub const REDACTED: &str = "(redacted by Rigel)";

/// Blank every data/stringData value of every Secret in `v` (Lists included).
#[cfg_attr(not(test), allow(dead_code))]
pub fn redact_value(v: &mut Value) -> bool {
    let mut touched = false;
    if v["kind"] == "Secret" {
        for field in ["data", "stringData"] {
            if let Some(m) = v.get_mut(field).and_then(Value::as_object_mut) {
                for val in m.values_mut() {
                    *val = Value::String(REDACTED.into());
                    touched = true;
                }
            }
        }
    }
    if let Some(items) = v.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            touched |= redact_value(item);
        }
    }
    touched
}

/// `text` with every Secret value replaced. JSON comes back as JSON; YAML
/// documents with a top-level `kind: Secret` get their data/stringData values
/// replaced line by line. Anything else (tables, describe) passes through.
#[cfg_attr(not(test), allow(dead_code))]
pub fn redact_secret_values(text: &str) -> String {
    let t = text.trim_start();
    if t.starts_with('{') || t.starts_with('[') {
        let Ok(mut v) = serde_json::from_str::<Value>(text) else { return text.to_string() };
        return if redact_value(&mut v) { serde_json::to_string_pretty(&v).unwrap_or_else(|_| text.to_string()) } else { text.to_string() };
    }
    let mut out = String::with_capacity(text.len());
    let mut touched = false;
    let mut doc: Vec<&str> = Vec::new();
    let flush = |doc: &mut Vec<&str>, out: &mut String, touched: &mut bool| {
        let secret = doc.iter().any(|l| {
            let l = l.trim_end();
            l == "kind: Secret" || l == "kind: 'Secret'" || l == "kind: \"Secret\""
        });
        let mut in_values = false;
        let mut child: Option<usize> = None;
        for l in doc.drain(..) {
            let indent = l.len() - l.trim_start().len();
            let body = l.trim_end_matches(['\n', '\r']);
            if secret && indent == 0 && !body.trim().is_empty() {
                let b = body.trim_end();
                in_values = b == "data:" || b == "stringData:";
                child = None;
                out.push_str(l);
                continue;
            }
            if in_values && !body.trim().is_empty() {
                let c = *child.get_or_insert(indent);
                if indent == c {
                    if let Some((k, _)) = body.split_once(':') {
                        out.push_str(&format!("{k}: {REDACTED}{}", &l[body.len()..]));
                        *touched = true;
                        continue;
                    }
                } else if indent > c {
                    continue; // the rest of a block scalar value
                }
            }
            out.push_str(l);
        }
    };
    for line in text.split_inclusive('\n') {
        if line.trim_end() == "---" || line.starts_with("--- ") {
            flush(&mut doc, &mut out, &mut touched);
            out.push_str(line);
            continue;
        }
        doc.push(line);
    }
    flush(&mut doc, &mut out, &mut touched);
    if touched { out } else { text.to_string() }
}

// ── x509 (display only) ────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct CertInfo {
    pub not_after: DateTime<Utc>,
    pub dns_names: Vec<String>,
    pub common_name: Option<String>,
    pub issuer: Option<String>,
}

#[derive(Clone, Copy)]
struct Tlv {
    tag: u8,
    start: usize,
    end: usize,
}

fn tlv(b: &[u8], i: usize) -> Option<Tlv> {
    let tag = *b.get(i)?;
    let mut len = *b.get(i + 1)? as usize;
    let mut p = i + 2;
    if len & 0x80 != 0 {
        let n = len & 0x7f;
        len = 0;
        for _ in 0..n {
            len = len.checked_mul(256)? + *b.get(p)? as usize;
            p += 1;
        }
    }
    (p + len <= b.len()).then_some(Tlv { tag, start: p, end: p + len })
}

fn kids(b: &[u8], t: Tlv) -> Option<Vec<Tlv>> {
    let mut out = Vec::new();
    let mut i = t.start;
    while i < t.end {
        let c = tlv(b, i)?;
        i = c.end;
        out.push(c);
    }
    Some(out)
}

fn der_text(b: &[u8], t: Tlv) -> String {
    String::from_utf8_lossy(&b[t.start..t.end]).into_owned()
}

fn name_attr(b: &[u8], name: Tlv, oid: &[u8]) -> Option<String> {
    for set in kids(b, name)? {
        for pair in kids(b, set)? {
            let k = kids(b, pair)?;
            if let [id, value, ..] = k.as_slice() {
                if &b[id.start..id.end] == oid {
                    return Some(der_text(b, *value));
                }
            }
        }
    }
    None
}

fn der_time(b: &[u8], t: Tlv) -> Option<DateTime<Utc>> {
    let s = der_text(b, t);
    let full = if t.tag == 0x17 { format!("{}{s}", if s.get(0..2)?.parse::<u32>().ok()? < 50 { "20" } else { "19" }) } else { s };
    let n = |a: usize, l: usize| full.get(a..a + l).and_then(|x| x.parse::<u32>().ok());
    Utc.with_ymd_and_hms(n(0, 4)? as i32, n(4, 2)?, n(6, 2)?, n(8, 2)?, n(10, 2)?, n(12, 2).unwrap_or(0)).single()
}

/// The first certificate of a PEM bundle: expiry, hosts, subject CN, issuer.
pub fn parse_certificate(pem: &str) -> Option<CertInfo> {
    let start = pem.find("-----BEGIN CERTIFICATE-----")? + "-----BEGIN CERTIFICATE-----".len();
    let end = start + pem[start..].find("-----END CERTIFICATE-----")?;
    let b = b64_bytes(&pem[start..end])?;
    let cert = tlv(&b, 0)?;
    let tbs = *kids(&b, cert)?.first()?;
    let f = kids(&b, tbs)?;
    let o = if f.first()?.tag == 0xa0 { 1 } else { 0 };
    let issuer = *f.get(o + 2)?;
    let validity = kids(&b, *f.get(o + 3)?)?;
    let subject = *f.get(o + 4)?;
    let mut dns = Vec::new();
    if let Some(ext_wrap) = f.iter().find(|t| t.tag == 0xa3) {
        for ext in kids(&b, *kids(&b, *ext_wrap)?.first()?)? {
            let parts = kids(&b, ext)?;
            if parts.first().is_none_or(|p| b[p.start..p.end] != [0x55, 0x1d, 0x11]) {
                continue;
            }
            let octets = *parts.last()?;
            for gn in kids(&b, tlv(&b, octets.start)?)? {
                if gn.tag == 0x82 {
                    dns.push(der_text(&b, gn));
                }
            }
        }
    }
    Some(CertInfo {
        not_after: der_time(&b, *validity.get(1)?)?,
        dns_names: dns,
        common_name: name_attr(&b, subject, &[0x55, 0x04, 0x03]),
        issuer: name_attr(&b, issuer, &[0x55, 0x04, 0x0a]).or_else(|| name_attr(&b, issuer, &[0x55, 0x04, 0x03])),
    })
}

/// The certificate in a TLS Secret, if it has a readable one.
pub fn secret_cert(secret: &Value) -> Option<CertInfo> {
    if secret["type"] != "kubernetes.io/tls" {
        return None;
    }
    parse_certificate(&secret_decoded(secret, "tls.crt")?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(k: &str, v: &str) -> KvRow {
        KvRow::new(k, v)
    }
    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }
    fn none() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    // configmapSecretEditor.test.ts

    #[test]
    fn secret_types() {
        assert_eq!(CREATABLE_SECRET_TYPES[0].id, "Opaque");
        assert!(canonical_keys("Opaque").is_empty());
        assert_eq!(canonical_keys("kubernetes.io/tls"), ["tls.crt", "tls.key"]);
        assert_eq!(canonical_keys("kubernetes.io/basic-auth"), ["username", "password"]);
        assert_eq!(canonical_keys("kubernetes.io/ssh-auth"), ["ssh-privatekey"]);
        assert_eq!(canonical_keys(DOCKER_TYPE), [".dockerconfigjson"]);
        assert_eq!(secret_type_id(""), "Opaque");
        assert_eq!(secret_type_id("kubernetes.io/service-account-token"), "Opaque");
        assert_eq!(secret_type_id("kubernetes.io/tls"), "kubernetes.io/tls");
    }

    #[test]
    fn secret_value_round_trip() {
        for s in ["", "hunter2", "naïve:tökén", "multi\nline\nvalue"] {
            assert_eq!(decode_secret_value(&b64_encode(s)).as_deref(), Some(s));
        }
        assert_eq!(decode_secret_value(&B64.encode([0xff, 0xfe, 0x00, 0x01])), None);
        assert_eq!(decoded_byte_length(&b64_encode("hello")), 5);
        assert_eq!(decoded_byte_length(""), 0);
    }

    #[test]
    fn configmap_submit_gate() {
        assert!(can_submit_configmap("cm", "default", &[row("a", "1")]));
        assert!(!can_submit_configmap("", "default", &[row("a", "1")]));
        assert!(!can_submit_configmap("cm", "", &[row("a", "1")]));
        assert!(!can_submit_configmap("cm", "default", &[row("a", "1"), row("a", "2")]));
        assert!(can_submit_configmap("cm", "default", &[row("a", ""), row("", "ignored")]));
    }

    #[test]
    fn secret_submit_gate() {
        let d = DockerCreds::default();
        assert!(can_submit_secret("s", "default", "Opaque", &[row("a", "v")], &d));
        assert!(!can_submit_secret("s", "default", "Opaque", &[row("", "")], &d));
        assert!(!can_submit_secret("s", "default", "Opaque", &[row("a", "1"), row("a", "2")], &d));
        let tls = "kubernetes.io/tls";
        assert!(can_submit_secret("s", "default", tls, &[row("tls.crt", "CERT"), row("tls.key", "KEY")], &d));
        assert!(!can_submit_secret("s", "default", tls, &[row("tls.crt", "CERT"), row("tls.key", "")], &d));
        let bin = KvRow { key: "tls.crt".into(), value: String::new(), binary: Some(1024) };
        assert!(can_submit_secret("s", "default", tls, &[bin, row("tls.key", "KEY")], &d));
        let mut dk = DockerCreds { server: "ghcr.io".into(), username: "u".into(), password: "p".into(), email: String::new() };
        assert!(can_submit_secret("s", "default", DOCKER_TYPE, &[], &dk));
        dk.password.clear();
        assert!(!can_submit_secret("s", "default", DOCKER_TYPE, &[], &dk));
        assert!(!can_submit_secret("", "default", "Opaque", &[row("a", "v")], &d));
        assert!(!can_submit_secret("s", "", "Opaque", &[row("a", "v")], &d));
    }

    #[test]
    fn configmap_yaml() {
        assert_eq!(
            build_configmap_yaml("my-config", "default", &map(&[("foo", "bar")]), &none(), &none()),
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: 'my-config'\n  namespace: 'default'\ndata:\n  'foo': 'bar'\n"
        );
        let y = build_configmap_yaml("c", "default", &map(&[("app.conf", "server:\n  port: 8080\n  debug: false")]), &none(), &none());
        assert!(y.contains("  'app.conf': |-"));
        assert!(y.contains("    server:"));
        assert!(y.contains("      port: 8080"));
        assert!(y.contains("      debug: false"));
        assert!(build_configmap_yaml("c", "d", &map(&[("k", "a\nb\n")]), &none(), &none()).contains("  'k': |\n"));
        assert!(build_configmap_yaml("c", "d", &map(&[("k", "a\nb")]), &none(), &none()).contains("  'k': |-\n"));
        assert!(build_configmap_yaml("c", "d", &map(&[("k", "a\n\n")]), &none(), &none()).contains("  'k': |+\n"));
        let y = build_configmap_yaml("c", "default", &map(&[("z", "1"), ("a", "2")]), &map(&[("cert.pem", "QklOQVJZ")]), &none());
        let lines: Vec<&str> = y.lines().collect();
        let pos = |s: &str| lines.iter().position(|l| *l == s).unwrap();
        assert!(pos("  'a': '2'") < pos("  'z': '1'"));
        assert!(y.contains("  'cert.pem': 'QklOQVJZ'"));
        assert!(y.find("data:").unwrap() < y.find("binaryData:").unwrap());
        let y = build_configmap_yaml("c", "default", &none(), &none(), &none());
        assert!(!y.contains("\ndata:") && !y.contains("binaryData:"));
        assert!(build_configmap_yaml("c", "d", &map(&[("k", "a'b")]), &none(), &none()).contains("  'k': 'a''b'"));
    }

    #[test]
    fn secret_yaml() {
        let y = build_secret_yaml("s", "default", "Opaque", &map(&[("user", "admin"), ("pass", "p@ss")]), &none(), &none());
        assert!(y.contains("type: 'Opaque'"));
        assert!(y.contains(&format!("  'user': '{}'", b64_encode("admin"))));
        assert!(y.contains(&format!("  'pass': '{}'", b64_encode("p@ss"))));
        assert!(!y.contains("stringData"));
        let y = build_secret_yaml("s", "d", "Opaque", &map(&[("z", "1"), ("a", "2")]), &none(), &none());
        assert!(y.find("'a'").unwrap() < y.find("'z'").unwrap());
        let y = build_secret_yaml("s", "d", "kubernetes.io/tls", &map(&[("tls.key", "KEYTEXT")]), &map(&[("tls.crt", "QUxSRUFEWUI2NA==")]), &none());
        assert!(y.contains("  'tls.crt': 'QUxSRUFEWUI2NA=='"));
        assert!(y.contains(&format!("  'tls.key': '{}'", b64_encode("KEYTEXT"))));
        assert!(build_secret_yaml("s", "d", "kubernetes.io/tls", &none(), &none(), &none()).contains("type: 'kubernetes.io/tls'"));
    }

    #[test]
    fn secret_manifest_keeps_binary() {
        let live = json!({"data": {"blob": B64.encode([0xff, 0xfe]), "text": b64_encode("old")}});
        let rows = seed_secret_rows(&live);
        assert_eq!(rows.iter().find(|r| r.key == "blob").unwrap().binary, Some(2));
        let mut rows = rows;
        rows.iter_mut().find(|r| r.key == "text").unwrap().value = "new".into();
        let y = secret_manifest("s", "ns", "Opaque", &rows, &DockerCreds::default(), Some(&live));
        assert!(y.contains(&format!("'blob': '{}'", B64.encode([0xff, 0xfe]))));
        assert!(y.contains(&format!("'text': '{}'", b64_encode("new"))));
    }

    #[test]
    fn docker_form_round_trip() {
        let form = DockerCreds { server: "ghcr.io".into(), username: "octocat".into(), password: "tok".into(), email: "o@x.com".into() };
        let json = b64_decode_lossy(&encode_docker_config_json(&form)).unwrap();
        let v: Value = serde_json::from_str(&json).unwrap();
        let e = &v["auths"]["ghcr.io"];
        assert_eq!(e["username"], "octocat");
        assert_eq!(e["password"], "tok");
        assert_eq!(b64_decode_lossy(e["auth"].as_str().unwrap()).unwrap(), "octocat:tok");
        assert_eq!(e["email"], "o@x.com");
        assert_eq!(parse_docker_creds(&json), Some(form));
        let blank = DockerCreds { server: "r".into(), username: "u".into(), password: "p".into(), email: String::new() };
        let v: Value = serde_json::from_str(&b64_decode_lossy(&encode_docker_config_json(&blank)).unwrap()).unwrap();
        assert!(v["auths"]["r"].get("email").is_none());
        assert_eq!(parse_docker_creds("not json"), None);
        assert_eq!(parse_docker_creds("{}"), None);
    }

    #[test]
    fn seeding_rows() {
        let cm = json!({"data": {"z": "1", "a": "2"}, "binaryData": {"cert.pem": "QklO"}});
        let rows = seed_configmap_rows(&cm);
        assert_eq!(rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), ["a", "z"]);
        assert!(rows.iter().all(|r| r.binary.is_none()));
        let rows = seed_configmap_rows(&json!({}));
        assert_eq!(rows, vec![KvRow::default()]);
        let s = json!({"data": {"text": b64_encode("hello"), "blob": B64.encode([0xff, 0xfe, 0x00, 0x01])}});
        let rows = seed_secret_rows(&s);
        let text = rows.iter().find(|r| r.key == "text").unwrap();
        let blob = rows.iter().find(|r| r.key == "blob").unwrap();
        assert_eq!((text.value.as_str(), text.binary), ("hello", None));
        assert_eq!((blob.value.as_str(), blob.binary), ("", Some(4)));
        assert_eq!(rows_to_data(&[row("  a  ", "1"), row("", "skip"), row("a", "2")]), map(&[("a", "2")]));
    }

    // dockerconfigjson.test.ts

    #[test]
    fn base64_lossy() {
        for s in ["", "hello", "user:p@ss/word", "naïve:tökén"] {
            assert_eq!(b64_decode_lossy(&b64_encode(s)).as_deref(), Some(s));
        }
        let enc = b64_encode("alice:secret");
        assert_eq!(b64_decode_lossy(&format!("{}\n{}", &enc[..4], &enc[4..])).as_deref(), Some("alice:secret"));
    }

    #[test]
    fn registry_keys() {
        for a in ["docker.io", "index.docker.io", "registry-1.docker.io", "https://index.docker.io/v1/", "https://docker.io", "DOCKER.IO"] {
            assert_eq!(normalize_registry_key(a), DOCKER_HUB_KEY);
        }
        assert_eq!(normalize_registry_key("ghcr.io"), "ghcr.io");
        assert_eq!(normalize_registry_key("  registry.example.com  "), "registry.example.com");
        assert_eq!(display_registry(DOCKER_HUB_KEY), "docker.io");
        assert_eq!(display_registry("ghcr.io"), "ghcr.io");
    }

    #[test]
    fn docker_config_json() {
        let parse = |b64: &str| -> Value { serde_json::from_str(&b64_decode_lossy(b64).unwrap()).unwrap() };
        let v = parse(&build_docker_config_json("ghcr.io", "alice", "tok123", None));
        let e = &v["auths"]["ghcr.io"];
        assert_eq!((e["username"].as_str(), e["password"].as_str()), (Some("alice"), Some("tok123")));
        assert_eq!(b64_decode_lossy(e["auth"].as_str().unwrap()).unwrap(), "alice:tok123");
        assert!(e.get("email").is_none());
        let v = parse(&build_docker_config_json("docker.io", "bob", "pw", None));
        assert_eq!(v["auths"].as_object().unwrap().keys().collect::<Vec<_>>(), [DOCKER_HUB_KEY]);
        let v = parse(&build_docker_config_json("ghcr.io", "a", "b", Some("a@x.io")));
        assert_eq!(v["auths"]["ghcr.io"]["email"], "a@x.io");
        let auths: Value = serde_json::from_str(&build_auths(&[
            RegistryCredential { registry: "docker.io", username: "u1", password: "p1", email: None },
            RegistryCredential { registry: "ghcr.io", username: "u2", password: "p2", email: None },
        ]))
        .unwrap();
        assert_eq!(auths.as_object().unwrap().len(), 2);
        assert_eq!(b64_decode_lossy(auths["ghcr.io"]["auth"].as_str().unwrap()).unwrap(), "u2:p2");
    }

    #[test]
    fn extract_registry_for_display() {
        let secret = |reg: &str, u: &str, p: &str| json!({"type": DOCKER_TYPE, "data": {DOCKER_KEY: build_docker_config_json(reg, u, p, None)}});
        let got = extract_registry(&secret("ghcr.io", "alice", "supersecret"));
        assert_eq!(got, Some(("ghcr.io".into(), "alice".into())));
        assert!(!format!("{got:?}").contains("supersecret"));
        assert_eq!(extract_registry(&secret("docker.io", "bob", "pw")), Some(("docker.io".into(), "bob".into())));
        let carol = json!({"type": DOCKER_TYPE, "data": {DOCKER_KEY: b64_encode(&json!({"auths": {"ghcr.io": {"auth": b64_encode("carol:pw")}}}).to_string())}});
        assert_eq!(extract_registry(&carol), Some(("ghcr.io".into(), "carol".into())));
        assert_eq!(extract_registry(&json!({"type": "Opaque", "data": {"foo": b64_encode("bar")}})), None);
        assert_eq!(extract_registry(&json!({"type": DOCKER_TYPE})), None);
        assert_eq!(extract_registry(&json!({"type": DOCKER_TYPE, "data": {DOCKER_KEY: b64_encode("not json")}})), None);
        assert_eq!(extract_registry(&json!({"type": DOCKER_TYPE, "data": {DOCKER_KEY: b64_encode("{\"auths\":{}}")}})), None);
        assert_eq!(registry_hosts(&secret("https://ghcr.io/v2/", "a", "b")), ["ghcr.io"]);
    }

    #[test]
    fn dns1123() {
        for n in ["rigel-dockerhub", "a", "a.b.c", "reg-1"] {
            assert!(is_valid_dns1123_subdomain(n), "{n}");
        }
        let long = "a".repeat(254);
        for n in ["", "Rigel", "-bad", "bad-", "under_score", long.as_str()] {
            assert!(!is_valid_dns1123_subdomain(n), "{n}");
        }
    }

    // ingressEditor.test.ts

    fn full() -> IngressInput {
        IngressInput {
            name: "web".into(),
            namespace: "default".into(),
            class: "nginx".into(),
            annotations: vec![("cert-manager.io/cluster-issuer".into(), "letsencrypt-prod".into())],
            labels: vec![("app".into(), "web".into())],
            rules: vec![RuleInput { host: "rigel.sh".into(), paths: vec![PathInput { path: "/".into(), path_type: "Prefix".into(), service: "marketing".into(), port: "80".into() }] }],
            tls: vec![TlsInput { hosts: "rigel.sh".into(), secret: "web-tls".into() }],
        }
    }

    #[test]
    fn ingress_full_manifest() {
        assert_eq!(
            build_ingress_yaml(&full()),
            "apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: web
  namespace: default
  labels:
    app: web
  annotations:
    cert-manager.io/cluster-issuer: letsencrypt-prod
spec:
  ingressClassName: nginx
  tls:
    - hosts:
        - rigel.sh
      secretName: web-tls
  rules:
    - host: rigel.sh
      http:
        paths:
          - path: \"/\"
            pathType: Prefix
            backend:
              service:
                name: marketing
                port:
                  number: 80
"
        );
    }

    #[test]
    fn ingress_omits_empty_sections() {
        let y = build_ingress_yaml(&IngressInput {
            name: "bare".into(),
            namespace: "apps".into(),
            rules: vec![RuleInput { host: String::new(), paths: vec![PathInput { path: "/api".into(), path_type: "Prefix".into(), service: "api".into(), port: "8080".into() }] }],
            ..Default::default()
        });
        for s in ["labels:", "annotations:", "ingressClassName:", "tls:"] {
            assert!(!y.contains(s), "{s}");
        }
        assert!(y.contains("    -\n      http:"));
        assert!(y.contains("number: 8080"));
    }

    #[test]
    fn ingress_ports_and_skips() {
        let with = |port: &str| IngressInput { tls: vec![], rules: vec![RuleInput { host: "x".into(), paths: vec![PathInput { path: "/".into(), path_type: "Prefix".into(), service: "svc".into(), port: port.into() }] }], ..full() };
        assert!(build_ingress_yaml(&with("http")).contains("port:\n                  name: http"));
        assert!(build_ingress_yaml(&with("443")).contains("port:\n                  number: 443"));
        let y = build_ingress_yaml(&IngressInput {
            tls: vec![],
            rules: vec![
                RuleInput { host: "a.com".into(), paths: vec![PathInput::default()] },
                RuleInput { host: String::new(), paths: vec![PathInput { path: "/x".into(), ..PathInput::default() }] },
            ],
            ..full()
        });
        assert!(y.contains("- host: a.com"));
        assert!(!y.contains("/x"));
    }

    #[test]
    fn ingress_from_live() {
        let live = json!({
            "metadata": {"name": "web", "namespace": "default", "labels": {"app": "web"},
                "annotations": {"cert-manager.io/cluster-issuer": "letsencrypt-prod", LAST_APPLIED: "{...}"}},
            "spec": {"ingressClassName": "nginx",
                "rules": [{"host": "rigel.sh", "http": {"paths": [{"path": "/", "pathType": "Prefix", "backend": {"service": {"name": "marketing", "port": {"number": 80}}}}]}}],
                "tls": [{"hosts": ["rigel.sh", "www.rigel.sh"], "secretName": "web-tls"}]}
        });
        let i = ingress_to_input(&live);
        assert_eq!(i.annotations, vec![("cert-manager.io/cluster-issuer".to_string(), "letsencrypt-prod".to_string())]);
        assert_eq!(i.labels, vec![("app".to_string(), "web".to_string())]);
        assert_eq!(i.class, "nginx");
        assert_eq!(i.rules[0].paths[0], PathInput { path: "/".into(), path_type: "Prefix".into(), service: "marketing".into(), port: "80".into() });
        assert_eq!(i.tls[0].hosts, "rigel.sh, www.rigel.sh");
        let named = json!({"metadata": {"name": "api", "namespace": "apps"}, "spec": {"rules": [{"host": "api.x", "http": {"paths": [{"path": "/", "pathType": "Prefix", "backend": {"service": {"name": "api", "port": {"name": "http"}}}}]}}]}});
        let y = build_ingress_yaml(&ingress_to_input(&named));
        assert!(y.contains("name: api"));
        assert!(y.contains("port:\n                  name: http"));
    }

    #[test]
    fn ingress_submit_gate() {
        assert!(can_submit_ingress(&full()));
        assert!(!can_submit_ingress(&IngressInput { name: "  ".into(), ..full() }));
        let half = IngressInput { rules: vec![RuleInput { host: "x".into(), paths: vec![PathInput { service: "svc".into(), ..PathInput::default() }] }], ..full() };
        assert!(!can_submit_ingress(&half));
        assert!(!can_submit_ingress(&IngressInput { rules: vec![RuleInput::default()], ..full() }));
    }

    // secretRedaction.test.ts

    const PLAIN: &str = "hunter2-super-secret";

    fn redaction_fixture() -> String {
        format!(
            "apiVersion: v1\nkind: Secret\nmetadata:\n  name: db-credentials\n  namespace: default\ntype: Opaque\ndata:\n  password: {}\n  url: {}\n",
            b64_encode(PLAIN),
            b64_encode("postgres://u:p@host/db")
        )
    }

    fn no_value(out: &str) {
        assert!(!out.contains(&b64_encode(PLAIN)), "{out}");
        assert!(!out.contains(PLAIN), "{out}");
    }

    #[test]
    fn redacts_yaml_data() {
        let out = redact_secret_values(&redaction_fixture());
        no_value(&out);
        for s in ["db-credentials", "Opaque", "password", "url", REDACTED] {
            assert!(out.contains(s), "{s}");
        }
        let out = redact_secret_values(&format!("apiVersion: v1\nkind: Secret\nmetadata:\n  name: s\nstringData:\n  password: {PLAIN}\n  multi: |\n    {PLAIN}\n    more\n"));
        no_value(&out);
        let out = redact_secret_values(&format!("{}---\n{}", redaction_fixture(), redaction_fixture()));
        no_value(&out);
        assert_eq!(out.matches(REDACTED).count(), 4);
        let out = redact_secret_values(&format!("apiVersion: v1\nkind: Secret\nmetadata:\n  name: sh.helm.release.v1.memos.v1\ntype: helm.sh/release.v1\ndata:\n  release: {}\n", b64_encode(PLAIN)));
        no_value(&out);
    }

    #[test]
    fn redacts_json_lists() {
        let list = json!({"apiVersion": "v1", "kind": "List", "items": [
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "cm"}, "data": {"keep": "visible"}},
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "s"}, "data": {"password": b64_encode(PLAIN)}}
        ]})
        .to_string();
        let out = redact_secret_values(&list);
        no_value(&out);
        assert!(out.contains("visible"));
    }

    #[test]
    fn redaction_leaves_the_rest() {
        assert!(B64.decode(REDACTED).is_err());
        let dep = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\nspec:\n  replicas: 2\n";
        assert_eq!(redact_secret_values(dep), dep);
        let table = "NAME   TYPE     DATA   AGE\ndb     Opaque   2      216d\n";
        assert_eq!(redact_secret_values(table), table);
        let empty = "apiVersion: v1\nkind: Secret\nmetadata:\n  name: s\ntype: Opaque\n";
        assert_eq!(redact_secret_values(empty), empty);
    }

    // configmapsDisplay.test.ts (the parts the drawer uses)

    #[test]
    fn display_helpers() {
        assert_eq!(value_kind("ca.crt", "-----BEGIN CERTIFICATE-----\nabc"), ValueKind::Certificate);
        assert_eq!(value_kind("x", " {\"a\": 1}"), ValueKind::Json);
        assert_eq!(value_kind("x", "{not json"), ValueKind::Text);
        assert_eq!(value_kind("app.YAML", "a: 1"), ValueKind::Yaml);
        assert_eq!(value_lines("a\nb\n"), ["a", "b"]);
        assert_eq!(value_lines(""), [""]);
        let cm = json!({"data": {"b": "hello", "a": "x"}, "binaryData": {"c": "QUJD"}});
        assert_eq!(configmap_key_count(&cm), 3);
        assert_eq!(configmap_keys(&cm), ["a", "b", "c"]);
        assert_eq!(configmap_total_bytes(&cm), 9);
    }

    #[test]
    fn reads_a_certificate() {
        // Self-signed: CN example.com, O Example Org, SAN example.com + www.example.com.
        let pem = "-----BEGIN CERTIFICATE-----
MIICPDCCAaWgAwIBAgIUNIu9WkW+D9mcDBwrvDUi8wibC7wwDQYJKoZIhvcNAQEL
BQAwLDEUMBIGA1UEAwwLZXhhbXBsZS5jb20xFDASBgNVBAoMC0V4YW1wbGUgT3Jn
MB4XDTI2MTIxNjAyMzEzM1oXDTM2MTIxMzAyMzEzM1owLDEUMBIGA1UEAwwLZXhh
bXBsZS5jb20xFDASBgNVBAoMC0V4YW1wbGUgT3JnMIGfMA0GCSqGSIb3DQEBAQUA
A4GNADCBiQKBgQC+HkvIQcTEd/k0SLVb8hAdsCIvHy/MOaa8YfvBLE7BbNQmTdhc
VbBTPLFUt2jB6shArU8qSwlbp7Dh+nlDSmXO+s35VZHlgpPk3nu32iqi8RuOQHWy
O9ZAvTKPEEg/98cMXdaZYl2KpuQaJiW3Vkuo7sLBPUCBwNQIjXVpQPcdFQIDAQAB
o1swWTAdBgNVHQ4EFgQUgePetOuMg3IOWNyPxEDBq3KAGtEwDwYDVR0TAQH/BAUw
AwEB/zAnBgNVHREEIDAeggtleGFtcGxlLmNvbYIPd3d3LmV4YW1wbGUuY29tMA0G
CSqGSIb3DQEBCwUAA4GBABXS7Bc7uL0aZOX0o9SA9L+kslCaECNln4APsKk0YMmL
jRKi88apQH5HBg0bP3ZGuNQ3wr/JhSUtHWMRGWcBJn9c14k4m+SiFX0kfMA2gu6U
8mHhpRmGoqRsifAEtkGQF8ZFo3vtfJ/yhMJaOaroUy7MzmC4uNXLaKbBRe/KYihh
-----END CERTIFICATE-----";
        let c = parse_certificate(pem).unwrap();
        assert_eq!(c.dns_names, ["example.com", "www.example.com"]);
        assert_eq!(c.common_name.as_deref(), Some("example.com"));
        assert_eq!(c.issuer.as_deref(), Some("Example Org"));
        assert_eq!(c.not_after.to_rfc3339(), "2036-12-13T02:31:33+00:00");
        let secret = json!({"type": "kubernetes.io/tls", "data": {"tls.crt": b64_encode(pem)}});
        assert_eq!(secret_cert(&secret), Some(c));
        // A broken or absent cert reads as None, never panics.
        assert_eq!(parse_certificate(&pem[..200]), None);
        assert_eq!(parse_certificate("nope"), None);
    }
}
