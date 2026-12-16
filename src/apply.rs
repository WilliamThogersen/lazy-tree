use crate::dbstep::{self, DbOutcome};
use crate::settings::{self, DbMode, Settings};
use crate::{
    cleanup, compose, ddev, deps, files, fsx, git, hosts, magento, mutagen, out, rabbit, redis,
    render,
};
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

pub struct Ctx {
    pub root: PathBuf,
    pub primary: PathBuf,
    pub settings: Settings,
    pub opted_in: bool,
    pub is_worktree: bool,
    pub project_name: String,
    pub base_name: String,
    pub project_type: String,
    pub host_map: Vec<(String, String)>,
    pub name_cfg: String,
}

impl Ctx {
    pub fn env_rel(&self) -> String {
        let v = self.settings.text("WTO_DB_ENV_FILE");
        if v.is_empty() { ".env".into() } else { v }
    }
}

#[derive(Default, Clone)]
pub struct Options {
    pub mode: Option<String>,
    pub reclone: bool,
}

const MODE_CHOICES: &str = "off, isolated, primary, primary-ddev, clone, image or default";

const IGNORE_FILE: &str = ".lazy-tree-ignore";
const MAX_FOREIGN_MARKERS: usize = 16;

pub fn foreign_marker(root: &Path) -> Option<String> {
    if root.join(IGNORE_FILE).is_file() {
        return Some(IGNORE_FILE.to_string());
    }
    let listed = std::env::var("LAZY_TREE_FOREIGN_MARKERS").unwrap_or_default();
    listed
        .split(':')
        .map(str::trim)
        .filter(|m| !m.is_empty() && !m.starts_with('/') && !m.split('/').any(|p| p == ".."))
        .take(MAX_FOREIGN_MARKERS)
        .find(|m| root.join(m).is_file())
        .map(str::to_string)
}

fn resolve_root(target: &Path) -> Result<Option<PathBuf>> {
    if !target.is_dir() {
        bail!("no such directory: {}", target.display());
    }
    let Some(root) = git::toplevel(target) else {
        return Ok(None);
    };
    if !root.join(".ddev").is_dir() && settings::config_file(&root).is_none() {
        return Ok(None);
    }
    if let Some(marker) = foreign_marker(&root) {
        out::log(&format!(
            "{} is managed by another tool ({marker} exists), left alone",
            root.display()
        ));
        return Ok(None);
    }
    Ok(Some(root))
}

fn checked_override(root: &Path, opts: &Options) -> Result<Option<String>> {
    let Some(mode) = opts.mode.clone() else {
        return Ok(None);
    };
    if mode != "default" && DbMode::parse(&mode).is_none() {
        bail!("--db-mode must be {MODE_CHOICES} (got: {mode})");
    }
    if mode == "default" {
        settings::save_checkout_mode(root, "default");
        return Ok(None);
    }
    Ok(Some(mode))
}

pub fn context(root: &Path, mode_override: Option<&str>) -> Result<Option<Ctx>> {
    let is_worktree = git::is_linked_worktree(root);
    let (mut s, opted_in) = match settings::load(root)? {
        Some(s) => (s, true),
        None if is_worktree => (settings::not_opted_in(root)?, false),
        None => return Ok(None),
    };
    if let Some(m) = mode_override {
        s.mode = DbMode::parse(m).unwrap_or(DbMode::Off);
        s.set("WTO_DB_MODE", m);
        s.vars.remove("WTO_SHARED_DB_CONTAINER");
        settings::default_container(root, &mut s);
    }
    Ok(Some(Ctx {
        primary: git::primary_root(root).unwrap_or_else(|| root.to_path_buf()),
        root: root.to_path_buf(),
        settings: s,
        opted_in,
        is_worktree,
        project_name: hosts::project_name(root),
        base_name: ddev::base_name(root),
        project_type: ddev::project_type(root),
        host_map: Vec::new(),
        name_cfg: String::new(),
    }))
}

