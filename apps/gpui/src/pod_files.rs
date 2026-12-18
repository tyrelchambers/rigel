//! Pod file browser logic: list a container's directories with `ls -lA`
//! through `kubectl exec`, copy files out and in with `kubectl cp`, and tell
//! which paths sit on a volume. Everything here is a pure function or a
//! blocking call for a background task; the sheet is `pod_files_sheet.rs`.
//!
//! When an image has no `ls` or no `tar`, a small busybox ephemeral container
//! (`kubectl debug --target`) shares the container's process namespace, and
//! the same calls run through it with paths under `/proc/1/root`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::actions::{self, RunResult};

/// Text files up to this size open in the preview.
pub const PREVIEW_MAX: u64 = 1024 * 1024;
/// Copies past this size are refused in this version.
pub const COPY_MAX: u64 = 2 * 1024 * 1024 * 1024;
/// Ephemeral containers Rigel starts for browsing are named with this prefix.
pub const DEBUG_PREFIX: &str = "rigel-files";
/// The image of that container: small, with ls, tar and cat.
pub const DEBUG_IMAGE: &str = "busybox:1.36";
/// The target container's filesystem, seen from a debug container that shares its process namespace.
pub const PROC_ROOT: &str = "/proc/1/root";

// ── where to run ────────────────────────────────────────────────────────────

/// One container to browse.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// Empty for the default context (and in demo mode).
    pub context: String,
    pub namespace: String,
    pub pod: String,
    /// The container whose files are shown.
    pub container: String,
    /// Run through this ephemeral container instead (its paths are under `PROC_ROOT`).
    pub via: Option<String>,
}

impl Target {
    /// The container commands run in.
    pub fn exec_container(&self) -> &str {
        self.via.as_deref().unwrap_or(&self.container)
    }
    /// The path as the exec container sees it.
    pub fn real_path(&self, path: &str) -> String {
        match self.via {
            Some(_) => format!("{PROC_ROOT}{}", if path == "/" { "" } else { path }),
            None => path.to_string(),
        }
    }
    fn kubectl(&self) -> Vec<String> {
        let mut v = vec!["kubectl".to_string()];
        if !self.context.is_empty() {
            v.extend(["--context".to_string(), self.context.clone()]);
        }
        v
    }
    /// `kubectl exec` of `cmd` in the exec container, no shell involved.
    pub fn exec_argv(&self, cmd: &[&str]) -> Vec<String> {
        let mut v = self.kubectl();
        v.extend(["exec".into(), "-n".into(), self.namespace.clone(), self.pod.clone(), "-c".into(), self.exec_container().to_string(), "--".into()]);
        v.extend(cmd.iter().map(|s| s.to_string()));
        v
    }
    /// `ls -lA` of a directory. The trailing slash follows a symlinked directory.
    pub fn list_argv(&self, dir: &str) -> Vec<String> {
        let p = self.real_path(dir);
        let p = if p.ends_with('/') { p } else { format!("{p}/") };
        self.exec_argv(&["ls", "-lA", "--", &p])
    }
    /// `cat` of a file, for the preview.
    pub fn cat_argv(&self, path: &str) -> Vec<String> {
        self.exec_argv(&["cat", "--", &self.real_path(path)])
    }
    /// `tar czf -` of a directory's contents, streamed to stdout.
    pub fn tar_argv(&self, dir: &str) -> Vec<String> {
        self.exec_argv(&["tar", "czf", "-", "-C", &self.real_path(dir), "."])
    }
    fn remote(&self, path: &str) -> String {
        format!("{}/{}:{}", self.namespace, self.pod, self.real_path(path))
    }
    /// `kubectl cp` from the container to this machine.
    pub fn download_argv(&self, path: &str, local: &Path) -> Vec<String> {
        let mut v = self.kubectl();
        v.extend(["cp".into(), "-c".into(), self.exec_container().to_string(), self.remote(path), local.to_string_lossy().into_owned()]);
        v
    }
}

