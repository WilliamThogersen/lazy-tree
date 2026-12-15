use crate::proc::Cmd;
use anyhow::Result;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn git(dir: &Path) -> Cmd {
    Cmd::new("git").arg("-C").arg(dir)
}

type RevParseKey = (PathBuf, &'static str);

thread_local! {
    static REV_PARSE: RefCell<HashMap<RevParseKey, Option<String>>> = RefCell::new(HashMap::new());
}

const BATCH: [&str; 4] = [
    "--show-toplevel",
    "--git-dir",
    "--git-common-dir",
    "--absolute-git-dir",
];

fn prime(dir: &Path) -> bool {
    let Ok(out) = git(dir).arg("rev-parse").args(BATCH).run() else {
        return false;
    };
    let text = out.text();
    let lines: Vec<&str> = text.lines().collect();
    if !out.ok() || lines.len() != BATCH.len() {
        return false;
    }
    REV_PARSE.with(|m| {
        let mut m = m.borrow_mut();
        for (flag, line) in BATCH.iter().zip(lines) {
            m.insert((dir.to_path_buf(), *flag), Some(line.to_string()));
        }
    });
    true
}

fn rev_parse(dir: &Path, flag: &'static str) -> Option<String> {
    let key = (dir.to_path_buf(), flag);
    let cached = || REV_PARSE.with(|m| m.borrow().get(&key).cloned());
    if let Some(hit) = cached() {
        return hit;
    }
    if BATCH.contains(&flag)
        && prime(dir)
        && let Some(hit) = cached()
    {
        return hit;
    }
    let value = git(dir)
        .args(["rev-parse", flag])
        .text()
        .ok()
        .filter(|s| !s.is_empty());
    REV_PARSE.with(|m| m.borrow_mut().insert(key, value.clone()));
    value
}

pub fn toplevel(dir: &Path) -> Option<PathBuf> {
    rev_parse(dir, "--show-toplevel").map(PathBuf::from)
}

pub fn absolute_git_dir(dir: &Path) -> Option<PathBuf> {
    rev_parse(dir, "--absolute-git-dir").map(PathBuf::from)
}

pub fn common_dir(dir: &Path) -> Option<PathBuf> {
    let raw = rev_parse(dir, "--git-common-dir")?;
    let path = PathBuf::from(raw);
    let joined = if path.is_absolute() {
        path
    } else {
        dir.join(path)
    };
    std::fs::canonicalize(&joined).ok().or(Some(joined))
}

pub fn is_linked_worktree(dir: &Path) -> bool {
    let (Some(g), Some(c)) = (
        rev_parse(dir, "--git-dir"),
        rev_parse(dir, "--git-common-dir"),
    ) else {
        return false;
    };
    if g == c {
        return false;
    }
    rev_parse(dir, "--show-superproject-working-tree").is_none()
}

pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_string()
}

pub fn worktree_slug(dir: &Path) -> Option<String> {
    let g = rev_parse(dir, "--git-dir")?;
    let base = Path::new(&g).file_name()?.to_string_lossy().into_owned();
    Some(slugify(&base))
}

pub fn primary_root(dir: &Path) -> Option<PathBuf> {
    common_dir(dir)?.parent().map(Path::to_path_buf)
}

pub fn all_checkouts(dir: &Path) -> Vec<PathBuf> {
    git(dir)
        .args(["worktree", "list", "--porcelain"])
        .text()
        .map_or_default(|t| {
            t.lines()
                .filter_map(|l| l.strip_prefix("worktree "))
                .map(PathBuf::from)
                .collect()
        })
}

pub fn worktree_list_checked(dir: &Path) -> Result<Vec<PathBuf>> {
    let text = git(dir).args(["worktree", "list", "--porcelain"]).text()?;
    Ok(text
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .map(PathBuf::from)
        .collect())
}

pub fn ls_files(dir: &Path, rel: &str) -> Vec<String> {
    git(dir)
        .args(["ls-files", rel])
        .text()
        .map_or_default(|t| t.lines().map(String::from).collect())
}

pub fn is_tracked(dir: &Path, rel: &str) -> bool {
    git(dir).args(["ls-files", "--error-unmatch", rel]).ok()
}

pub fn skip_worktree(dir: &Path, rel: &str, on: bool) -> bool {
    let flag = if on {
        "--skip-worktree"
    } else {
        "--no-skip-worktree"
    };
    git(dir).args(["update-index", flag, rel]).ok()
}

pub fn show_head(dir: &Path, rel: &str) -> Option<String> {
    let out = git(dir).arg("show").arg(format!("HEAD:{rel}")).run().ok()?;
    out.ok()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn inside_work_tree(dir: &Path) -> bool {
    git(dir).args(["rev-parse", "--is-inside-work-tree"]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_is_lowercase_and_dashed() {
        assert_eq!(slugify("Feature_X/1"), "feature-x-1");
        assert_eq!(slugify("--a--b--"), "a-b");
    }
}