fn reclaim_name(ctx: &Ctx) -> Result<()> {
    if !crate::proc::on_path("ddev") {
        return Ok(());
    }
    let recorded = ddev::approot_of(&ctx.project_name).map(PathBuf::from);
    let Some(recorded) = recorded.filter(|r| *r != ctx.root) else {
        return Ok(());
    };
    if recorded.is_dir() {
        bail!(
            "ddev project '{}' is registered to {}, which still exists.\n  Run lazy-tree ddev apply there first, or 'ddev stop --unlist {}' if that entry is wrong.",
            ctx.project_name,
            recorded.display(),
            ctx.project_name
        );
    }
    out::log(&format!(
        "reclaiming project name '{}' from missing path {}",
        ctx.project_name,
        recorded.display()
    ));
    let _ = crate::proc::Cmd::new("ddev")
        .args(["stop", "--unlist", &ctx.project_name])
        .run();
    Ok(())
}

fn names_and_hosts(ctx: &mut Ctx) {
    ctx.name_cfg = render::name_cfg(ctx);
    render::write_name_cfg(ctx);
    if !ctx.is_worktree {
        return;
    }
    ctx.host_map = hosts::host_map(&ctx.root);
    let text: String = ctx
        .host_map
        .iter()
        .map(|(a, b)| format!("{a} {b}\n"))
        .collect::<Vec<_>>()
        .concat();
    if let Some(f) = hosts::host_map_path(&ctx.root) {
        let _ = std::fs::write(f, text);
    }
    let shown: Vec<String> = ctx
        .host_map
        .iter()
        .map(|(a, b)| format!("{a} -> {b}"))
        .collect();
    out::log(&format!("hostnames: {}", shown.join(", ")));
}

fn restore_services(ctx: &Ctx, o: &DbOutcome) {
    if ctx.is_worktree && !o.shared.redis {
        redis::restore(&ctx.root);
    }
    if ctx.is_worktree && !o.shared.rabbit {
        rabbit::restore(&ctx.root, false);
    }
}

fn finish_search_and_ports(ctx: &Ctx, o: &mut DbOutcome) {
    if ctx.settings.mode == DbMode::Off {
        fsx::remove_file(&compose::pma_path(&ctx.root));
    }
    if o.search_off && !o.compose.idle_written {
        let off =
            compose::write_idle_override(&ctx.root, &["opensearch".into(), "elasticsearch".into()]);
        o.compose.idle_written = !off.is_empty();
        if !off.is_empty() {
            out::log(&format!(
                "search is not used here (SHOPWARE_ES_ENABLED off): switched off {}",
                off.join(" ")
            ));
        }
    }
    if !o.compose.idle_written {
        fsx::remove_file(&compose::idle_path(&ctx.root));
    }
    let mut reset = Vec::new();
    let mut desc = Vec::new();
    if ctx.is_worktree && ctx.settings.text("WTO_RESET_PORTS") != "0" {
        let idle = compose::idle_services(&ctx.root);
        for (svc, ports) in compose::fixed_port_services(&ctx.root) {
            if idle.contains(&svc) {
                continue;
            }
            desc.push(format!("{svc} ({ports})"));
            reset.push(svc);
        }
    }
    compose::write_ports_override(&ctx.root, &reset);
    if !desc.is_empty() {
        out::log(&format!(
            "host ports: dropped in this worktree, the primary publishes them: {}",
            desc.join(" ")
        ));
    }
}

fn run_plain(ctx: &Ctx, opts: &Options) -> Result<()> {
    if ctx.is_worktree && ctx.settings.mode != DbMode::Off {
        out::warn(&format!(
            "db.mode = \"{}\" needs DDEV; without it, add the database as a [[service]] (see docs/config.md)",
            ctx.settings.mode.as_str()
        ));
    }
    let mut mounts: Vec<String> = Vec::new();
    deps::unshare_old_links(ctx);
    deps::shared(ctx, &mut mounts)?;
    files::from_primary(ctx, &mut mounts);
    let started = if ctx.is_worktree {
        let env = ctx.env_rel();
        let started = crate::services::apply(&ctx.root, &ctx.settings, &env, opts.reclone)?.started;
        crate::domains::apply(
            &ctx.root,
            &ctx.settings,
            &ctx.host_map,
            &crate::domains::Target::Unavailable(
                "this checkout has no DDEV database; set service and exec in [domains] to name a [[service]]",
            ),
        )?;
        started
    } else {
        0
    };
    out::log(&format!(
        "applied: deps={} services={started}",
        mounts.len()
    ));
    Ok(())
}

