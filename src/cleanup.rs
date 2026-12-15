use crate::lock::{self, LockError};
use crate::{ddev, docker, fsx, git, hosts, out, registry};
use anyhow::{Result, bail};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const DEFAULT_KEEP: &str = "";

pub fn projects_registry(root: &Path) -> Option<PathBuf> {
    registry::path(root, registry::PROJECTS)
}

pub fn project_register(root: &Path, name: &str) {
    let Some(f) = projects_registry(root) else {
        return;
    };
    let me = root.display().to_string();
    let known = registry::rows(&f)
        .iter()
        .any(|r| registry::field(r, 0) == name && registry::field(r, 1) == me);
    if !known {
        registry::append(&f, &[name, &me]);
    }
}

pub fn project_forget(root: &Path, name: &str) {
    if let Some(f) = projects_registry(root) {
        registry::drop_where(&f, 0, name);
    }
}

pub fn project_stale(root: &Path) -> Vec<(String, String)> {
    let Some(f) = projects_registry(root).filter(|f| f.is_file()) else {
        return Vec::new();
    };
    let listed = git::all_checkouts(root);
    let live: Vec<String> = listed
        .iter()
        .filter(|p| p.is_dir())
        .map(|p| hosts::project_name(p))
        .collect();
    registry::rows(&f)
        .into_iter()
        .map(|r| (registry::field(&r, 0), registry::field(&r, 1)))
        .filter(|(name, path)| {
            if name.is_empty() || Path::new(path).is_dir() || live.contains(name) {
                return false;
            }
            if listed.iter().any(|l| l == Path::new(path)) {
                return false;
            }
            ddev::approot_of(name).is_none_or(|a| a.is_empty() || a == *path)
        })
        .collect()
}

fn is_project_container(n: &str, name: &str) -> bool {
    n.strip_prefix(&format!("ddev-{name}-"))
        .is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
}

fn is_project_volume(v: &str, name: &str) -> bool {
    v == format!("{name}-mariadb")
        || v == format!("ddev-{name}-snapshots")
        || v.strip_prefix(&format!("{name}_"))
            .is_some_and(|r| !r.is_empty())
        || v.strip_prefix(&format!("ddev-{name}_"))
            .is_some_and(|r| !r.is_empty())
}

pub fn built_image_project(img: &str) -> Option<String> {
    let rest = img.strip_prefix("ddev/ddev-")?;
    let (kind, tag) = rest.split_once(':')?;
    let kind_ok = kind == "webserver"
        || kind.strip_prefix("dbserver-").is_some_and(|k| {
            !k.is_empty()
                && k.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
        });
    let tag = tag.strip_prefix('v')?.strip_suffix("-built")?;
    let mut parts = tag.splitn(4, ['.', '-']);
    let nums_ok = (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
    });
    let project = parts.next()?;
    (kind_ok && nums_ok && !project.is_empty()).then(|| project.to_string())
}

pub fn project_docker(name: &str) -> Vec<(String, String)> {
    let mut out: BTreeSet<(String, String)> = BTreeSet::new();
    let label = format!("label=com.ddev.site-name={name}");
    for c in fsx::lines(&docker::text(&[
        "ps",
        "-a",
        "--filter",
        &label,
        "--format",
        "{{.Names}}",
    ])) {
        out.insert(("container".into(), c.to_string()));
    }
    for c in fsx::lines(&docker::text(&["ps", "-a", "--format", "{{.Names}}"])) {
        if is_project_container(c, name) {
            out.insert(("container".into(), c.to_string()));
        }
    }
    for v in fsx::lines(&docker::text(&["volume", "ls", "-q"])) {
        if is_project_volume(v, name) {
            out.insert(("volume".into(), v.to_string()));
        }
    }
    for i in fsx::lines(&docker::text(&[
        "images",
        "--format",
        "{{.Repository}}:{{.Tag}}",
    ])) {
        if built_image_project(i).as_deref() == Some(name) {
            out.insert(("image".into(), i.to_string()));
        }
    }
    out.into_iter().collect()
}

pub fn project_remove(name: &str) -> usize {
    let objs = project_docker(name);
    for kind in ["container", "volume", "image"] {
        for (_, id) in objs.iter().filter(|(k, _)| k == kind) {
            match kind {
                "container" => {
                    let _ = docker::run(&["rm", "-f", id]);
                }
                "volume" => {
                    let filter = format!("volume={id}");
                    for h in fsx::lines(&docker::text(&["ps", "-aq", "--filter", &filter])) {
                        let _ = docker::run(&["rm", "-f", h]);
                    }
                    let _ = docker::run(&["volume", "rm", "-f", id]);
                }
                _ => {
                    let _ = docker::run(&["rmi", id]);
                }
            }
        }
    }
    if crate::proc::on_path("ddev") {
        let _ = crate::proc::Cmd::new("ddev")
            .args(["stop", "--unlist", name])
            .run();
    }
    objs.len()
}

