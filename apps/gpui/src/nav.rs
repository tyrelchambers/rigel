//! The shell's navigation model: Electron's navModel.ts groups and keys, the
//! nav launcher's logic (navLauncherLogic.ts, navFavorites.ts) and the command
//! palette's ranking (commandPaletteLogic.ts). Pure; rendering is in app/launcher.rs.

use crate::panels::{Panel, RowId};
use crate::store::Store;

/// NAV_GROUPS: the launcher's sections and the palette's panel order.
pub const NAV_GROUPS: &[(Option<&str>, &[Panel])] = &[
    (None, &[Panel::Overview, Panel::Issues, Panel::Assistant, Panel::Helm]),
    (Some("Workloads"), &[Panel::Deployments, Panel::Pods, Panel::Workloads, Panel::RightSizing]),
    (Some("Networking"), &[Panel::Services, Panel::Ingresses]),
    (Some("Config & Storage"), &[Panel::ConfigMaps, Panel::Secrets, Panel::Storage, Panel::Databases, Panel::Backups]),
    (Some("Cluster"), &[Panel::Namespaces, Panel::Nodes, Panel::Connectivity, Panel::Access]),
    (Some("Security & Certs"), &[Panel::Certificates, Panel::Orders, Panel::Challenges]),
    (Some("Observability"), &[Panel::Events, Panel::Timeline, Panel::Logs]),
    (Some("Self-host"), &[Panel::Apps, Panel::Plugins]),
    (Some("Tools"), &[Panel::Apply, Panel::Compose, Panel::GitOps]),
    (Some("System"), &[Panel::Accounts, Panel::Settings]),
];

/// PANEL_META's key (stored in favorites) and subtitle (shown in the palette).
pub fn meta(p: Panel) -> (&'static str, &'static str) {
    match p {
        Panel::Overview => ("overview", "Health at a glance"),
        Panel::Issues => ("issues", "Detected problems"),
        Panel::Assistant => ("assistant", "AI cluster operator"),
        Panel::Deployments => ("deployments", "Rollouts & replicas"),
        Panel::Pods => ("pods", "Running containers"),
        Panel::Workloads => ("workloads", "All controllers"),
        Panel::RightSizing => ("rightsizing", "Resource tuning"),
        Panel::Services => ("services", "Internal networking"),
        Panel::Ingresses => ("ingresses", "External routing"),
        Panel::ConfigMaps => ("configmaps", "App configuration"),
        Panel::Secrets => ("secrets", "Sensitive config"),
        Panel::Storage => ("storage", "Volumes & claims"),
        Panel::Databases => ("databases", "Stateful stores"),
        Panel::Backups => ("backups", "Snapshots & backups"),
        Panel::Namespaces => ("namespaces", "Logical partitions"),
        Panel::Nodes => ("nodes", "Cluster machines"),
        Panel::Connectivity => ("connectivity", "Traffic & reachability"),
        Panel::Access => ("rbac", "Access control"),
        Panel::Certificates => ("certificates", "TLS & cert-manager"),
        Panel::Orders => ("orders", "ACME orders"),
        Panel::Challenges => ("challenges", "ACME validation"),
        Panel::Events => ("events", "Recent activity"),
        Panel::Timeline => ("timeline", "What changed, and when"),
        Panel::Logs => ("logs", "Container output"),
        Panel::Apps => ("catalog", "Install apps"),
        Panel::Helm => ("helm", "Releases & charts"),
        Panel::Plugins => ("plugins", "Cluster add-ons"),
        Panel::Apply => ("apply", "Create from manifest"),
        Panel::Compose => ("compose", "Convert a docker-compose.yml to Kubernetes manifests"),
        Panel::GitOps => ("gitops", "Deploy from Git"),
        Panel::Accounts => ("accounts", "Registry credentials"),
        Panel::Settings => ("settings", "Preferences"),
    }
}

pub fn panel_for_key(key: &str) -> Option<Panel> {
    Panel::ALL.into_iter().find(|p| meta(*p).0 == key)
}

// ── launcher ───────────────────────────────────────────────────────────────

fn by_title(a: &Panel, b: &Panel) -> std::cmp::Ordering {
    a.title().to_lowercase().cmp(&b.title().to_lowercase())
}

/// buildLauncherGroups: each nav group ("General" for the untitled one), cells sorted by title.
pub fn launcher_groups() -> Vec<(&'static str, Vec<Panel>)> {
    NAV_GROUPS
        .iter()
        .map(|(t, ps)| {
            let mut v = ps.to_vec();
            v.sort_by(by_title);
            (t.unwrap_or("General"), v)
        })
        .collect()
}

/// buildFavoritesCells: favorite keys that name a panel, sorted by title.
pub fn favorite_cells(favorites: &[String]) -> Vec<Panel> {
    let mut v: Vec<Panel> = favorites.iter().filter_map(|k| panel_for_key(k)).collect();
    v.sort_by(by_title);
    v
}

