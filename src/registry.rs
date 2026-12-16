use crate::{fsx, git};
use std::path::{Path, PathBuf};

pub const DOMAINS: &str = "wto-worktree-domains";
pub const REDIS: &str = "wto-worktree-redis";
pub const RABBIT: &str = "wto-worktree-rabbitmq";
pub const SEARCH: &str = "wto-worktree-search";
pub const PROJECTS: &str = "wto-worktree-projects";
pub const CLONE_LOCK: &str = "wto-db-clone";
const UPDATE_WAIT_SECS: u64 = 5;
pub const SEED_META: &str = "wto-db-seed";

pub fn path(root: &Path, name: &str) -> Option<PathBuf> {
    git::common_dir(root).map(|c| c.join(name))
}

pub fn rows(file: &Path) -> Vec<Vec<String>> {
    fsx::read_opt(file).map_or_default(|t| {
        t.lines()
            .map(|l| l.split('\t').map(String::from).collect())
            .collect()
    })
}

pub fn field(row: &[String], i: usize) -> String {
    row.get(i).cloned().unwrap_or_default()
}

pub fn write_rows(file: &Path, rows: &[Vec<String>]) {
    let mut out = String::new();
    for r in rows {
        out.push_str(&r.join("\t"));
        out.push('\n');
    }
    let _ = std::fs::write(file, out);
}

pub fn append(file: &Path, fields: &[&str]) {
    let mut text = fsx::read_opt(file).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&fields.join("\t"));
    text.push('\n');
    let _ = std::fs::write(file, text);
}

pub fn replace(file: &Path, key: &str, value: &str) {
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _held = crate::lock::lock_entry(file, UPDATE_WAIT_SECS);
    drop_where(file, 0, key);
    append(file, &[key, value]);
}

pub fn forget(file: &Path, key: &str) {
    let _held = crate::lock::lock_entry(file, UPDATE_WAIT_SECS);
    drop_where(file, 0, key);
}

pub fn drop_where(file: &Path, col: usize, value: &str) {
    if !file.is_file() {
        return;
    }
    let kept: Vec<Vec<String>> = rows(file)
        .into_iter()
        .filter(|r| r.get(col).map(String::as_str) != Some(value))
        .collect();
    write_rows(file, &kept);
}

pub fn first_where(file: &Path, col: usize, value: &str) -> Option<Vec<String>> {
    rows(file)
        .into_iter()
        .find(|r| r.get(col).map(String::as_str) == Some(value))
}

pub fn lines(file: &Path) -> Vec<String> {
    fsx::read_opt(file).map_or_default(|t| t.lines().map(String::from).collect())
}

pub fn add_line(file: &Path, line: &str) {
    if lines(file).iter().any(|l| l == line) {
        return;
    }
    append(file, &[line]);
}

pub fn remove_line(file: &Path, line: &str) {
    if !file.is_file() {
        return;
    }
    let kept: Vec<Vec<String>> = lines(file)
        .into_iter()
        .filter(|l| l != line)
        .map(|l| vec![l])
        .collect();
    write_rows(file, &kept);
}

pub fn live_linked(_root: &Path, p: &str, live: &[PathBuf]) -> bool {
    let path = Path::new(p);
    path.is_dir() && git::is_linked_worktree(path) && live.iter().any(|l| l == path)
}
