//! The in-app differ: a unified line diff of two texts, shown with
//! `ui::diff_view`. Compare diffs two objects with it, and the change
//! timeline diffs neighbouring versions of one.
//!
//! Objects go through `clean::clean` and the app's YAML printer first
//! (`object_yaml`), so both sides share one key order and one format and the
//! diff shows only what someone changed.

use serde_json::Value;
use similar::{ChangeTag, TextDiff};

/// How many unchanged lines to keep around each change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    /// Changes only, with this many lines of context (3 is git's default).
    Lines(usize),
    /// Every line of both sides, as one hunk.
    Full,
}

/// A unified diff: `text` holds `@@` hunk headers and lines prefixed with
/// ' ', '+' or '-' (no `---`/`+++` file headers), the form `ui::diff_view`
/// colours. Empty when the two sides are the same.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Diff {
    pub text: String,
    pub added: usize,
    pub removed: usize,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.added == 0 && self.removed == 0
    }
}

/// Line diff from `old` to `new`.
pub fn diff(old: &str, new: &str, context: Context) -> Diff {
    let td = TextDiff::from_lines(old, new);
    let radius = match context {
        Context::Lines(n) => n,
        Context::Full => old.lines().count().max(new.lines().count()),
    };
    let mut out = Diff::default();
    for group in td.grouped_ops(radius) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else { continue };
        let (o, n) = (first.old_range().start..last.old_range().end, first.new_range().start..last.new_range().end);
        out.text.push_str(&format!("@@ -{} +{} @@\n", span(o.start, o.len()), span(n.start, n.len())));
        for op in &group {
            for change in td.iter_changes(op) {
                let sign = match change.tag() {
                    ChangeTag::Equal => ' ',
                    ChangeTag::Insert => {
                        out.added += 1;
                        '+'
                    }
                    ChangeTag::Delete => {
                        out.removed += 1;
                        '-'
                    }
                };
                out.text.push(sign);
                out.text.push_str(change.value().trim_end_matches(['\n', '\r']));
                out.text.push('\n');
            }
        }
    }
    out
}

/// "start,len" in 1-based unified-diff form.
fn span(start: usize, len: usize) -> String {
    if len == 0 { format!("{start},0") } else { format!("{},{len}", start + 1) }
}

/// An object as the differ sees it: cleaned (`clean::clean`), printed as YAML.
pub fn object_yaml(kind: &str, v: &Value) -> String {
    crate::ui::to_yaml(&crate::clean::clean(kind, v))
}

/// Diff two objects of `kind` after cleaning both.
pub fn objects(kind: &str, old: &Value, new: &Value, context: Context) -> Diff {
    diff(&object_yaml(kind, old), &object_yaml(kind, new), context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn same_text_is_empty() {
        let d = diff("a\nb\n", "a\nb\n", Context::Lines(3));
        assert!(d.is_empty() && d.text.is_empty());
        assert!(diff("a\n", "a\n", Context::Full).is_empty());
    }

    #[test]
    fn add_remove_change() {
        let d = diff("a\nb\nc\n", "a\nb\nc\nd\n", Context::Lines(1));
        assert_eq!((d.added, d.removed), (1, 0));
        assert_eq!(d.text, "@@ -3,1 +3,2 @@\n c\n+d\n");
        let d = diff("a\nb\nc\n", "a\nc\n", Context::Lines(0));
        assert_eq!((d.added, d.removed), (0, 1));
        assert_eq!(d.text, "@@ -2,1 +1,0 @@\n-b\n");
        let d = diff("image: web:1\nreplicas: 2\n", "image: web:2\nreplicas: 2\n", Context::Lines(3));
        assert_eq!(d.text, "@@ -1,2 +1,2 @@\n-image: web:1\n+image: web:2\n replicas: 2\n");
    }

    #[test]
    fn context_controls_hunks() {
        let old: String = (0..20).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l2\n", "x\n").replace("l17\n", "y\n");
        let short = diff(&old, &new, Context::Lines(2));
        assert_eq!(short.text.matches("@@").count(), 4, "two hunks");
        assert!(!short.text.contains(" l10\n"));
        let full = diff(&old, &new, Context::Full);
        assert_eq!(full.text.matches("@@").count(), 2, "one hunk");
        assert!(full.text.contains(" l10\n") && full.text.contains(" l0\n") && full.text.contains(" l19\n"));
        assert_eq!((full.added, full.removed), (2, 2));
    }

    #[test]
    fn objects_ignore_server_fields_and_hide_secrets() {
        let a = json!({"metadata": {"name": "web", "resourceVersion": "1"}, "spec": {"replicas": 2}, "status": {"ready": 1}});
        let b = json!({"metadata": {"name": "web", "resourceVersion": "7"}, "spec": {"replicas": 2}, "status": {"ready": 2}});
        assert!(objects("deployments", &a, &b, Context::Lines(3)).is_empty());
        let s1 = json!({"data": {"token": "YQ==", "user": "dQ=="}});
        let s2 = json!({"data": {"token": "Yg==", "user": "dQ=="}});
        let d = objects("secrets", &s1, &s2, Context::Lines(0));
        assert_eq!((d.added, d.removed), (1, 1));
        assert!(d.text.contains("token: sha256:") && !d.text.contains("YQ=="));
    }
}