/// toggleFavorite: add the key at the end, or drop it.
pub fn toggle_favorite(favorites: &mut Vec<String>, key: &str) {
    if let Some(i) = favorites.iter().position(|k| k == key) {
        favorites.remove(i);
    } else {
        favorites.push(key.to_string());
    }
}

pub fn matches_query(title: &str, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || title.to_lowercase().contains(&q)
}

/// The launcher's visible sections: Favorites first (when any match), then each
/// group with a match. Flattened, this is flattenVisible's order.
pub fn visible_sections(favorites: &[String], query: &str) -> Vec<(&'static str, Vec<Panel>)> {
    let mut out = Vec::new();
    let fav: Vec<Panel> = favorite_cells(favorites).into_iter().filter(|p| matches_query(p.title(), query)).collect();
    if !fav.is_empty() {
        out.push(("Favorites", fav));
    }
    for (t, cells) in launcher_groups() {
        let cells: Vec<Panel> = cells.into_iter().filter(|p| matches_query(p.title(), query)).collect();
        if !cells.is_empty() {
            out.push((t, cells));
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Arrow {
    Left,
    Right,
    Up,
    Down,
}

/// moveSelection: left/right walk the flat order (wrapping); up/down move a row
/// in the section's grid of `cols`, crossing into the next or previous section.
pub fn move_selection(current: usize, key: Arrow, sections: &[usize], cols: usize) -> usize {
    let total: usize = sections.iter().sum();
    if total == 0 {
        return 0;
    }
    match key {
        Arrow::Left => return (current + total - 1) % total,
        Arrow::Right => return (current + 1) % total,
        _ => {}
    }
    let mut bases = Vec::with_capacity(sections.len());
    let mut acc = 0;
    for s in sections {
        bases.push(acc);
        acc += s;
    }
    let si = (0..sections.len()).find(|&i| current < bases[i] + sections[i]).unwrap_or(sections.len() - 1);
    let (base, len) = (bases[si], sections[si]);
    let p = current - base;
    let (col, row) = (p % cols, p / cols);
    let rows = len.div_ceil(cols);
    if key == Arrow::Down {
        if row + 1 < rows {
            return base + ((row + 1) * cols + col).min(len - 1);
        }
        let ns = (si + 1) % sections.len();
        return bases[ns] + col.min(sections[ns] - 1);
    }
    if row > 0 {
        return base + (row - 1) * cols + col;
    }
    let ps = (si + sections.len() - 1) % sections.len();
    let plen = sections[ps];
    let last_row_start = (plen.div_ceil(cols) - 1) * cols;
    bases[ps] + (last_row_start + col).min(plen - 1)
}

// ── command palette ────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Page(Panel),
    Row(Panel, RowId),
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub title: String,
    pub subtitle: String,
    pub group: &'static str,
    pub icon: &'static str,
    pub target: Target,
}

/// The palette's result cap (filterEntries' limit).
pub const PALETTE_LIMIT: usize = 80;

/// Panel entries in nav order, then deployments, pods, nodes and secrets from the
/// store (buildResourceEntries). Built once when the palette opens.
pub fn palette_entries(store: &Store) -> Vec<Entry> {
    let mut out: Vec<Entry> = NAV_GROUPS
        .iter()
        .flat_map(|(g, ps)| ps.iter().map(move |p| (g.unwrap_or("Main"), *p)))
        .map(|(group, p)| Entry { title: p.title().into(), subtitle: meta(p).1.into(), group, icon: p.info().icon, target: Target::Page(p) })
        .collect();
    let mut add = |kind: &'static str, panel: Panel, group: &'static str, label: &str, keys: &mut dyn Iterator<Item = &crate::model::Key>| {
        for k in keys {
            out.push(Entry {
                title: k.1.clone(),
                subtitle: if k.0.is_empty() { label.to_string() } else { format!("{label} · {}", k.0) },
                group,
                icon: panel.info().icon,
                target: Target::Row(panel, (kind, k.clone())),
            });
        }
    };
    add("deployments", Panel::Deployments, "Deployments", "Deployment", &mut store.deployments.keys());
    add("pods", Panel::Pods, "Pods", "Pod", &mut store.pods.keys());
    add("nodes", Panel::Nodes, "Nodes", "Node", &mut store.nodes.keys());
    add("secrets", Panel::Secrets, "Secrets", "Secret", &mut store.of("secrets").keys());
    out
}

/// scoreEntry: exact title 1000, title prefix 500, title contains 200 - offset,
/// subtitle contains 80 - offset, no match -1.
pub fn score(title: &str, subtitle: &str, query: &str) -> i32 {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return 0;
    }
    let (title, sub) = (title.to_lowercase(), subtitle.to_lowercase());
    if title == q {
        return 1000;
    }
    if title.starts_with(&q) {
        return 500;
    }
    if let Some(i) = title.find(&q) {
        return 200 - title[..i].chars().count() as i32;
    }
    if let Some(i) = sub.find(&q) {
        return 80 - sub[..i].chars().count() as i32;
    }
    -1
}

/// filterEntries: indices of the matches, best score first (ties keep their
/// order), at most `limit`. An empty query lists the first `limit` entries.
pub fn filter_entries(entries: &[Entry], query: &str, limit: usize) -> Vec<usize> {
    if query.trim().is_empty() {
        return (0..entries.len().min(limit)).collect();
    }
    let mut scored: Vec<(i32, usize)> =
        entries.iter().enumerate().map(|(i, e)| (score(&e.title, &e.subtitle, query), i)).filter(|(s, _)| *s >= 0).collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().take(limit).map(|(_, i)| i).collect()
}

/// wrapIndex: past either end wraps to the other.
pub fn wrap_index(index: isize, count: usize) -> usize {
    if count == 0 {
        0
    } else if index < 0 {
        count - 1
    } else if index as usize >= count {
        0
    } else {
        index as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_cover_every_panel_once() {
        let mut seen: Vec<Panel> = NAV_GROUPS.iter().flat_map(|(_, ps)| ps.iter().copied()).collect();
        assert_eq!(seen.len(), Panel::ALL.len());
        seen.dedup();
        for p in Panel::ALL {
            assert!(seen.contains(&p), "{p:?} missing from NAV_GROUPS");
            assert_eq!(panel_for_key(meta(p).0), Some(p));
        }
    }

    #[test]
    fn launcher_groups_are_titled_and_sorted() {
        let g = launcher_groups();
        assert_eq!(g[0].0, "General");
        assert_eq!(g[1].0, "Workloads");
        let titles: Vec<&str> = g[1].1.iter().map(|p| p.title()).collect();
        assert_eq!(titles, ["Deployments", "Pods", "Right-sizing", "Workloads"]);
    }

    #[test]
    fn favorites_toggle_and_sort() {
        let mut f = Vec::new();
        toggle_favorite(&mut f, "pods");
        toggle_favorite(&mut f, "deployments");
        toggle_favorite(&mut f, "nope");
        assert_eq!(f, ["pods", "deployments", "nope"]);
        assert_eq!(favorite_cells(&f), [Panel::Deployments, Panel::Pods]);
        toggle_favorite(&mut f, "pods");
        assert_eq!(f, ["deployments", "nope"]);
    }

    #[test]
    fn visible_sections_filter_and_put_favorites_first() {
        let fav = vec!["nodes".to_string()];
        let s = visible_sections(&fav, "");
        assert_eq!(s[0], ("Favorites", vec![Panel::Nodes]));
        let s = visible_sections(&fav, "  POD ");
        assert_eq!(s, vec![("Workloads", vec![Panel::Pods])]);
        assert!(visible_sections(&fav, "zzz").is_empty());
    }

    #[test]
    fn move_selection_matches_electron() {
        // Sections of 4 and 2, three columns: [0 1 2 / 3] [4 5]
        let s = [4, 2];
        assert_eq!(move_selection(0, Arrow::Left, &s, 3), 5);
        assert_eq!(move_selection(5, Arrow::Right, &s, 3), 0);
        assert_eq!(move_selection(1, Arrow::Down, &s, 3), 3);
        assert_eq!(move_selection(3, Arrow::Down, &s, 3), 4);
        assert_eq!(move_selection(2, Arrow::Down, &s, 3), 3);
        assert_eq!(move_selection(5, Arrow::Down, &s, 3), 1);
        assert_eq!(move_selection(5, Arrow::Up, &s, 3), 3);
        assert_eq!(move_selection(4, Arrow::Up, &s, 3), 3);
        assert_eq!(move_selection(1, Arrow::Up, &s, 3), 5);
        assert_eq!(move_selection(3, Arrow::Up, &s, 3), 0);
        assert_eq!(move_selection(0, Arrow::Down, &[], 3), 0);
    }

    fn e(title: &str, subtitle: &str) -> Entry {
        Entry { title: title.into(), subtitle: subtitle.into(), group: "G", icon: "box", target: Target::Page(Panel::Overview) }
    }

    #[test]
    fn scores_like_command_palette_logic() {
        assert_eq!(score("pods", "", "pods"), 1000);
        assert_eq!(score("Pods", "", " PO "), 500);
        assert_eq!(score("my-pods", "", "pods"), 197);
        assert_eq!(score("api", "Pod · default", "default"), 74);
        assert_eq!(score("api", "Pod", "zzz"), -1);
        assert_eq!(score("api", "Pod", ""), 0);
    }

    #[test]
    fn filter_ranks_and_caps() {
        let entries = vec![e("web-api", "Deployment"), e("api", "Pod"), e("apiserver", "Pod"), e("other", "api gateway")];
        assert_eq!(filter_entries(&entries, "api", 80), [1, 2, 0, 3]);
        assert_eq!(filter_entries(&entries, "api", 2), [1, 2]);
        assert_eq!(filter_entries(&entries, "", 3), [0, 1, 2]);
        assert!(filter_entries(&entries, "nope", 80).is_empty());
    }

    #[test]
    fn wrap_index_wraps() {
        assert_eq!(wrap_index(-1, 4), 3);
        assert_eq!(wrap_index(4, 4), 0);
        assert_eq!(wrap_index(2, 4), 2);
        assert_eq!(wrap_index(5, 0), 0);
    }
}
