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

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let o = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.email=t@t.dk", "-c", "user.name=t"])
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    fn scratch_repo(name: &str, yml: Option<&str>) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lt-mutagen-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".ddev/mutagen")).unwrap();
        let dir = std::fs::canonicalize(&dir).unwrap();
        if let Some(text) = yml {
            std::fs::write(dir.join(REL), text).unwrap();
            git_in(&dir, &["init", "-q"]);
            git_in(&dir, &["add", "-A"]);
            git_in(&dir, &["commit", "-qm", "init"]);
        }
        dir
    }

    fn count(root: &Path, entry: &str) -> usize {
        let text = std::fs::read_to_string(root.join(REL)).unwrap_or_default();
        let quoted = format!("\"{entry}\"");
        text.lines().filter(|l| l.contains(&quoted)).count()
    }

    #[test]
    fn a_decoy_paths_key_elsewhere_is_not_mistaken_for_ignore_paths() {
        let decoy = scratch_repo(
            "decoy",
            Some(
                "some:\n  unrelated:\n    paths:\n      - \"/decoy-not-the-real-list\"\nsync:\n  defaults:\n    ignore:\n      paths:\n        - \"/.git\"\n",
            ),
        );
        ensure_ignore(&decoy, "vendor");
        assert_eq!(
            count(&decoy, "/decoy-not-the-real-list"),
            1,
            "decoy list is untouched"
        );
        let text = std::fs::read_to_string(decoy.join(REL)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let at = lines.iter().position(|l| *l == "    ignore:").unwrap();
        assert!(
            lines
                .iter()
                .skip(at)
                .take(3)
                .any(|l| l.contains("\"/vendor\"")),
            "the real ignore.paths list got the entry"
        );
        std::fs::remove_dir_all(&decoy).unwrap();
    }

    #[test]
    fn no_mutagen_yml_at_all_is_a_silent_no_op() {
        let noyml = scratch_repo("noyml", None);
        std::fs::remove_dir_all(noyml.join(".ddev/mutagen")).unwrap();
        assert!(
            std::panic::catch_unwind(|| ensure_ignore(&noyml, "vendor")).is_ok(),
            "returns success (nothing to do) when the file is absent"
        );
        assert!(!noyml.join(REL).exists(), "no file created out of nothing");
        std::fs::remove_dir_all(&noyml).unwrap();
    }

    #[test]
    fn dropping_an_ignore_never_removes_a_committed_entry() {
        let ci = scratch_repo(
            "committed",
            Some("sync:\n  defaults:\n    ignore:\n      paths:\n        - \"/node_modules\"\n"),
        );
        drop_ignore(&ci, "node_modules");
        assert_eq!(
            count(&ci, "/node_modules"),
            1,
            "committed /node_modules survives"
        );
        ensure_ignore(&ci, "vendor");
        drop_ignore(&ci, "vendor");
        assert_eq!(count(&ci, "/vendor"), 0, "plugin-added /vendor is dropped");
        ensure_ignore(&ci, "vendor");
        git_in(&ci, &["update-index", "--no-skip-worktree", REL]);
        git_in(&ci, &["add", "-A"]);
        git_in(&ci, &["commit", "-qm", "commit /vendor"]);
        git_in(&ci, &["update-index", "--skip-worktree", REL]);
        drop_ignore(&ci, "vendor");
        assert_eq!(count(&ci, "/vendor"), 1, "a now-committed entry survives");
        let flags = git_in(&ci, &["ls-files", "-v", REL]);
        assert!(
            !flags.lines().any(|l| l.starts_with('S')),
            "skip-worktree cleared once the file matches HEAD"
        );
        std::fs::remove_dir_all(&ci).unwrap();
    }
}
