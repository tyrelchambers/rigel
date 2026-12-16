//! The OS-specific bits in one place: where the user's files live, where
//! programs are installed, how an executable is named, and which shell the
//! terminal drawer runs. Everything else asks here instead of hardcoding a
//! macOS path.

use std::path::{Path, PathBuf};

pub const MAC: bool = cfg!(target_os = "macos");
pub const WINDOWS: bool = cfg!(windows);

/// The user's home directory (`HOME`, or `USERPROFILE` on Windows).
pub fn home_dir() -> PathBuf {
    let var = if WINDOWS { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).unwrap_or_default()
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Electron's `app.getPath("userData")` for the packaged "Rigel" app, so both
/// apps share files such as ssh-hosts.json: `~/Library/Application Support/Rigel`
/// on macOS, `%APPDATA%\Rigel` on Windows, `$XDG_CONFIG_HOME/Rigel` (default
/// `~/.config/Rigel`) on Linux.
pub fn electron_user_data_dir() -> PathBuf {
    if MAC {
        home_dir().join("Library/Application Support/Rigel")
    } else if WINDOWS {
        env_dir("APPDATA").unwrap_or_else(|| home_dir().join("AppData").join("Roaming")).join("Rigel")
    } else {
        env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home_dir().join(".config")).join("Rigel")
    }
}

/// The folder save dialogs open in: ~/Downloads when it exists, else home.
pub fn downloads_dir() -> PathBuf {
    let home = home_dir();
    let d = home.join("Downloads");
    if d.is_dir() { d } else { home }
}

/// Install dirs a GUI-launched app may not have on PATH (Finder and desktop
/// launchers start apps with a bare PATH that misses Homebrew, krew, etc.).
pub fn extra_bin_dirs() -> Vec<PathBuf> {
    let home = home_dir();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if WINDOWS {
        for (var, sub) in [
            ("LOCALAPPDATA", "Microsoft\\WinGet\\Links"),
            ("APPDATA", "npm"),
            ("ProgramData", "chocolatey\\bin"),
            ("ProgramFiles", "Rancher Desktop\\resources\\resources\\win32\\bin"),
            ("ProgramFiles", "Docker\\Docker\\resources\\bin"),
        ] {
            if let Some(d) = env_dir(var) {
                dirs.push(d.join(sub));
            }
        }
        dirs.push(home.join("scoop").join("shims"));
    } else {
        if MAC {
            dirs.push("/opt/homebrew/bin".into());
        }
        dirs.extend(["/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
        if !MAC {
            dirs.push("/home/linuxbrew/.linuxbrew/bin".into());
            dirs.push("/snap/bin".into());
        }
    }
    dirs.push(home.join(".rd").join("bin"));
    dirs.push(home.join(".local").join("bin"));
    dirs.push(home.join(".krew").join("bin"));
    dirs
}

/// The directories on `$PATH`.
pub fn path_dirs() -> Vec<PathBuf> {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default()
}

/// The file names `name` may have on disk: itself, plus each `PATHEXT`
/// extension (`.exe`, `.cmd`, …) on Windows when it has none.
fn exe_names(name: &str) -> Vec<String> {
    let mut v = vec![name.to_string()];
    if WINDOWS && Path::new(name).extension().is_none() {
        let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        v.splice(0..0, exts.split(';').filter(|e| !e.is_empty()).map(|e| format!("{name}{}", e.to_ascii_lowercase())));
    }
    v
}

/// The first `dir/name` that is a file, trying the executable extensions on
/// Windows (so `kubectl` finds `kubectl.exe` and `claude` finds `claude.cmd`).
pub fn find_in(dirs: impl IntoIterator<Item = PathBuf>, name: &str) -> Option<PathBuf> {
    let names = exe_names(name);
    dirs.into_iter().find_map(|d| names.iter().map(|n| d.join(n)).find(|p| p.is_file()))
}

/// `name` resolved on `$PATH`, or `name` itself. Windows' process spawn only
/// appends `.exe`, so npm-installed `.cmd` CLIs need this to start at all.
pub fn resolve(name: &str) -> PathBuf {
    if !WINDOWS {
        return name.into();
    }
    find_in(path_dirs(), name).unwrap_or_else(|| name.into())
}

/// The terminal drawer's shell and its arguments. `HELMSMAN_SHELL` overrides,
/// as in Electron; otherwise bash on macOS (Electron's default), the login
/// shell on Linux, and PowerShell on Windows.
pub fn shell() -> (String, Vec<String>) {
    if let Ok(s) = std::env::var("HELMSMAN_SHELL") {
        let args = if WINDOWS { Vec::new() } else { vec!["-i".into()] };
        return (s, args);
    }
    if WINDOWS {
        return ("powershell.exe".into(), vec!["-NoLogo".into()]);
    }
    let shell = if MAC { None } else { std::env::var("SHELL").ok().filter(|s| !s.is_empty()) };
    (shell.unwrap_or_else(|| "/bin/bash".into()), vec!["-i".into()])
}

/// Quote a path for a hook or shim command line. POSIX shells get single
/// quotes; on Windows double quotes with forward slashes work in cmd.exe and
/// in the Git Bash that agent CLIs run hooks through.
pub fn quote_path(p: &str) -> String {
    if WINDOWS {
        format!("\"{}\"", p.replace('\\', "/"))
    } else {
        format!("'{}'", p.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_programs() {
        let dir = std::env::temp_dir().join(format!("rigel-platform-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = if WINDOWS { "kubectl-cnpg.exe" } else { "kubectl-cnpg" };
        std::fs::write(dir.join(file), "").unwrap();
        assert_eq!(find_in([dir.clone()], "kubectl-cnpg"), Some(dir.join(file)));
        assert_eq!(find_in([dir.clone()], "kubectl-nope"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn user_data_dir_is_electrons() {
        let d = electron_user_data_dir();
        assert!(d.ends_with("Rigel"));
        if MAC {
            assert!(d.ends_with("Library/Application Support/Rigel"));
        }
    }
}