/// `kubectl cp` args (verb onward) from this machine into the container: the
/// confirm sheet's `ui:podUpload`. `via` runs it through a debug container.
pub fn upload_args(namespace: &str, pod: &str, container: &str, via: Option<&str>, local: &str, remote: &str) -> Result<Vec<String>, String> {
    if local.is_empty() || remote.is_empty() || pod.is_empty() || container.is_empty() {
        return Err("missing file, pod or container".into());
    }
    if !remote.starts_with('/') {
        return Err("the destination must be an absolute path".into());
    }
    let t = Target { context: String::new(), namespace: namespace.into(), pod: pod.into(), container: container.into(), via: via.map(str::to_string) };
    Ok(vec!["cp".into(), "-c".into(), t.exec_container().to_string(), local.into(), t.remote(remote)])
}

/// `kubectl debug` args (verb onward) that add a busybox container sharing
/// `container`'s processes, idle for a day: the confirm sheet's `ui:podDebugFiles`.
pub fn debug_args(namespace: &str, pod: &str, container: &str, name: &str) -> Result<Vec<String>, String> {
    if pod.is_empty() || container.is_empty() || !name.starts_with(DEBUG_PREFIX) {
        return Err("missing pod or container".into());
    }
    Ok(vec![
        "debug".into(),
        pod.into(),
        "-n".into(),
        namespace.into(),
        format!("--target={container}"),
        format!("--image={DEBUG_IMAGE}"),
        "--profile=general".into(),
        "-c".into(),
        name.into(),
        "--".into(),
        "sleep".into(),
        "86400".into(),
    ])
}

/// A fresh debug container name (names can't repeat within a pod).
pub fn debug_name(now: chrono::DateTime<chrono::Utc>) -> String {
    format!("{DEBUG_PREFIX}-{}", now.format("%H%M%S"))
}

/// A running browse container Rigel started earlier for `container`, newest first.
pub fn running_debug(pod: &Value, container: &str) -> Option<String> {
    let specs = pod["spec"]["ephemeralContainers"].as_array()?;
    let statuses = pod["status"]["ephemeralContainerStatuses"].as_array()?;
    let mut names: Vec<String> = specs
        .iter()
        .filter(|s| s["targetContainerName"].as_str() == Some(container))
        .filter_map(|s| s["name"].as_str())
        .filter(|n| n.starts_with(DEBUG_PREFIX))
        .filter(|n| statuses.iter().any(|st| st["name"].as_str() == Some(n) && st["state"]["running"].is_object()))
        .map(str::to_string)
        .collect();
    names.sort();
    names.pop()
}

// ── paths ───────────────────────────────────────────────────────────────────

/// `dir` + `name`, as an absolute path.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

/// The parent directory; "/" stays "/".
pub fn parent(path: &str) -> String {
    let p = path.trim_end_matches('/');
    match p.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => p[..i].into(),
    }
}

/// A typed path made absolute and tidy: "/a/./b//c/../d" → "/a/b/d".
pub fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

/// The breadcrumb: ("/", "/"), ("etc", "/etc"), ("nginx", "/etc/nginx").
pub fn crumbs(path: &str) -> Vec<(String, String)> {
    let mut out = vec![("/".to_string(), "/".to_string())];
    let mut acc = String::new();
    for seg in path.split('/').filter(|s| !s.is_empty()) {
        acc.push('/');
        acc.push_str(seg);
        out.push((seg.to_string(), acc.clone()));
    }
    out
}

