//! Self-update for the native app (the work behind app_update.rs, which is
//! Electron's appUpdater.ts state machine): find the newest published release,
//! pick this OS/arch's package, verify it against the release's SHA256SUMS,
//! stage it next to the running app and swap it in.
//!
//! - macOS: Rigel.app from the .dmg is copied beside the running bundle, checked
//!   with `codesign` (same Team ID as the running app when that one is signed),
//!   then the bundles are swapped by rename.
//! - Windows: rigel-gpui.exe from the .zip replaces the running exe (Windows
//!   lets a running exe be renamed, so the old one moves aside to `.old`).
//! - Linux: an AppImage ($APPIMAGE) is replaced the same way. A tar.gz install
//!   has no single file to replace, so it only gets the release page.
//!
//! The previous copy is left as `.<name>.old` and removed on the next start.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

const REPO: &str = "tyrelchambers/rigel";

/// Which releases this build updates from: `native-v` (apps/gpui releases from
/// native-release.yml) or `v` (the Electron app's releases).
pub const TAG_PREFIX: &str = "native-v";

/// The checksum file native-release.yml attaches to each release.
pub const SUMS_ASSET: &str = "SHA256SUMS";

#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub html_url: String,
    pub body: String,
    pub assets: Vec<Asset>,
}

impl Release {
    fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }

    /// The release body's bullet points, like OverviewTab's releaseHighlights.
    pub fn highlights(&self) -> Vec<String> {
        self.body
            .lines()
            .filter_map(|l| l.trim().strip_prefix("- ").or_else(|| l.trim().strip_prefix("* ")))
            .map(|l| l.replace("**", ""))
            .take(6)
            .collect()
    }
}

// ── versions ───────────────────────────────────────────────────────────────

/// compareVersions: dotted numeric, leading `v` and any -pre/+build ignored.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |v: &str| -> Vec<u64> {
        let core = v.trim_start_matches('v').split(['-', '+']).next().unwrap_or("");
        core.split('.').map(|n| n.trim().parse::<u64>().unwrap_or(0)).collect()
    };
    let (pa, pb) = (parse(a), parse(b));
    for i in 0..pa.len().max(pb.len()) {
        let o = pa.get(i).unwrap_or(&0).cmp(pb.get(i).unwrap_or(&0));
        if o.is_ne() {
            return o;
        }
    }
    std::cmp::Ordering::Equal
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    compare_versions(latest, current).is_gt()
}

// ── the releases API ───────────────────────────────────────────────────────

