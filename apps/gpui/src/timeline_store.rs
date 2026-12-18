//! The change timeline's files on disk. One folder per cluster under the app
//! data folder, named by a hash of the context so no cluster name lands in a
//! path:
//!
//! * `YYYY-MM-DD.jsonl`: one [`Entry`] per line, appended as changes are seen.
//! * `coverage.json`: the spans of time Rigel was recording, kept by a
//!   once-a-minute heartbeat, so gaps while it was closed are known.
//! * `state.json`: a hash of every recorded object as last seen, so changes
//!   made while Rigel was closed are caught at the next launch.
//!
//! Entries hold whole cleaned objects, not diffs: diffs are worked out when
//! shown, and any recorded version can be restored.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// A heartbeat later than this after the last one starts a new coverage span.
pub const GAP_MS: i64 = 3 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Op {
    Created,
    Changed,
    Deleted,
    /// Seen at launch: the object differs from what Rigel last saw.
    ChangedWhileClosed,
    CreatedWhileClosed,
    DeletedWhileClosed,
    /// A Warning event, kept past the hour the API server holds it.
    Warning,
}

impl Op {
    pub fn is_change(self) -> bool {
        !matches!(self, Op::Warning)
    }

    pub fn is_delete(self) -> bool {
        matches!(self, Op::Deleted | Op::DeletedWhileClosed)
    }

    pub fn while_closed(self) -> bool {
        matches!(self, Op::ChangedWhileClosed | Op::CreatedWhileClosed | Op::DeletedWhileClosed)
    }
}

/// One line of a day file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Unix milliseconds.
    pub t: i64,
    pub op: Op,
    /// The kind's short name ("deployments", "configmaps", ...).
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ns: String,
    pub name: String,
    pub summary: String,
    /// Who made the change: "Rigel", or a field manager ("helm", "kubectl").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// For a change Rigel made, the action's title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// The cleaned object after the change; for a deletion, as last seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obj: Option<Value>,
    /// The cleaned object before the change, kept only when the store has no
    /// earlier version of it, so the first recorded change still has a diff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<Value>,
    /// A Warning event's uid, to keep each event once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
}

/// An entry without its objects, with where to read it back from.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub t: i64,
    pub op: Op,
    pub kind: String,
    pub ns: String,
    pub name: String,
    pub summary: String,
    pub by: Option<String>,
    pub action: Option<String>,
    pub uid: Option<String>,
    /// Whether the entry holds an object that can be restored or diffed.
    pub has_obj: bool,
    pub day: String,
    pub offset: u64,
}

impl Row {
    fn of(e: &Entry, day: &str, offset: u64) -> Row {
        Row {
            t: e.t,
            op: e.op,
            kind: e.kind.clone(),
            ns: e.ns.clone(),
            name: e.name.clone(),
            summary: e.summary.clone(),
            by: e.by.clone(),
            action: e.action.clone(),
            uid: e.uid.clone(),
            has_obj: e.obj.is_some(),
            day: day.to_string(),
            offset,
        }
    }
}

/// The folder for one cluster's history.
pub fn cluster_dir(root: &Path, context: &str) -> PathBuf {
    root.join(context_hash(context))
}

