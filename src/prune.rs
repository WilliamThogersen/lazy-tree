use crate::settings::DbMode;
use crate::{
    cleanup, ddev, docker, fsx, git, hosts, lock, magento, out, rabbit, redis, settings, shopware,
};
use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

type Pass = (&'static str, fn(Opts));

#[derive(Clone, Copy)]
pub struct Opts {
    pub apply: bool,
    pub images: bool,
    pub min_age_hours: u64,
}

fn enabled(key: &str) -> bool {
    std::env::var(key).map_or(true, |v| v == "1")
}

fn row(kind: &str, path: &str, detail: &str) {
    out::row(&[kind, path, detail]);
}

fn primaries(require_git: bool) -> Vec<PathBuf> {
    ddev::approots()
        .into_iter()
        .map(PathBuf::from)
        .filter(|r| {
            r.join(".ddev").is_dir()
                && (!require_git || fsx::exists_or_link(&r.join(".git")))
                && !git::is_linked_worktree(r)
        })
        .collect()
}

fn list_readable() -> bool {
    fsx::read_opt(&ddev::project_list_path()).is_some()
}

fn domain_database(root: &Path, s: &settings::Settings) -> Option<(String, String)> {
    if s.mode == DbMode::PrimaryDdev {
        return Some((
            s.text("WTO_SHARED_DB_CONTAINER"),
            crate::dbstep::db_name(root, s),
        ));
    }
    let registered = crate::registry::path(root, crate::registry::DOMAINS)
        .is_some_and(|f| !crate::registry::lines(&f).is_empty());
    let db = s
        .opt("WTO_DB_NAME")
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "db".into());
    registered.then(|| (ddev::primary_container(root, "db"), db))
}

fn domains(o: Opts) {
    if !list_readable() || !docker::available() {
        return;
    }
    for root in primaries(false) {
        if ddev::project_type(&root) != "shopware6" {
            continue;
        }
        let Ok(Some(s)) = settings::load(&root) else {
            continue;
        };
        let Some((c, db)) = domain_database(&root, &s) else {
            continue;
        };
        if !docker::running(&c) {
            row(
                "keep",
                &root.display().to_string(),
                &format!("domains not checked, {c} is not running"),
            );
            continue;
        }
        let in_db =
            docker::mysql_text(&c, &db, &[], shopware::SQL_DOMAIN_HOSTS).unwrap_or_default();
        for (h, live) in shopware::worktree_domain_hosts(&root, &in_db) {
            if live {
                continue;
            }
            if !o.apply {
                row("domain", &h, &format!("in {c}, worktree is gone"));
            } else if docker::mysql(&c, &db, &[], &shopware::sql_remove_domains(&h))
                .is_ok_and(|x| x.ok())
            {
                shopware::registry_remove(&root, &h);
                row("domain", &h, &format!("removed from {c}, worktree is gone"));
            }
        }
    }
}

fn redis_pairs(o: Opts) {
    if !list_readable() {
        return;
    }
    for root in primaries(true) {
        let rc = ddev::primary_container(&root, "redis");
        for p in redis::stale(&root) {
            let line = redis::entry_of(&root, &p).unwrap_or_default();
            let (cache, http) = (
                crate::registry::field(&line, 1),
                crate::registry::field(&line, 2),
            );
            if !o.apply {
                row(
                    "redis",
                    &p,
                    &format!("db {cache} and {http} of {rc}, worktree is gone"),
                );
                continue;
            }
            if docker::available() && docker::running(&rc) {
                let _ = docker::run(&["exec", &rc, "redis-cli", "-n", &cache, "flushdb"]);
                let _ = docker::run(&["exec", &rc, "redis-cli", "-n", &http, "flushdb"]);
            }
            redis::forget(&root, &p);
            row(
                "redis",
                &p,
                &format!("freed db {cache} and {http} of {rc}, worktree is gone"),
            );
        }
    }
}

fn register_live_worktrees(root: &Path) {
    for p in git::all_checkouts(root).into_iter().skip(1) {
        if p.join(".ddev").is_dir() {
            cleanup::project_register(&p, &hosts::project_name(&p));
        }
    }
}

fn project_data(root: &Path, o: Opts) {
    register_live_worktrees(root);
    for (name, path) in cleanup::project_stale(root) {
        if o.apply {
            let n = cleanup::project_remove(&name);
            cleanup::project_forget(root, &name);
            row(
                "project",
                &path,
                &format!("removed {n} docker objects of {name}, worktree is gone"),
            );
        } else {
            let n = cleanup::project_docker(&name).len();
            row(
                "project",
                &path,
                &format!("{n} docker objects of {name}, worktree is gone"),
            );
        }
    }
}

