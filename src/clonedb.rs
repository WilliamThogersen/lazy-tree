use crate::lock::{self, EntryLock};
use crate::proc::{self, Cmd, LONG};
use crate::settings::Settings;
use crate::{ddev, docker, fsx, git, hosts, out, registry};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MARKER: &str = "wto-clone-incomplete";
pub const SEED_LABEL: &str = "dev.lazy-tree.db-seed-root";
const SEED_DUMP_SH: &str = r#"d="$(command -v mariadb-dump || command -v mysqldump)" || { echo "no mariadb-dump or mysqldump in this image" >&2; exit 127; }
g=""; "$d" --help 2>/dev/null | grep -q -- --set-gtid-purged && g="--set-gtid-purged=OFF"
exec "$d" -uroot -proot --single-transaction --no-tablespaces $g "$@""#;

pub fn volume_of(container: &str) -> String {
    docker::inspect(
        container,
        "{{range .Mounts}}{{if eq .Destination \"/var/lib/mysql\"}}{{.Name}}{{end}}{{end}}",
    )
    .unwrap_or_default()
}

pub fn worktree_volume(root: &Path) -> String {
    format!("{}-mariadb", hosts::project_name(root))
}

pub fn worktree_container(root: &Path) -> String {
    format!("ddev-{}-db", hosts::project_name(root))
}

pub fn domains_sql(root: &Path) -> PathBuf {
    root.join(".ddev").join("wto-worktree-domains.sql")
}

#[derive(PartialEq, Eq, Debug)]
pub enum VolState {
    Missing,
    Empty,
    Incomplete,
    Data,
}

pub fn volume_state(volume: &str, image: &str) -> VolState {
    if !docker::volume_exists(volume) {
        return VolState::Missing;
    }
    let script = format!(
        "if [ -e /v/{MARKER} ]; then echo incomplete; elif [ -n \"$(ls -A /v)\" ]; then echo data; else echo empty; fi"
    );
    let mount = format!("{volume}:/v");
    let out = docker::text(&[
        "run",
        "--rm",
        "--user",
        "0",
        "-v",
        &mount,
        "--entrypoint",
        "sh",
        image,
        "-c",
        &script,
    ]);
    match out.trim() {
        "incomplete" => VolState::Incomplete,
        "empty" => VolState::Empty,
        _ => VolState::Data,
    }
}

pub fn copy_volume(src: &str, dst: &str, image: &str, reflink: bool) -> bool {
    let flag = if reflink { "--reflink=always" } else { "" };
    let script = format!(
        "find /dst -mindepth 1 -delete && touch /dst/{MARKER} && cp -a {flag} /src/. /dst/ && rm -f /dst/{MARKER}"
    );
    docker::cmd()
        .args(["run", "--rm", "--user", "0", "-v"])
        .arg(format!("{src}:/src:ro"))
        .arg("-v")
        .arg(format!("{dst}:/dst"))
        .args(["--entrypoint", "sh", image, "-c", &script])
        .timeout(LONG)
        .ok()
}

fn lock_wait() -> u64 {
    lock::wait_from_env("WTO_LOCK_WAIT", 120)
}

fn take(path: &Path, wait: u64, msg: &str) -> Result<EntryLock> {
    lock::lock_entry(path, wait).map_err(|_| anyhow::anyhow!("{msg}"))
}

pub fn unpause_stale(root: &Path, c: &str) -> Result<()> {
    if !docker::paused(c) {
        return Ok(());
    }
    let Some(path) = registry::path(root, registry::CLONE_LOCK) else {
        return Ok(());
    };
    let held = take(
        &path,
        lock_wait(),
        &format!("{c} is paused by a db clone that is still running; retry"),
    )?;
    if docker::paused(c) {
        out::log(&format!(
            "unpausing {c}, left paused by an interrupted db clone"
        ));
        if !docker::ok(&["unpause", c]) {
            bail!("could not unpause {c}. Run: docker unpause {c}");
        }
    }
    held.release();
    Ok(())
}

pub fn drop_worktree_db(root: &Path) -> Result<()> {
    let wc = worktree_container(root);
    let vol = worktree_volume(root);
    let _ = docker::run(&["rm", "-f", &wc]);
    let _ = docker::run(&["volume", "rm", &vol]);
    if docker::volume_exists(&vol) {
        bail!(
            "db clone: could not remove {vol}; is another container using it? (docker ps -a --filter volume={vol})"
        );
    }
    out::log(&format!(
        "db clone: removed {wc} and {vol} for a fresh clone"
    ));
    Ok(())
}

