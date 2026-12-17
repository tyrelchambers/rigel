//! Rebindable keyboard shortcuts: port of lib/shortcuts (registry, resolve,
//! record) and store/shortcuts.ts. Overrides persist as JSON in the Rigel data
//! directory, keyed by command id like Electron's `rigel.shortcuts.overrides`
//! (a binding of `null` means "unbound").

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{LazyLock, RwLock},
};

use gpui::Keystroke;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    #[serde(default, rename = "mod", skip_serializing_if = "std::ops::Not::not")]
    pub mod_: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ctrl: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alt: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shift: bool,
    pub key: String,
}

impl Spec {
    fn new(mod_: bool, ctrl: bool, alt: bool, key: &str) -> Spec {
        Spec { mod_, ctrl, alt, shift: false, key: key.into() }
    }

    pub fn has_modifier(&self) -> bool {
        self.mod_ || self.ctrl || self.alt
    }

    fn same(&self, o: &Spec) -> bool {
        self.mod_ == o.mod_ && self.ctrl == o.ctrl && self.alt == o.alt && self.shift == o.shift && self.key.eq_ignore_ascii_case(&o.key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cmd {
    PaletteOpen,
    NavLauncher,
    NavBack,
    NavForward,
    ChatToggle,
    ChatFocusComposer,
    TerminalToggle,
    LogsToggleWrap,
    SidebarToggle,
    ClusterSwitcher,
}

pub struct CommandDef {
    pub id: Cmd,
    pub key: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    default: fn() -> Spec,
    aliases: fn() -> Vec<Spec>,
    /// Never fires while a text field has focus (`inInput: "block"`).
    block_in_input: bool,
}

fn none() -> Vec<Spec> {
    Vec::new()
}

pub const GROUPS: [&str; 3] = ["Navigation", "Chat", "Panels"];

pub static COMMANDS: [CommandDef; 10] = [
    CommandDef { id: Cmd::PaletteOpen, key: "palette.open", label: "Open the command palette", group: "Navigation", default: || Spec::new(true, false, false, "K"), aliases: none, block_in_input: false },
    CommandDef { id: Cmd::NavLauncher, key: "nav.launcher", label: "Open the navigation launcher", group: "Navigation", default: || Spec::new(true, false, false, "/"), aliases: none, block_in_input: false },
    CommandDef { id: Cmd::NavBack, key: "nav.back", label: "Go back", group: "Navigation", default: || Spec::new(true, false, false, "["), aliases: || vec![Spec::new(true, false, false, "ArrowLeft")], block_in_input: true },
    CommandDef { id: Cmd::NavForward, key: "nav.forward", label: "Go forward", group: "Navigation", default: || Spec::new(true, false, false, "]"), aliases: || vec![Spec::new(true, false, false, "ArrowRight")], block_in_input: true },
    CommandDef { id: Cmd::SidebarToggle, key: "sidebar.toggle", label: "Collapse or expand the sidebar", group: "Navigation", default: || Spec::new(true, false, false, "B"), aliases: none, block_in_input: false },
    CommandDef { id: Cmd::ClusterSwitcher, key: "cluster.switcher", label: "Switch cluster", group: "Navigation", default: || Spec { shift: true, ..Spec::new(true, false, false, "C") }, aliases: none, block_in_input: false },
    CommandDef { id: Cmd::ChatToggle, key: "chat.toggle", label: "Show or hide the chat pane", group: "Chat", default: || Spec::new(true, false, false, "J"), aliases: none, block_in_input: false },
    CommandDef { id: Cmd::ChatFocusComposer, key: "chat.focusComposer", label: "Focus the chat composer", group: "Chat", default: || Spec::new(true, false, false, "L"), aliases: none, block_in_input: false },
    CommandDef { id: Cmd::TerminalToggle, key: "terminal.toggle", label: "Show or hide the terminal", group: "Panels", default: || Spec::new(false, true, false, "`"), aliases: none, block_in_input: false },
    CommandDef { id: Cmd::LogsToggleWrap, key: "logs.toggleWrap", label: "Wrap log lines", group: "Panels", default: || Spec::new(true, false, true, "W"), aliases: none, block_in_input: false },
];

pub fn def(id: Cmd) -> &'static CommandDef {
    COMMANDS.iter().find(|c| c.id == id).expect("registered command")
}

/// Command id → binding (`None` = explicitly unbound). Missing = default.
pub type Overrides = BTreeMap<String, Option<Spec>>;

pub fn resolve_spec(id: Cmd, ov: &Overrides) -> Option<Spec> {
    let d = def(id);
    match ov.get(d.key) {
        Some(s) => s.clone(),
        None => Some((d.default)()),
    }
}

const MAC: bool = cfg!(target_os = "macos");

/// GPUI key name → the Electron `KeyboardEvent` key we store.
fn spec_key(key: &str) -> String {
    let named = match key {
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "enter" => "Enter",
        "tab" => "Tab",
        "space" => " ",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "insert" => "Insert",
        _ => "",
    };
    if !named.is_empty() {
        return named.into();
    }
    if key.len() > 1 && key.starts_with('f') && key[1..].chars().all(|c| c.is_ascii_digit()) {
        return key.to_uppercase();
    }
    if key.chars().count() == 1 {
        return key.to_uppercase();
    }
    key.to_string()
}

fn matches(ks: &Keystroke, spec: &Spec) -> bool {
    let m = ks.modifiers;
    let want_meta = MAC && spec.mod_;
    let want_ctrl = spec.ctrl || (!MAC && spec.mod_);
    m.platform == want_meta && m.control == want_ctrl && m.alt == spec.alt && m.shift == spec.shift && spec_key(&ks.key).eq_ignore_ascii_case(&spec.key)
}

/// resolveCommand: the first command whose binding (or default alias) matches.
pub fn resolve_with(ks: &Keystroke, ov: &Overrides) -> Option<Cmd> {
    for c in &COMMANDS {
        if resolve_spec(c.id, ov).is_some_and(|s| matches(ks, &s)) {
            return Some(c.id);
        }
        if !ov.contains_key(c.key) && (c.aliases)().iter().any(|a| matches(ks, a)) {
            return Some(c.id);
        }
    }
    None
}

/// The command this keystroke runs, honouring `inInput` when a text field has focus.
pub fn resolve(ks: &Keystroke, in_text_field: bool) -> Option<Cmd> {
    let ov = overrides();
    let id = resolve_with(ks, &ov)?;
    if in_text_field {
        let d = def(id);
        let spec = resolve_spec(id, &ov)?;
        if d.block_in_input || !spec.has_modifier() {
            // An alias (Mod+Arrow) counts as modified, but block still wins.
            return None;
        }
    }
    Some(id)
}

/// findConflict: another command already bound to `spec`.
pub fn find_conflict(spec: &Spec, id: Cmd, ov: &Overrides) -> Option<Cmd> {
    COMMANDS.iter().filter(|c| c.id != id).find(|c| resolve_spec(c.id, ov).is_some_and(|o| o.same(spec))).map(|c| c.id)
}

/// specFromEvent: `None` for a bare modifier or Escape.
pub fn spec_from_keystroke(ks: &Keystroke) -> Option<Spec> {
    if matches!(ks.key.as_str(), "escape" | "shift" | "control" | "alt" | "platform" | "super" | "cmd" | "function" | "fn" | "") {
        return None;
    }
    let m = ks.modifiers;
    Some(Spec { mod_: if MAC { m.platform } else { m.control }, ctrl: MAC && m.control, alt: m.alt, shift: m.shift, key: spec_key(&ks.key) })
}

/// formatShortcut.
pub fn format(spec: &Spec) -> String {
    let key = if spec.key == " " { "Space".to_string() } else { spec.key.clone() };
    if MAC {
        let mut out = String::new();
        if spec.ctrl {
            out.push('⌃');
        }
        if spec.alt {
            out.push('⌥');
        }
        if spec.shift {
            out.push('⇧');
        }
        if spec.mod_ {
            out.push('⌘');
        }
        return out + &key;
    }
    let mut parts: Vec<&str> = Vec::new();
    if spec.ctrl {
        parts.push("Ctrl");
    }
    if spec.alt {
        parts.push("Alt");
    }
    if spec.shift {
        parts.push("Shift");
    }
    if spec.mod_ {
        parts.push("Ctrl");
    }
    parts.push(&key);
    parts.join("+")
}

/// shortcutLabelFor, for hint chips. Empty when the command is unbound.
pub fn label(id: Cmd) -> String {
    resolve_spec(id, &overrides()).map(|s| format(&s)).unwrap_or_default()
}

// ── store ──────────────────────────────────────────────────────────────────

fn file() -> PathBuf {
    crate::settings_page::rigel_dir().join("shortcuts.json")
}

fn read_file() -> Overrides {
    std::fs::read_to_string(file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

static STORE: LazyLock<RwLock<Overrides>> = LazyLock::new(|| RwLock::new(read_file()));

pub fn overrides() -> Overrides {
    STORE.read().map(|g| g.clone()).unwrap_or_default()
}

fn persist(next: Overrides) {
    let f = file();
    if let Some(p) = f.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let _ = std::fs::write(&f, serde_json::to_string_pretty(&next).unwrap_or_default());
    if let Ok(mut g) = STORE.write() {
        *g = next;
    }
}

pub fn set_override(id: Cmd, spec: Option<Spec>) {
    let mut next = overrides();
    next.insert(def(id).key.to_string(), spec);
    persist(next);
}

pub fn reset(id: Cmd) {
    let mut next = overrides();
    next.remove(def(id).key);
    persist(next);
}

pub fn reset_all() {
    persist(Overrides::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(s: &str) -> Keystroke {
        Keystroke::parse(Box::leak(s.to_string().into_boxed_str())).ok().expect("keystroke")
    }
    fn modk(k: &str) -> String {
        if MAC { format!("cmd-{k}") } else { format!("ctrl-{k}") }
    }

    #[test]
    fn defaults_resolve() {
        let ov = Overrides::new();
        assert_eq!(resolve_with(&ks(&modk("k")), &ov), Some(Cmd::PaletteOpen));
        assert_eq!(resolve_with(&ks(&modk("j")), &ov), Some(Cmd::ChatToggle));
        assert_eq!(resolve_with(&ks(&modk("left")), &ov), Some(Cmd::NavBack));
        assert_eq!(resolve_with(&ks("ctrl-`"), &ov), Some(Cmd::TerminalToggle));
        assert_eq!(resolve_with(&ks(&modk("alt-w")), &ov), Some(Cmd::LogsToggleWrap));
        assert_eq!(resolve_with(&ks(&modk("b")), &ov), Some(Cmd::SidebarToggle));
        assert_eq!(resolve_with(&ks(&modk("shift-c")), &ov), Some(Cmd::ClusterSwitcher));
        assert_eq!(resolve_with(&ks("k"), &ov), None);
    }

    #[test]
    fn override_replaces_default_and_alias() {
        let mut ov = Overrides::new();
        ov.insert("chat.toggle".into(), Some(Spec::new(true, false, false, "M")));
        ov.insert("nav.back".into(), None);
        assert_eq!(resolve_with(&ks(&modk("m")), &ov), Some(Cmd::ChatToggle));
        assert_eq!(resolve_with(&ks(&modk("j")), &ov), None);
        assert_eq!(resolve_with(&ks(&modk("[")), &ov), None);
        assert_eq!(resolve_with(&ks(&modk("left")), &ov), None);
    }

    #[test]
    fn conflict_and_record() {
        let ov = Overrides::new();
        let spec = spec_from_keystroke(&ks(&modk("j"))).unwrap();
        assert_eq!(spec, Spec { mod_: true, ctrl: false, alt: false, shift: false, key: "J".into() });
        assert_eq!(find_conflict(&spec, Cmd::LogsToggleWrap, &ov), Some(Cmd::ChatToggle));
        assert_eq!(find_conflict(&spec, Cmd::ChatToggle, &ov), None);
        assert!(spec_from_keystroke(&ks("escape")).is_none());
        let f2 = spec_from_keystroke(&ks("f2")).unwrap();
        assert_eq!(f2.key, "F2");
        assert!(!f2.has_modifier());
    }

    #[test]
    fn json_matches_electron_shape() {
        let mut ov = Overrides::new();
        ov.insert("chat.toggle".into(), Some(Spec::new(true, false, false, "M")));
        ov.insert("nav.back".into(), None);
        let s = serde_json::to_string(&ov).unwrap();
        assert_eq!(s, r#"{"chat.toggle":{"mod":true,"key":"M"},"nav.back":null}"#);
        let back: Overrides = serde_json::from_str(r#"{"chat.toggle":{"mod":true,"ctrl":false,"alt":false,"shift":false,"key":"M"}}"#).unwrap();
        assert_eq!(back["chat.toggle"].as_ref().unwrap().key, "M");
    }

    #[test]
    fn format_labels() {
        let s = Spec::new(true, false, true, "W");
        if MAC {
            assert_eq!(format(&s), "⌥⌘W");
        } else {
            assert_eq!(format(&s), "Alt+Ctrl+W");
        }
    }
}
