use crate::{fsx, git, out};
use std::path::Path;

pub const REL: &str = ".ddev/mutagen/mutagen.yml";
pub const EXCLUDE_BEGIN: &str = "# >>> ddev-worktree-optimizer (generated, do not edit)";
pub const EXCLUDE_END: &str = "# <<< ddev-worktree-optimizer";

const EXCLUDES: &[&str] = &[
    "/.ddev/docker-compose.deps.yaml",
    "/.ddev/docker-compose.zz-worktree.yaml",
    "/.ddev/docker-compose.zz-worktree-idle.yaml",
    "/.ddev/docker-compose.zz-worktree-ports.yaml",
    "/.ddev/config.worktree-optimizer.local.yaml",
    "/.ddev/wto-worktree-domains.sql",
    "/.ddev/wto-magento-reindex.sh",
    "/.ddev/wto-magento-deploy.php",
    "/.ddev/config.local.yaml",
    "/.ddev/.ddev-docker-compose-base.yaml",
    "/.ddev/.ddev-docker-compose-full.yaml",
    "/.ddev/.webimageBuild/",
    "/.ddev/.dbimageBuild/",
];

fn is_entry(line: &str, entry: &str) -> bool {
    let Some(rest) = line.trim_start().strip_prefix('-') else {
        return false;
    };
    let v = rest.trim();
    let v = v.strip_prefix(['"', '\'']).unwrap_or(v);
    let v = v.strip_suffix(['"', '\'']).unwrap_or(v);
    v == entry
}

fn is_key(line: &str, key: &str) -> bool {
    line.trim() == format!("{key}:")
}

fn list_indent(text: &str) -> usize {
    let mut ignore = false;
    let mut paths = false;
    for line in text.lines() {
        if is_key(line, "ignore") {
            ignore = true;
        }
        if ignore && is_key(line, "paths") {
            paths = true;
            continue;
        }
        if paths && line.trim_start().starts_with('-') {
            return line.len() - line.trim_start_matches(' ').len();
        }
    }
    8
}

fn insert_entry(text: &str, entry: &str) -> String {
    let pad = " ".repeat(list_indent(text));
    let mut out = String::new();
    let (mut ignore, mut done) = (false, false);
    for line in text.lines() {
        out.push_str(line);
        out.push('\n');
        if !done && is_key(line, "ignore") {
            ignore = true;
        }
        if ignore && !done && is_key(line, "paths") {
            out.push_str(&pad);
            out.push_str("- \"");
            out.push_str(entry);
            out.push_str("\"\n");
            done = true;
        }
    }
    out
}

pub fn ensure_ignore(root: &Path, dir: &str) {
    let file = root.join(REL);
    let Some(text) = fsx::read_opt(&file) else {
        return;
    };
    let entry = format!("/{dir}");
    if text.lines().any(|l| is_entry(l, &entry)) {
        return;
    }
    if std::fs::write(&file, insert_entry(&text, &entry)).is_err() {
        return;
    }
    out::log(&format!("mutagen: ignoring {entry} in this checkout only"));
    if git::inside_work_tree(root) && git::is_tracked(root, REL) {
        git::skip_worktree(root, REL, true);
    }
}

pub fn drop_ignore(root: &Path, dir: &str) {
    let file = root.join(REL);
    let Some(text) = fsx::read_opt(&file) else {
        return;
    };
    let entry = format!("/{dir}");
    if !text.lines().any(|l| is_entry(l, &entry)) {
        return;
    }
    let committed = git::show_head(root, REL).unwrap_or_default();
    if committed.lines().any(|l| is_entry(l, &entry)) {
        if committed == text {
            git::skip_worktree(root, REL, false);
        }
        return;
    }
    let kept: String = text
        .lines()
        .filter(|l| !is_entry(l, &entry))
        .map(|l| format!("{l}\n"))
        .collect::<Vec<_>>()
        .concat();
    if std::fs::write(&file, &kept).is_err() {
        return;
    }
    out::log(&format!(
        "mutagen: no longer ignoring {entry} in this checkout"
    ));
    if git::inside_work_tree(root)
        && git::is_tracked(root, REL)
        && git::show_head(root, REL).as_deref() == Some(kept.as_str())
    {
        git::skip_worktree(root, REL, false);
    }
}

fn block() -> String {
    let mut lines = vec![EXCLUDE_BEGIN];
    lines.extend_from_slice(EXCLUDES);
    lines.push(EXCLUDE_END);
    lines.join("\n")
}

fn without_block(text: &str) -> (String, String) {
    let (mut inside, mut outside) = (String::new(), String::new());
    let mut on = false;
    for line in text.lines() {
        if line == EXCLUDE_BEGIN {
            on = true;
        }
        let target = if on { &mut inside } else { &mut outside };
        target.push_str(line);
        target.push('\n');
        if line == EXCLUDE_END {
            on = false;
        }
    }
    (inside, outside)
}

pub fn ensure_git_exclude(root: &Path) {
    let Some(common) = git::common_dir(root) else {
        return;
    };
    let file = common.join("info").join("exclude");
    let want = block();
    let current = fsx::read_opt(&file).unwrap_or_default();
    let new = if current.lines().any(|l| l == EXCLUDE_BEGIN) {
        let (inside, outside) = without_block(&current);
        if inside.trim_end_matches('\n') == want {
            return;
        }
        format!("{outside}{want}\n")
    } else {
        if std::fs::create_dir_all(common.join("info")).is_err() {
            return;
        }
        format!("{current}{want}\n")
    };
    if std::fs::write(&file, new).is_err() {
        out::log(&format!("could not update {}", file.display()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_under_ignore_paths_with_its_indent() {
        let text = "sync:\n  defaults:\n    ignore:\n      paths:\n        - \"/.git\"\n";
        let out = insert_entry(text, "/vendor");
        assert!(out.contains("      paths:\n        - \"/vendor\"\n        - \"/.git\""));
    }

    #[test]
    fn matches_quoted_and_bare_entries() {
        assert!(is_entry("   - '/vendor' ", "/vendor"));
        assert!(is_entry("- /vendor", "/vendor"));
        assert!(!is_entry("- /vendor2", "/vendor"));
    }
}