struct Paused<'a> {
    container: &'a str,
    active: bool,
}

impl Drop for Paused<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ = docker::run(&["unpause", self.container]);
        }
    }
}

fn copy_paused(s: &Settings, src: &str, srcvol: &str, dst: &str, img: &str) -> Result<bool> {
    let mut guard = Paused {
        container: src,
        active: false,
    };
    if docker::running(src) {
        if !docker::ok(&["pause", src]) {
            bail!(
                "db clone: could not pause {src}; a copy of a running database is not consistent, so nothing was cloned"
            );
        }
        guard.active = true;
    }
    let mut ok = copy_volume(srcvol, dst, img, true);
    if !ok && s.flag("WTO_DB_CLONE_FULL_COPY") {
        out::log(
            "db clone: no copy-on-write on this Docker disk; making a full copy (the primary stays paused until it is done)",
        );
        ok = copy_volume(srcvol, dst, img, false);
    }
    if guard.active {
        guard.active = false;
        if !docker::ok(&["unpause", src]) {
            bail!(
                "db clone: could not unpause {src}; the primary's database is frozen. Run: docker unpause {src}"
            );
        }
    }
    Ok(ok)
}

pub fn clone_db(root: &Path, s: &Settings, src: &str) -> Result<()> {
    let dst = worktree_volume(root);
    let primary = git::primary_root(root).unwrap_or_else(|| root.to_path_buf());
    let img = docker::inspect(src, "{{.Config.Image}}").with_context(|| {
        format!(
            "the primary's database container {src} does not exist; run ddev start in {} first",
            primary.display()
        )
    })?;
    let srcvol = volume_of(src);
    if srcvol.is_empty() {
        bail!("{src} has no volume at /var/lib/mysql; cannot clone it");
    }
    match volume_state(&dst, &img) {
        VolState::Data => return Ok(()),
        VolState::Incomplete => out::log(&format!(
            "db clone: {dst} holds an interrupted clone; cloning again"
        )),
        VolState::Empty => out::log(&format!("db clone: {dst} is empty; cloning into it")),
        VolState::Missing => {}
    }
    let wc = worktree_container(root);
    if docker::running(&wc) {
        out::log(&format!(
            "db clone: {wc} is running on an empty volume; stop it (ddev stop) and start again to clone"
        ));
        return Ok(());
    }
    if seed_enabled(s) {
        if docker::running(src) {
            seed_run(root, s, src, &img, None, Some(&dst))?;
        }
        return Ok(());
    }
    let path = registry::path(root, registry::CLONE_LOCK).context("db clone: no git dir")?;
    let held = take(
        &path,
        lock_wait(),
        "db clone: another clone of this repo is running; retry",
    )?;
    if volume_state(&dst, &img) == VolState::Data {
        return Ok(());
    }
    if !docker::ok(&["volume", "create", &dst]) {
        bail!("db clone: could not create volume {dst}");
    }
    let ok = copy_paused(s, src, &srcvol, &dst, &img)?;
    held.release();
    if !ok {
        bail!(
            "db clone: could not clone {srcvol} into {dst}.\n  Copy-on-write needs a Docker disk with reflink support (OrbStack's btrfs has it, Docker Desktop's ext4 does not).\n  WTO_DB_CLONE_FULL_COPY=1 makes a full copy instead (full disk use, primary paused while copying),\n  or use --db-mode primary-ddev or --db-mode image."
        );
    }
    out::log(&format!(
        "db clone: {dst} is a copy-on-write clone of {srcvol} (the primary's database)"
    ));
    Ok(())
}

pub fn seed_enabled(s: &Settings) -> bool {
    !s.text("WTO_DB_CLONE_SCHEMA_ONLY").trim().is_empty()
}

pub fn seed_list(s: &Settings) -> String {
    let mut items = s.list("WTO_DB_CLONE_SCHEMA_ONLY");
    items.sort();
    items.dedup();
    items.join(" ")
}

pub fn seed_volume(root: &Path) -> String {
    let p = git::primary_root(root).unwrap_or_else(|| root.to_path_buf());
    format!("{}-wto-db-seed", ddev::base_name(&p))
}

pub fn seed_meta_path(root: &Path) -> Option<PathBuf> {
    registry::path(root, registry::SEED_META)
}

fn seed_meta(path: &Path, key: &str) -> String {
    let prefix = format!("{key}=");
    fsx::read_opt(path)
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix(&prefix).map(String::from))
        })
        .unwrap_or_default()
}