fn config_names(dir: &Path) -> Vec<String> {
    ["config.yaml", "config.local.yaml"]
        .iter()
        .filter_map(|f| fsx::read_opt(&dir.join(".ddev").join(f)))
        .flat_map(|t| {
            t.lines()
                .filter_map(|l| l.strip_prefix("name:"))
                .map(|v| {
                    v.trim()
                        .trim_matches(['"', '\''])
                        .split(['#', ' ', '"', '\''])
                        .next()
                        .unwrap_or_default()
                        .to_string()
                })
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn siblings(approot: &Path) -> Vec<PathBuf> {
    let Some(parent) = approot.parent() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for d in fsx::entries(parent) {
        if d.is_dir() {
            out.push(d.clone());
        }
        if d.is_dir() && fsx::name_of(&d).ends_with(".worktrees") {
            out.extend(fsx::entries(&d).into_iter().filter(|x| x.is_dir()));
        }
    }
    out.into_iter()
        .filter(|d| d.join(".ddev").join("config.yaml").is_file())
        .collect()
}

fn mounted_volume_root(a: &str) -> bool {
    let Some(rest) = a.strip_prefix("/Volumes/") else {
        return false;
    };
    let first = rest.split('/').next().unwrap_or_default();
    !Path::new("/Volumes").join(first).is_dir()
}

pub fn ddev_live_projects() -> Option<BTreeSet<String>> {
    let list = ddev::project_list_path();
    fsx::read_opt(&list)?;
    let projects = ddev::projects();
    if projects.is_empty() {
        return None;
    }
    let mut live = BTreeSet::new();
    for (n, a) in &projects {
        let path = Path::new(a);
        if path.is_dir() {
            live.insert(n.clone());
            for d in siblings(path) {
                live.extend(config_names(&d));
                live.insert(hosts::project_name(&d));
            }
        } else if mounted_volume_root(a) {
            live.insert(n.clone());
        }
    }
    let keep = std::env::var("WTO_PRUNE_KEEP_PROJECTS").unwrap_or_else(|_| DEFAULT_KEEP.into());
    live.extend(
        keep.split([' ', ','])
            .filter(|k| !k.is_empty())
            .map(String::from),
    );
    Some(live)
}

pub fn volume_project(v: &str) -> Option<String> {
    if let Some(p) = v
        .strip_prefix("ddev-")
        .and_then(|r| r.strip_suffix("-snapshots"))
    {
        return Some(p.into());
    }
    if let Some(r) = v.strip_prefix("ddev-") {
        for s in ["_elasticsearch", "_opensearch", "_redis"] {
            if r.ends_with(s) {
                return r.rsplit_once('_').map(|(p, _)| p.to_string());
            }
        }
    }
    for s in [
        "-mariadb",
        "-mysql",
        "-postgres",
        "_project_mutagen",
        "_rabbitmq",
    ] {
        if let Some(p) = v.strip_suffix(s) {
            return Some(p.into());
        }
    }
    None
}

pub fn size_kb(text: &str) -> u64 {
    let t = text.trim();
    let num: String = t
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let unit = t.get(num.len()..).unwrap_or_default().to_uppercase();
    let n: f64 = num.parse().unwrap_or(0.0);
    let m = match unit.as_str() {
        "GB" => 1_048_576.0,
        "MB" => 1024.0,
        "KB" => 1.0,
        "TB" => 1_073_741_824.0,
        _ => 1.0 / 1024.0,
    };
    let kb = (n * m).floor();
    if kb.is_finite() && kb > 0.0 {
        format!("{kb:.0}").parse().unwrap_or(0)
    } else {
        0
    }
}

pub fn volume_sizes() -> Vec<(String, String)> {
    let text = docker::cmd()
        .args(["system", "df", "-v"])
        .timeout(crate::proc::LONG)
        .text()
        .unwrap_or_default();
    let mut on = false;
    let mut seen = false;
    let mut out = Vec::new();
    for line in text.lines() {
        if line.starts_with("Local Volumes space usage") {
            on = true;
            continue;
        }
        if !on || line.starts_with("VOLUME NAME") {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.is_empty() {
            if seen {
                break;
            }
            continue;
        }
        seen = true;
        if let (Some(a), Some(b)) = (f.first(), f.last()) {
            out.push(((*a).to_string(), (*b).to_string()));
        }
    }
    out
}

fn anonymous(v: &str) -> bool {
    v.len() == 64
        && v.chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

pub fn orphan_volumes(live: &BTreeSet<String>) -> Vec<(String, String, String)> {
    let mut vols: Vec<String> = fsx::lines(&docker::text(&[
        "volume",
        "ls",
        "-q",
        "--filter",
        "dangling=true",
    ]))
    .map(String::from)
    .collect();
    vols.sort();
    vols.dedup();
    let mut out = Vec::new();
    for v in vols {
        if anonymous(&v) {
            let labels = docker::text(&["volume", "inspect", "-f", "{{json .Labels}}", &v]);
            if labels.contains("com.docker.volume.anonymous") {
                out.push((
                    v.clone(),
                    "-".into(),
                    "anonymous volume, no container uses it".into(),
                ));
            }
            continue;
        }
        let Some(p) = volume_project(&v) else {
            continue;
        };
        let lab = docker::text(&[
            "volume",
            "inspect",
            "-f",
            "{{index .Labels \"com.ddev.site-name\"}}\t{{index .Labels \"com.docker.compose.project\"}}",
            &v,
        ]);
        let (site, compose) = lab.split_once('\t').unwrap_or((&lab, ""));
        if !site.is_empty() && live.contains(site) {
            continue;
        }
        match compose.strip_prefix("ddev-") {
            Some(n) if !n.is_empty() && live.contains(n) => continue,
            None if !compose.is_empty() => continue,
            _ => {}
        }
        if live.contains(&p) {
            continue;
        }
        out.push((
            v.clone(),
            p.clone(),
            format!("project {p} is not in ddev list or its checkout is gone"),
        ));
    }
    out
}

pub fn orphan_images(live: &BTreeSet<String>) -> Vec<(String, String, String)> {
    let used: Vec<String> = fsx::lines(&docker::text(&["ps", "-a", "--format", "{{.Image}}"]))
        .map(String::from)
        .collect();
    fsx::lines(&docker::text(&[
        "images",
        "--format",
        "{{.Repository}}:{{.Tag}}\t{{.Size}}",
    ]))
    .filter_map(|l| {
        let (img, sz) = l.split_once('\t').unwrap_or((l, "0B"));
        let p = built_image_project(img)?;
        (!live.contains(&p) && !used.iter().any(|u| u == img))
            .then(|| (img.to_string(), p, sz.to_string()))
    })
    .collect()
}

pub fn volume_remove(v: &str) -> bool {
    let filter = format!("volume={v}");
    for h in fsx::lines(&docker::text(&[
        "ps",
        "-a",
        "--filter",
        &filter,
        "--format",
        "{{.Names}}",
    ])) {
        if h.starts_with("start-chown") || h.starts_with("ddev-start-chown") {
            let _ = docker::run(&["rm", "-f", h]);
        }
    }
    docker::ok(&["volume", "rm", v])
}

pub fn register_nested(root: &Path, name: &str) -> Result<()> {
    let list = ddev::project_list_path();
    let writable = std::fs::OpenOptions::new().append(true).open(&list).is_ok();
    if !writable {
        return Ok(());
    }
    let wait = lock::wait_from_env("WTO_LOCK_WAIT", 120);
    let held = match lock::lock_entry(&list, wait) {
        Ok(l) => l,
        Err(LockError::Held | LockError::Unavailable) => bail!(
            "cannot lock {} to register ddev project '{name}'; without it ddev start here starts the project around it",
            list.display()
        ),
    };
    register_nested_locked(root, name, &list);
    held.release();
    Ok(())
}

fn register_nested_locked(root: &Path, name: &str, list: &Path) {
    let me = root.display().to_string();
    let mut outer = None;
    for (n, a) in ddev::projects() {
        if n.is_empty() {
            continue;
        }
        if a == me || n == name {
            return;
        }
        let a_slash = format!("{}/", a.trim_end_matches('/'));
        if format!("{me}/").starts_with(&a_slash) {
            outer = Some(a);
        }
    }
    let Some(outer) = outer else { return };
    let mut text = fsx::read_opt(list).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&[name, ":\n    approot: ", &me, "\n"].concat());
    if std::fs::write(list, text).is_ok() {
        out::log(&format!(
            "registered ddev project '{name}' at {me}: it sits inside {outer}, which ddev would start instead"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_projects() {
        assert_eq!(volume_project("shop-mariadb").as_deref(), Some("shop"));
        assert_eq!(volume_project("ddev-shop_redis").as_deref(), Some("shop"));
        assert_eq!(
            volume_project("ddev-shop-snapshots").as_deref(),
            Some("shop")
        );
        assert_eq!(
            volume_project("shop_project_mutagen").as_deref(),
            Some("shop")
        );
        assert_eq!(volume_project("ddev-global-cache"), None);
    }

    #[test]
    fn built_images() {
        assert_eq!(
            built_image_project("ddev/ddev-webserver:v1.25.3-shop-one-built").as_deref(),
            Some("shop-one")
        );
        assert_eq!(
            built_image_project("ddev/ddev-dbserver-mysql-8.0:v1.25.3-shop-built").as_deref(),
            Some("shop")
        );
        assert_eq!(built_image_project("ddev/ddev-webserver:v1.25.3"), None);
    }

    #[test]
    fn sizes_to_kb() {
        assert_eq!(size_kb("10.5GB"), 11_010_048);
        assert_eq!(size_kb("512MB"), 524_288);
        assert_eq!(size_kb("0B"), 0);
    }
}
