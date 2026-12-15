use crate::settings::DbMode;
use crate::{clonedb, compose, docker, git, hosts, imagedb, out, settings};
use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;

#[derive(Serialize)]
struct Row {
    path: String,
    config: String,
    primary: bool,
    project: String,
    db_mode: String,
    db_container: String,
    db_running: bool,
    db_port: String,
    deps_mounted: usize,
}

fn db_container(root: &Path, mode: DbMode, s: &settings::Settings, primary: bool) -> String {
    match mode {
        DbMode::Image if !primary => imagedb::container(root),
        DbMode::Clone if !primary => clonedb::worktree_container(root),
        DbMode::Image => crate::ddev::primary_container(root, "db"),
        DbMode::Off => String::new(),
        _ => s.text("WTO_SHARED_DB_CONTAINER"),
    }
}

fn row(c: &Path, primary: bool) -> Row {
    let s = settings::load(c).ok().flatten();
    let mode = s.as_ref().map_or(DbMode::Off, |s| s.mode);
    let container = s
        .as_ref()
        .map_or_default(|s| db_container(c, mode, s, primary));
    let running = !container.is_empty() && docker::running(&container);
    let port = if running && mode == DbMode::Image {
        imagedb::host_port(&container).unwrap_or_default()
    } else {
        String::new()
    };
    let deps = crate::fsx::read_opt(&compose::deps_path(c)).map_or(0, |t| {
        t.lines().filter(|l| l.contains(":/var/www/html/")).count()
    });
    Row {
        path: c.display().to_string(),
        config: s
            .as_ref()
            .map_or_default(|s| s.source.display().to_string()),
        primary,
        project: hosts::project_name(c),
        db_mode: mode.as_str().into(),
        db_container: container,
        db_running: running,
        db_port: port,
        deps_mounted: deps,
    }
}

fn shown_path(path: &Path, cwd: &Path) -> String {
    if path == cwd {
        return ".".into();
    }
    if let Ok(rel) = path.strip_prefix(cwd) {
        return rel.display().to_string();
    }
    match cwd.parent().map(|p| path.strip_prefix(p)) {
        Some(Ok(rel)) => Path::new("..").join(rel).display().to_string(),
        _ => path.display().to_string(),
    }
}

pub fn run(dir: &Path, json: bool) -> Result<()> {
    let cwd = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .unwrap_or_default();
    let primary = git::primary_root(dir).context("not inside a git checkout")?;
    let rows: Vec<Row> = git::all_checkouts(&primary)
        .iter()
        .filter(|c| c.is_dir())
        .map(|c| row(c, *c == primary))
        .collect();
    if json {
        out::say(&serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    for r in rows {
        let db = if r.db_container.is_empty() {
            r.db_mode.clone()
        } else {
            let state = if r.db_running { "up" } else { "down" };
            let port = if r.db_port.is_empty() {
                String::new()
            } else {
                format!(" 127.0.0.1:{}", r.db_port)
            };
            format!("{} {} {state}{port}", r.db_mode, r.db_container)
        };
        out::say(&format!(
            "{:<40} deps={} db={db}  {}",
            r.project,
            r.deps_mounted,
            shown_path(Path::new(&r.path), &cwd)
        ));
    }
    Ok(())
}