pub fn duration_seconds(spec: &str) -> Option<u64> {
    let digits: String = spec.chars().take_while(char::is_ascii_digit).collect();
    let unit = spec.get(digits.len()..)?;
    let n: u64 = digits.parse().ok()?;
    let mult = match unit {
        "s" => 1,
        "m" => 60,
        "" | "h" => 3600,
        "d" => 86_400,
        "w" => 604_800,
        _ => return None,
    };
    n.checked_mul(mult)
}

pub fn age_text(s: u64) -> String {
    if s >= 86_400 {
        format!("{}d {}h", s / 86_400, s % 86_400 / 3600)
    } else if s >= 3600 {
        format!("{}h {}m", s / 3600, s % 3600 / 60)
    } else if s >= 60 {
        format!("{}m", s / 60)
    } else {
        "under a minute".into()
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn glob_match(name: &str, pat: &str) -> bool {
    crate::glob::matches(pat, name)
}

pub fn match_tables(listing: &str, patterns: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for line in listing.lines() {
        let Some((name, kind)) = line.split_once('\t') else {
            continue;
        };
        if name.is_empty() || kind != "BASE TABLE" {
            continue;
        }
        let mut hit = false;
        for p in patterns {
            if let Some(neg) = p.strip_prefix('!') {
                if glob_match(name, neg) {
                    hit = false;
                    break;
                }
            } else if glob_match(name, p) {
                hit = true;
            }
        }
        if hit {
            out.push(name.to_string());
        }
    }
    out
}

pub fn seed_fresh(root: &Path, s: &Settings, img: &str, db: &str) -> Result<(bool, String, u64)> {
    let Some(meta) = seed_meta_path(root) else {
        return Ok((false, "no git dir".into(), 0));
    };
    let vol = seed_volume(root);
    if !meta.is_file() {
        return Ok((false, "there is no seed yet".into(), 0));
    }
    if !docker::volume_exists(&vol) {
        return Ok((false, format!("the seed volume {vol} is gone"), 0));
    }
    let old = seed_meta(&meta, "list");
    if old != seed_list(s) {
        return Ok((
            false,
            format!("WTO_DB_CLONE_SCHEMA_ONLY changed (was: {old})"),
            0,
        ));
    }
    let old = seed_meta(&meta, "image");
    if old != img {
        return Ok((
            false,
            format!("the primary's db image changed ({old} -> {img})"),
            0,
        ));
    }
    let old = seed_meta(&meta, "db");
    if old != db {
        return Ok((
            false,
            format!("the database name changed ({old} -> {db})"),
            0,
        ));
    }
    let Ok(built) = seed_meta(&meta, "built").parse::<u64>() else {
        return Ok((false, "its record has no build time".into(), 0));
    };
    let spec = s
        .opt("WTO_DB_SEED_MAX_AGE")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "7d".into());
    let max = duration_seconds(&spec).with_context(|| {
        format!("WTO_DB_SEED_MAX_AGE must be like 24h, 3d, 2w or 0 (got: {spec})")
    })?;
    let age = now().saturating_sub(built);
    if max > 0 && age > max {
        return Ok((
            false,
            format!(
                "it is {} old, older than WTO_DB_SEED_MAX_AGE={spec}",
                age_text(age)
            ),
            age,
        ));
    }
    Ok((true, String::new(), age))
}

fn builder(root: &Path) -> String {
    format!("{}-build", seed_volume(root))
}

fn dump(src: &str, args: &[String]) -> Cmd {
    docker::cmd()
        .args(["exec", src, "sh", "-c", SEED_DUMP_SH, "sh"])
        .args(args.iter().cloned())
}

fn load_into(builder: &str, db: &str, from: &Cmd, what: &str) -> Result<()> {
    let to = docker::cmd().args(["exec", "-i", builder, "mysql", "-uroot", "-proot", db]);
    let (a, b) = proc::pipe(from, &to, LONG)?;
    if !a.ok() || !b.ok() {
        bail!("db seed: {what} failed: {} {}", a.err_text(), b.err_text());
    }
    Ok(())
}

struct SeedPlan {
    vol: String,
    db: String,
    builder: String,
    trimmed: Vec<String>,
}

fn plan_tables(src: &str, s: &Settings, db: &str) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT TABLE_NAME, TABLE_TYPE FROM information_schema.TABLES WHERE TABLE_SCHEMA = '{db}' ORDER BY TABLE_NAME;\n"
    );
    let tables = docker::mysql_text(src, db, &["-B"], &sql)
        .with_context(|| format!("db seed: could not list the tables of {db} in {src}"))?;
    if tables.trim().is_empty() {
        bail!("db seed: {db} in {src} has no tables; nothing to seed from");
    }
    let trimmed = match_tables(&tables, &s.list("WTO_DB_CLONE_SCHEMA_ONLY"));
    if trimmed.is_empty() {
        out::log(&format!(
            "db seed: no table of {db} matches WTO_DB_CLONE_SCHEMA_ONLY=\"{}\"; every table keeps its rows",
            seed_list(s)
        ));
    } else {
        out::log(&format!(
            "db seed: {} tables get their structure only, no rows: {}",
            trimmed.len(),
            trimmed.join(" ")
        ));
    }
    Ok(trimmed)
}