/// The newest published (not draft, not prerelease) release whose tag has
/// `prefix` followed by a version, from the `/releases` list.
pub fn newest_release(list: &Value, prefix: &str) -> Option<Release> {
    list.as_array()?
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false) && !r["prerelease"].as_bool().unwrap_or(false))
        .filter_map(|r| {
            let version = r["tag_name"].as_str()?.strip_prefix(prefix)?;
            version.starts_with(|c: char| c.is_ascii_digit()).then(|| Release {
                version: version.to_string(),
                html_url: r["html_url"].as_str().unwrap_or_default().to_string(),
                body: r["body"].as_str().unwrap_or_default().to_string(),
                assets: r["assets"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|a| Asset {
                                name: a["name"].as_str().unwrap_or_default().to_string(),
                                url: a["browser_download_url"].as_str().unwrap_or_default().to_string(),
                                size: a["size"].as_u64().unwrap_or(0),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        })
        .max_by(|a, b| compare_versions(&a.version, &b.version))
}

fn curl() -> Command {
    let mut c = Command::new(crate::actions::find_program("curl"));
    c.stdin(Stdio::null());
    c
}

/// GET a URL (following redirects) into memory.
fn get(url: &str) -> Result<Vec<u8>, String> {
    let out = curl()
        .args(["-sSfL", "--max-time", "30", "-H", "Accept: application/vnd.github+json", "-A", "rigel", url])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(out.stdout)
}

/// The newest published release on this build's channel (unauthenticated).
pub fn fetch_latest() -> Result<Option<Release>, String> {
    let body = get(&format!("https://api.github.com/repos/{REPO}/releases?per_page=30"))?;
    let v: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    Ok(newest_release(&v, TAG_PREFIX))
}

// ── what this OS installs ──────────────────────────────────────────────────

/// The package a self-update installs on `os` (std::env::consts::OS) and
/// `arch` (ARCH): the .dmg, the Windows .zip, or the AppImage, whose name ends
/// in an arch token (`-arm64.dmg`, `-windows-x64.zip`, `-x86_64.AppImage`).
pub fn pick_asset<'a>(assets: &'a [Asset], os: &str, arch: &str) -> Option<&'a Asset> {
    let ext = match os {
        "macos" => ".dmg",
        "windows" => ".zip",
        "linux" => ".AppImage",
        _ => return None,
    };
    let arch_tokens: &[&str] = match arch {
        "aarch64" => &["arm64", "aarch64"],
        "x86_64" => &["x64", "x86_64", "amd64"],
        _ => return None,
    };
    assets.iter().find(|a| {
        let Some(stem) = a.name.strip_suffix(ext) else { return false };
        (os != "windows" || stem.contains("-windows-")) && stem.rsplit('-').next().is_some_and(|t| arch_tokens.contains(&t))
    })
}

/// Where this copy of Rigel lives, when it can replace itself.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// The running Rigel.app bundle.
    MacBundle(PathBuf),
    /// The running rigel-gpui.exe.
    WindowsExe(PathBuf),
    /// The AppImage file ($APPIMAGE).
    AppImage(PathBuf),
}

impl Target {
    pub fn path(&self) -> &Path {
        match self {
            Target::MacBundle(p) | Target::WindowsExe(p) | Target::AppImage(p) => p,
        }
    }
}

/// The bundle an executable at `.../X.app/Contents/MacOS/bin` belongs to.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && bundle.extension()? == "app").then(|| bundle.to_path_buf())
}

/// This running copy's install target, or why it can't update itself.
pub fn detect_target() -> Result<Target, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.canonicalize().unwrap_or(exe);
    if cfg!(target_os = "macos") {
        bundle_of(&exe).map(Target::MacBundle).ok_or_else(|| "This copy of Rigel isn't running from Rigel.app, so it can't replace itself.".to_string())
    } else if cfg!(windows) {
        Ok(Target::WindowsExe(exe))
    } else {
        match std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
            Some(p) => Ok(Target::AppImage(PathBuf::from(p))),
            None => Err("Rigel was installed from the tar.gz, which can't update itself. Download the new version from the release page.".into()),
        }
    }
}

/// True when a file can be created (and so renamed) in `dir`.
pub fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".rigel-write-test-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// How the "Update" button gets the user onto `release`.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// Download, verify, stage and swap in place, then "Restart to update".
    Install { target: Target, asset: Asset, sums: Asset },
    /// macOS when the bundle's folder isn't writable: download and verify the
    /// .dmg, then open it for a manual drag.
    OpenDmg { asset: Asset, sums: Asset },
    /// The release page only, and why.
    Page(String),
}

impl Plan {
    /// Electron's canAutoInstall: the chip downloads instead of opening a page.
    pub fn downloads(&self) -> bool {
        !matches!(self, Plan::Page(_))
    }
}

pub fn plan(release: &Release, target: Result<Target, String>, writable: bool, os: &str, arch: &str) -> Plan {
    let Some(asset) = pick_asset(&release.assets, os, arch) else {
        return Plan::Page(format!("This release has no {os} {arch} package for Rigel to install."));
    };
    let Some(sums) = release.asset(SUMS_ASSET) else {
        return Plan::Page(format!("This release has no {SUMS_ASSET} file, so Rigel can't verify a download."));
    };
    let (asset, sums) = (asset.clone(), sums.clone());
    match target {
        Err(why) => Plan::Page(why),
        Ok(target) if writable => Plan::Install { target, asset, sums },
        Ok(Target::MacBundle(_)) => Plan::OpenDmg { asset, sums },
        Ok(target) => {
            let dir = target.path().parent().unwrap_or(Path::new("")).display().to_string();
            Plan::Page(format!("Rigel can't write to {dir}, so it can't replace itself."))
        }
    }
}

