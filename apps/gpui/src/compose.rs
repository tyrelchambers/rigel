//! Docker Compose → Kubernetes conversion: a port of packages/compose (parse,
//! resources, convert, explain, hints, env, names) plus the two helpers the
//! migration page takes from packages/k8s (parseExistingResources,
//! dropManifestDocs). Pure; the page lives in compose_page.rs.
//!
//! The TypeScript works on the JSON the `yaml` package makes of the file, so
//! this parses into the same JS-like value first (`J`) and keeps JavaScript's
//! String()/Number() coercions where the TypeScript relies on them. Output is
//! block YAML in the `yaml` package's default style (2-space indent, sequences
//! indented under their key).

use crate::catalog_page::{CatalogApp, image_repo_path, repo_paths_match};

// ── JS-like values ──────────────────────────────────────────────────────────

/// What `yaml.parse` hands the TypeScript: JSON-ish, maps in insertion order.
#[derive(Clone, Debug, PartialEq)]
enum J {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// `key in obj` for a plain object (arrays have no such keys here).
    fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// `v && typeof v === "object"` (arrays included, as in JS).
    fn is_object(&self) -> bool {
        matches!(self, J::Obj(_) | J::Arr(_))
    }

    /// Object.entries(): arrays give their indices as keys.
    fn entries(&self) -> Vec<(String, J)> {
        match self {
            J::Obj(m) => m.clone(),
            J::Arr(a) => a.iter().enumerate().map(|(i, v)| (i.to_string(), v.clone())).collect(),
            _ => Vec::new(),
        }
    }
}

/// JavaScript's Number → String.
pub fn js_num(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n.is_infinite() {
        if n > 0. { "Infinity".into() } else { "-Infinity".into() }
    } else if n.fract() == 0. && n.abs() < 1e21 {
        format!("{}", n as i128)
    } else {
        format!("{n}")
    }
}