fn start_builder(root: &Path, src: &str, img: &str, plan: &SeedPlan) -> Result<()> {
    let _ = docker::run(&["rm", "-f", &plan.builder]);
    if docker::volume_exists(&plan.vol) && !docker::ok(&["volume", "rm", &plan.vol]) {
        bail!(
            "db seed: could not remove the old seed {}; is a container using it? (docker ps -a --filter volume={})",
            plan.vol,
            plan.vol
        );
    }
    let primary = git::primary_root(root).unwrap_or_else(|| root.to_path_buf());
    let label = format!("{SEED_LABEL}={}", primary.display());
    if !docker::ok(&["volume", "create", "--label", &label, &plan.vol]) {
        bail!("db seed: could not create volume {}", plan.vol);
    }
    let user = docker::inspect(src, "{{.Config.User}}").unwrap_or_default();
    let cfg = docker::inspect(
        src,
        "{{range .Mounts}}{{if eq .Destination \"/mnt/ddev_config\"}}{{.Source}}{{end}}{{end}}",
    )
    .unwrap_or_default();
    let mut run = docker::cmd()
        .args(["run", "-d", "--name", &plan.builder, "-v"])
        .arg(format!("{}:/var/lib/mysql", plan.vol));
    if !user.is_empty() {
        run = run.args(["--user", &user]);
    }
    if !cfg.is_empty() {
        run = run.arg("-v").arg(format!("{cfg}:/mnt/ddev_config:ro"));
    }
    run.arg(img)
        .check()
        .with_context(|| format!("db seed: could not start a {img} container on {}", plan.vol))?;
    let wait = lock::wait_from_env("WTO_DB_SEED_START_WAIT", 300);
    if !docker::wait_mysql(&plan.builder, wait) {
        bail!(
            "db seed: the seed's database server in {} did not start (docker logs {})",
            plan.builder,
            plan.builder
        );
    }
    Ok(())
}

fn fill_builder(src: &str, plan: &SeedPlan, charset: &str) -> Result<()> {
    let db = &plan.db;
    let create = format!(
        "DROP DATABASE IF EXISTS `{db}`; CREATE DATABASE `{db}` CHARACTER SET {charset};\n"
    );
    docker::cmd()
        .args(["exec", "-i", &plan.builder, "mysql", "-uroot", "-proot"])
        .stdin(create)
        .check()
        .with_context(|| format!("db seed: could not create {db} in {}", plan.builder))?;
    if !plan.trimmed.is_empty() {
        let mut args = vec![
            "--no-data".to_string(),
            "--triggers".to_string(),
            db.clone(),
        ];
        args.extend(plan.trimmed.iter().cloned());
        load_into(
            &plan.builder,
            db,
            &dump(src, &args),
            "the structure-only dump",
        )?;
    }
    let mut args: Vec<String> = ["--routines", "--triggers", "--events"]
        .iter()
        .map(|a| (*a).to_string())
        .collect();
    args.extend(
        plan.trimmed
            .iter()
            .map(|t| format!("--ignore-table={db}.{t}")),
    );
    args.push(db.clone());
    load_into(&plan.builder, db, &dump(src, &args), "the dump")
}

fn stop_builder(plan: &SeedPlan) -> Result<()> {
    let _ = docker::run(&[
        "exec",
        &plan.builder,
        "mysqladmin",
        "-uroot",
        "-proot",
        "shutdown",
    ]);
    let wait = lock::wait_from_env("WTO_DB_SEED_START_WAIT", 300);
    docker::wait_until(wait, || !docker::running(&plan.builder));
    if docker::running(&plan.builder) {
        bail!("db seed: {} did not stop after shutdown", plan.builder);
    }
    let code = docker::inspect(&plan.builder, "{{.State.ExitCode}}").unwrap_or_default();
    if code != "0" {
        bail!(
            "db seed: {} did not shut down cleanly (exit {code}; docker logs {})",
            plan.builder,
            plan.builder
        );
    }
    let _ = docker::run(&["rm", "-f", &plan.builder]);
    Ok(())
}