pub fn context_hash(context: &str) -> String {
    let h = Sha256::digest(context.as_bytes());
    h.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The default root: `<app data>/timeline`.
pub fn default_root() -> Option<PathBuf> {
    crate::prefs::data_file("timeline")
}

pub fn day_of(t_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(t_ms).unwrap_or_default().format("%Y-%m-%d").to_string()
}

pub struct ClusterStore {
    dir: PathBuf,
}

impl ClusterStore {
    pub fn new(dir: PathBuf) -> Self {
        ClusterStore { dir }
    }

    #[cfg(test)]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Append one entry to its day's file and return its index row.
    pub fn append(&self, e: &Entry) -> std::io::Result<Row> {
        fs::create_dir_all(&self.dir)?;
        let day = day_of(e.t);
        let mut f = OpenOptions::new().create(true).append(true).open(self.dir.join(format!("{day}.jsonl")))?;
        let offset = f.seek(SeekFrom::End(0))?;
        let mut line = serde_json::to_string(e).map_err(std::io::Error::other)?;
        line.push('\n');
        f.write_all(line.as_bytes())?;
        Ok(Row::of(e, &day, offset))
    }

    fn day_files(&self) -> Vec<(String, PathBuf)> {
        let mut out: Vec<(String, PathBuf)> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|d| {
                let p = d.path();
                let name = p.file_name()?.to_str()?.to_string();
                let day = name.strip_suffix(".jsonl")?.to_string();
                Some((day, p))
            })
            .collect();
        out.sort();
        out
    }

    /// Every entry's row, oldest first. Lines that don't parse (a write cut off
    /// by a crash) are skipped.
    pub fn load_index(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (day, path) in self.day_files() {
            let Ok(f) = File::open(&path) else { continue };
            let mut r = BufReader::new(f);
            let mut offset = 0u64;
            let mut line = String::new();
            loop {
                line.clear();
                match r.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(e) = serde_json::from_str::<Entry>(line.trim_end()) {
                            rows.push(Row::of(&e, &day, offset));
                        }
                        offset += n as u64;
                    }
                }
            }
        }
        rows.sort_by_key(|r| r.t);
        rows
    }

    /// Read one entry back, objects included.
    pub fn read(&self, row: &Row) -> Option<Entry> {
        let mut f = File::open(self.dir.join(format!("{}.jsonl", row.day))).ok()?;
        f.seek(SeekFrom::Start(row.offset)).ok()?;
        let mut line = String::new();
        BufReader::new(&mut f).read_line(&mut line).ok()?;
        serde_json::from_str(line.trim_end()).ok()
    }

    /// Delete day files older than `days`. Returns whether any went.
    pub fn prune(&self, days: u32, now_ms: i64) -> bool {
        let cutoff = day_of(now_ms - days as i64 * 86_400_000);
        let mut any = false;
        for (day, path) in self.day_files() {
            if day < cutoff && fs::remove_file(path).is_ok() {
                any = true;
            }
        }
        let cov: Vec<(i64, i64)> = self.coverage().into_iter().filter(|(_, end)| day_of(*end) >= cutoff).collect();
        self.save_coverage(&cov);
        any
    }

    pub fn coverage(&self) -> Vec<(i64, i64)> {
        fs::read_to_string(self.dir.join("coverage.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    fn save_coverage(&self, spans: &[(i64, i64)]) {
        if fs::create_dir_all(&self.dir).is_ok() {
            if let Ok(j) = serde_json::to_string(spans) {
                let _ = fs::write(self.dir.join("coverage.json"), j);
            }
        }
    }

    /// Record that Rigel is watching now: extend the last span, or start a new
    /// one after a gap.
    pub fn beat(&self, now_ms: i64) -> Vec<(i64, i64)> {
        let mut spans = self.coverage();
        match spans.last_mut() {
            Some((_, end)) if now_ms - *end <= GAP_MS && now_ms >= *end => *end = now_ms,
            _ => spans.push((now_ms, now_ms)),
        }
        self.save_coverage(&spans);
        spans
    }

    /// Object hashes as last seen, by [`state_key`].
    pub fn load_state(&self) -> Option<BTreeMap<String, String>> {
        fs::read_to_string(self.dir.join("state.json")).ok().and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn save_state(&self, state: &BTreeMap<String, String>) {
        if fs::create_dir_all(&self.dir).is_ok() {
            if let Ok(j) = serde_json::to_string(state) {
                let tmp = self.dir.join("state.json.tmp");
                if fs::write(&tmp, j).is_ok() {
                    let _ = fs::rename(tmp, self.dir.join("state.json"));
                }
            }
        }
    }

    /// Delete this cluster's whole history.
    pub fn clear(&self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

pub fn state_key(kind: &str, ns: &str, name: &str) -> String {
    format!("{kind}/{ns}/{name}")
}

pub fn parse_state_key(k: &str) -> Option<(&str, &str, &str)> {
    let mut it = k.splitn(3, '/');
    Some((it.next()?, it.next()?, it.next()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("rigel-tl-{}", rand::random::<u64>()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn entry(t: i64, name: &str) -> Entry {
        Entry {
            t,
            op: Op::Changed,
            kind: "configmaps".into(),
            ns: "default".into(),
            name: name.into(),
            summary: "key a changed".into(),
            by: Some("kubectl".into()),
            action: None,
            obj: Some(json!({"data": {"a": "2"}})),
            prev: None,
            uid: None,
        }
    }

    #[test]
    fn append_index_and_read_back() {
        let s = ClusterStore::new(tmp().join("c"));
        let day = 1_766_000_000_000;
        let r1 = s.append(&entry(day, "one")).unwrap();
        let r2 = s.append(&entry(day + 1000, "two")).unwrap();
        s.append(&entry(day + 86_400_000, "three")).unwrap();
        let idx = s.load_index();
        assert_eq!(idx.len(), 3);
        assert_eq!(idx[0], r1);
        assert_eq!(idx[1], r2);
        assert_eq!(s.read(&idx[1]).unwrap().name, "two");
        assert_eq!(s.read(&idx[2]).unwrap().obj, Some(json!({"data": {"a": "2"}})));
    }

    #[test]
    fn torn_lines_are_skipped() {
        let s = ClusterStore::new(tmp().join("c"));
        let t = 1_766_000_000_000;
        s.append(&entry(t, "one")).unwrap();
        let mut f = OpenOptions::new().append(true).open(s.dir().join(format!("{}.jsonl", day_of(t)))).unwrap();
        f.write_all(b"{\"t\":1,\"op\":\"chan").unwrap();
        drop(f);
        assert_eq!(s.load_index().len(), 1);
    }

    #[test]
    fn prune_drops_old_days() {
        let s = ClusterStore::new(tmp().join("c"));
        let now = 1_766_000_000_000;
        s.append(&entry(now - 10 * 86_400_000, "old")).unwrap();
        s.append(&entry(now, "new")).unwrap();
        assert!(s.prune(7, now));
        let idx = s.load_index();
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].name, "new");
    }

    #[test]
    fn heartbeat_spans() {
        let s = ClusterStore::new(tmp().join("c"));
        let t = 1_766_000_000_000;
        s.beat(t);
        s.beat(t + 60_000);
        assert_eq!(s.coverage(), vec![(t, t + 60_000)]);
        s.beat(t + 60_000 + GAP_MS + 1);
        assert_eq!(s.coverage().len(), 2);
    }

    #[test]
    fn context_dir_hides_the_name() {
        let d = cluster_dir(Path::new("/x"), "prod-cluster");
        assert!(!d.to_string_lossy().contains("prod"));
        assert_eq!(d, cluster_dir(Path::new("/x"), "prod-cluster"));
        assert_eq!(parse_state_key(&state_key("configmaps", "", "a/b")), Some(("configmaps", "", "a/b")));
    }
}