/// String(v).
fn js_string(v: &J) -> String {
    match v {
        J::Null => "null".into(),
        J::Bool(b) => b.to_string(),
        J::Num(n) => js_num(*n),
        J::Str(s) => s.clone(),
        J::Arr(a) => a.iter().map(|x| if matches!(x, J::Null) { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        J::Obj(_) => "[object Object]".into(),
    }
}

/// Number(s) for a string: trimmed, "" is 0, hex/octal/binary prefixes, and
/// none of Rust's extra spellings (inf, nan).
fn js_number_str(s: &str) -> f64 {
    let t = s.trim();
    if t.is_empty() {
        return 0.;
    }
    for (p, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(rest) = t.strip_prefix(p) {
            return u64::from_str_radix(rest, radix).map(|v| v as f64).unwrap_or(f64::NAN);
        }
    }
    match t {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if t.chars().any(|c| !(c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))) {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// Number(v).
fn js_number(v: &J) -> f64 {
    match v {
        J::Null => 0.,
        J::Bool(b) => f64::from(u8::from(*b)),
        J::Num(n) => *n,
        J::Str(s) => js_number_str(s),
        J::Arr(_) | J::Obj(_) => js_number_str(&js_string(v)),
    }
}

fn from_yaml(y: &yaml_rust2::Yaml) -> J {
    use yaml_rust2::Yaml;
    match y {
        Yaml::Real(_) => J::Num(y.as_f64().unwrap_or(f64::NAN)),
        Yaml::Integer(i) => J::Num(*i as f64),
        Yaml::String(s) => J::Str(s.clone()),
        Yaml::Boolean(b) => J::Bool(*b),
        Yaml::Array(a) => J::Arr(a.iter().map(from_yaml).collect()),
        Yaml::Hash(h) => {
            let mut m: Vec<(String, J)> = Vec::new();
            for (k, v) in h {
                // A null key becomes "", anything else its String().
                let key = match from_yaml(k) {
                    J::Null => String::new(),
                    other => js_string(&other),
                };
                let val = from_yaml(v);
                match m.iter_mut().find(|(x, _)| *x == key) {
                    Some(slot) => slot.1 = val,
                    None => m.push((key, val)),
                }
            }
            J::Obj(m)
        }
        Yaml::Alias(_) | Yaml::Null | Yaml::BadValue => J::Null,
    }
}

/// yaml.parse(text): one document (none is null); more than one is an error.
fn parse_yaml(text: &str) -> Result<J, String> {
    let docs = yaml_rust2::YamlLoader::load_from_str(text).map_err(|e| e.to_string())?;
    if docs.len() > 1 {
        return Err("Source contains multiple documents; please use YAML.parseAllDocuments()".into());
    }
    Ok(docs.first().map(from_yaml).unwrap_or(J::Null))
}

// ── types (types.ts) ────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct ComposePort {
    pub container_port: f64,
    pub published_port: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VolumeKind {
    Named,
    Bind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComposeVolume {
    pub name: String,
    pub mount_path: String,
    pub kind: VolumeKind,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComposeService {
    pub name: String,
    pub image: Option<String>,
    pub ports: Vec<ComposePort>,
    /// Insertion-ordered, like a JS object.
    pub environment: Vec<(String, String)>,
    pub volumes: Vec<ComposeVolume>,
    pub command: Option<Vec<String>>,
    pub replicas: f64,
    pub depends_on: Vec<String>,
    pub unsupported: Vec<String>,
}

impl ComposeService {
    /// The image, when it is a non-empty string (the TypeScript's `if (!service.image)`).
    fn image(&self) -> Option<&str> {
        self.image.as_deref().filter(|s| !s.is_empty())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComposeModel {
    pub services: Vec<ComposeService>,
    pub ignored_top_level: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixOption {
    EmitSecrets,
    BindMountsToPvc,
    Expose,
    AddWaitInit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WarningFix {
    pub label: &'static str,
    pub option: FixOption,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Warning {
    pub severity: Severity,
    pub service: Option<String>,
    pub directive: Option<String>,
    pub message: String,
    pub fix: Option<WarningFix>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CatalogHint {
    pub service: String,
    pub app_id: String,
    pub app_name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ManifestDoc {
    pub kind: String,
    pub name: String,
    pub yaml: String,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct ConversionResult {
    pub manifests: Vec<ManifestDoc>,
    pub warnings: Vec<Warning>,
    pub catalog_hints: Vec<CatalogHint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Expose {
    #[default]
    None,
    LoadBalancer,
    Ingress,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct ConvertFixes {
    pub emit_secrets: bool,
    pub bind_mounts_to_pvc: bool,
    pub expose: Expose,
    pub ingress_host: String,
    pub add_wait_init: bool,
}

// ── names.ts / env.ts ───────────────────────────────────────────────────────

pub fn sanitize_name(raw: &str) -> String {
    let mut s = String::new();
    for c in raw.to_lowercase().chars() {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' { c } else { '-' };
        if !(c == '-' && s.ends_with('-')) {
            s.push(c);
        }
    }
    let s = s.trim_matches('-');
    if s.is_empty() { "app".into() } else { s.into() }
}

pub fn is_secret_env_key(key: &str) -> bool {
    let k = key.to_uppercase();
    k.contains("PASSWORD") || k.contains("SECRET") || k.contains("TOKEN") || k.contains("APIKEY") || k.ends_with("_KEY")
}

// ── parse.ts ────────────────────────────────────────────────────────────────

const UNSUPPORTED_KEYS: [&str; 6] = ["privileged", "network_mode", "devices", "cap_add", "pid", "userns_mode"];
const IGNORED_TOP_LEVEL: [&str; 3] = ["configs", "secrets", "networks"];

fn to_env_record(env: Option<&J>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut set = |k: String, v: String| match out.iter_mut().find(|(x, _)| *x == k) {
        Some(slot) => slot.1 = v,
        None => out.push((k, v)),
    };
    match env {
        Some(J::Arr(items)) => {
            for item in items {
                let s = js_string(item);
                match s.find('=') {
                    None => set(s, String::new()),
                    Some(eq) => set(s[..eq].to_string(), s[eq + 1..].to_string()),
                }
            }
        }
        Some(J::Obj(m)) => {
            for (k, v) in m {
                set(k.clone(), if matches!(v, J::Null) { String::new() } else { js_string(v) });
            }
        }
        _ => {}
    }
    out
}

fn valid_host(host: f64) -> bool {
    host.is_finite() && host > 0.
}

fn to_ports(ports: Option<&J>) -> (Vec<ComposePort>, bool) {
    let Some(J::Arr(items)) = ports else { return (Vec::new(), false) };
    let mut out = Vec::new();
    let mut dropped = false;
    for p in items {
        match p {
            J::Num(n) => out.push(ComposePort { container_port: *n, published_port: None }),
            J::Str(s) => {
                let bare = s.split('/').next().unwrap_or("");
                let parts: Vec<&str> = bare.split(':').collect();
                let container = js_number_str(parts[parts.len() - 1]);
                if !container.is_finite() {
                    dropped = true;
                    continue;
                }
                let host = if parts.len() > 1 { js_number_str(parts[parts.len() - 2]) } else { f64::NAN };
                out.push(ComposePort { container_port: container, published_port: valid_host(host).then_some(host) });
            }
            J::Obj(_) => {
                if let Some(J::Num(target)) = p.get("target") {
                    let host = match p.get("published") {
                        None | Some(J::Null) => f64::NAN,
                        Some(v) => js_number(v),
                    };
                    out.push(ComposePort { container_port: *target, published_port: valid_host(host).then_some(host) });
                }
            }
            _ => {}
        }
    }
    (out, dropped)
}

fn to_depends_on(dep: Option<&J>) -> Vec<String> {
    match dep {
        Some(J::Arr(a)) => a.iter().map(js_string).collect(),
        Some(J::Obj(m)) => m.iter().map(|(k, _)| k.clone()).collect(),
        _ => Vec::new(),
    }
}

fn is_bind_source(src: &str) -> bool {
    src.starts_with('.') || src.starts_with('/') || src.starts_with('~')
}

fn to_volumes(volumes: Option<&J>) -> Vec<ComposeVolume> {
    let Some(J::Arr(items)) = volumes else { return Vec::new() };
    let mut out = Vec::new();
    for v in items {
        match v {
            J::Str(s) => {
                let parts: Vec<&str> = s.split(':').collect();
                if parts.len() < 2 {
                    continue;
                }
                let (source, mount_path) = (parts[0].to_string(), parts[1].to_string());
                if is_bind_source(&source) {
                    out.push(ComposeVolume { name: String::new(), mount_path, kind: VolumeKind::Bind, source });
                } else {
                    out.push(ComposeVolume { name: sanitize_name(&source), mount_path, kind: VolumeKind::Named, source });
                }
            }
            J::Obj(_) => {
                let target = match v.get("target") {
                    Some(J::Str(t)) if !t.is_empty() => t.clone(),
                    _ => continue,
                };
                let source = match v.get("source") {
                    Some(J::Str(s)) if !s.is_empty() => Some(s.clone()),
                    _ => None,
                };
                let is_bind_type = matches!(v.get("type"), Some(J::Str(t)) if t == "bind");
                if is_bind_type || source.as_deref().is_some_and(is_bind_source) {
                    out.push(ComposeVolume { name: String::new(), mount_path: target, kind: VolumeKind::Bind, source: source.unwrap_or_default() });
                } else if let Some(source) = source {
                    out.push(ComposeVolume { name: sanitize_name(&source), mount_path: target, kind: VolumeKind::Named, source });
                }
            }
            _ => {}
        }
    }
    out
}

/// `cmd.split(/\s+/)`: leading or trailing whitespace leaves an empty piece.
fn split_ws(s: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut in_ws = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !in_ws {
                out.push(String::new());
                in_ws = true;
            }
        } else {
            in_ws = false;
            out.last_mut().unwrap().push(c);
        }
    }
    out
}

fn to_command(cmd: Option<&J>) -> Option<Vec<String>> {
    match cmd {
        Some(J::Str(s)) => (!s.is_empty()).then(|| split_ws(s)),
        Some(J::Arr(a)) => Some(a.iter().map(js_string).collect()),
        _ => None,
    }
}

pub fn parse_compose(text: &str) -> Result<ComposeModel, String> {
    let doc = parse_yaml(text)?;
    let empty = J::Obj(Vec::new());
    let root = if doc.is_object() { &doc } else { &empty };

    let services_raw = match root.get("services") {
        Some(v) if v.is_object() => v.entries(),
        _ => Vec::new(),
    };
    let mut services = Vec::new();
    for (name, raw) in services_raw {
        let svc = if raw.is_object() { raw } else { J::Obj(Vec::new()) };
        let replicas = match svc.get("deploy").and_then(|d| d.get("replicas")) {
            Some(J::Num(n)) => *n,
            _ => 1.,
        };
        let (ports, dropped) = to_ports(svc.get("ports"));
        let mut unsupported: Vec<String> = UNSUPPORTED_KEYS.iter().filter(|k| svc.has(k)).map(|k| k.to_string()).collect();
        if dropped {
            unsupported.push("ports".into());
        }
        services.push(ComposeService {
            name,
            image: match svc.get("image") {
                Some(J::Str(s)) => Some(s.clone()),
                _ => None,
            },
            ports,
            environment: to_env_record(svc.get("environment")),
            volumes: to_volumes(svc.get("volumes")),
            command: to_command(svc.get("command")),
            replicas,
            depends_on: to_depends_on(svc.get("depends_on")),
            unsupported,
        });
    }

    let ignored_top_level = IGNORED_TOP_LEVEL.iter().filter(|k| root.has(k)).map(|k| k.to_string()).collect();
    Ok(ComposeModel { services, ignored_top_level })
}

// ── YAML output (the `yaml` package's stringify defaults) ──────────────────

/// An ordered YAML node for the manifests we build.
#[derive(Clone, Debug, PartialEq)]
pub enum Y {
    Map(Vec<(String, Y)>),
    Seq(Vec<Y>),
    Str(String),
    Num(f64),
}

fn s(v: impl Into<String>) -> Y {
    Y::Str(v.into())
}

fn map<const N: usize>(entries: [(&str, Y); N]) -> Y {
    Y::Map(entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

impl Y {
    fn get(&self, key: &str) -> Option<&Y> {
        match self {
            Y::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn str_at(&self, path: &[&str]) -> Option<&str> {
        let mut cur = self;
        for p in path {
            cur = cur.get(p)?;
        }
        match cur {
            Y::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// Would a plain scalar read back as something other than this string?
fn needs_quotes(v: &str) -> bool {
    if v.is_empty() || v.trim() != v {
        return true;
    }
    let lower = v.to_ascii_lowercase();
    // YAML 1.2 core null/bool, plus the 1.1 booleans kubectl's parser still reads.
    if matches!(v, "~" | "null" | "Null" | "NULL" | "true" | "True" | "TRUE" | "false" | "False" | "FALSE")
        || matches!(lower.as_str(), "yes" | "no" | "on" | "off" | "y" | "n")
    {
        return true;
    }
    let body = v.strip_prefix(['-', '+']).unwrap_or(v);
    let is_int = !body.is_empty() && body.chars().all(|c| c.is_ascii_digit());
    let is_hex = v.strip_prefix("0x").is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_hexdigit()));
    let is_oct = v.strip_prefix("0o").is_some_and(|r| !r.is_empty() && r.chars().all(|c| ('0'..='7').contains(&c)));
    let is_special = matches!(body, ".inf" | ".Inf" | ".INF") || matches!(v, ".nan" | ".NaN" | ".NAN");
    let is_float = {
        let (mant, exp) = match body.find(['e', 'E']) {
            Some(i) => (&body[..i], Some(&body[i + 1..])),
            None => (body, None),
        };
        let mant_ok = match mant.split_once('.') {
            Some((a, b)) => a.chars().all(|c| c.is_ascii_digit()) && b.chars().all(|c| c.is_ascii_digit()) && !(a.is_empty() && b.is_empty()),
            None => !mant.is_empty() && mant.chars().all(|c| c.is_ascii_digit()),
        };
        let exp_ok = exp.is_none_or(|e| {
            let e = e.strip_prefix(['-', '+']).unwrap_or(e);
            !e.is_empty() && e.chars().all(|c| c.is_ascii_digit())
        });
        mant_ok && exp_ok
    };
    if is_int || is_hex || is_oct || is_special || is_float {
        return true;
    }
    let mut chars = v.chars();
    let first = chars.next().unwrap_or(' ');
    if "#&*!|>'\"%@`,[]{}".contains(first) {
        return true;
    }
    if "-?:".contains(first) && chars.next().is_none_or(char::is_whitespace) {
        return true;
    }
    v.contains(": ") || v.contains(" #") || v.ends_with(':') || v.contains('\t') || v.contains('\r')
}

fn scalar(v: &Y) -> String {
    match v {
        Y::Str(s) if needs_quotes(s) => serde_json::to_string(s).unwrap_or_default(),
        Y::Str(s) => s.clone(),
        Y::Num(n) if n.is_nan() => ".nan".into(),
        Y::Num(n) if n.is_infinite() => if *n > 0. { ".inf".into() } else { "-.inf".into() },
        Y::Num(n) => js_num(*n),
        Y::Map(_) => "{}".into(),
        Y::Seq(_) => "[]".into(),
    }
}

/// `|` block for a multi-line string, its lines at `ind`.
fn block(text: &str, ind: usize) -> String {
    let trailing = text.len() - text.trim_end_matches('\n').len();
    let chomp = match trailing {
        0 => "-",
        1 => "",
        _ => "+",
    };
    let indicator = if text.starts_with(' ') { "2" } else { "" };
    let pad = " ".repeat(ind);
    let mut out = format!("|{indicator}{chomp}\n");
    for line in text.trim_end_matches('\n').split('\n') {
        if line.is_empty() {
            out.push('\n');
        } else {
            out.push_str(&format!("{pad}{line}\n"));
        }
    }
    for _ in 1..trailing {
        out.push('\n');
    }
    out
}

fn emit(v: &Y, ind: usize, out: &mut String) {
    let pad = " ".repeat(ind);
    match v {
        Y::Map(m) => {
            for (k, val) in m {
                let key = scalar(&Y::Str(k.clone()));
                match val {
                    Y::Map(x) if !x.is_empty() => {
                        out.push_str(&format!("{pad}{key}:\n"));
                        emit(val, ind + 2, out);
                    }
                    Y::Seq(x) if !x.is_empty() => {
                        out.push_str(&format!("{pad}{key}:\n"));
                        emit(val, ind + 2, out);
                    }
                    Y::Str(s) if s.contains('\n') => out.push_str(&format!("{pad}{key}: {}", block(s, ind + 2))),
                    _ => out.push_str(&format!("{pad}{key}: {}\n", scalar(val))),
                }
            }
        }
        Y::Seq(items) => {
            for item in items {
                match item {
                    Y::Map(x) if !x.is_empty() => {
                        let mut inner = String::new();
                        emit(item, ind + 2, &mut inner);
                        out.push_str(&format!("{pad}- {}", &inner[ind + 2..]));
                    }
                    Y::Seq(x) if !x.is_empty() => {
                        let mut inner = String::new();
                        emit(item, ind + 2, &mut inner);
                        out.push_str(&format!("{pad}- {}", &inner[ind + 2..]));
                    }
                    Y::Str(s) if s.contains('\n') => out.push_str(&format!("{pad}- {}", block(s, ind + 2))),
                    _ => out.push_str(&format!("{pad}- {}\n", scalar(item))),
                }
            }
        }
        other => out.push_str(&format!("{pad}{}\n", scalar(other))),
    }
}

pub fn stringify(v: &Y) -> String {
    let mut out = String::new();
    emit(v, 0, &mut out);
    out
}

// ── resources.ts ────────────────────────────────────────────────────────────

fn pvc_name(service: &ComposeService, vol: &ComposeVolume) -> String {
    let v = if vol.name.is_empty() { &vol.mount_path } else { &vol.name };
    format!("{}-{}", sanitize_name(&service.name), sanitize_name(v))
}

fn vol_name(vol: &ComposeVolume) -> String {
    if vol.kind == VolumeKind::Named { vol.name.clone() } else { sanitize_name(&vol.mount_path) }
}

fn env_entries(service: &ComposeService) -> Vec<Y> {
    let secret_name = sanitize_name(&service.name);
    service
        .environment
        .iter()
        .map(|(name, value)| {
            if is_secret_env_key(name) {
                map([("name", s(name)), ("valueFrom", map([("secretKeyRef", map([("name", s(&secret_name)), ("key", s(name))]))]))])
            } else {
                map([("name", s(name)), ("value", s(value))])
            }
        })
        .collect()
}

fn dedupe_by<T: Clone>(items: &[T], key: impl Fn(&T) -> String) -> Vec<T> {
    let mut seen = std::collections::HashSet::new();
    items.iter().filter(|i| seen.insert(key(i))).cloned().collect()
}

pub struct ResolvedVolumes {
    pub volumes: Vec<Y>,
    pub mounts: Vec<Y>,
    pub pvcs: Vec<ComposeVolume>,
}

pub fn resolve_volumes(service: &ComposeService, fixes: &ConvertFixes) -> ResolvedVolumes {
    let selected: Vec<ComposeVolume> =
        service.volumes.iter().filter(|v| v.kind == VolumeKind::Named || (v.kind == VolumeKind::Bind && fixes.bind_mounts_to_pvc)).cloned().collect();
    let pvcs = dedupe_by(&selected, vol_name);
    ResolvedVolumes {
        volumes: pvcs.iter().map(|v| map([("name", s(vol_name(v))), ("persistentVolumeClaim", map([("claimName", s(pvc_name(service, v)))]))])).collect(),
        mounts: pvcs.iter().map(|v| map([("name", s(vol_name(v))), ("mountPath", s(&v.mount_path))])).collect(),
        pvcs,
    }
}

/// First container port of every service, by service name (`firstPorts`).
pub type FirstPorts = Vec<(String, Option<f64>)>;

fn wait_init_containers(service: &ComposeService, first_ports: &FirstPorts) -> Vec<Y> {
    service
        .depends_on
        .iter()
        .filter_map(|dep| first_ports.iter().find(|(n, _)| n == dep).map(|(_, p)| (dep, *p)))
        .map(|(dep, port)| {
            let d = sanitize_name(dep);
            let cmd = match port {
                Some(p) => format!("until nc -z {d} {}; do echo waiting for {d}; sleep 2; done", js_num(p)),
                None => format!("until nslookup {d}; do sleep 2; done"),
            };
            map([("name", s(format!("wait-for-{d}"))), ("image", s("busybox:1.36")), ("command", Y::Seq(vec![s("sh"), s("-c"), s(cmd)]))])
        })
        .collect()
}

pub fn build_deployment(service: &ComposeService, namespace: &str, fixes: &ConvertFixes, first_ports: &FirstPorts) -> Y {
    let name = sanitize_name(&service.name);
    let ResolvedVolumes { volumes, mounts, .. } = resolve_volumes(service, fixes);
    let init_containers = if fixes.add_wait_init { wait_init_containers(service, first_ports) } else { Vec::new() };
    let mut container = vec![("name".to_string(), s(&name)), ("image".to_string(), s(service.image.clone().unwrap_or_default()))];
    if let Some(cmd) = &service.command {
        container.push(("args".into(), Y::Seq(cmd.iter().map(s).collect())));
    }
    if !service.environment.is_empty() {
        container.push(("env".into(), Y::Seq(env_entries(service))));
    }
    if !service.ports.is_empty() {
        container.push(("ports".into(), Y::Seq(service.ports.iter().map(|p| map([("containerPort", Y::Num(p.container_port))])).collect())));
    }
    if !mounts.is_empty() {
        container.push(("volumeMounts".into(), Y::Seq(mounts)));
    }
    let mut pod_spec = Vec::new();
    if !init_containers.is_empty() {
        pod_spec.push(("initContainers".to_string(), Y::Seq(init_containers)));
    }
    pod_spec.push(("containers".into(), Y::Seq(vec![Y::Map(container)])));
    if !volumes.is_empty() {
        pod_spec.push(("volumes".into(), Y::Seq(volumes)));
    }
    let app = || map([("app", s(&name))]);
    map([
        ("apiVersion", s("apps/v1")),
        ("kind", s("Deployment")),
        ("metadata", map([("name", s(&name)), ("namespace", s(namespace)), ("labels", app())])),
        (
            "spec",
            map([
                ("replicas", Y::Num(service.replicas)),
                ("selector", map([("matchLabels", app())])),
                ("template", map([("metadata", map([("labels", app())])), ("spec", Y::Map(pod_spec))])),
            ]),
        ),
    ])
}

pub fn build_pvc(vol: &ComposeVolume, service: &ComposeService, namespace: &str) -> Y {
    map([
        ("apiVersion", s("v1")),
        ("kind", s("PersistentVolumeClaim")),
        ("metadata", map([("name", s(pvc_name(service, vol))), ("namespace", s(namespace))])),
        (
            "spec",
            map([("accessModes", Y::Seq(vec![s("ReadWriteOnce")])), ("resources", map([("requests", map([("storage", s("1Gi"))]))]))]),
        ),
    ])
}

pub fn build_service(service: &ComposeService, namespace: &str, expose: Expose) -> Option<Y> {
    if service.ports.is_empty() {
        return None;
    }
    let name = sanitize_name(&service.name);
    let ports = dedupe_by(&service.ports, |p| js_num(p.container_port));
    let has_published = service.ports.iter().any(|p| p.published_port.is_some());
    let kind = if expose == Expose::LoadBalancer && has_published { "LoadBalancer" } else { "ClusterIP" };
    Some(map([
        ("apiVersion", s("v1")),
        ("kind", s("Service")),
        ("metadata", map([("name", s(&name)), ("namespace", s(namespace)), ("labels", map([("app", s(&name))]))])),
        (
            "spec",
            map([
                ("type", s(kind)),
                ("selector", map([("app", s(&name))])),
                (
                    "ports",
                    Y::Seq(
                        ports
                            .iter()
                            .map(|p| {
                                map([
                                    ("name", s(format!("p{}", js_num(p.container_port)))),
                                    ("port", Y::Num(p.container_port)),
                                    ("targetPort", Y::Num(p.container_port)),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ]),
        ),
    ]))
}

pub fn build_secret(service: &ComposeService, namespace: &str) -> Option<Y> {
    let entries: Vec<(String, Y)> = service.environment.iter().filter(|(k, _)| is_secret_env_key(k)).map(|(k, v)| (k.clone(), s(v))).collect();
    if entries.is_empty() {
        return None;
    }
    Some(map([
        ("apiVersion", s("v1")),
        ("kind", s("Secret")),
        ("metadata", map([("name", s(sanitize_name(&service.name))), ("namespace", s(namespace))])),
        ("type", s("Opaque")),
        ("stringData", Y::Map(entries)),
    ]))
}

pub fn build_ingress(services: &[ComposeService], namespace: &str, host: &str) -> Option<Y> {
    let exposed: Vec<&ComposeService> = services.iter().filter(|s| s.image().is_some() && s.ports.iter().any(|p| p.published_port.is_some())).collect();
    if exposed.is_empty() || host.is_empty() {
        return None;
    }
    let single = exposed.len() == 1;
    let paths = exposed
        .iter()
        .map(|svc| {
            let name = sanitize_name(&svc.name);
            let port = svc.ports.iter().find(|p| p.published_port.is_some()).map(|p| p.container_port).unwrap_or_default();
            map([
                ("path", s(if single { "/".to_string() } else { format!("/{name}") })),
                ("pathType", s("Prefix")),
                ("backend", map([("service", map([("name", s(&name)), ("port", map([("number", Y::Num(port))]))]))])),
            ])
        })
        .collect();
    Some(map([
        ("apiVersion", s("networking.k8s.io/v1")),
        ("kind", s("Ingress")),
        ("metadata", map([("name", s("compose-ingress")), ("namespace", s(namespace))])),
        ("spec", map([("rules", Y::Seq(vec![map([("host", s(host)), ("http", map([("paths", Y::Seq(paths))]))])]))])),
    ]))
}

// ── hints.ts ────────────────────────────────────────────────────────────────

pub fn catalog_hints(services: &[ComposeService], apps: &[CatalogApp]) -> Vec<CatalogHint> {
    let mut out = Vec::new();
    for service in services {
        let Some(image) = service.image() else { continue };
        let running = image_repo_path(image);
        if let Some(app) = apps.iter().find(|a| a.match_images.iter().any(|raw| repo_paths_match(&running, &image_repo_path(raw)))) {
            out.push(CatalogHint { service: service.name.clone(), app_id: app.id.clone(), app_name: app.name.clone() });
        }
    }
    out
}

// ── convert.ts ──────────────────────────────────────────────────────────────

fn doc(obj: Y) -> ManifestDoc {
    ManifestDoc {
        kind: obj.str_at(&["kind"]).unwrap_or_default().to_string(),
        name: obj.str_at(&["metadata", "name"]).unwrap_or_default().to_string(),
        yaml: stringify(&obj),
    }
}

fn warn(severity: Severity, service: Option<&str>, directive: Option<&str>, message: String, fix: Option<(&'static str, FixOption)>) -> Warning {
    Warning {
        severity,
        service: service.map(str::to_string),
        directive: directive.map(str::to_string),
        message,
        fix: fix.map(|(label, option)| WarningFix { label, option }),
    }
}

/// convert() with the bundled catalog for hints.
pub fn convert(compose_text: &str, namespace: &str, fixes: &ConvertFixes) -> Result<ConversionResult, String> {
    convert_with(compose_text, namespace, fixes, crate::catalog_page::catalog())
}

pub fn convert_with(compose_text: &str, namespace: &str, fixes: &ConvertFixes, apps: &[CatalogApp]) -> Result<ConversionResult, String> {
    use Severity::{Info, Warning as Warn};
    let model = parse_compose(compose_text)?;
    let expose_active = fixes.expose == Expose::LoadBalancer || (fixes.expose == Expose::Ingress && !fixes.ingress_host.is_empty());
    let mut first_ports: FirstPorts = Vec::new();
    for svc in &model.services {
        let p = svc.ports.first().map(|p| p.container_port);
        match first_ports.iter_mut().find(|(n, _)| *n == svc.name) {
            Some(slot) => slot.1 = p,
            None => first_ports.push((svc.name.clone(), p)),
        }
    }

    let mut manifests = Vec::new();
    let mut warnings = Vec::new();

    for key in &model.ignored_top_level {
        warnings.push(warn(Info, None, Some(key), format!("Top-level \"{key}\" is not translated and was ignored."), None));
    }

    for service in &model.services {
        let sname = service.name.as_str();
        if service.image().is_none() {
            warnings.push(warn(Warn, Some(sname), None, format!("Service \"{sname}\" has no image; skipped."), None));
            continue;
        }

        manifests.push(doc(build_deployment(service, namespace, fixes, &first_ports)));

        if let Some(svc_obj) = build_service(service, namespace, fixes.expose) {
            manifests.push(doc(svc_obj));
        }

        for vol in resolve_volumes(service, fixes).pvcs {
            manifests.push(doc(build_pvc(&vol, service, namespace)));
        }

        if !fixes.bind_mounts_to_pvc {
            for vol in service.volumes.iter().filter(|v| v.kind == VolumeKind::Bind) {
                warnings.push(warn(
                    Warn,
                    Some(sname),
                    Some("volumes"),
                    format!("Host bind mount \"{}:{}\" is not translated. Use a PVC or configure storage manually.", vol.source, vol.mount_path),
                    Some(("Convert to PVC", FixOption::BindMountsToPvc)),
                ));
            }
        }

        if fixes.emit_secrets
            && let Some(secret) = build_secret(service, namespace)
        {
            manifests.push(doc(secret));
        }

        if !expose_active {
            for p in &service.ports {
                if let Some(published) = p.published_port {
                    warnings.push(warn(
                        Info,
                        Some(sname),
                        Some("ports"),
                        format!(
                            "Published port {}:{} became a ClusterIP Service. To expose it outside the cluster, add an Ingress.",
                            js_num(published),
                            js_num(p.container_port)
                        ),
                        Some(("Expose", FixOption::Expose)),
                    ));
                }
            }
        }

        if !fixes.emit_secrets {
            for (name, _) in &service.environment {
                if is_secret_env_key(name) {
                    warnings.push(warn(
                        Warn,
                        Some(sname),
                        Some(name),
                        format!("Env \"{name}\" looks like a secret and now references Secret \"{sname}\". Create that Secret before applying."),
                        Some(("Generate Secret", FixOption::EmitSecrets)),
                    ));
                }
            }
        }

        if service.replicas > 1. && service.volumes.iter().any(|v| v.kind == VolumeKind::Named) {
            warnings.push(warn(
                Warn,
                Some(sname),
                None,
                format!(
                    "Service \"{sname}\" has {} replicas and a volume; consider a StatefulSet instead of Deployment + RWO PVC.",
                    js_num(service.replicas)
                ),
                None,
            ));
        }

        for directive in &service.unsupported {
            warnings.push(warn(Warn, Some(sname), Some(directive), format!("\"{directive}\" is not translated to Kubernetes and was dropped."), None));
        }
    }

    if !fixes.add_wait_init && model.services.iter().any(|s| !s.depends_on.is_empty()) {
        warnings.push(warn(
            Info,
            None,
            Some("depends_on"),
            "depends_on ordering has no Kubernetes equivalent. Pods start in parallel; make services resilient to startup order.".into(),
            Some(("Add wait-for init containers", FixOption::AddWaitInit)),
        ));
    }

    if fixes.expose == Expose::Ingress
        && !fixes.ingress_host.is_empty()
        && let Some(ingress) = build_ingress(&model.services, namespace, &fixes.ingress_host)
    {
        manifests.push(doc(ingress));
    }

    Ok(ConversionResult { manifests, warnings, catalog_hints: catalog_hints(&model.services, apps) })
}

pub fn combine_manifests(docs: &[ManifestDoc]) -> String {
    docs.iter().map(|d| d.yaml.trim_end()).collect::<Vec<_>>().join("\n---\n") + "\n"
}

// ── explain.ts ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct ExplainedResource {
    pub kind: &'static str,
    pub count: usize,
    pub text: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Explanation {
    pub summary: String,
    pub resources: Vec<ExplainedResource>,
}

const RESOURCE_TEXT: [(&str, &str); 5] = [
    ("Deployment", "Run your app containers and restart any that crash."),
    ("Service", "Give your apps stable in-cluster addresses so they can reach each other by name."),
    ("PersistentVolumeClaim", "Reserve durable storage so your data survives restarts and updates."),
    ("Secret", "Hold sensitive values like passwords and tokens, separate from your app config."),
    ("Ingress", "Route traffic from outside the cluster to your app at the hostname you set."),
];

pub fn explain_conversion(result: &ConversionResult) -> Explanation {
    let total = result.manifests.len();
    let apps = result.manifests.iter().filter(|m| m.kind == "Deployment").count();
    let summary = if total == 0 {
        String::new()
    } else {
        format!(
            "Your Compose file becomes {total} Kubernetes resource{}: {apps} app{} plus the networking and storage that keep them running.",
            if total == 1 { "" } else { "s" },
            if apps == 1 { "" } else { "s" }
        )
    };
    let resources = RESOURCE_TEXT
        .iter()
        .filter_map(|(kind, text)| {
            let count = result.manifests.iter().filter(|m| m.kind == *kind).count();
            (count > 0).then_some(ExplainedResource { kind, count, text })
        })
        .collect();
    Explanation { summary, resources }
}

// ── page helpers (ComposeMigratePanel.tsx) ─────────────────────────────────

/// "Deployment ×2   Service ×1   PVC ×1", kinds in first-seen order.
pub fn resource_tally(result: Option<&ConversionResult>) -> String {
    let Some(r) = result else { return String::new() };
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for m in &r.manifests {
        match counts.iter_mut().find(|(k, _)| *k == m.kind) {
            Some(c) => c.1 += 1,
            None => counts.push((&m.kind, 1)),
        }
    }
    counts
        .iter()
        .map(|(k, n)| format!("{} ×{n}", if *k == "PersistentVolumeClaim" { "PVC" } else { k }))
        .collect::<Vec<_>>()
        .join("   ")
}

/// "2 Deployments", "1 Volume claim".
pub fn explain_label(kind: &str, count: usize) -> String {
    let pair = match kind {
        "Deployment" => Some(("Deployment", "Deployments")),
        "Service" => Some(("Service", "Services")),
        "PersistentVolumeClaim" => Some(("Volume claim", "Volume claims")),
        "Secret" => Some(("Secret", "Secrets")),
        "Ingress" => Some(("Ingress", "Ingresses")),
        _ => None,
    };
    let label = match pair {
        Some((one, many)) => if count == 1 { one } else { many },
        None => kind,
    };
    format!("{count} {label}")
}

// ── packages/k8s: applyLedger.parseExistingResources, manifestFilter ───────

#[derive(Clone, Debug, PartialEq)]
pub struct ResourceRef {
    /// Singular lowercase, e.g. "deployment".
    pub kind: String,
    pub name: String,
}

/// Resources a `kubectl apply --dry-run=server` reported as already there
/// (`configured` or `unchanged`); `created` lines are new.
pub fn parse_existing_resources(stdout: &str) -> Vec<ResourceRef> {
    let mut out = Vec::new();
    for raw in stdout.split('\n') {
        let line = raw.trim();
        let Some(slash) = line.find('/') else { continue };
        let kind = &line[..slash];
        if kind.is_empty() || kind.contains(char::is_whitespace) {
            continue;
        }
        let rest = &line[slash + 1..];
        let name_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (name, after) = rest.split_at(name_end);
        if name.is_empty() || after.is_empty() {
            continue;
        }
        let status = after.trim_start();
        let word_end = status.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(status.len());
        if !matches!(&status[..word_end], "configured" | "unchanged") {
            continue;
        }
        out.push(ResourceRef { kind: kind.split('.').next().unwrap_or(kind).to_lowercase(), name: name.to_string() });
    }
    out
}

/// `yaml` with every document whose kind+name is in `remove` left out (kind
/// compared case-insensitively). Kept documents keep their text; empty and
/// comment-only ones are dropped. "" when nothing remains.
pub fn drop_manifest_docs(yaml: &str, remove: &[ResourceRef]) -> String {
    if remove.is_empty() {
        return yaml.to_string();
    }
    let drop: std::collections::HashSet<String> = remove.iter().map(|r| format!("{}/{}", r.kind.to_lowercase(), r.name)).collect();
    let mut docs: Vec<String> = vec![String::new()];
    for line in yaml.split('\n') {
        let t = line.trim_end();
        if t == "---" || t.starts_with("--- ") {
            docs.push(t.strip_prefix("---").unwrap_or("").trim_start().to_string());
            docs.last_mut().unwrap().push('\n');
        } else {
            let d = docs.last_mut().unwrap();
            d.push_str(line);
            d.push('\n');
        }
    }
    let mut kept = Vec::new();
    for d in docs {
        let text = d.trim();
        if text.is_empty() || text == "null" || text.lines().all(|l| l.trim().is_empty() || l.trim_start().starts_with('#')) {
            continue;
        }
        if let Ok(obj) = parse_yaml(text)
            && let (Some(J::Str(kind)), Some(J::Str(name))) = (obj.get("kind"), obj.get("metadata").and_then(|m| m.get("name")))
            && drop.contains(&format!("{}/{name}", kind.to_lowercase()))
        {
            continue;
        }
        kept.push(text.to_string());
    }
    if kept.is_empty() { String::new() } else { kept.join("\n---\n") + "\n" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(text: &str, fixes: ConvertFixes) -> ConversionResult {
        convert(text, "apps", &fixes).unwrap()
    }

    fn kinds(r: &ConversionResult) -> Vec<&str> {
        r.manifests.iter().map(|m| m.kind.as_str()).collect()
    }

    fn find<'a>(r: &'a ConversionResult, kind: &str) -> &'a ManifestDoc {
        r.manifests.iter().find(|m| m.kind == kind).unwrap()
    }

    fn count(hay: &str, needle: &str) -> usize {
        hay.matches(needle).count()
    }

    fn svc(name: &str, image: Option<&str>) -> ComposeService {
        ComposeService {
            name: name.into(),
            image: image.map(str::to_string),
            ports: vec![],
            environment: vec![],
            volumes: vec![],
            command: None,
            replicas: 1.,
            depends_on: vec![],
            unsupported: vec![],
        }
    }

    fn named(name: &str, mount: &str, source: &str) -> ComposeVolume {
        ComposeVolume { name: name.into(), mount_path: mount.into(), kind: VolumeKind::Named, source: source.into() }
    }

    fn port(c: f64, p: Option<f64>) -> ComposePort {
        ComposePort { container_port: c, published_port: p }
    }

    // names.test.ts
    #[test]
    fn sanitize_names() {
        assert_eq!(sanitize_name("My_App"), "my-app");
        assert_eq!(sanitize_name("web"), "web");
        assert_eq!(sanitize_name("_svc_"), "svc");
        assert_eq!(sanitize_name("a__b"), "a-b");
        assert_eq!(sanitize_name("___"), "app");
    }

    // env.test.ts
    #[test]
    fn secret_env_keys() {
        for k in ["POSTGRES_PASSWORD", "API_TOKEN", "MY_SECRET", "APIKEY", "TLS_KEY", "db_password"] {
            assert!(is_secret_env_key(k), "{k}");
        }
        for k in ["HOST", "PORT", "KEYCLOAK_URL", "LOG_LEVEL"] {
            assert!(!is_secret_env_key(k), "{k}");
        }
    }

    // parse.test.ts
    const SAMPLE: &str = "
services:
  web:
    image: nginx:1.27
    ports:
      - \"8080:80\"
    environment:
      LOG_LEVEL: info
      API_TOKEN: abc
  db:
    image: postgres:16
    environment:
      - POSTGRES_PASSWORD=secret
    volumes:
      - dbdata:/var/lib/postgresql/data
      - ./local:/host
    deploy:
      replicas: 2
    privileged: true
networks:
  default: {}
";

    #[test]
    fn parses_services() {
        let m = parse_compose(SAMPLE).unwrap();
        let web = m.services.iter().find(|s| s.name == "web").unwrap();
        assert_eq!(web.image.as_deref(), Some("nginx:1.27"));
        assert_eq!(web.ports, vec![port(80., Some(8080.))]);
        assert_eq!(web.environment, vec![("LOG_LEVEL".into(), "info".into()), ("API_TOKEN".into(), "abc".into())]);
        let db = m.services.iter().find(|s| s.name == "db").unwrap();
        assert_eq!(db.environment, vec![("POSTGRES_PASSWORD".into(), "secret".into())]);
        assert_eq!(db.replicas, 2.);
        assert!(db.volumes.contains(&named("dbdata", "/var/lib/postgresql/data", "dbdata")));
        assert!(db.volumes.contains(&ComposeVolume { name: String::new(), mount_path: "/host".into(), kind: VolumeKind::Bind, source: "./local".into() }));
        assert!(db.unsupported.contains(&"privileged".to_string()));
        assert!(m.ignored_top_level.contains(&"networks".to_string()));
    }

    #[test]
    fn parse_edge_cases() {
        assert!(parse_compose(":\n  - [unbalanced").is_err());
        assert!(parse_compose("services: {}").unwrap().services.is_empty());
        let m = parse_compose("services:\n  web: nginx\n").unwrap();
        let web = &m.services[0];
        assert_eq!(web.image, None);
        assert!(web.ports.is_empty() && web.environment.is_empty() && web.volumes.is_empty() && web.depends_on.is_empty());
        assert!(parse_compose("services: foo").unwrap().services.is_empty());
        let arr = parse_compose("services:\n  web:\n    image: nginx\n    depends_on: [db, cache]\n").unwrap();
        assert_eq!(arr.services[0].depends_on, vec!["db", "cache"]);
        let map = parse_compose("services:\n  web:\n    image: nginx\n    depends_on:\n      db:\n        condition: service_started\n").unwrap();
        assert_eq!(map.services[0].depends_on, vec!["db"]);
        let range = parse_compose("services:\n  web:\n    image: nginx\n    ports:\n      - \"3000-3005:3000-3005\"\n").unwrap();
        assert!(range.services[0].ports.is_empty());
        assert!(range.services[0].unsupported.contains(&"ports".to_string()));
        let no_host = parse_compose("services:\n  web:\n    image: nginx\n    ports:\n      - \":80\"\n").unwrap();
        assert_eq!(no_host.services[0].ports, vec![port(80., None)]);
    }

    #[test]
    fn parse_js_coercions() {
        let m = parse_compose(
            "services:\n  web:\n    image: nginx\n    command: \"nginx -g  daemon\"\n    environment:\n      N: 5\n      F: 1.0\n      B: true\n      E:\n    ports:\n      - 80\n      - target: 443\n        published: \"8443\"\n      - \"127.0.0.1:9090:90/tcp\"\n    volumes:\n      - type: bind\n        source: ./conf\n        target: /etc/conf\n      - source: Data\n        target: /data\n",
        )
        .unwrap();
        let web = &m.services[0];
        assert_eq!(web.command, Some(vec!["nginx".into(), "-g".into(), "daemon".into()]));
        assert_eq!(
            web.environment,
            vec![("N".into(), "5".into()), ("F".into(), "1".into()), ("B".into(), "true".into()), ("E".into(), "".into())]
        );
        assert_eq!(web.ports, vec![port(80., None), port(443., Some(8443.)), port(90., Some(9090.))]);
        assert_eq!(web.volumes[0].kind, VolumeKind::Bind);
        assert_eq!(web.volumes[1], named("data", "/data", "Data"));
    }

    // resources.test.ts
    #[test]
    fn deployment_basics() {
        let mut s = svc("My_Web", Some("nginx:1.27"));
        s.environment = vec![("LOG_LEVEL".into(), "info".into())];
        s.replicas = 3.;
        let d = build_deployment(&s, "apps", &ConvertFixes::default(), &vec![]);
        let y = stringify(&d);
        assert_eq!(d.str_at(&["kind"]), Some("Deployment"));
        assert_eq!(d.str_at(&["metadata", "name"]), Some("my-web"));
        assert_eq!(d.str_at(&["metadata", "namespace"]), Some("apps"));
        assert!(y.contains("  replicas: 3\n"));
        assert!(y.contains("          image: nginx:1.27\n"));
        assert!(y.contains("            - name: LOG_LEVEL\n              value: info\n"));
    }

    #[test]
    fn deployment_secret_env_and_volumes() {
        let mut s = svc("web", Some("nginx:1.27"));
        s.environment = vec![("POSTGRES_PASSWORD".into(), "x".into())];
        s.volumes = vec![named("data", "/data", "data")];
        let y = stringify(&build_deployment(&s, "apps", &ConvertFixes::default(), &vec![]));
        assert!(y.contains("- name: POSTGRES_PASSWORD\n              valueFrom:\n                secretKeyRef:\n                  name: web\n                  key: POSTGRES_PASSWORD\n"));
        assert!(y.contains("volumeMounts:\n            - name: data\n              mountPath: /data\n"));
        assert!(y.contains("volumes:\n        - name: data\n          persistentVolumeClaim:\n            claimName: web-data\n"));
    }

    #[test]
    fn deployment_command_as_args() {
        let mut s = svc("web", Some("nginx:1.27"));
        s.command = Some(vec!["nginx".into(), "-g".into(), "daemon off;".into()]);
        let y = stringify(&build_deployment(&s, "apps", &ConvertFixes::default(), &vec![]));
        assert!(y.contains("args:\n            - nginx\n            - -g\n            - daemon off;\n"));
    }

    #[test]
    fn pvc_named_service_volume() {
        let p = build_pvc(&named("data", "/data", "data"), &svc("web", Some("x")), "apps");
        assert_eq!(p.str_at(&["kind"]), Some("PersistentVolumeClaim"));
        assert_eq!(p.str_at(&["metadata", "name"]), Some("web-data"));
        assert!(stringify(&p).contains("accessModes:\n    - ReadWriteOnce\n"));
    }

    #[test]
    fn service_ports() {
        let mut s = svc("web", Some("x"));
        s.ports = vec![port(80., Some(8080.))];
        let y = stringify(&build_service(&s, "apps", Expose::None).unwrap());
        assert!(y.contains("type: ClusterIP"));
        assert!(y.contains("    - name: p80\n      port: 80\n      targetPort: 80\n"));
        assert!(build_service(&svc("web", Some("x")), "apps", Expose::None).is_none());
        s.ports = vec![port(80., Some(8080.)), port(80., Some(443.))];
        assert_eq!(count(&stringify(&build_service(&s, "apps", Expose::None).unwrap()), "- name: p80"), 1);
    }

    #[test]
    fn named_volume_dedupe() {
        let mut s = svc("web", Some("x"));
        s.volumes = vec![named("data", "/data", "data"), named("data", "/data", "Data")];
        let y = stringify(&build_deployment(&s, "apps", &ConvertFixes::default(), &vec![]));
        assert_eq!(count(&y, "mountPath:"), 1);
        assert_eq!(count(&y, "claimName: web-data"), 1);
    }

    // convert.test.ts
    const COMPOSE: &str = "
services:
  web:
    image: nginx:1.27
    ports: [\"8080:80\"]
    environment:
      API_TOKEN: abc
    depends_on: [db]
  db:
    image: nextcloud:29
    volumes:
      - dbdata:/var/lib/postgresql/data
      - ./backups:/backups
    network_mode: host
networks:
  default: {}
";

    #[test]
    fn convert_basics() {
        let r = conv(COMPOSE, ConvertFixes::default());
        let mut k = kinds(&r);
        k.sort();
        assert_eq!(k, vec!["Deployment", "Deployment", "PersistentVolumeClaim", "Service"]);
        for m in &r.manifests {
            assert!(m.yaml.contains("namespace: apps"));
        }
        let msgs: String = r.warnings.iter().map(|w| format!("{}:{}\n", w.directive.clone().unwrap_or_default(), w.message)).collect();
        for needle in ["network_mode", "backups", "API_TOKEN", "depends_on", "networks"] {
            assert!(msgs.contains(needle), "{needle}");
        }
        assert!(r.catalog_hints.iter().any(|h| h.service == "db"));
        assert!(combine_manifests(&r.manifests).contains("\n---\n"));
    }

    #[test]
    fn depends_on_warning_only_when_declared() {
        let r = conv("\nservices:\n  web:\n    image: nginx:1.27\n    # depends_on: [db]\n    environment:\n      NOTE: \"depends_on is not set here\"\n", ConvertFixes::default());
        assert!(!r.warnings.iter().any(|w| w.directive.as_deref() == Some("depends_on")));
        let r = conv("\nservices:\n  web:\n    image: nginx:1.27\n    depends_on: [db]\n  db:\n    image: nginx:1.27\n", ConvertFixes::default());
        assert!(r.warnings.iter().find(|w| w.directive.as_deref() == Some("depends_on")).unwrap().message.contains("depends_on"));
    }

    // autofixes.test.ts
    const SECRET_STACK: &str = "\nservices:\n  web:\n    image: nginx:1.27\n    environment:\n      API_TOKEN: abc\n      LOG_LEVEL: info\n";

    #[test]
    fn emit_secrets_fix() {
        let r = conv(SECRET_STACK, ConvertFixes::default());
        let w = r.warnings.iter().find(|w| w.directive.as_deref() == Some("API_TOKEN")).unwrap();
        assert_eq!(w.fix.as_ref().unwrap().option, FixOption::EmitSecrets);
        assert!(!kinds(&r).contains(&"Secret"));

        let r = conv(SECRET_STACK, ConvertFixes { emit_secrets: true, ..Default::default() });
        let secret = find(&r, "Secret");
        assert!(secret.yaml.contains("type: Opaque"));
        assert!(secret.yaml.contains("name: web"));
        assert!(secret.yaml.contains("API_TOKEN: abc"));
        assert!(!secret.yaml.contains("LOG_LEVEL"));
        assert!(!r.warnings.iter().any(|w| w.directive.as_deref() == Some("API_TOKEN")));
    }

    const BIND_STACK: &str = "\nservices:\n  db:\n    image: nextcloud:29\n    volumes:\n      - ./backups:/backups\n";

    #[test]
    fn bind_mounts_to_pvc_fix() {
        let r = conv(BIND_STACK, ConvertFixes::default());
        let w = r.warnings.iter().find(|w| w.directive.as_deref() == Some("volumes")).unwrap();
        assert_eq!(w.fix.as_ref().unwrap().option, FixOption::BindMountsToPvc);
        assert!(!kinds(&r).contains(&"PersistentVolumeClaim"));

        let r = conv(BIND_STACK, ConvertFixes { bind_mounts_to_pvc: true, ..Default::default() });
        assert_eq!(find(&r, "PersistentVolumeClaim").name, "db-backups");
        let dep = find(&r, "Deployment");
        assert!(dep.yaml.contains("mountPath: /backups"));
        assert!(dep.yaml.contains("claimName: db-backups"));
        assert!(!r.warnings.iter().any(|w| w.directive.as_deref() == Some("volumes")));
    }

    const EXPOSE_STACK: &str = "\nservices:\n  web:\n    image: nginx:1.27\n    ports: [\"8080:80\"]\n";
    const TWO_EXPOSED: &str = "\nservices:\n  web:\n    image: nginx:1.27\n    ports: [\"8080:80\"]\n  api:\n    image: nginx:1.27\n    ports: [\"9090:90\"]\n";

    #[test]
    fn expose_fix() {
        let ports_warned = |r: &ConversionResult| r.warnings.iter().any(|w| w.directive.as_deref() == Some("ports"));
        let r = conv(EXPOSE_STACK, ConvertFixes::default());
        let w = r.warnings.iter().find(|w| w.directive.as_deref() == Some("ports")).unwrap();
        assert_eq!(w.fix.as_ref().unwrap().option, FixOption::Expose);
        assert!(find(&r, "Service").yaml.contains("type: ClusterIP"));

        let r = conv(EXPOSE_STACK, ConvertFixes { expose: Expose::LoadBalancer, ..Default::default() });
        assert!(find(&r, "Service").yaml.contains("type: LoadBalancer"));
        assert!(!ports_warned(&r));

        let r = conv(EXPOSE_STACK, ConvertFixes { expose: Expose::Ingress, ingress_host: "example.com".into(), ..Default::default() });
        assert!(find(&r, "Service").yaml.contains("type: ClusterIP"));
        let ing = find(&r, "Ingress");
        for needle in ["host: example.com", "path: /", "name: web", "number: 80"] {
            assert!(ing.yaml.contains(needle), "{needle}");
        }
        assert!(!ports_warned(&r));

        let r = conv(TWO_EXPOSED, ConvertFixes { expose: Expose::Ingress, ingress_host: "example.com".into(), ..Default::default() });
        let ing = find(&r, "Ingress");
        assert!(ing.yaml.contains("path: /web") && ing.yaml.contains("path: /api"));

        let r = conv(EXPOSE_STACK, ConvertFixes { expose: Expose::Ingress, ..Default::default() });
        assert!(!kinds(&r).contains(&"Ingress"));
        assert!(ports_warned(&r));
    }

    const DEPENDS_STACK: &str =
        "\nservices:\n  web:\n    image: nginx:1.27\n    depends_on: [db, log]\n  db:\n    image: nextcloud:29\n    ports: [\"5432:5432\"]\n  log:\n    image: busybox:1.36\n";

    #[test]
    fn add_wait_init_fix() {
        let r = conv(DEPENDS_STACK, ConvertFixes::default());
        let w = r.warnings.iter().find(|w| w.directive.as_deref() == Some("depends_on")).unwrap();
        assert_eq!(w.fix.as_ref().unwrap().option, FixOption::AddWaitInit);

        let r = conv(DEPENDS_STACK, ConvertFixes { add_wait_init: true, ..Default::default() });
        let web = r.manifests.iter().find(|m| m.name == "web").unwrap();
        for needle in ["name: wait-for-db", "nc -z db 5432", "name: wait-for-log", "nslookup log", "image: busybox:1.36"] {
            assert!(web.yaml.contains(needle), "{needle}");
        }
        assert!(!r.warnings.iter().any(|w| w.directive.as_deref() == Some("depends_on")));
    }

    #[test]
    fn volume_dedup_keeps_pvcs_and_mounts_in_lockstep() {
        let r = conv("\nservices:\n  app:\n    image: nginx:1.27\n    volumes:\n      - ./data/x:/data/x\n      - ./data-x:/data-x\n", ConvertFixes { bind_mounts_to_pvc: true, ..Default::default() });
        assert_eq!(kinds(&r).iter().filter(|k| **k == "PersistentVolumeClaim").count(), 1);
        let dep = find(&r, "Deployment");
        assert_eq!(count(&dep.yaml, "mountPath:"), 1);
        assert_eq!(count(&dep.yaml, "persistentVolumeClaim:"), 1);

        let r = conv("\nservices:\n  app:\n    image: nginx:1.27\n    volumes:\n      - data:/a\n      - data:/b\n", ConvertFixes::default());
        assert_eq!(kinds(&r).iter().filter(|k| **k == "PersistentVolumeClaim").count(), 1);
        let dep = find(&r, "Deployment");
        assert_eq!(count(&dep.yaml, "mountPath:"), 1);
        assert_eq!(count(&dep.yaml, "persistentVolumeClaim:"), 1);
    }

    #[test]
    fn add_wait_init_skips_unknown_dependencies() {
        let r = conv("\nservices:\n  web:\n    image: nginx:1.27\n    depends_on: [db, ghost]\n  db:\n    image: nextcloud:29\n", ConvertFixes { add_wait_init: true, ..Default::default() });
        let web = r.manifests.iter().find(|m| m.name == "web").unwrap();
        assert!(web.yaml.contains("name: wait-for-db"));
        assert!(web.yaml.contains("nslookup db"));
        assert!(!web.yaml.contains("wait-for-ghost"));
    }

    const ALL_STACK: &str = "\nservices:\n  web:\n    image: nginx:1.27\n    ports: [\"8080:80\"]\n    environment:\n      API_TOKEN: abc\n    depends_on: [db]\n    volumes:\n      - ./html:/usr/share/nginx/html\n  db:\n    image: nextcloud:29\n    ports: [\"5432:5432\"]\n";

    #[test]
    fn all_fixes_at_once() {
        let fixes = ConvertFixes { emit_secrets: true, bind_mounts_to_pvc: true, expose: Expose::LoadBalancer, add_wait_init: true, ingress_host: String::new() };
        let r = conv(ALL_STACK, fixes.clone());
        assert!(combine_manifests(&r.manifests).contains("\n---\n"));
        assert!(kinds(&r).contains(&"Secret"));
        assert!(kinds(&r).contains(&"PersistentVolumeClaim"));
        assert!(!r.warnings.iter().any(|w| w.fix.is_some()));
        let again = conv(ALL_STACK, fixes);
        assert_eq!(combine_manifests(&r.manifests), combine_manifests(&again.manifests));
    }

    // golden.test.ts
    #[test]
    fn golden_web_nextcloud_registry() {
        let stack = "\nservices:\n  web:\n    image: nginx:1.27\n    ports: [\"8080:80\"]\n    environment:\n      APP_SECRET_KEY: change-me\n  db:\n    image: nextcloud:29\n    environment:\n      - DB_PASSWORD=secret\n    volumes:\n      - dbdata:/var/lib/postgresql/data\n  cache:\n    image: registry:2\n";
        let r = convert(stack, "default", &ConvertFixes::default()).unwrap();
        assert_eq!(resource_tally(Some(&r)), "Deployment ×3   Service ×1   PVC ×1");
        assert!(combine_manifests(&r.manifests).contains("secretKeyRef"));
        assert_eq!(r.warnings.iter().filter(|w| matches!(w.directive.as_deref(), Some("APP_SECRET_KEY" | "DB_PASSWORD"))).count(), 2);
        let mut hinted: Vec<&str> = r.catalog_hints.iter().map(|h| h.service.as_str()).collect();
        hinted.sort();
        assert!(hinted.contains(&"db") && hinted.contains(&"cache"));
    }

    // hints.test.ts
    #[test]
    fn hints() {
        let apps = crate::catalog_page::catalog();
        assert!(catalog_hints(&[svc("files", Some("nextcloud:29-apache"))], apps).iter().any(|h| h.service == "files"));
        assert!(catalog_hints(&[svc("web", Some("example.com/nobody/unknown-thing:1"))], apps).is_empty());
        assert!(catalog_hints(&[svc("x", None)], apps).is_empty());
    }

    // explain.test.ts
    const EXPLAIN: &str = "\nservices:\n  web:\n    image: nginx:1.27\n    ports: [\"8080:80\"]\n    environment:\n      API_TOKEN: abc\n    depends_on: [db]\n  db:\n    image: nginx:1.27\n";

    #[test]
    fn explain() {
        let r = conv(EXPLAIN, ConvertFixes::default());
        let e = explain_conversion(&r);
        assert_eq!(e.summary, "Your Compose file becomes 3 Kubernetes resources: 2 apps plus the networking and storage that keep them running.");
        assert_eq!(
            e.resources,
            vec![
                ExplainedResource { kind: "Deployment", count: 2, text: "Run your app containers and restart any that crash." },
                ExplainedResource { kind: "Service", count: 1, text: "Give your apps stable in-cluster addresses so they can reach each other by name." },
            ]
        );
        let fixed = conv(EXPLAIN, ConvertFixes { expose: Expose::LoadBalancer, emit_secrets: true, add_wait_init: true, ..Default::default() });
        let secret = explain_conversion(&fixed).resources.into_iter().find(|r| r.kind == "Secret").unwrap();
        assert_eq!(secret, ExplainedResource { kind: "Secret", count: 1, text: "Hold sensitive values like passwords and tokens, separate from your app config." });

        let single = conv("services:\n  web:\n    image: nginx:1.27\n", ConvertFixes::default());
        assert_eq!(single.manifests.len(), 1);
        assert_eq!(explain_conversion(&single).summary, "Your Compose file becomes 1 Kubernetes resource: 1 app plus the networking and storage that keep them running.");

        let empty = conv("services: {}\n", ConvertFixes::default());
        assert!(empty.manifests.is_empty());
        let e = explain_conversion(&empty);
        assert_eq!(e.summary, "");
        assert!(e.resources.is_empty());
    }

    #[test]
    fn labels() {
        assert_eq!(explain_label("PersistentVolumeClaim", 1), "1 Volume claim");
        assert_eq!(explain_label("Ingress", 2), "2 Ingresses");
        assert_eq!(resource_tally(None), "");
    }

    // The page's default compose (the placeholder) with the page's default fixes.
    #[test]
    fn placeholder_output_matches_yaml_package_style() {
        let text = "# Paste your docker-compose.yml here, or upload a file.\nservices:\n  web:\n    image: nginx:1.27\n    ports: [\"8080:80\"]\n";
        let fixes = ConvertFixes { emit_secrets: true, bind_mounts_to_pvc: true, add_wait_init: true, expose: Expose::Ingress, ingress_host: "example.com".into() };
        let r = convert(text, "default", &fixes).unwrap();
        assert_eq!(
            combine_manifests(&r.manifests),
            "apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: default
  labels:
    app: web
spec:
  replicas: 1
  selector:
    matchLabels:
      app: web
  template:
    metadata:
      labels:
        app: web
    spec:
      containers:
        - name: web
          image: nginx:1.27
          ports:
            - containerPort: 80
---
apiVersion: v1
kind: Service
metadata:
  name: web
  namespace: default
  labels:
    app: web
spec:
  type: ClusterIP
  selector:
    app: web
  ports:
    - name: p80
      port: 80
      targetPort: 80
---
apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: compose-ingress
  namespace: default
spec:
  rules:
    - host: example.com
      http:
        paths:
          - path: /
            pathType: Prefix
            backend:
              service:
                name: web
                port:
                  number: 80
"
        );
        assert!(r.warnings.is_empty());
    }

    #[test]
    fn scalar_quoting() {
        let y = map([
            ("a", s("8080")),
            ("b", s("")),
            ("c", s("yes")),
            ("d", s("a: b")),
            ("e", s("-g")),
            ("f", s("- x")),
            ("g", s("line1\nline2")),
            ("h", s("*star")),
            ("i", s("1.5e3")),
            ("j", Y::Seq(vec![])),
        ]);
        assert_eq!(
            stringify(&y),
            "a: \"8080\"\nb: \"\"\nc: \"yes\"\nd: \"a: b\"\ne: -g\nf: \"- x\"\ng: |-\n  line1\n  line2\nh: \"*star\"\ni: \"1.5e3\"\nj: []\n"
        );
        // Whatever we write reads back as the same strings.
        let back = parse_yaml(&stringify(&y)).unwrap();
        assert_eq!(back.get("a"), Some(&J::Str("8080".into())));
        assert_eq!(back.get("g"), Some(&J::Str("line1\nline2".into())));
    }

    // applyLedger.test.ts / manifestFilter.test.ts behaviour
    #[test]
    fn existing_resources_from_dry_run() {
        let out = "deployment.apps/web configured (server dry run)\nservice/web unchanged (server dry run)\npersistentvolumeclaim/db-data created (server dry run)\nWarning: something\n";
        assert_eq!(
            parse_existing_resources(out),
            vec![ResourceRef { kind: "deployment".into(), name: "web".into() }, ResourceRef { kind: "service".into(), name: "web".into() }]
        );
        assert!(parse_existing_resources("service/web configuredx").is_empty());
    }

    #[test]
    fn drops_existing_docs() {
        let yaml = "kind: Deployment\nmetadata:\n  name: web\n---\nkind: Service\nmetadata:\n  name: web\n---\nkind: PersistentVolumeClaim\nmetadata:\n  name: data\n";
        let existing = vec![ResourceRef { kind: "deployment".into(), name: "web".into() }, ResourceRef { kind: "service".into(), name: "web".into() }];
        assert_eq!(drop_manifest_docs(yaml, &existing), "kind: PersistentVolumeClaim\nmetadata:\n  name: data\n");
        assert_eq!(drop_manifest_docs(yaml, &[]), yaml);
        let all = [existing.clone(), vec![ResourceRef { kind: "PersistentVolumeClaim".into(), name: "data".into() }]].concat();
        assert_eq!(drop_manifest_docs(yaml, &all), "");
    }
}