/// Where a download lands: `dir/name`, or `name (2)` and on while taken.
pub fn unique_dest(dir: &Path, name: &str) -> PathBuf {
    let name = if name.is_empty() || name == "/" { "root" } else { name };
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (2..).map(|i| dir.join(format!("{stem} ({i}){ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

// ── ls ──────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Dir,
    File,
    Link,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    /// Bytes (0 for devices).
    pub size: u64,
    /// "drwxr-xr-x"
    pub mode: String,
    /// As ls prints it: "Dec 18 03:15" or "Dec 18  2025".
    pub modified: String,
    pub link: Option<String>,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }
}

/// Parse `ls -lA` output from GNU coreutils or BusyBox. "total" lines, "."
/// and ".." are skipped; a line that doesn't parse is dropped.
pub fn parse_ls(out: &str) -> Vec<Entry> {
    out.lines().filter_map(parse_line).filter(|e| e.name != "." && e.name != "..").collect()
}

fn parse_line(line: &str) -> Option<Entry> {
    let mode = line.split_whitespace().next()?;
    let kind = match mode.chars().next()? {
        'd' => Kind::Dir,
        '-' => Kind::File,
        'l' => Kind::Link,
        'c' | 'b' | 'p' | 's' => Kind::Other,
        _ => return None,
    };
    if mode.len() < 10 {
        return None;
    }
    // mode, links, owner, group, size (or "major," minor), month, day, time-or-year, then the name.
    let mut fields: Vec<(usize, &str)> = Vec::new();
    let mut rest = line;
    let mut offset = 0;
    let want = |f: &Vec<(usize, &str)>| if f.get(4).is_some_and(|(_, s)| s.ends_with(',')) { 9 } else { 8 };
    while fields.len() < want(&fields) {
        let start = rest.find(|c: char| !c.is_whitespace())?;
        let len = rest[start..].find(char::is_whitespace).unwrap_or(rest.len() - start);
        fields.push((offset + start, &rest[start..start + len]));
        offset += start + len;
        rest = &line[offset..];
    }
    // One separating space; a name can start with spaces of its own.
    let name = rest.strip_prefix(' ').unwrap_or(rest);
    if name.is_empty() {
        return None;
    }
    let n = fields.len();
    let device = n == 9;
    let size = if device { 0 } else { fields[4].1.parse().ok()? };
    let modified = format!("{} {:>2} {:>5}", fields[n - 3].1, fields[n - 2].1, fields[n - 1].1);
    let (name, link) = match (kind, name.split_once(" -> ")) {
        (Kind::Link, Some((n, t))) => (n.to_string(), Some(t.to_string())),
        _ => (name.to_string(), None),
    };
    Some(Entry { name, kind, size, mode: mode.to_string(), modified, link })
}

/// Why a listing or copy failed, from kubectl's output.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// The image has no `ls` (or no `cat`) to run.
    NoLs,
    /// The image has no `tar`, which `kubectl cp` needs.
    NoTar,
    NotFound,
    Denied,
    NotDir,
    /// The container isn't running (exec needs it up).
    NotRunning,
    Other(String),
}

impl Failure {
    pub fn from_output(out: &str) -> Failure {
        let low = out.to_ascii_lowercase();
        let missing_exe = low.contains("executable file not found") || low.contains("no such file or directory: unknown") || low.contains("exec: \"");
        if missing_exe && low.contains("\"tar\"") {
            Failure::NoTar
        } else if missing_exe && (low.contains("\"ls\"") || low.contains("\"cat\"")) {
            Failure::NoLs
        } else if low.contains("container not found") || low.contains("is not running") || low.contains("unable to upgrade connection: container") {
            Failure::NotRunning
        } else if low.contains("permission denied") {
            Failure::Denied
        } else if low.contains("not a directory") {
            Failure::NotDir
        } else if low.contains("no such file or directory") {
            Failure::NotFound
        } else {
            Failure::Other(crate::action_toast::trim_err(out))
        }
    }

    /// One line for the sheet.
    pub fn message(&self) -> String {
        match self {
            Failure::NoLs => "This image has no ls, so its files can't be listed directly.".into(),
            Failure::NoTar => "This image has no tar, which kubectl cp needs to copy files.".into(),
            Failure::NotFound => "That path doesn't exist in the container.".into(),
            Failure::Denied => "Permission denied. Files are read as the container's user.".into(),
            Failure::NotDir => "That path isn't a directory.".into(),
            Failure::NotRunning => "The container isn't running, so its files can't be reached.".into(),
            Failure::Other(e) => e.clone(),
        }
    }

    /// The debug-container route gets around this one.
    pub fn needs_debug(&self) -> bool {
        matches!(self, Failure::NoLs | Failure::NoTar)
    }
}

// ── volumes ─────────────────────────────────────────────────────────────────

/// What happens to files at a path when the container restarts.
#[derive(Clone, Debug, PartialEq)]
pub enum Storage {
    /// On a PersistentVolumeClaim: kept.
    Persistent { claim: String, mount: String },
    /// An emptyDir: kept across container restarts, lost with the pod.
    Scratch { mount: String },
    /// A ConfigMap, Secret or projected volume: read-only, managed elsewhere.
    Config { source: String, mount: String },
    /// A hostPath or another volume type.
    Other { kind: String, mount: String },
    /// The container's own filesystem: lost on restart.
    Ephemeral,
}

impl Storage {
    pub fn mount(&self) -> Option<&str> {
        match self {
            Storage::Persistent { mount, .. } | Storage::Scratch { mount } | Storage::Config { mount, .. } | Storage::Other { mount, .. } => Some(mount),
            Storage::Ephemeral => None,
        }
    }
    /// What the upload sheet says about the destination.
    pub fn upload_notice(&self) -> String {
        match self {
            Storage::Persistent { claim, mount } => format!("{mount} is on the persistent volume claim {claim}, so the file is kept when the container restarts."),
            Storage::Scratch { mount } => format!("{mount} is an emptyDir volume: the file survives a container restart but is lost when the pod is replaced."),
            Storage::Config { source, mount } => format!("{mount} comes from {source} and is usually read-only; change the source instead."),
            Storage::Other { kind, mount } => format!("{mount} is a {kind} volume."),
            Storage::Ephemeral => "This path is on the container's own filesystem: the file is lost when the container restarts.".into(),
        }
    }
}

/// The volume (if any) `path` sits on in `container`, by the longest matching mountPath.
pub fn storage_for(pod: &Value, container: &str, path: &str) -> (Storage, bool) {
    let containers = pod["spec"]["containers"].as_array().into_iter().flatten().chain(pod["spec"]["initContainers"].as_array().into_iter().flatten());
    let Some(c) = containers.into_iter().find(|c| c["name"].as_str() == Some(container)) else { return (Storage::Ephemeral, false) };
    let best = c["volumeMounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m["mountPath"].as_str()?, m)))
        .filter(|(mp, _)| under(path, mp))
        .max_by_key(|(mp, _)| mp.len());
    let Some((mount, m)) = best else { return (Storage::Ephemeral, false) };
    let read_only = m["readOnly"].as_bool().unwrap_or(false);
    let vol_name = m["name"].as_str().unwrap_or_default();
    let vol = pod["spec"]["volumes"].as_array().into_iter().flatten().find(|v| v["name"].as_str() == Some(vol_name));
    let mount = mount.trim_end_matches('/').to_string();
    let mount = if mount.is_empty() { "/".to_string() } else { mount };
    let Some(v) = vol else { return (Storage::Other { kind: "unknown".into(), mount }, read_only) };
    let s = if let Some(claim) = v["persistentVolumeClaim"]["claimName"].as_str() {
        Storage::Persistent { claim: claim.into(), mount }
    } else if v["emptyDir"].is_object() {
        Storage::Scratch { mount }
    } else if let Some(n) = v["configMap"]["name"].as_str() {
        return (Storage::Config { source: format!("ConfigMap {n}"), mount }, true);
    } else if let Some(n) = v["secret"]["secretName"].as_str() {
        return (Storage::Config { source: format!("Secret {n}"), mount }, true);
    } else if v["projected"].is_object() || v["downwardAPI"].is_object() {
        return (Storage::Config { source: "a projected volume".into(), mount }, true);
    } else {
        let kind = v.as_object().and_then(|o| o.keys().find(|k| *k != "name").cloned()).unwrap_or_else(|| "unknown".into());
        Storage::Other { kind, mount }
    };
    (s, read_only)
}

/// `path` is `mount` or inside it.
fn under(path: &str, mount: &str) -> bool {
    let m = mount.trim_end_matches('/');
    m.is_empty() || path == m || path.strip_prefix(m).is_some_and(|r| r.starts_with('/'))
}

// ── running ─────────────────────────────────────────────────────────────────

/// List a directory. Blocking: call from a background task.
pub fn list(t: &Target, dir: &str) -> Result<Vec<Entry>, Failure> {
    let r = actions::execute(&t.list_argv(dir), None);
    let entries = parse_ls(&r.output);
    // BusyBox ls can exit non-zero over one unreadable entry and still list the rest.
    if r.ok || !entries.is_empty() { Ok(entries) } else { Err(Failure::from_output(&r.output)) }
}

/// A text file's contents, or why it can't be shown.
pub fn read_text(t: &Target, path: &str) -> Result<String, Failure> {
    let r = actions::execute(&t.cat_argv(path), None);
    if !r.ok {
        return Err(Failure::from_output(&r.output));
    }
    if r.output.contains('\0') || r.output.contains('\u{FFFD}') {
        return Err(Failure::Other("This looks like a binary file. Download it instead.".into()));
    }
    Ok(r.output)
}

/// Copy a file or folder into `local`.
pub fn download(t: &Target, path: &str, local: &Path) -> RunResult {
    let r = actions::execute(&t.download_argv(path, local), None);
    // kubectl cp warns about the leading "/" on stderr and still succeeds.
    let output = r.output.lines().filter(|l| !l.contains("Removing leading")).collect::<Vec<_>>().join("\n");
    RunResult { ok: r.ok && local.exists(), output: if !r.ok || local.exists() { output } else { "Nothing was copied.".into() } }
}

/// Stream `tar czf -` of a directory into `local`.
pub fn archive(t: &Target, dir: &str, local: &Path) -> RunResult {
    use std::process::Stdio;
    let argv = t.tar_argv(dir);
    let file = match std::fs::File::create(local) {
        Ok(f) => f,
        Err(e) => return RunResult { ok: false, output: format!("couldn't create {}: {e}", local.display()) },
    };
    let mut cmd = actions::command(&argv[0]);
    cmd.args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::from(file)).stderr(Stdio::piped());
    let out = match cmd.output() {
        Ok(o) => o,
        Err(e) => return RunResult { ok: false, output: format!("could not start kubectl: {e}") },
    };
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        let _ = std::fs::remove_file(local);
    }
    RunResult { ok: out.status.success(), output: err }
}