pub fn seed_build(root: &Path, s: &Settings, src: &str, img: &str, reason: &str) -> Result<()> {
    let meta = seed_meta_path(root).context("db seed: no git dir")?;
    let db = crate::dbstep::db_name(root, s);
    let plan = SeedPlan {
        vol: seed_volume(root),
        builder: builder(root),
        trimmed: plan_tables(src, s, &db)?,
        db,
    };
    let t0 = now();
    out::log(&format!(
        "db seed: building {} from {src}, because {reason}",
        plan.vol
    ));
    fsx::remove_file(&meta);
    let cs_sql = format!(
        "SELECT CONCAT(DEFAULT_CHARACTER_SET_NAME, ' COLLATE ', DEFAULT_COLLATION_NAME) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = '{}';\n",
        plan.db
    );
    let charset = docker::mysql_text(src, &plan.db, &["-B"], &cs_sql)
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| "utf8mb4 COLLATE utf8mb4_unicode_ci".into());
    start_builder(root, src, img, &plan)?;
    fill_builder(src, &plan, charset.trim())?;
    stop_builder(&plan)?;
    let record = format!(
        "built={}\nlist={}\nimage={img}\ndb={}\nsource={src}\nvolume={}\ntables={}\n",
        now(),
        seed_list(s),
        plan.db,
        plan.vol,
        plan.trimmed.join(" ")
    );
    std::fs::write(&meta, record)?;
    out::log(&format!(
        "db seed: built {} in {}",
        plan.vol,
        age_text(now().saturating_sub(t0))
    ));
    Ok(())
}

struct BuilderGuard(String);

impl Drop for BuilderGuard {
    fn drop(&mut self) {
        let _ = docker::run(&["rm", "-f", &self.0]);
    }
}

pub fn seed_run(
    root: &Path,
    s: &Settings,
    src: &str,
    img: &str,
    force: Option<&str>,
    dst: Option<&str>,
) -> Result<()> {
    let vol = seed_volume(root);
    let meta = seed_meta_path(root).context("db seed: no git dir")?;
    let wait = lock::wait_from_env("WTO_DB_SEED_LOCK_WAIT", 1800);
    let held = if let Ok(l) = lock::lock_entry(&meta, 0) {
        l
    } else {
        out::log(&format!(
            "db seed: another checkout is building or copying the seed of this repo; waiting up to {wait}s for it"
        ));
        take(
            &meta,
            wait,
            &format!(
                "db seed: the seed of this repo was still locked after {wait}s ({}.lock); retry, or raise WTO_DB_SEED_LOCK_WAIT",
                meta.display()
            ),
        )?
    };
    let _builder = BuilderGuard(builder(root));
    if dst.is_some_and(|d| volume_state(d, img) == VolState::Data) {
        return Ok(());
    }
    let db = crate::dbstep::db_name(root, s);
    if let Some(reason) = force {
        seed_build(root, s, src, img, reason)?;
    } else {
        let (fresh, reason, age) = seed_fresh(root, s, img, &db)?;
        if fresh {
            let spec = s.opt("WTO_DB_SEED_MAX_AGE").unwrap_or_else(|| "7d".into());
            out::log(&format!(
                "db seed: reusing {vol}, built {} ago (WTO_DB_SEED_MAX_AGE={spec}; lazy-tree db reseed rebuilds it)",
                age_text(age)
            ));
        } else {
            seed_build(root, s, src, img, &reason)?;
        }
    }
    if let Some(dst) = dst {
        copy_seed(&vol, dst, img)?;
    }
    held.release();
    Ok(())
}