/// The plan for this machine.
pub fn plan_here(release: &Release) -> Plan {
    let target = detect_target();
    let writable = target.as_ref().ok().and_then(|t| t.path().parent()).is_some_and(dir_writable);
    plan(release, target, writable, std::env::consts::OS, std::env::consts::ARCH)
}

// ── download + verify ──────────────────────────────────────────────────────

/// A fresh, empty temp folder for one version's download.
pub fn download_dir(version: &str) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!("rigel-update-{version}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Start downloading `url` to `dest`; the caller polls the file's size for progress.
pub fn start_download(url: &str, dest: &Path) -> Result<Child, String> {
    curl()
        .args(["-sSfL", "--max-time", "1800", "-A", "rigel", "-o"])
        .arg(dest)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't start curl: {e}"))
}

/// `sha256sum` output (`<hex>  <name>`, or `<hex> *<name>`) as name → hex.
pub fn parse_sums(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let (hex, name) = l.trim().split_once(char::is_whitespace)?;
            let name = name.trim_start().trim_start_matches('*');
            (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) && !name.is_empty()).then(|| (name.to_string(), hex.to_ascii_lowercase()))
        })
        .collect()
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The file's SHA-256 must match its line in the release's SHA256SUMS.
pub fn verify_checksum(path: &Path, name: &str, sums: &str) -> Result<(), String> {
    let want = parse_sums(sums).remove(name).ok_or_else(|| format!("{SUMS_ASSET} has no entry for {name}."))?;
    let got = sha256_file(path).map_err(|e| e.to_string())?;
    if got == want { Ok(()) } else { Err(format!("{name} doesn't match its checksum, so it wasn't installed.")) }
}

/// Fetch the release's SHA256SUMS and check `file` against it.
pub fn verify_download(file: &Path, asset: &Asset, sums: &Asset) -> Result<(), String> {
    let text = get(&sums.url).map_err(|e| format!("couldn't download {SUMS_ASSET}: {e}"))?;
    verify_checksum(file, &asset.name, &String::from_utf8_lossy(&text))
}

// ── stage + swap ───────────────────────────────────────────────────────────

fn sibling(target: &Path, prefix: &str, suffix: &str) -> PathBuf {
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    target.with_file_name(format!("{prefix}{name}{suffix}"))
}

/// Where the new copy waits beside the running one (same folder, so the swap is a rename).
pub fn staging_path(target: &Path) -> PathBuf {
    sibling(target, ".", ".update")
}

/// Where the replaced copy goes until the next start.
pub fn old_path(target: &Path) -> PathBuf {
    sibling(target, ".", ".old")
}

fn remove_any(p: &Path) {
    if p.is_dir() {
        let _ = std::fs::remove_dir_all(p);
    } else {
        let _ = std::fs::remove_file(p);
    }
}

/// Move `target` aside to its `.old` path and `staged` into its place. If the
/// second rename fails the first is undone, so `target` is never left missing.
pub fn swap_into_place(target: &Path, staged: &Path) -> std::io::Result<()> {
    if !staged.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("{} is missing", staged.display())));
    }
    let old = old_path(target);
    remove_any(&old);
    std::fs::rename(target, &old)?;
    if let Err(e) = std::fs::rename(staged, target) {
        let _ = std::fs::rename(&old, target);
        return Err(e);
    }
    Ok(())
}

/// Remove what an earlier update left beside `target` (the old copy, a stray stage).
pub fn cleanup_beside(target: &Path) {
    remove_any(&old_path(target));
    remove_any(&staging_path(target));
}

/// At start: clear the previous update's leftovers, off the main thread.
pub fn cleanup_previous() {
    if let Ok(t) = detect_target() {
        std::thread::spawn(move || cleanup_beside(t.path()));
    }
}

