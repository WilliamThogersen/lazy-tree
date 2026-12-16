use crate::{docker, fsx, git, out, settings};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TICK: Duration = Duration::from_secs(60);
const MAX_TICKS: u32 = 7 * 24 * 60;
const PRUNE_EVERY: u32 = 60;
const PRUNE_MIN_AGE_HOURS: u64 = 24;
const NET_QUIET_BYTES: u64 = 64 * 1024;
const DISK_QUIET_BYTES: u64 = 1024 * 1024;
const MAX_CONTAINERS: usize = 500;

pub struct Opts {
    pub minutes: u64,
    pub apply: bool,
    pub watch: bool,
    pub prune: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Seen {
    pub net: u64,
    pub disk: u64,
    pub since: u64,
}

pub fn parse_size(raw: &str) -> u64 {
    let t = raw.trim();
    let split = t.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let n: f64 = num.trim().parse().unwrap_or(0.0);
    let scale: f64 = match unit.trim() {
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "KiB" => 1024.0,
        "MiB" => 1_048_576.0,
        "GiB" => 1_073_741_824.0,
        _ => 1.0,
    };
    let bytes = (n * scale).round();
    if bytes.is_finite() && bytes > 0.0 {
        format!("{bytes:.0}").parse().unwrap_or(0)
    } else {
        0
    }
}

pub fn parse_pair(raw: &str) -> u64 {
    raw.split('/').map(parse_size).sum()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn state_file() -> PathBuf {
    let root = std::env::var("WTO_STORE_ROOT")
        .ok()
        .filter(|v| !v.is_empty())
        .map_or_else(settings::default_store_root, PathBuf::from);
    root.join("idle.json")
}

fn load() -> BTreeMap<String, Seen> {
    fsx::read_opt(&state_file())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save(state: &BTreeMap<String, Seen>) {
    let file = state_file();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string_pretty(state) {
        let _ = std::fs::write(file, text);
    }
}

fn running() -> Vec<(String, PathBuf)> {
    let claims = crate::imagedb::claims_file();
    docker::text(&[
        "ps",
        "--format",
        "{{.Names}}\t{{.Label \"lazy-tree.worktree\"}}\t{{.Label \"lazy-tree.spare\"}}",
    ])
    .lines()
    .take(MAX_CONTAINERS)
    .filter_map(|l| {
        let mut f = l.split('\t');
        let name = f.next()?.to_string();
        let worktree = f.next().unwrap_or_default();
        let spare = f.next().unwrap_or_default();
        if !worktree.is_empty() {
            return Some((name, PathBuf::from(worktree)));
        }
        if spare.is_empty() {
            return None;
        }
        let claim = crate::registry::first_where(&claims, 0, &name)?;
        Some((name, PathBuf::from(crate::registry::field(&claim, 1))))
    })
    .collect()
}

fn counters(names: &[String]) -> BTreeMap<String, (u64, u64)> {
    let mut args = vec![
        "stats",
        "--no-stream",
        "--format",
        "{{.Name}}\t{{.NetIO}}\t{{.BlockIO}}",
    ];
    args.extend(names.iter().map(String::as_str));
    docker::text(&args)
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            let name = f.next()?.to_string();
            let net = parse_pair(f.next()?);
            let disk = parse_pair(f.next()?);
            Some((name, (net, disk)))
        })
        .collect()
}

fn files_touched_at(worktree: &Path) -> u64 {
    let Some(gd) = git::absolute_git_dir(worktree) else {
        return 0;
    };
    ["index", "HEAD", "logs/HEAD"]
        .iter()
        .filter_map(|f| fsx::mtime(&gd.join(f)))
        .filter_map(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .max()
        .unwrap_or(0)
}

pub fn next_seen(prev: Option<&Seen>, net: u64, disk: u64, at: u64) -> Seen {
    let busy = prev.is_none_or(|p| {
        net.saturating_sub(p.net) > NET_QUIET_BYTES
            || disk.saturating_sub(p.disk) > DISK_QUIET_BYTES
    });
    Seen {
        net,
        disk,
        since: if busy {
            at
        } else {
            prev.map_or(at, |p| p.since)
        },
    }
}

fn pass(o: &Opts) -> usize {
    let list = running();
    let names: Vec<String> = list.iter().map(|(n, _)| n.clone()).collect();
    let io = counters(&names);
    let old = load();
    let mut seen_now = BTreeMap::new();
    let at = now();
    let limit = o.minutes.saturating_mul(60);
    let mut stopped = 0;
    for (name, worktree) in &list {
        let Some(&(net, disk)) = io.get(name) else {
            continue;
        };
        let mut seen = next_seen(old.get(name), net, disk, at);
        seen.since = seen.since.max(files_touched_at(worktree));
        let quiet = at.saturating_sub(seen.since);
        if quiet >= limit {
            if o.apply {
                let _ = docker::run(&["stop", name]);
                out::log(&format!(
                    "idle: stopped {name}, quiet for {} min",
                    quiet / 60
                ));
                stopped += 1;
                continue;
            }
            out::say(&format!("would stop {name}: quiet for {} min", quiet / 60));
        }
        seen_now.insert(name.clone(), seen);
    }
    save(&seen_now);
    stopped
}

pub fn run(o: &Opts) {
    if !o.watch {
        pass(o);
        if !o.apply {
            out::log(
                "idle: dry run; --apply stops them. ddev start, lazy-tree ddev apply or lazy-tree service up starts them again",
            );
        }
        return;
    }
    for tick in 0..MAX_TICKS {
        pass(o);
        if o.prune && o.apply && tick % PRUNE_EVERY == 0 {
            let done = crate::prune::run(crate::prune::Opts {
                apply: true,
                images: false,
                min_age_hours: PRUNE_MIN_AGE_HOURS,
            });
            if let Err(e) = done {
                out::warn(&format!("idle: prune failed: {e:#}"));
            }
        }
        sleep(TICK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_docker_sizes() {
        assert_eq!(parse_size("0B"), 0);
        assert_eq!(parse_size("1.5kB"), 1500);
        assert_eq!(parse_size("2MiB"), 2_097_152);
        assert_eq!(parse_pair("1.2kB / 800B"), 2000);
    }

    #[test]
    fn quiet_time_carries_over() {
        let first = next_seen(None, 1000, 0, 100);
        assert_eq!(first.since, 100);
        let quiet = next_seen(Some(&first), 2000, 4096, 200);
        assert_eq!(quiet.since, 100);
        let busy = next_seen(Some(&quiet), 2000 + NET_QUIET_BYTES + 1, 4096, 300);
        assert_eq!(busy.since, 300);
    }
}