fn rabbit_vhosts(root: &Path, o: Opts) {
    let rc = ddev::primary_container(root, "rabbitmq");
    for p in rabbit::stale(root) {
        let sv = rabbit::saved(root, &p)
            .first()
            .map_or_default(|r| crate::registry::field(r, 1));
        if sv.is_empty() || rabbit::vhost_live(root, &sv) {
            if o.apply {
                rabbit::forget(root, &p);
            }
            continue;
        }
        if !o.apply {
            row(
                "rabbitmq",
                &p,
                &format!("vhost {sv} of {rc}, worktree is gone"),
            );
            continue;
        }
        if !docker::running(&rc) {
            row(
                "rabbitmq",
                &p,
                &format!("vhost {sv} kept, {rc} is not running"),
            );
            continue;
        }
        rabbit::drop_vhost(&rc, &sv);
        rabbit::forget(root, &p);
        row(
            "rabbitmq",
            &p,
            &format!("dropped vhost {sv} of {rc}, worktree is gone"),
        );
    }
}

fn projects(o: Opts) {
    if !list_readable() || !docker::available() {
        return;
    }
    for root in primaries(true) {
        project_data(&root, o);
        rabbit_vhosts(&root, o);
    }
}

fn theme_dir_candidates(root: &Path) -> Vec<PathBuf> {
    git::all_checkouts(root)
        .into_iter()
        .filter(|c| fsx::real_dir(&c.join("public/theme")))
        .filter(|c| {
            c == root
                || settings::load(c)
                    .ok()
                    .flatten()
                    .is_some_and(|s| s.mode == DbMode::PrimaryDdev)
        })
        .collect()
}