/// A staged update ready to swap in.
#[derive(Clone, Debug)]
pub struct Staged {
    pub target: Target,
    pub path: PathBuf,
    /// The running app isn't signed, so the new one's signature wasn't
    /// compared: installing needs the user's explicit OK.
    pub unverified: bool,
}

fn run(cmd: &mut Command) -> Result<std::process::Output, String> {
    let out = cmd.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(out) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

/// The TeamIdentifier from `codesign -dv` output; None when ad-hoc / unsigned.
pub fn team_id(codesign_dv: &str) -> Option<String> {
    codesign_dv
        .lines()
        .find_map(|l| l.trim().strip_prefix("TeamIdentifier="))
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != "not set")
        .map(String::from)
}

fn team_of(path: &Path) -> Option<String> {
    let out = Command::new("/usr/bin/codesign").args(["-dv", "--verbose=2"]).arg(path).stdin(Stdio::null()).output().ok()?;
    team_id(&String::from_utf8_lossy(&out.stderr))
}

/// The first entry in `dir` whose name ends with `suffix`.
fn find_in(dir: &Path, suffix: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(suffix)))
}

/// Mount the .dmg, copy its Rigel.app beside the running bundle and check its
/// signature against the running app's Team ID.
fn stage_mac(bundle: &Path, dmg: &Path, work: &Path) -> Result<Staged, String> {
    let mnt = work.join("mnt");
    std::fs::create_dir_all(&mnt).map_err(|e| e.to_string())?;
    run(Command::new("/usr/bin/hdiutil").args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"]).arg(&mnt).arg(dmg)).map_err(|e| format!("couldn't open the disk image: {e}"))?;
    let staged = staging_path(bundle);
    remove_any(&staged);
    let copied = match find_in(&mnt, ".app") {
        Some(app) => run(Command::new("/usr/bin/ditto").arg(&app).arg(&staged)).map(|_| ()).map_err(|e| format!("couldn't copy Rigel.app: {e}")),
        None => Err("the disk image has no app in it".into()),
    };
    if run(Command::new("/usr/bin/hdiutil").arg("detach").arg(&mnt)).is_err() {
        let _ = run(Command::new("/usr/bin/hdiutil").args(["detach", "-force"]).arg(&mnt));
    }
    copied?;
    let unverified = match team_of(bundle) {
        Some(team) => {
            let check = run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&staged))
                .map_err(|e| format!("the new Rigel.app's signature didn't verify: {e}"))
                .and_then(|_| if team_of(&staged).as_deref() == Some(team.as_str()) { Ok(()) } else { Err("the new Rigel.app isn't signed by the same developer".to_string()) });
            if let Err(e) = check {
                remove_any(&staged);
                return Err(e);
            }
            false
        }
        None => true,
    };
    Ok(Staged { target: Target::MacBundle(bundle.to_path_buf()), path: staged, unverified })
}

/// Unzip the Windows package and stage its exe beside the running one.
fn stage_windows(exe: &Path, zip: &Path, work: &Path) -> Result<Staged, String> {
    let out = work.join("unzipped");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    // Windows' own bsdtar reads zips; a Git-for-Windows GNU tar earlier on PATH doesn't.
    let tar = std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("System32").join("tar.exe")).filter(|p| p.exists()).unwrap_or_else(|| PathBuf::from("tar"));
    run(Command::new(tar).arg("-xf").arg(zip).arg("-C").arg(&out)).map_err(|e| format!("couldn't unzip the update: {e}"))?;
    let new_exe = find_in(&out, ".exe").ok_or("the update has no .exe in it")?;
    let staged = staging_path(exe);
    remove_any(&staged);
    std::fs::copy(&new_exe, &staged).map_err(|e| e.to_string())?;
    Ok(Staged { target: Target::WindowsExe(exe.to_path_buf()), path: staged, unverified: false })
}

/// Stage the new AppImage beside the running one, executable.
fn stage_appimage(appimage: &Path, file: &Path) -> Result<Staged, String> {
    let staged = staging_path(appimage);
    remove_any(&staged);
    std::fs::copy(file, &staged).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    Ok(Staged { target: Target::AppImage(appimage.to_path_buf()), path: staged, unverified: false })
}

