use crate::proc::Cmd;
use crate::settings;
use crate::{cleanup, ddev, fsx, git, hosts, out};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

fn existing(p: &Path) -> PathBuf {
    let mut cur = p.to_path_buf();
    for _ in 0..256 {
        if cur.is_dir() || cur.parent().is_none() {
            break;
        }
        cur = cur.parent().map_or_default(Path::to_path_buf);
    }
    cur
}

pub fn used_kb(p: &Path) -> Option<u64> {
    let text = Cmd::new("df").arg("-Pk").arg(existing(p)).text().ok()?;
    text.lines().nth(1)?.split_whitespace().nth(2)?.parse().ok()
}

fn fs_type(p: &Path) -> String {
    let dir = existing(p);
    if cfg!(target_os = "macos") {
        let dev = Cmd::new("df")
            .arg("-P")
            .arg(&dir)
            .text()
            .ok()
            .and_then(|t| {
                t.lines()
                    .nth(1)
                    .and_then(|l| l.split_whitespace().next())
                    .map(String::from)
            });
        let info = dev
            .and_then(|d| Cmd::new("diskutil").args(["info", &d]).text().ok())
            .unwrap_or_default();
        return info
            .lines()
            .find_map(|l| {
                l.trim()
                    .strip_prefix("Type (Bundle):")
                    .map(|v| v.trim().to_string())
            })
            .unwrap_or_default();
    }
    Cmd::new("df")
        .arg("-PT")
        .arg(&dir)
        .text()
        .ok()
        .and_then(|t| {
            t.lines()
                .nth(1)
                .and_then(|l| l.split_whitespace().nth(1))
                .map(String::from)
        })
        .unwrap_or_default()
}

pub fn reflink_word(p: &Path) -> &'static str {
    match fsx::probe_clone(&existing(p)) {
        Ok(true) => "yes",
        Ok(false) => "no",
        Err(_) => "unknown",
    }
}

fn store_entries(store: &Path, base: &str) -> u64 {
    let dir = store.join(base);
    let mut total = 0;
    out::say("\nstore entries (seeds, never mounted)");
    if !dir.is_dir() {
        out::say("  (none)");
        return 0;
    }
    for e in fsx::entries(&dir).into_iter().filter(|e| e.is_dir()) {
        let kb = fsx::size_kb(&e);
        let rel = e
            .strip_prefix(store)
            .map_or_else(|_| e.display().to_string(), |r| r.display().to_string());
        out::say(&format!("  {:<12} {rel}", fsx::human_kb(kb)));
        total += kb;
    }
    total
}

fn checkout_sizes(primary: &Path, deps: &[String]) -> u64 {
    let mut total = 0;
    out::say("\ncheckouts (apparent size of each deps dir)");
    for c in git::all_checkouts(primary) {
        for entry in deps {
            let dir = entry.split(':').next().unwrap_or(entry);
            let p = c.join(dir);
            if fsx::is_symlink(&p) {
                out::say(&format!("  {:<12} {} -> symlink", "-", p.display()));
            } else if p.is_dir() {
                let kb = fsx::size_kb(&p);
                out::say(&format!("  {:<12} {}", fsx::human_kb(kb), p.display()));
                total += kb;
            }
        }
    }
    total
}

fn volumes(primary: &Path) {
    out::say("\nDocker volumes per project (docker system df, not du)");
    let table = if crate::docker::available() {
        cleanup::volume_sizes()
    } else {
        Vec::new()
    };
    for c in git::all_checkouts(primary) {
        let p = hosts::project_name(&c);
        out::say(&format!("  {p}"));
        for (name, size) in table
            .iter()
            .filter(|(n, _)| cleanup::volume_project(n).as_deref() == Some(p.as_str()))
        {
            out::say(&format!("    {size:<10} {name}"));
        }
    }
}

pub fn report(dir: &Path) -> Result<()> {
    let root = std::fs::canonicalize(dir)
        .with_context(|| format!("no such directory: {}", dir.display()))?;
    let primary = git::primary_root(&root)
        .with_context(|| format!("{} is not in a git repository", root.display()))?;
    let s = settings::load(&primary)?
        .with_context(|| format!("{} has not opted in (.lazy-tree.toml)", primary.display()))?;
    let store = s.store_root();
    let base = ddev::base_name(&primary);
    let probe = if cfg!(target_os = "macos") {
        "cp -c"
    } else {
        "cp --reflink=always"
    };
    out::say(&format!("project            {base}"));
    out::say(&format!("store root         {}", store.display()));
    let fs = fs_type(&store);
    out::say(&format!(
        "filesystem         {}",
        if fs.is_empty() { "unknown" } else { &fs }
    ));
    out::say(&format!(
        "clones share disk  {}  (probe: {probe})",
        reflink_word(&store)
    ));
    out::say(&format!(
        "volume in use      {}  (df -Pk)",
        fsx::human_kb(used_kb(&store).unwrap_or(0))
    ));
    out::say(
        "\nStore and checkout sizes are du-style apparent sizes that count every clone in full; real use is the change in `lazy-tree measure used`.",
    );
    let total = store_entries(&store, &base) + checkout_sizes(&primary, &s.list("WTO_DEPS"));
    out::say(&format!(
        "  {:<12} total apparent (store + checkouts)",
        fsx::human_kb(total)
    ));
    volumes(&primary);
    Ok(())
}

pub fn run(cmd: &str, path: Option<&Path>) -> Result<()> {
    let home = fsx::home();
    match cmd {
        "report" => report(path.unwrap_or(Path::new("."))),
        "used" => {
            let kb = used_kb(path.unwrap_or(&home)).context("df failed")?;
            out::say(&kb.to_string());
            Ok(())
        }
        "reflink" => {
            let word = reflink_word(path.unwrap_or(&home));
            out::say(word);
            if word == "unknown" {
                bail!(
                    "cannot create a probe directory under {}",
                    path.unwrap_or(&home).display()
                );
            }
            Ok(())
        }
        other if Path::new(other).is_dir() => report(Path::new(other)),
        other => bail!("unknown measure command: {other}"),
    }
}
