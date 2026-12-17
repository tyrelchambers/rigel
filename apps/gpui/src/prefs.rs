//! Small JSON files under ~/Library/Application Support/Rigel/ (the gpui-*.json
//! files), and the shell's UI state that survives a relaunch, like Electron's
//! localStorage keys (rigel.namespaceFilter, rigel.chat.hidden,
//! rigel.terminal.open, rigel.terminal.height, rigel.nav.favorites).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub fn data_file(name: &str) -> Option<PathBuf> {
    Some(crate::platform::electron_user_data_dir().join(name))
}

pub fn load_json<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(data_file(name)?).ok()?).ok()
}

pub fn save_json<T: Serialize>(name: &str, v: &T) {
    if let Some(p) = data_file(name) {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(j) = serde_json::to_string(v) {
            let _ = std::fs::write(p, j);
        }
    }
}

const UI_FILE: &str = "gpui-ui-state.json";

/// The terminal drawer's smallest height (TerminalDrawer MIN_HEIGHT).
pub const TERMINAL_MIN_HEIGHT: f32 = 140.;
pub const TERMINAL_DEFAULT_HEIGHT: f32 = 320.;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    /// The last namespace filter (None = All namespaces).
    pub namespace: Option<String>,
    /// The namespace last picked on each context; wins over `namespace` once the context is known.
    pub namespace_by_context: BTreeMap<String, Option<String>>,
    pub chat_hidden: bool,
    pub terminal_open: bool,
    pub terminal_height: Option<f32>,
    /// Launcher favorites, by Electron's panel keys (navModel.ts).
    pub nav_favorites: Vec<String>,
    /// The sidebar is collapsed to its icon rail.
    pub sidebar_collapsed: bool,
    /// Nav groups open in the sidebar, by title.
    pub nav_open_groups: Vec<String>,
}

impl UiState {
    pub fn load() -> Self {
        load_json(UI_FILE).unwrap_or_default()
    }

    pub fn save(&self) {
        save_json(UI_FILE, self);
    }

    /// TerminalDrawer readHeight: a saved height under the minimum reads as the default.
    pub fn terminal_height(&self) -> f32 {
        self.terminal_height.filter(|h| h.is_finite() && *h >= TERMINAL_MIN_HEIGHT).unwrap_or(TERMINAL_DEFAULT_HEIGHT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_height_reads_like_electron() {
        let mut u = UiState::default();
        assert_eq!(u.terminal_height(), 320.);
        u.terminal_height = Some(90.);
        assert_eq!(u.terminal_height(), 320.);
        u.terminal_height = Some(410.);
        assert_eq!(u.terminal_height(), 410.);
    }

    #[test]
    fn missing_fields_default() {
        let u: UiState = serde_json::from_str(r#"{"chat_hidden":true}"#).unwrap();
        assert!(u.chat_hidden);
        assert!(u.namespace.is_none() && !u.terminal_open && u.nav_favorites.is_empty());
    }
}