fn is_theme_hash(name: &str) -> bool {
    name.len() == 32
        && name
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

fn themes_of(root: &Path, live: &BTreeSet<String>, o: Opts) {
    for c in theme_dir_candidates(root) {
        for d in fsx::entries(&c.join("public/theme")) {
            let name = fsx::name_of(&d);
            if !d.is_dir() || !is_theme_hash(&name) || live.contains(&name) {
                continue;
            }
            let age = fsx::age_secs(&d) / 3600;
            let shown = d.display().to_string();
            if age < o.min_age_hours {
                row(
                    "keep",
                    &shown,
                    &format!(
                        "stale theme folder, but under {} hours old",
                        o.min_age_hours
                    ),
                );
                continue;
            }
            let size = fsx::human_kb(fsx::size_kb(&d));
            if o.apply {
                let _ = std::fs::remove_dir_all(&d);
                row(
                    "theme",
                    &shown,
                    &format!("removed, {size}, no sales channel uses it"),
                );
            } else {
                row(
                    "theme",
                    &shown,
                    &format!("{size}, no sales channel uses it"),
                );
            }
        }
    }
}

fn themes(o: Opts) {
    if !list_readable() {
        return;
    }
    for root in primaries(true) {
        if !ddev::is_shopware(&root) {
            continue;
        }
        let Ok(Some(s)) = settings::load(&root) else {
            continue;
        };
        match shopware::live_theme_dirs(&root, &s) {
            Some(live) => themes_of(&root, &live, o),
            None => row(
                "keep",
                &root.join("public/theme").display().to_string(),
                "theme folders not checked, live set unknown",
            ),
        }
    }
}

fn search(o: Opts) {
    if !list_readable() || !docker::available() {
        return;
    }
    for root in primaries(false) {
        for r in magento::search_stale(&root) {
            let (p, prefix, sc) = (
                crate::registry::field(&r, 0),
                crate::registry::field(&r, 1),
                crate::registry::field(&r, 2),
            );
            if prefix.is_empty() {
                continue;
            }
            if magento::search_prefix_live(&root, &prefix) {
                if o.apply {
                    magento::search_forget(&root, &p);
                }
                continue;
            }
            if !docker::running(&sc) {
                row(
                    "keep",
                    &p,
                    &format!("search indices {prefix}_* kept, {sc} is not running"),
                );
                continue;
            }
            if o.apply {
                let n = magento::search_drop(&sc, &prefix);
                magento::search_forget(&root, &p);
                row(
                    "search",
                    &p,
                    &format!("deleted {n} indices {prefix}_* from {sc}, worktree is gone"),
                );
            } else {
                let n = magento::search_indices(&sc, &prefix).len();
                row(
                    "search",
                    &p,
                    &format!("{n} indices {prefix}_* in {sc}, worktree is gone"),
                );
            }
        }
    }
}

fn seed_reason(root: &str) -> Option<String> {
    if root.is_empty() {
        return Some("its label names no repo".into());
    }
    let path = Path::new(root);
    if !path.join(".ddev").is_dir() {
        return Some(format!("its repo {root} is gone"));
    }
    let keeps = settings::load(path)
        .ok()
        .flatten()
        .is_some_and(|s| crate::clonedb::seed_enabled(&s));
    (!keeps).then(|| format!("{root} no longer sets WTO_DB_CLONE_SCHEMA_ONLY"))
}

fn seeds(o: Opts) {
    if !docker::available() {
        return;
    }
    let filter = format!("label={}", crate::clonedb::SEED_LABEL);
    let mut vols: Vec<String> =
        fsx::lines(&docker::text(&["volume", "ls", "-q", "--filter", &filter]))
            .map(String::from)
            .collect();
    vols.sort();
    vols.dedup();
    for v in vols {
        let fmt = format!("{{{{index .Labels \"{}\"}}}}", crate::clonedb::SEED_LABEL);
        let root = docker::text(&["volume", "inspect", "-f", &fmt, &v]);
        let Some(why) = seed_reason(&root) else {
            continue;
        };
        if !o.apply {
            row("seed", &v, &why);
            continue;
        }
        let meta = Path::new(&root)
            .join(".ddev")
            .is_dir()
            .then(|| crate::clonedb::seed_meta_path(Path::new(&root)))
            .flatten();
        let held = match &meta {
            Some(m) => {
                if let Ok(l) = lock::lock_entry(m, 0) {
                    Some(l)
                } else {
                    row("keep", &v, "locked by a running apply or db reseed");
                    continue;
                }
            }
            None => None,
        };
        if docker::ok(&["volume", "rm", &v]) {
            if let Some(m) = &meta {
                fsx::remove_file(m);
            }
            row("seed", &v, &format!("removed, {why}"));
        } else {
            row("keep", &v, "could not remove, a container still uses it");
        }
        drop(held);
    }
}

fn sizes_for<T>(orphans: &[T]) -> Vec<(String, String)> {
    if orphans.is_empty() {
        return Vec::new();
    }
    cleanup::volume_sizes()
}

fn volumes(o: Opts) {
    if !docker::available() {
        return;
    }
    let Some(live) = cleanup::ddev_live_projects() else {
        row(
            "keep",
            &ddev::project_list_path().display().to_string(),
            "volumes not checked, ddev project list unreadable or empty",
        );
        return;
    };
    let orphans = cleanup::orphan_volumes(&live);
    let (sizes, mut total, mut count) = (sizes_for(&orphans), 0u64, 0u64);
    for (v, _, why) in orphans {
        let kb = sizes
            .iter()
            .find(|(n, _)| *n == v)
            .map_or(0, |(_, s)| cleanup::size_kb(s));
        if o.apply && !cleanup::volume_remove(&v) {
            row("keep", &v, "could not remove, a container still uses it");
            continue;
        }
        row("volume", &v, &format!("{}, {why}", fsx::human_kb(kb)));
        total += kb;
        count += 1;
    }
    let (img_kb, img_count) = if o.images { images(&live, o) } else { (0, 0) };
    if o.apply {
        row(
            "volume",
            "total",
            &format!("removed {count}, reclaimed {}", fsx::human_kb(total)),
        );
        if o.images {
            row(
                "image",
                "total",
                &format!("removed {img_count}, reclaimed {}", fsx::human_kb(img_kb)),
            );
        }
    } else {
        row(
            "volume",
            "total",
            &format!(
                "{count} orphaned, {} reclaimable, pass --apply to remove",
                fsx::human_kb(total)
            ),
        );
        if o.images {
            row(
                "image",
                "total",
                &format!(
                    "{img_count} orphaned, {} reclaimable",
                    fsx::human_kb(img_kb)
                ),
            );
        }
    }
}

fn images(live: &BTreeSet<String>, o: Opts) -> (u64, u64) {
    let (mut kb, mut n) = (0u64, 0u64);
    for (img, p, sz) in cleanup::orphan_images(live) {
        if o.apply && !docker::ok(&["rmi", &img]) {
            row("keep", &img, "could not remove, still in use");
            continue;
        }
        row(
            "image",
            &img,
            &format!(
                "{}, built for {p} which is gone",
                fsx::human_kb(cleanup::size_kb(&sz))
            ),
        );
        kb += cleanup::size_kb(&sz);
        n += 1;
    }
    (kb, n)
}

fn image_dbs(o: Opts) {
    if !docker::available() {
        return;
    }
    let rows = docker::text(&[
        "ps",
        "-a",
        "--filter",
        "label=lazy-tree.worktree",
        "--format",
        "{{.Names}}\t{{.Label \"lazy-tree.worktree\"}}",
    ]);
    for line in rows.lines() {
        let (name, path) = line.split_once('\t').unwrap_or((line, ""));
        if path.is_empty() || Path::new(path).is_dir() {
            continue;
        }
        if o.apply && !docker::ok(&["rm", "-f", "-v", name]) {
            row("keep", name, "could not remove");
            continue;
        }
        let done = if o.apply { "removed, " } else { "" };
        row(
            "image-db",
            name,
            &format!("{done}its worktree {path} is gone"),
        );
    }
    claimed_spares(o);
    seed_images(o);
    untagged_seeds(o);
}

fn claimed_spares(o: Opts) {
    let file = crate::imagedb::claims_file();
    let label = format!("label={}", crate::imagedb::SPARE_LABEL);
    let names = docker::text(&["ps", "-a", "--filter", &label, "--format", "{{.Names}}"]);
    for name in fsx::lines(&names) {
        let Some(claim) = crate::registry::first_where(&file, 0, name) else {
            continue;
        };
        let path = crate::registry::field(&claim, 1);
        if path.is_empty() || Path::new(&path).is_dir() {
            continue;
        }
        if o.apply {
            if !docker::ok(&["rm", "-f", "-v", name]) {
                row("keep", name, "could not remove");
                continue;
            }
            crate::registry::forget(&file, name);
        }
        let done = if o.apply { "removed, " } else { "" };
        row(
            "image-db",
            name,
            &format!("{done}its worktree {path} is gone"),
        );
    }
}

fn untagged_seeds(o: Opts) {
    let listed = docker::text(&[
        "images",
        "--no-trunc",
        "--filter",
        "dangling=true",
        "--filter",
        "label=lazy-tree.project",
        "--format",
        "{{.ID}}\t{{.Size}}",
    ]);
    for line in listed.lines().filter(|l| l.starts_with("sha256:")) {
        let (id, size) = line.split_once('\t').unwrap_or((line, ""));
        let filter = format!("ancestor={id}");
        if !docker::text(&["ps", "-aq", "--filter", &filter]).is_empty() {
            continue;
        }
        if o.apply && !docker::ok(&["rmi", id]) {
            row("keep", id, "could not remove, still in use");
            continue;
        }
        let done = if o.apply { "removed, " } else { "" };
        row(
            "seed-image",
            id,
            &format!("{done}{size}, replaced by a reseed and no worktree runs on it"),
        );
    }
}

fn seed_images(o: Opts) {
    let used: BTreeSet<String> = fsx::lines(&docker::text(&["ps", "-a", "--format", "{{.Image}}"]))
        .map(String::from)
        .collect();
    let listed = docker::text(&[
        "images",
        "--filter",
        "reference=lazy-tree/*-seed",
        "--format",
        "{{.Repository}}:{{.Tag}}\t{{.Size}}",
    ]);
    let mut newest: BTreeSet<String> = BTreeSet::new();
    for line in listed.lines() {
        let (img, size) = line.split_once('\t').unwrap_or((line, ""));
        let repo = img.split(':').next().unwrap_or(img).to_string();
        let is_seed = repo
            .strip_prefix("lazy-tree/")
            .is_some_and(|r| r.ends_with("-seed"));
        if !is_seed || newest.insert(repo) || used.contains(img) {
            continue;
        }
        if o.apply && !docker::ok(&["rmi", img]) {
            row("keep", img, "could not remove, still in use");
            continue;
        }
        let done = if o.apply { "removed, " } else { "" };
        row(
            "seed-image",
            img,
            &format!("{done}{size}, replaced by a newer seed and no worktree runs on it"),
        );
    }
}

pub fn run(o: Opts) -> Result<()> {
    let store = settings::Settings {
        vars: std::iter::once((
            "WTO_STORE_ROOT".to_string(),
            std::env::var("WTO_STORE_ROOT")
                .ok()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| settings::default_store_root().display().to_string()),
        ))
        .collect(),
        mode: DbMode::Off,
        source: PathBuf::new(),
        image: None,
        services: None,
        domains: None,
    }
    .store_root();
    let store = PathBuf::from(store.display().to_string().trim_end_matches('/'));
    if store.as_os_str().is_empty() || store == Path::new("/") || store == fsx::home() {
        bail!("refusing to prune store root '{}'", store.display());
    }
    let passes: [Pass; 8] = [
        ("WTO_PRUNE_DOMAINS", domains),
        ("WTO_PRUNE_REDIS", redis_pairs),
        ("WTO_PRUNE_SEARCH", search),
        ("WTO_PRUNE_THEMES", themes),
        ("WTO_PRUNE_VOLUMES", volumes),
        ("WTO_PRUNE_PROJECTS", projects),
        ("WTO_PRUNE_SEEDS", seeds),
        ("LAZY_TREE_PRUNE_IMAGE_DBS", image_dbs),
    ];
    for (key, pass) in passes {
        if enabled(key) {
            pass(o);
        }
    }
    crate::prunestore::run(&store, o).context("store prune failed")
}
