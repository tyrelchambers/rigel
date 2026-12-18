//! A short summary of a Kubernetes minor release's changelog, for the
//! Overview version chip: the urgent upgrade notes, how many deprecations,
//! API changes and features the release has, and the first few deprecations.
//! Read live from the upstream CHANGELOG-<minor>.md so it never goes stale.

/// What the version popover shows about a release.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    /// First sentence of each urgent upgrade note.
    pub urgent: Vec<String>,
    /// First sentence of each deprecation.
    pub deprecations: Vec<String>,
    pub api_changes: usize,
    pub features: usize,
    /// The release's headline features: what went GA first, then to beta.
    pub highlights: Vec<String>,
}

/// The upstream changelog for a minor release ("1.32"), at its .0 section.
pub fn url(minor: &str) -> String {
    let anchor = format!("v{}0", minor.replace('.', ""));
    format!("https://github.com/kubernetes/kubernetes/blob/master/CHANGELOG/CHANGELOG-{minor}.md#{anchor}")
}

fn raw_url(minor: &str) -> String {
    format!("https://raw.githubusercontent.com/kubernetes/kubernetes/master/CHANGELOG/CHANGELOG-{minor}.md")
}

/// Download and summarise the changelog (blocking; run off the UI thread).
pub fn fetch(minor: &str) -> Result<Summary, String> {
    let out = std::process::Command::new(crate::actions::find_program("curl"))
        .args(["-sSf", "--max-time", "20", "-A", "rigel", &raw_url(minor)])
        .output()
        .map_err(|e| format!("could not start curl: {e}"))?;
    if !out.status.success() {
        return Err(format!("No changelog for Kubernetes {minor} yet"));
    }
    parse(&String::from_utf8_lossy(&out.stdout), minor).ok_or_else(|| format!("No {minor}.0 release in the changelog yet"))
}

/// Summarise the `# v<minor>.0` section of a CHANGELOG-<minor>.md.
pub fn parse(md: &str, minor: &str) -> Option<Summary> {
    let head = format!("# v{minor}.0");
    let start = md.lines().position(|l| l.trim_end() == head)?;
    let section: Vec<&str> = md.lines().skip(start + 1).take_while(|l| !l.starts_with("# ")).collect();
    let mut s = Summary::default();
    let mut ranked: Vec<(u8, String)> = Vec::new();
    let mut part = "";
    for line in section {
        if let Some(h) = line.strip_prefix("## ") {
            part = if h.starts_with("Urgent Upgrade Notes") { "urgent" } else { "" };
            continue;
        }
        if let Some(h) = line.strip_prefix("### ") {
            part = match h.trim() {
                "Deprecation" => "deprecation",
                "API Change" => "api",
                "Feature" => "feature",
                _ if part == "urgent" || part.starts_with("urgent") => "urgent",
                _ => "",
            };
            continue;
        }
        let Some(item) = line.strip_prefix("- ") else { continue };
        match part {
            "urgent" => s.urgent.push(first_sentence(item)),
            "deprecation" => s.deprecations.push(first_sentence(item)),
            "api" => s.api_changes += 1,
            "feature" => {
                s.features += 1;
                let lower = item.to_ascii_lowercase();
                let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).collect();
                let rank = if words.iter().any(|w| *w == "ga" || *w == "stable") || lower.contains("generally available") {
                    0
                } else if lower.contains("beta") && ["graduat", "promot"].iter().any(|k| lower.contains(k)) {
                    1
                } else {
                    continue;
                };
                ranked.push((rank, first_sentence(item)));
            }
            _ => {}
        }
    }
    s.urgent.retain(|u| !u.is_empty());
    ranked.sort_by_key(|r| r.0);
    s.highlights = ranked.into_iter().map(|r| r.1).filter(|h| !h.is_empty()).take(4).collect();
    Some(s)
}

/// A changelog bullet's first sentence as plain text: links become their
/// text, markup and the trailing "(#PR, @author) [SIG …]" go.
fn first_sentence(item: &str) -> String {
    let mut text = String::new();
    let mut rest = item;
    while let Some(i) = rest.find('[') {
        text.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match (after.find(']'), after.find("](")) {
            (Some(j), Some(k)) if j == k => {
                text.push_str(&after[..j]);
                let tail = &after[j + 2..];
                rest = tail.find(')').map_or("", |e| &tail[e + 1..]);
            }
            _ => {
                text.push('[');
                rest = after;
            }
        }
    }
    text.push_str(rest);
    let text = text.replace("**", "").replace('`', "");
    let text = text.trim().trim_start_matches("ACTION REQUIRED:").trim_start_matches("ACTION REQUIRED").trim();
    let cut = text.find(". ").map_or(text.len(), |i| i + 1);
    let mut out = text[..cut].trim().trim_end_matches(|c: char| c == '(' || c.is_whitespace()).to_string();
    if let Some(i) = out.find(" (#") {
        out.truncate(i);
    }
    if out.chars().count() > 160 {
        out = out.chars().take(157).collect::<String>().trim_end().to_string() + "…";
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str = "# v1.32.1\n\n## Changes by Kind\n\n### Feature\n\n- patch feature\n\n# v1.32.0\n\n## Urgent Upgrade Notes\n\n### (No, really, you MUST read this before you upgrade)\n\n- **ACTION REQUIRED**: The `foo` flag was removed. Use bar instead. ([#1](https://x), [@a](https://y)) [SIG Node]\n\n## Changes by Kind\n\n### Deprecation\n\n- Deprecated the [Kubernetes thing](https://k8s.io) field. More text here.\n- Second one ([#2](https://x))\n\n### API Change\n\n- a\n- b\n\n### Feature\n\n- c, with a feature gate\n- Promoted Foo to beta.\n- Graduated Bar to GA. More.\n\n### Bug or Regression\n\n- d\n\n# v1.32.0-rc.1\n\n### Feature\n\n- e\n";

    #[test]
    fn summarises_the_dot_zero_section() {
        let s = parse(MD, "1.32").unwrap();
        assert_eq!(s.urgent, vec!["The foo flag was removed."]);
        assert_eq!(s.deprecations, vec!["Deprecated the Kubernetes thing field.", "Second one"]);
        assert_eq!((s.api_changes, s.features), (2, 3));
        assert_eq!(s.highlights, vec!["Graduated Bar to GA.", "Promoted Foo to beta."]);
    }

    #[test]
    fn missing_release_is_none() {
        assert!(parse(MD, "1.33").is_none());
    }

    #[test]
    fn changelog_url_points_at_the_release() {
        assert_eq!(url("1.32"), "https://github.com/kubernetes/kubernetes/blob/master/CHANGELOG/CHANGELOG-1.32.md#v1320");
    }
}