fn copy_seed(vol: &str, dst: &str, img: &str) -> Result<()> {
    if !docker::ok(&["volume", "create", dst]) {
        bail!("db seed: could not create volume {dst}");
    }
    let how = if copy_volume(vol, dst, img, true) {
        "a copy-on-write copy"
    } else if copy_volume(vol, dst, img, false) {
        "a full copy (this Docker disk has no copy-on-write)"
    } else {
        bail!("db seed: could not copy {vol} into {dst}");
    };
    out::log(&format!(
        "db seed: {dst} is {how} of the seed {vol}; the primary was not paused"
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration_seconds("7d"), Some(604_800));
        assert_eq!(duration_seconds("24"), Some(86_400));
        assert_eq!(duration_seconds("0"), Some(0));
        assert_eq!(duration_seconds("2x"), None);
        assert_eq!(duration_seconds(""), None);
    }

    #[test]
    fn table_patterns_with_negation() {
        let listing = "sales_order\tBASE TABLE\nsales_sequence_1\tBASE TABLE\nsales_view\tVIEW\nproduct\tBASE TABLE\n";
        let pats = vec!["!sales_sequence_*".to_string(), "sales_*".to_string()];
        assert_eq!(match_tables(listing, &pats), ["sales_order"]);
    }

    const SHOP_TABLES: &str = "sales_order\tBASE TABLE\nsales_order_grid\tBASE TABLE\nquote\tBASE TABLE\nquote_item\tBASE TABLE\ncustomer_entity\tBASE TABLE\ncustomer_visitor\tBASE TABLE\nreport_viewed\tBASE TABLE\nreport_view_v\tVIEW\ncore_config_data\tBASE TABLE\n";

    const MAGENTO_TABLES: &str = "sales_order\tBASE TABLE\nsales_order_status\tBASE TABLE\nsales_order_status_label\tBASE TABLE\nsales_sequence_meta\tBASE TABLE\nsales_sequence_profile\tBASE TABLE\nsequence_order_1\tBASE TABLE\nquote\tBASE TABLE\nreport_event\tBASE TABLE\nreport_event_types\tBASE TABLE\ncustomer_log\tBASE TABLE\ncore_config_data\tBASE TABLE\n";

    fn pats(words: &[&str]) -> Vec<String> {
        words.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn seed_wildcards_match_base_tables_never_views() {
        assert_eq!(
            match_tables(
                SHOP_TABLES,
                &pats(&["report_*", "customer_visitor", "quote*", "sales_*"])
            )
            .join(" "),
            "sales_order sales_order_grid quote quote_item customer_visitor report_viewed",
            "seed: wildcards match base tables, views never"
        );
        assert_eq!(
            match_tables(SHOP_TABLES, &pats(&["customer_visitor"])).join(" "),
            "customer_visitor",
            "seed: a name without a wildcard matches only itself"
        );
    }

    #[test]
    fn seed_exclusions_remove_what_they_match() {
        let all = pats(&[
            "sales_*",
            "quote*",
            "report_*",
            "customer_visitor",
            "customer_log",
            "!sales_order_status*",
            "!sales_sequence_*",
            "!report_event_types",
        ]);
        assert_eq!(
            match_tables(MAGENTO_TABLES, &all).join(" "),
            "sales_order quote report_event customer_log",
            "exclusions: order statuses, sequences and report event types keep their rows"
        );
        let first = pats(&["!sales_order_status*", "!sales_sequence_*", "sales_*"]);
        assert_eq!(
            match_tables(MAGENTO_TABLES, &first).join(" "),
            "sales_order",
            "exclusions: the order of the patterns does not matter"
        );
        assert_eq!(
            match_tables(MAGENTO_TABLES, &pats(&["!sales_*"])).join(" "),
            "",
            "exclusions: only ! patterns trim nothing"
        );
    }

    #[test]
    fn seed_list_is_normalised() {
        let mut vars = std::collections::BTreeMap::new();
        crate::settings::apply_legacy(
            "WTO_DB_CLONE_SCHEMA_ONLY=\"  sales_*  quote* report_* customer_visitor quote*\"\n",
            &mut vars,
        );
        let s = Settings {
            vars,
            mode: crate::settings::DbMode::Clone,
            source: PathBuf::new(),
            image: None,
            services: None,
            domains: None,
        };
        assert_eq!(
            seed_list(&s),
            "customer_visitor quote* report_* sales_*",
            "seed: the list is normalised (sorted, unique, not globbed)"
        );
    }

    #[test]
    fn seed_durations() {
        let got: Vec<String> = ["24h", "3d", "0", "2", "30m"]
            .iter()
            .map(|d| duration_seconds(d).map_or_else(|| "none".into(), |n| n.to_string()))
            .collect();
        assert_eq!(got.join(" "), "86400 259200 0 7200 1800", "seed: durations");
        assert_eq!(duration_seconds("soon"), None, "seed: a bad duration fails");
    }

    #[test]
    fn age_texts() {
        assert_eq!(age_text(30), "under a minute");
        assert_eq!(age_text(3 * 86_400 + 4 * 3600), "3d 4h");
    }
}