/// The local file's size, for the upload limit.
pub fn local_size(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

// ── demo ────────────────────────────────────────────────────────────────────

/// A small fake filesystem for `--demo`, as `ls -lA` output.
pub fn demo_ls(dir: &str) -> Option<&'static str> {
    Some(match dir {
        "/" => "total 56\n\
drwxr-xr-x    2 root     root          4096 Nov 30 12:00 bin\n\
drwxr-xr-x    1 root     root          4096 Dec 18 03:10 data\n\
drwxr-xr-x    1 root     root          4096 Dec 18 03:10 etc\n\
drwxr-xr-x    2 root     root          4096 Nov 30 12:00 home\n\
lrwxrwxrwx    1 root     root            12 Nov 30 12:00 lib64 -> /usr/lib64\n\
dr-xr-xr-x  412 root     root             0 Dec 18 03:10 proc\n\
drwxrwxrwt    1 root     root          4096 Dec 18 03:12 tmp\n\
drwxr-xr-x    1 root     root          4096 Nov 30 12:00 usr\n\
drwxr-xr-x    1 root     root          4096 Dec 18 03:10 var",
        "/etc" => "total 24\n\
drwxr-xr-x    1 root     root          4096 Dec 18 03:10 app\n\
-rw-r--r--    1 root     root           198 Nov 30 12:00 hostname\n\
-rw-r--r--    1 root     root           174 Dec 18 03:10 hosts\n\
drwxr-xr-x    2 root     root          4096 Nov 30 12:00 nginx\n\
-rw-r--r--    1 root     root            32 Dec 18 03:10 resolv.conf",
        "/etc/nginx" => "total 8\n\
-rw-r--r--    1 root     root          1240 Nov 30 12:00 nginx.conf\n\
-rw-r--r--    1 root     root           512 Nov 30 12:00 mime.types",
        "/etc/app" => "total 4\n\
lrwxrwxrwx    1 root     root            18 Dec 18 03:10 config.yaml -> ..data/config.yaml",
        "/data" => "total 16\n\
drwxr-xr-x    2 app      app           4096 Dec 17 22:41 uploads\n\
-rw-r--r--    1 app      app        4194304 Dec 18 03:14 app.db\n\
-rw-r--r--    1 app      app          18230 Dec 18 03:14 app.log",
        "/data/uploads" => "total 8\n\
-rw-r--r--    1 app      app         231044 Dec 17 22:41 avatar.png\n\
-rw-r--r--    1 app      app           2048 Dec 16 09:12 notes.txt",
        "/tmp" => "total 0",
        "/var" => "total 8\n\
drwxr-xr-x    2 root     root          4096 Nov 30 12:00 cache\n\
drwxr-xr-x    2 root     root          4096 Nov 30 12:00 log",
        _ => return None,
    })
}

