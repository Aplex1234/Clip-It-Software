//! Bundled changelog / release notes loader (`release-notes/vX.Y.Z.md`).

use std::fs;

use super::updater::parse_version;
use super::version;

#[derive(Debug, Clone)]
pub struct ReleaseEntry {
    pub version: String,
    pub lines: Vec<String>,
}

fn parse_note_lines(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("## What's new")
            || trimmed.eq_ignore_ascii_case("# What's new")
        {
            continue;
        }
        // Strip leading markdown bullet or heading markers for clean UI rendering
        if let Some(bullet) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            out.push(bullet.replace("**", "").trim().to_string());
        } else if let Some(heading) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
        {
            out.push(format!("#{}", heading.replace("**", "").trim()));
        } else {
            out.push(trimmed.replace("**", ""));
        }
    }
    out
}

/// The private bundle carries the notes from this exact contribution.
pub fn preview_notes() -> Vec<ReleaseEntry> {
    let raw = fs::read_to_string(version::resource("PREVIEW.md")).unwrap_or_default();
    let mut lines = parse_note_lines(raw.trim_start_matches('\u{feff}'));
    let title = if lines.first().is_some_and(|line| line.starts_with('#')) {
        lines.remove(0).trim_start_matches('#').to_string()
    } else {
        "Clip it! Preview".to_string()
    };
    if lines.is_empty() {
        lines.push("This is the original test build. Open a contribution from the blue shortcut to see its changes.".into());
    }
    vec![ReleaseEntry {
        version: title,
        lines,
    }]
}

/// The privacy policy, built into the app so it can always be read.
pub fn privacy_policy() -> Vec<String> {
    let text = include_str!("../../PRIVACY.md");
    parse_note_lines(text.split_once('\n').map_or(text, |(_title, rest)| rest))
}

/// Load all bundled `release-notes/v*.md` files sorted newest version first.
pub fn all_releases() -> Vec<ReleaseEntry> {
    let dir = version::resource("release-notes");
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for item in rd.flatten() {
        let path = item.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".md") else {
            continue;
        };
        if !stem.starts_with('v') && !stem.starts_with('V') {
            continue;
        }
        let ver = stem.trim_start_matches(['v', 'V']).to_string();
        if let Ok(raw) = fs::read_to_string(&path) {
            let lines = parse_note_lines(&raw);
            if !lines.is_empty() {
                entries.push(ReleaseEntry {
                    version: ver,
                    lines,
                });
            }
        }
    }
    entries.sort_by(|a, b| parse_version(&b.version).cmp(&parse_version(&a.version)));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_privacy_policy_is_built_in_and_readable() {
        let lines = privacy_policy();
        assert!(lines[0].starts_with("Last updated: "));
        assert!(lines.iter().filter(|l| l.starts_with('#')).count() >= 5);
        assert!(lines
            .iter()
            .all(|l| !l.contains("**") && !l.starts_with("# ")));
    }
}