/// Turn the verified download into a staged copy beside `target`.
pub fn stage(target: &Target, file: &Path) -> Result<Staged, String> {
    let work = file.parent().unwrap_or(Path::new("."));
    match target {
        Target::MacBundle(b) => stage_mac(b, file, work),
        Target::WindowsExe(e) => stage_windows(e, file, work),
        Target::AppImage(a) => stage_appimage(a, file),
    }
}

/// Swap the staged copy in and start it; the caller quits right after. The new
/// process waits for this one to exit (`--after-update <pid>`) before it
/// claims the single-instance lock.
pub fn install_and_relaunch(staged: &Staged) -> Result<(), String> {
    let target = staged.target.path();
    swap_into_place(target, &staged.path).map_err(|e| format!("couldn't replace {}: {e}", target.display()))?;
    let pid = std::process::id().to_string();
    let spawned = match &staged.target {
        Target::MacBundle(b) => Command::new("/usr/bin/open").arg("-n").arg(b).args(["--args", "--after-update", &pid]).spawn(),
        Target::WindowsExe(p) | Target::AppImage(p) => Command::new(p).args(["--after-update", &pid]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn(),
    };
    spawned.map(|_| ()).map_err(|e| format!("installed, but couldn't restart Rigel: {e}. Open it again to finish."))
}

/// Open the downloaded .dmg in Finder for a manual drag.
pub fn open_file(path: &Path) -> Result<(), String> {
    Command::new("/usr/bin/open").arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
}

fn pid_alive(pid: u32) -> bool {
    if cfg!(windows) {
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")))
    } else {
        Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    }
}

/// After a self-update relaunch: wait (up to 30s) for the old process to exit.
pub fn wait_for_exit(pid: u32) {
    let start = Instant::now();
    while pid_alive(pid) && start.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> Asset {
        Asset { name: name.into(), url: format!("https://example.invalid/{name}"), size: 1 }
    }

    fn release(names: &[&str]) -> Release {
        Release { version: "0.2.0".into(), html_url: String::new(), body: String::new(), assets: names.iter().map(|n| asset(n)).collect() }
    }

    const ALL: &[&str] = &[
        "Rigel-native-0.2.0-arm64.dmg",
        "rigel-gpui-0.2.0-linux-x64.tar.gz",
        "Rigel-native-0.2.0-x86_64.AppImage",
        "rigel-gpui-0.2.0-windows-x64.zip",
        "SHA256SUMS",
    ];

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rigel-updater-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn versions() {
        assert!(is_newer("0.16.0", "0.0.1"));
        assert!(is_newer("v1.2.10", "1.2.9"));
        assert!(!is_newer("1.2.0", "1.2"));
        assert!(!is_newer("1.2.0-beta.1", "1.2.0"));
        assert!(!is_newer("0.9.9", "1.0.0"));
        assert!(is_newer("0.10.0", "0.9.0"));
    }

    #[test]
    fn newest_release_filters_channel_drafts_and_prereleases() {
        let list = serde_json::json!([
            { "tag_name": "v0.30.0", "draft": false, "prerelease": false },
            { "tag_name": "native-v0.4.0", "draft": true, "prerelease": false },
            { "tag_name": "native-v0.3.1", "draft": false, "prerelease": true },
            { "tag_name": "native-v0.2.0", "draft": false, "prerelease": false, "html_url": "page", "body": "- **New** thing\n* other\nprose",
              "assets": [{ "name": "SHA256SUMS", "browser_download_url": "u", "size": 9 }] },
            { "tag_name": "native-v0.10.0", "draft": false, "prerelease": false },
            { "tag_name": "native-vnext", "draft": false, "prerelease": false },
        ]);
        let r = newest_release(&list, "native-v").unwrap();
        assert_eq!(r.version, "0.10.0");
        let electron = newest_release(&list, "v").unwrap();
        assert_eq!(electron.version, "0.30.0");
        let only = serde_json::json!([list[3].clone()]);
        let r = newest_release(&only, "native-v").unwrap();
        assert_eq!(r.assets, vec![Asset { name: "SHA256SUMS".into(), url: "u".into(), size: 9 }]);
        assert_eq!(r.highlights(), vec!["New thing", "other"]);
        assert!(newest_release(&serde_json::json!([]), "native-v").is_none());
    }

    #[test]
    fn picks_the_package_for_each_os_and_arch() {
        let a: Vec<Asset> = ALL.iter().map(|n| asset(n)).collect();
        let name = |os, arch| pick_asset(&a, os, arch).map(|a| a.name.as_str());
        assert_eq!(name("macos", "aarch64"), Some("Rigel-native-0.2.0-arm64.dmg"));
        assert_eq!(name("macos", "x86_64"), None);
        assert_eq!(name("linux", "x86_64"), Some("Rigel-native-0.2.0-x86_64.AppImage"));
        assert_eq!(name("linux", "aarch64"), None);
        assert_eq!(name("windows", "x86_64"), Some("rigel-gpui-0.2.0-windows-x64.zip"));
        assert_eq!(name("windows", "aarch64"), None);
        assert_eq!(name("freebsd", "x86_64"), None);
    }

    #[test]
    fn plans() {
        let r = release(ALL);
        let bundle = Target::MacBundle("/Applications/Rigel.app".into());
        match plan(&r, Ok(bundle.clone()), true, "macos", "aarch64") {
            Plan::Install { target, asset, sums } => {
                assert_eq!(target, bundle);
                assert_eq!(asset.name, "Rigel-native-0.2.0-arm64.dmg");
                assert_eq!(sums.name, SUMS_ASSET);
            }
            p => panic!("{p:?}"),
        }
        assert!(matches!(plan(&r, Ok(bundle.clone()), false, "macos", "aarch64"), Plan::OpenDmg { .. }));
        let exe = Target::WindowsExe("C:/Program Files/Rigel/rigel-gpui.exe".into());
        assert!(matches!(plan(&r, Ok(exe), false, "windows", "x86_64"), Plan::Page(_)));
        assert!(matches!(plan(&r, Err("tar.gz".into()), true, "linux", "x86_64"), Plan::Page(w) if w == "tar.gz"));
        let no_sums = release(&ALL[..4]);
        assert!(matches!(plan(&no_sums, Ok(bundle.clone()), true, "macos", "aarch64"), Plan::Page(w) if w.contains(SUMS_ASSET)));
        assert!(matches!(plan(&r, Ok(bundle), true, "macos", "x86_64"), Plan::Page(_)));
        assert!(!Plan::Page(String::new()).downloads());
    }

    #[test]
    fn bundle_detection() {
        assert_eq!(bundle_of(Path::new("/Applications/Rigel.app/Contents/MacOS/rigel-gpui")), Some(PathBuf::from("/Applications/Rigel.app")));
        assert_eq!(bundle_of(Path::new("/src/apps/gpui/target/release/rigel-gpui")), None);
    }

    #[test]
    fn checksums() {
        let d = tmp("sums");
        let f = d.join("pkg.zip");
        std::fs::write(&f, b"hello\n").unwrap();
        // sha256("hello\n")
        let hex = "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03";
        assert_eq!(sha256_file(&f).unwrap(), hex);
        let sums = format!("{hex}  pkg.zip\n{}  *other.dmg\nnot a line\n", "a".repeat(64));
        let parsed = parse_sums(&sums);
        assert_eq!(parsed.get("other.dmg").map(String::as_str), Some("a".repeat(64).as_str()));
        assert!(verify_checksum(&f, "pkg.zip", &sums).is_ok());
        assert!(verify_checksum(&f, "pkg.zip", &format!("{}  pkg.zip", "0".repeat(64))).is_err());
        assert!(verify_checksum(&f, "missing.zip", &sums).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn team_ids() {
        assert_eq!(team_id("Executable=/x\nTeamIdentifier=ABCDE12345\nSealed Resources"), Some("ABCDE12345".into()));
        assert_eq!(team_id("Signature=adhoc\nTeamIdentifier=not set"), None);
        assert_eq!(team_id("code object is not signed at all"), None);
    }

    #[test]
    fn swaps_a_bundle_dir_and_cleans_up() {
        let d = tmp("swap-dir");
        let target = d.join("Rigel.app");
        std::fs::create_dir_all(target.join("Contents")).unwrap();
        std::fs::write(target.join("Contents/v"), "old").unwrap();
        let staged = staging_path(&target);
        assert_eq!(staged, d.join(".Rigel.app.update"));
        std::fs::create_dir_all(staged.join("Contents")).unwrap();
        std::fs::write(staged.join("Contents/v"), "new").unwrap();
        // A leftover from an earlier update doesn't block the swap.
        std::fs::create_dir_all(old_path(&target)).unwrap();

        swap_into_place(&target, &staged).unwrap();
        assert_eq!(std::fs::read_to_string(target.join("Contents/v")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(old_path(&target).join("Contents/v")).unwrap(), "old");
        assert!(!staged.exists());

        cleanup_beside(&target);
        assert!(!old_path(&target).exists());
        assert!(target.exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn swaps_a_file_and_never_loses_the_target() {
        let d = tmp("swap-file");
        let target = d.join("rigel-gpui.exe");
        std::fs::write(&target, "old").unwrap();
        // Nothing staged: an error, and the target is untouched.
        assert!(swap_into_place(&target, &staging_path(&target)).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");

        std::fs::write(staging_path(&target), "new").unwrap();
        swap_into_place(&target, &staging_path(&target)).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(old_path(&target)).unwrap(), "old");
        assert_eq!(old_path(&target), d.join(".rigel-gpui.exe.old"));
        let _ = std::fs::remove_dir_all(d);
    }

    /// A local .dmg holding an unsigned Rigel.app: mounted, copied beside the
    /// (unsigned) running bundle, detached, flagged as needing confirmation.
    #[cfg(target_os = "macos")]
    #[test]
    fn stages_a_dmg_beside_an_unsigned_bundle() {
        let d = tmp("dmg");
        let src = d.join("src");
        std::fs::create_dir_all(src.join("Rigel.app/Contents/MacOS")).unwrap();
        std::fs::write(src.join("Rigel.app/Contents/MacOS/rigel-gpui"), "new").unwrap();
        let dmg = d.join("dl/Rigel-native-0.2.0-arm64.dmg");
        std::fs::create_dir_all(dmg.parent().unwrap()).unwrap();
        run(Command::new("/usr/bin/hdiutil").args(["create", "-quiet", "-volname", "RigelTest", "-fs", "HFS+", "-format", "UDZO", "-srcfolder"]).arg(&src).arg(&dmg)).unwrap();
        let bundle = d.join("Apps/Rigel.app");
        std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        std::fs::write(bundle.join("Contents/MacOS/rigel-gpui"), "old").unwrap();

        let s = stage(&Target::MacBundle(bundle.clone()), &dmg).unwrap();
        assert!(s.unverified);
        assert_eq!(s.path, d.join("Apps/.Rigel.app.update"));
        assert!(!dmg.parent().unwrap().join("mnt/Rigel.app").exists(), "the image is detached");
        swap_into_place(&bundle, &s.path).unwrap();
        assert_eq!(std::fs::read_to_string(bundle.join("Contents/MacOS/rigel-gpui")).unwrap(), "new");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn stages_an_appimage_executable() {
        let d = tmp("appimage");
        let target = d.join("Rigel.AppImage");
        std::fs::write(&target, "old").unwrap();
        let dl = d.join("dl.AppImage");
        std::fs::write(&dl, "new").unwrap();
        let s = stage(&Target::AppImage(target.clone()), &dl).unwrap();
        assert!(!s.unverified);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&s.path).unwrap().permissions().mode() & 0o777, 0o755);
        }
        swap_into_place(&target, &s.path).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert!(dir_writable(&d));
        let _ = std::fs::remove_dir_all(d);
    }
}
