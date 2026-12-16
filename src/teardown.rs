use crate::{cleanup, clonedb, docker, git, hosts, imagedb, out, proc};
use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

const MAX_CONTAINERS: usize = 64;
const DDEV_STOP: Duration = Duration::from_secs(300);
const MAX_SHOWN: usize = 10;

pub fn generated(rel: &str) -> bool {
    let Some(name) = rel.strip_prefix(".ddev/") else {
        return false;
    };
    name == "config.local.yaml"
        || name.starts_with("docker-compose.zz-worktree")
        || name.starts_with("config.worktree-optimizer")
}

fn written_files(root: &Path) -> BTreeSet<String> {
    let Ok(Some(s)) = crate::settings::load(root) else {
        return BTreeSet::new();
    };
    let env = s.text("WTO_DB_ENV_FILE");
    let env = if env.is_empty() {
        ".env".to_string()
    } else {
        env
    };
    let mut files: BTreeSet<String> = s.list("WTO_COPY_FROM_PRIMARY").into_iter().collect();
    files.insert(env);
    files.extend(
        crate::services::of(&s)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|svc| svc.env_file),
    );
    files
}

fn own_work(root: &Path, primary: &Path) -> Result<Vec<String>> {
    let written = written_files(root);
    let res = proc::Cmd::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .run()?;
    if !res.ok() {
        bail!("git status failed: {}", res.err_text());
    }
    Ok(res
        .text()
        .lines()
        .filter_map(|l| {
            let rel = l.get(3..)?.trim_matches('"');
            let untracked = l.starts_with("??");
            let ours = untracked
                && (generated(rel) || written.contains(rel) || primary.join(rel).exists());
            (!ours).then(|| l.to_string())
        })
        .collect())
}

pub fn containers(root: &Path) -> Vec<String> {
    let label = format!("label=lazy-tree.worktree={}", root.display());
    let mut names: BTreeSet<String> =
        docker::text(&["ps", "-a", "--filter", &label, "--format", "{{.Names}}"])
            .lines()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .take(MAX_CONTAINERS)
            .map(str::to_string)
            .collect();
    for name in [imagedb::container(root), clonedb::worktree_container(root)] {
        if docker::exists(&name) {
            names.insert(name);
        }
    }
    names.into_iter().collect()
}

fn ddev_project(root: &Path) -> Option<String> {
    if !root.join(".ddev").is_dir() || !proc::on_path("ddev") {
        return None;
    }
    let name = hosts::project_name(root);
    (!name.is_empty()).then_some(name)
}

fn checkout(dir: &Path) -> Result<std::path::PathBuf> {
    git::toplevel(dir).with_context(|| format!("not inside a git checkout: {}", dir.display()))
}

pub fn down(dir: &Path) -> Result<usize> {
    let root = checkout(dir)?;
    let mut stopped = 0;
    for name in containers(&root) {
        if docker::running(&name) && docker::ok(&["stop", &name]) {
            out::log(&format!("stopped {name}"));
            stopped += 1;
        }
    }
    if let Some(project) = ddev_project(&root) {
        let done = proc::Cmd::new("ddev")
            .args(["stop", &project])
            .timeout(DDEV_STOP)
            .ok();
        if done {
            out::log(&format!("stopped DDEV project {project}"));
            stopped += 1;
        }
    }
    out::log(&format!(
        "{} is down; lazy-tree up or ddev start brings it back with its data",
        root.display()
    ));
    Ok(stopped)
}

pub fn rm(dir: &Path, worktree: bool) -> Result<()> {
    let root = checkout(dir)?;
    if !git::is_linked_worktree(&root) {
        bail!(
            "{} is the primary checkout; lazy-tree rm only removes linked worktrees",
            root.display()
        );
    }
    let primary = git::primary_root(&root).context("cannot find the primary checkout")?;
    if worktree {
        let work = own_work(&root, &primary)?;
        if !work.is_empty() {
            let shown: Vec<&str> = work.iter().take(MAX_SHOWN).map(String::as_str).collect();
            bail!(
                "{} has changes of its own, so nothing was removed (commit, stash or delete them, then run it again):\n{}",
                root.display(),
                shown.join("\n")
            );
        }
    }
    for name in containers(&root) {
        if docker::ok(&["rm", "-f", "-v", &name]) {
            out::log(&format!("removed {name}"));
        }
    }
    if let Some(project) = ddev_project(&root) {
        let n = cleanup::project_remove(&project);
        out::log(&format!(
            "removed DDEV project {project} ({n} containers and volumes)"
        ));
    }
    if !worktree {
        out::log("the checkout itself is kept; --worktree also runs git worktree remove");
        return Ok(());
    }
    let res = proc::Cmd::new("git")
        .arg("-C")
        .arg(&primary)
        .args(["worktree", "remove", "--force"])
        .arg(&root)
        .run()?;
    if !res.ok() {
        bail!("git worktree remove failed: {}", res.err_text());
    }
    out::log(&format!("removed the worktree {}", root.display()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lazy_tree_files_under_ddev_count_as_generated() {
        assert!(generated(".ddev/docker-compose.zz-worktree-ports.yaml"));
        assert!(generated(".ddev/config.worktree-optimizer.local.yaml"));
        assert!(generated(".ddev/config.local.yaml"));
        assert!(!generated(".ddev/config.yaml"));
        assert!(!generated("src/new.rs"));
        assert!(!generated("docker-compose.zz-worktree.yaml"));
    }
}
