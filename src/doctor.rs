use crate::{docker, fsx, out};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Report {
    pub os: &'static str,
    pub arch: &'static str,
    pub home: String,
    pub host_clone: bool,
    pub docker: Option<Docker>,
    pub db_backend: &'static str,
    pub problems: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Docker {
    pub context: String,
    pub name: String,
    pub storage_driver: String,
    pub cpus: u64,
    pub memory_gb: f64,
}

pub fn run() -> Report {
    let docker = info();
    let db_backend = match &docker {
        Some(d) if d.storage_driver.contains("overlay") || d.storage_driver.contains("btrfs") => {
            "image"
        }
        Some(_) => "primary-ddev",
        None => "none",
    };
    Report {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        home: fsx::home().display().to_string(),
        host_clone: fsx::probe_clone(&std::env::temp_dir()).unwrap_or(false),
        docker,
        db_backend,
        problems: duplicate_routes(),
    }
}

fn duplicate_routes() -> Vec<String> {
    crate::ddev::projects()
        .into_iter()
        .flat_map(|(name, root)| crate::ddev::foreign_routes(std::path::Path::new(&root), &name))
        .map(|f| {
            format!(
                "{} holds another project's routes, so every ddev start waits about a minute for the router; delete it",
                f.display()
            )
        })
        .collect()
}

fn info() -> Option<Docker> {
    let text = docker::cmd()
        .args(["info", "--format", "{{json .}}"])
        .text()
        .ok()?;
    let info: serde_json::Value = serde_json::from_str(&text).ok()?;
    let context = docker::text(&["context", "show"]);
    let field = |k: &str| {
        info.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let mem = info
        .get("MemTotal")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    Some(Docker {
        context,
        name: field("OperatingSystem"),
        storage_driver: field("Driver"),
        cpus: info
            .get("NCPU")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        memory_gb: f64::from(u32::try_from(mem / 1_000_000).unwrap_or(u32::MAX)) / 1000.0,
    })
}

pub fn print(report: &Report) {
    out::say(&format!("platform      {} {}", report.os, report.arch));
    out::say(&format!("home          {}", report.home));
    let clone = if report.host_clone {
        "copy-on-write"
    } else {
        "full copy (no clonefile/reflink)"
    };
    out::say(&format!("host clone    {clone}"));
    match &report.docker {
        Some(d) => {
            out::say(&format!("docker        {} ({})", d.name, d.context));
            out::say(&format!("storage       {}", d.storage_driver));
            out::say(&format!(
                "resources     {} cpus, {:.1} GB",
                d.cpus, d.memory_gb
            ));
        }
        None => out::say("docker        not reachable"),
    }
    out::say(&format!(
        "db mode       {} (best per-worktree database on this machine)",
        report.db_backend
    ));
    for p in &report.problems {
        out::say(&format!("problem       {p}"));
    }
}