/// The demo pod's volumes: /data on a claim, /etc/app from a ConfigMap,
/// /tmp an emptyDir. Demo pods carry no mounts of their own.
pub fn demo_pod(container: &str) -> Value {
    serde_json::json!({"spec": {
        "containers": [{"name": container, "volumeMounts": [
            {"name": "data", "mountPath": "/data"},
            {"name": "config", "mountPath": "/etc/app", "readOnly": true},
            {"name": "tmp", "mountPath": "/tmp"}
        ]}],
        "volumes": [
            {"name": "data", "persistentVolumeClaim": {"claimName": "app-data"}},
            {"name": "config", "configMap": {"name": "app-config"}},
            {"name": "tmp", "emptyDir": {}}
        ]
    }})
}

/// A demo file's text.
pub fn demo_cat(path: &str) -> Option<&'static str> {
    Some(match path {
        "/etc/hostname" => "web-7f9c6d-x2k4p\n",
        "/etc/hosts" => "127.0.0.1\tlocalhost\n10.42.0.17\tweb-7f9c6d-x2k4p\n",
        "/etc/resolv.conf" => "nameserver 10.43.0.10\nsearch default.svc.cluster.local svc.cluster.local cluster.local\n",
        "/etc/nginx/nginx.conf" => "worker_processes auto;\n\nevents {\n    worker_connections 1024;\n}\n\nhttp {\n    include       mime.types;\n    sendfile      on;\n\n    server {\n        listen 8080;\n        location / {\n            root /usr/share/nginx/html;\n        }\n    }\n}\n",
        "/etc/app/config.yaml" => "server:\n  port: 8080\nlog:\n  level: info\n",
        "/data/app.log" => "2026-12-18T03:14:02Z info started on :8080\n2026-12-18T03:14:09Z info GET /healthz 200\n",
        "/data/uploads/notes.txt" => "Remember to rotate the API key.\n",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const GNU: &str = "total 20
drwxr-xr-x 2 root root 4096 Dec 18 03:15 bin
-rw-r--r-- 1 www-data www-data 1234 Jan  5  2025 index.html
-rw-r--r-- 1 root root 0 Dec 18 03:15 with space.txt
lrwxrwxrwx 1 root root 7 Dec 18 03:15 lib -> usr/lib
crw-rw-rw- 1 root root 1, 3 Dec 18 03:15 null
drwxr-xr-x. 3 1000 1000 4096 Dec 18 03:15 selinux";

    const BUSYBOX: &str = "total 12
drwxr-xr-x    2 root     root          4096 Dec 18 03:15 bin
-rw-r--r--    1 root     root      12345678 Nov  1 09:01 big.bin
lrwxrwxrwx    1 root     root            12 Nov 30 12:00 lib64 -> /usr/lib64
srwxrwxrwx    1 root     root             0 Dec 18 03:15 app.sock";

    #[test]
    fn parses_gnu() {
        let e = parse_ls(GNU);
        assert_eq!(e.len(), 6);
        assert_eq!(e[0].name, "bin");
        assert!(e[0].is_dir());
        assert_eq!(e[1].size, 1234);
        assert_eq!(e[1].modified, "Jan  5  2025");
        assert_eq!(e[2].name, "with space.txt");
        assert_eq!(e[3].kind, Kind::Link);
        assert_eq!(e[3].name, "lib");
        assert_eq!(e[3].link.as_deref(), Some("usr/lib"));
        assert_eq!(e[4].kind, Kind::Other);
        assert_eq!(e[4].name, "null");
        assert_eq!(e[4].size, 0);
        assert_eq!(e[5].name, "selinux");
    }

    #[test]
    fn parses_busybox() {
        let e = parse_ls(BUSYBOX);
        assert_eq!(e.len(), 4);
        assert_eq!(e[1].size, 12345678);
        assert_eq!(e[1].modified, "Nov  1 09:01");
        assert_eq!(e[2].link.as_deref(), Some("/usr/lib64"));
        assert_eq!(e[3].kind, Kind::Other);
        assert!(parse_ls("total 0").is_empty());
        assert!(parse_ls("ls: /x/: No such file or directory").is_empty());
    }

    #[test]
    fn classifies_failures() {
        let no_ls = "error: Internal error occurred: error executing command in container: failed to exec in container: failed to start exec \"abc\": OCI runtime exec failed: exec failed: unable to start container process: exec: \"ls\": executable file not found in $PATH: unknown";
        assert_eq!(Failure::from_output(no_ls), Failure::NoLs);
        assert_eq!(Failure::from_output(&no_ls.replace("\"ls\"", "\"tar\"")), Failure::NoTar);
        assert_eq!(Failure::from_output("ls: /root/: Permission denied\ncommand terminated with exit code 1"), Failure::Denied);
        assert_eq!(Failure::from_output("ls: cannot access '/nope/': No such file or directory"), Failure::NotFound);
        assert_eq!(Failure::from_output("ls: cannot access '/etc/hosts/': Not a directory"), Failure::NotDir);
        assert!(matches!(Failure::from_output("boom"), Failure::Other(_)));
        assert!(Failure::NoTar.needs_debug());
    }

    fn target(via: Option<&str>) -> Target {
        Target { context: "ctx".into(), namespace: "apps".into(), pod: "web-1".into(), container: "app".into(), via: via.map(str::to_string) }
    }

    #[test]
    fn argv_builders() {
        let t = target(None);
        assert_eq!(t.list_argv("/etc").join(" "), "kubectl --context ctx exec -n apps web-1 -c app -- ls -lA -- /etc/");
        assert_eq!(t.cat_argv("/etc/hosts").join(" "), "kubectl --context ctx exec -n apps web-1 -c app -- cat -- /etc/hosts");
        assert_eq!(t.download_argv("/etc/hosts", Path::new("/dl/hosts")).join(" "), "kubectl --context ctx cp -c app apps/web-1:/etc/hosts /dl/hosts");
        assert_eq!(t.tar_argv("/data").join(" "), "kubectl --context ctx exec -n apps web-1 -c app -- tar czf - -C /data .");
        let d = target(Some("rigel-files-1"));
        assert_eq!(d.list_argv("/").join(" "), "kubectl --context ctx exec -n apps web-1 -c rigel-files-1 -- ls -lA -- /proc/1/root/");
        assert_eq!(d.real_path("/etc"), "/proc/1/root/etc");
        let local = Target { context: String::new(), ..target(None) };
        assert_eq!(local.cat_argv("/a")[..3], ["kubectl", "exec", "-n"]);
        assert_eq!(upload_args("apps", "web-1", "app", None, "/tmp/x", "/data/x").unwrap().join(" "), "cp -c app /tmp/x apps/web-1:/data/x");
        assert_eq!(upload_args("apps", "web-1", "app", Some("rigel-files-1"), "/tmp/x", "/data/x").unwrap().join(" "), "cp -c rigel-files-1 /tmp/x apps/web-1:/proc/1/root/data/x");
        assert!(upload_args("apps", "web-1", "app", None, "/tmp/x", "data/x").is_err());
        assert_eq!(
            debug_args("apps", "web-1", "app", "rigel-files-031500").unwrap().join(" "),
            "debug web-1 -n apps --target=app --image=busybox:1.36 --profile=general -c rigel-files-031500 -- sleep 86400"
        );
        assert!(debug_args("apps", "web-1", "app", "other").is_err());
    }

    #[test]
    fn paths() {
        assert_eq!(join("/", "etc"), "/etc");
        assert_eq!(join("/etc", "hosts"), "/etc/hosts");
        assert_eq!(parent("/etc/nginx"), "/etc");
        assert_eq!(parent("/etc"), "/");
        assert_eq!(parent("/"), "/");
        assert_eq!(normalize("a/./b//c/../d/"), "/a/b/d");
        assert_eq!(normalize("/.."), "/");
        let c = crumbs("/etc/nginx");
        assert_eq!(c, vec![("/".into(), "/".into()), ("etc".into(), "/etc".into()), ("nginx".into(), "/etc/nginx".into())]);
        assert_eq!(crumbs("/").len(), 1);
    }

    #[test]
    fn unique_destination() {
        let dir = std::env::temp_dir().join(format!("rigel-pod-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_dest(&dir, "a.txt"), dir.join("a.txt"));
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        assert_eq!(unique_dest(&dir, "a.txt"), dir.join("a (2).txt"));
        std::fs::write(dir.join("a (2).txt"), "x").unwrap();
        assert_eq!(unique_dest(&dir, "a.txt"), dir.join("a (3).txt"));
        assert_eq!(unique_dest(&dir, "/"), dir.join("root"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pod() -> Value {
        json!({
            "spec": {
                "containers": [{"name": "app", "volumeMounts": [
                    {"name": "data", "mountPath": "/data"},
                    {"name": "cache", "mountPath": "/data/cache"},
                    {"name": "cfg", "mountPath": "/etc/app"},
                    {"name": "creds", "mountPath": "/var/run/secrets/kubernetes.io/serviceaccount", "readOnly": true},
                    {"name": "host", "mountPath": "/host/"}
                ]}],
                "volumes": [
                    {"name": "data", "persistentVolumeClaim": {"claimName": "app-data"}},
                    {"name": "cache", "emptyDir": {}},
                    {"name": "cfg", "configMap": {"name": "app-config"}},
                    {"name": "creds", "projected": {"sources": []}},
                    {"name": "host", "hostPath": {"path": "/srv"}}
                ],
                "ephemeralContainers": [
                    {"name": "rigel-files-010101", "targetContainerName": "app"},
                    {"name": "rigel-files-020202", "targetContainerName": "app"},
                    {"name": "debugger-x", "targetContainerName": "app"}
                ]
            },
            "status": {"ephemeralContainerStatuses": [
                {"name": "rigel-files-010101", "state": {"running": {}}},
                {"name": "rigel-files-020202", "state": {"terminated": {}}},
                {"name": "debugger-x", "state": {"running": {}}}
            ]}
        })
    }

    #[test]
    fn mount_matching() {
        let p = pod();
        assert_eq!(storage_for(&p, "app", "/data/x.db").0, Storage::Persistent { claim: "app-data".into(), mount: "/data".into() });
        assert_eq!(storage_for(&p, "app", "/data").0, Storage::Persistent { claim: "app-data".into(), mount: "/data".into() });
        assert_eq!(storage_for(&p, "app", "/data/cache/a").0, Storage::Scratch { mount: "/data/cache".into() });
        assert_eq!(storage_for(&p, "app", "/database").0, Storage::Ephemeral);
        let (cfg, ro) = storage_for(&p, "app", "/etc/app/config.yaml");
        assert_eq!(cfg, Storage::Config { source: "ConfigMap app-config".into(), mount: "/etc/app".into() });
        assert!(ro);
        assert!(storage_for(&p, "app", "/var/run/secrets/kubernetes.io/serviceaccount/token").1);
        assert_eq!(storage_for(&p, "app", "/host/srv").0, Storage::Other { kind: "hostPath".into(), mount: "/host".into() });
        assert_eq!(storage_for(&p, "other", "/data").0, Storage::Ephemeral);
        assert_eq!(Storage::Ephemeral.mount(), None);
    }

    #[test]
    fn finds_running_debug_container() {
        assert_eq!(running_debug(&pod(), "app").as_deref(), Some("rigel-files-010101"));
        assert_eq!(running_debug(&pod(), "sidecar"), None);
        assert_eq!(running_debug(&json!({}), "app"), None);
    }

    #[test]
    fn demo_tree_parses() {
        for d in ["/", "/etc", "/etc/nginx", "/etc/app", "/data", "/data/uploads", "/var"] {
            assert!(!parse_ls(demo_ls(d).unwrap()).is_empty(), "{d}");
        }
        assert!(demo_cat("/etc/nginx/nginx.conf").is_some());
    }
}