fn domain_target<'a>(ctx: &Ctx, o: &'a DbOutcome) -> crate::domains::Target<'a> {
    use crate::domains::Target;
    match ctx.settings.mode {
        DbMode::Image if !o.container.is_empty() => Target::Mysql {
            container: &o.container,
            db: &o.db_name,
        },
        DbMode::Clone => Target::Unavailable(
            "db.mode clone starts the worktree's database with ddev start, after lazy-tree runs; use db.mode image",
        ),
        DbMode::Off => Target::Unavailable(
            "db.mode off: DDEV's own database is not running when lazy-tree runs; use db.mode image",
        ),
        _ => Target::Unavailable(
            "this db.mode shares one database between worktrees, so rewriting it would change the others; use db.mode image",
        ),
    }
}

fn ddev_services(ctx: &Ctx, o: &mut dbstep::DbOutcome, reclone: bool) -> Result<()> {
    if ctx.is_worktree {
        let env = ctx.env_rel();
        o.services = crate::services::apply(&ctx.root, &ctx.settings, &env, reclone)?;
        if o.services.started > 0 {
            out::log(&format!(
                "services: {} running on their seeds",
                o.services.started
            ));
        }
        o.compose.omit_db |= o.services.replaces_db();
    }
    let replaced = crate::compose::write_services_override(&ctx.root, &o.services.other_replaced());
    if !replaced.is_empty() {
        out::log(&format!(
            "switched off in this worktree: {} (its [[service]] is used)",
            replaced.join(" ")
        ));
    }
    Ok(())
}

fn drop_foreign_routes(ctx: &Ctx) {
    if !ctx.is_worktree {
        return;
    }
    for file in ddev::foreign_routes(&ctx.root, &ctx.project_name) {
        fsx::remove_file(&file);
        out::log(&format!(
            "removed {}: another project's routes, which make ddev start wait a minute",
            file.display()
        ));
    }
}

fn finish_worktree(ctx: &Ctx) -> Result<()> {
    if ctx.is_worktree {
        cleanup::register_nested(&ctx.root, &ctx.project_name)?;
    }
    Ok(())
}

pub fn run(target: &Path, opts: &Options) -> Result<()> {
    let Some(root) = resolve_root(target)? else {
        return Ok(());
    };
    let mode_override = checked_override(&root, opts)?;
    let Some(mut ctx) = context(&root, mode_override.as_deref())? else {
        return Ok(());
    };
    if !root.join(".ddev").is_dir() {
        return run_plain(&ctx, opts);
    }
    mutagen::ensure_git_exclude(&root);
    if ctx.is_worktree {
        cleanup::project_register(&root, &ctx.project_name);
    }
    names_and_hosts(&mut ctx);
    reclaim_name(&ctx)?;
    drop_foreign_routes(&ctx);
    let mut mounts: Vec<String> = Vec::new();
    deps::unshare_old_links(&ctx);
    deps::shared(&ctx, &mut mounts)?;
    deps::mount_only(&ctx, &mut mounts)?;
    files::from_primary(&ctx, &mut mounts);
    let mut o = dbstep::run(&mut ctx, opts.reclone)?;
    ddev_services(&ctx, &mut o, opts.reclone)?;
    dbstep::domains(&ctx, &o)?;
    if ctx.is_worktree {
        crate::domains::apply(
            &ctx.root,
            &ctx.settings,
            &ctx.host_map,
            &domain_target(&ctx, &o),
        )?;
    }
    dbstep::magento_files(&ctx, &o)?;
    restore_services(&ctx, &o);
    render::local_config(&ctx, &o);
    render::deps_compose(&ctx, &mounts);
    render::hooks_config(&ctx, &o);
    finish_search_and_ports(&ctx, &mut o);
    if let Some(m) = &mode_override {
        settings::save_checkout_mode(&root, m);
        out::log(&format!(
            "db mode {m} saved for this checkout (lazy-tree ddev apply --db-mode default goes back to the repo's)"
        ));
    }
    finish_worktree(&ctx)?;
    let db = if o.db_name.is_empty() {
        String::new()
    } else {
        format!(" db={}({})", o.db_name, ctx.settings.mode.as_str())
    };
    out::log(&format!(
        "applied: project={} deps={}{db}",
        ctx.project_name,
        mounts.len()
    ));
    let _ = magento::REINDEX_FLAG;
    Ok(())
}
