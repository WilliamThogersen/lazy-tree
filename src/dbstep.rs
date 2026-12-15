use crate::apply::Ctx;
use crate::settings::{DbMode, Settings};
use crate::{
    clonedb, compose, ddev, docker, envfile, fsx, git, hosts, magento, out, rabbit, redis, shopware,
};
use anyhow::{Context, Result, bail};
use std::path::Path;

#[derive(Default)]
pub struct Shared {
    pub redis: bool,
    pub rabbit: bool,
}

#[derive(Default)]
pub struct ComposeState {
    pub omit_db: bool,
    pub idle_written: bool,
}

#[derive(Default)]
pub struct DbOutcome {
    pub db_name: String,
    pub container: String,
    pub shopware_domains: bool,
    pub magento_clone: bool,
    pub magento_engine: String,
    pub magento_search: String,
    pub magento_prefix: String,
    pub shared: Shared,
    pub compose: ComposeState,
    pub search_off: bool,
    pub services: crate::services::Applied,
}

pub fn db_name(root: &Path, s: &Settings) -> String {
    if matches!(s.mode, DbMode::PrimaryDdev | DbMode::Clone) {
        return s
            .opt("WTO_DB_NAME")
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "db".into());
    }
    let src = if s.mode == DbMode::Primary {
        git::primary_root(root).unwrap_or_else(|| root.to_path_buf())
    } else {
        root.to_path_buf()
    };
    hosts::project_name(&src)
        .replace('-', "_")
        .chars()
        .take(60)
        .collect()
}

pub fn search_unused(root: &Path, s: &Settings) -> bool {
    if ddev::project_type(root) == "magento2" {
        return false;
    }
    match s.text("WTO_SEARCH").as_str() {
        "off" | "0" | "no" => return true,
        "on" | "1" | "yes" => return false,
        _ => {}
    }
    if envfile::ddev_sets_env(root, "SHOPWARE_ES_ENABLED")
        || envfile::ddev_sets_env(root, "SHOPWARE_ADMIN_ES_ENABLED")
    {
        return false;
    }
    let Some(v) = envfile::dotenv_value(root, "SHOPWARE_ES_ENABLED") else {
        return false;
    };
    if !envfile::falsy(&v) {
        return false;
    }
    envfile::dotenv_value(root, "SHOPWARE_ADMIN_ES_ENABLED").is_none_or(|v| envfile::falsy(&v))
}

fn is_plugin_search_url(v: &str) -> bool {
    let Some(rest) = v.strip_prefix("http://ddev-") else {
        return false;
    };
    let Some(host) = rest.strip_suffix(":9200") else {
        return false;
    };
    host.ends_with("-opensearch") || host.ends_with("-elasticsearch")
}

pub fn drop_plugin_search_url(env_file: &Path) {
    if envfile::value(env_file, "OPENSEARCH_URL").is_some_and(|v| is_plugin_search_url(&v)) {
        let _ = envfile::unset(env_file, &["OPENSEARCH_URL"]);
    }
}

fn drop_search_lines(ctx: &Ctx) {
    let files = [ctx.root.join(".env.local"), ctx.root.join(ctx.env_rel())];
    for f in files {
        if !f.is_file() {
            continue;
        }
        let removed = envfile::remove_lines(&f, |l| {
            l.strip_prefix("OPENSEARCH_URL=")
                .is_some_and(is_plugin_search_url)
        });
        if removed.unwrap_or(false) {
            out::log(&format!(
                "removed OPENSEARCH_URL from {} (no longer primary-ddev)",
                fsx::name_of(&f)
            ));
        }
    }
}

fn write_db_env(ctx: &Ctx, host: &str, db: &str) -> Result<()> {
    let env_file = ctx.root.join(ctx.env_rel());
    if !env_file.is_file() {
        out::log(&format!(
            "no {} yet — database credentials not written",
            ctx.env_rel()
        ));
        return Ok(());
    }
    let s = &ctx.settings;
    let (user, pass) = (
        s.text("WTO_SHARED_DB_USER"),
        s.text("WTO_SHARED_DB_PASSWORD"),
    );
    if s.text("WTO_DB_ENV_STYLE") == "url" {
        envfile::set(
            &env_file,
            &[(
                "DATABASE_URL",
                format!("mysql://{user}:{pass}@{host}:3306/{db}"),
            )],
        )
    } else {
        envfile::set(
            &env_file,
            &[
                ("DB_CONNECTION", "mysql".into()),
                ("DB_HOST", host.into()),
                ("DB_PORT", "3306".into()),
                ("DB_DATABASE", db.into()),
                ("DB_USERNAME", user),
                ("DB_PASSWORD", pass),
            ],
        )
    }
}

fn url_host(v: &str) -> String {
    let rest = v.split_once("://").map_or(v, |(_, r)| r);
    rest.split([':', '/'])
        .next()
        .unwrap_or_default()
        .to_string()
}

fn verify_primary_env(ctx: &Ctx, want: &str) -> Result<()> {
    let rel = ctx.env_rel();
    let env_file = ctx.root.join(&rel);
    if !env_file.is_file() {
        return Ok(());
    }
    let have = if ctx.settings.text("WTO_DB_ENV_STYLE") == "url" {
        let v = envfile::value(&env_file, "DATABASE_URL").unwrap_or_default();
        let after = v.split_once('@').map_or(v.as_str(), |(_, a)| a).to_string();
        after
            .split([':', '/'])
            .next()
            .unwrap_or_default()
            .to_string()
    } else {
        envfile::value(&env_file, "DB_HOST").unwrap_or_default()
    };
    if have != want {
        let shown = if have.is_empty() { "<unset>" } else { &have };
        bail!(
            "{rel} in {} points the database at '{shown}', not the primary's '{want}'.\n  This worktree runs on the primary's database, so it must use it.\n  Fix: run `lazy-tree ddev apply` in {}, and do not rewrite the host in {rel} by hand.",
            ctx.root.display(),
            ctx.root.display()
        );
    }
    let have = url_host(&envfile::value(&env_file, "OPENSEARCH_URL").unwrap_or_default());
    let (sc, sc2) = (
        ddev::primary_container(&ctx.root, "opensearch"),
        ddev::primary_container(&ctx.root, "elasticsearch"),
    );
    let foreign = have.starts_with("ddev-")
        && (have.ends_with("-opensearch") || have.ends_with("-elasticsearch"));
    if !have.is_empty() && have != sc && have != sc2 && foreign {
        bail!(
            "{rel} in {} points OPENSEARCH_URL at '{have}', not the primary's search container ({sc} or {sc2}).\n  Fix: run ddev start in the primary so its search container is up, then run `lazy-tree ddev apply` in {}.",
            ctx.root.display(),
            ctx.root.display()
        );
    }
    Ok(())
}

fn project_search_service(root: &Path, env_file: &Path) -> Option<String> {
    let services = ddev::compose_services(root);
    let url = envfile::value(env_file, "OPENSEARCH_URL").unwrap_or_default();
    ["opensearch", "elasticsearch"]
        .iter()
        .find(|svc| services.iter().any(|s| s == *svc) || url.contains(&format!("-{svc}:")))
        .map(|s| (*s).to_string())
}

fn shopware_search(
    ctx: &Ctx,
    env_file: &Path,
    out_: &DbOutcome,
    idle: &mut Vec<String>,
) -> Result<()> {
    if out_.search_off {
        drop_plugin_search_url(env_file);
        return Ok(());
    }
    let mut sc = ["opensearch", "elasticsearch"]
        .iter()
        .map(|svc| ddev::primary_container(&ctx.root, svc))
        .find(|c| docker::running(c));
    if sc.is_none() && search_unused(&ctx.primary, &ctx.settings) {
        out::log(&format!(
            "search: the primary has search switched off, so this worktree keeps its own; set WTO_SEARCH=on in {} to use the primary's",
            ctx.primary.display()
        ));
        drop_plugin_search_url(env_file);
    } else if sc.is_none()
        && let Some(svc) = project_search_service(&ctx.root, env_file)
    {
        let c = ddev::primary_container(&ctx.root, &svc);
        out::log(&format!(
            "search: the primary's {c} is not running; run ddev start in {} so it is up (this worktree never starts its own)",
            ctx.primary.display()
        ));
        sc = Some(c);
    }
    if let Some(c) = sc {
        envfile::set(env_file, &[("OPENSEARCH_URL", format!("http://{c}:9200"))])?;
        idle.extend(["opensearch".into(), "elasticsearch".into()]);
    }
    Ok(())
}

fn shopware_env(ctx: &mut Ctx, o: &mut DbOutcome, idle: &mut Vec<String>) -> Result<()> {
    if ctx.env_rel() == ".env" {
        ctx.settings.set("WTO_DB_ENV_FILE", ".env.local");
    }
    ctx.settings.set("WTO_DB_ENV_STYLE", "url");
    let env_file = ctx.root.join(ctx.env_rel());
    if !env_file.is_file() {
        std::fs::write(&env_file, "")?;
    }
    envfile::set(
        &env_file,
        &[(
            "APP_URL",
            format!("https://{}", hosts::worktree_host(&ctx.root)),
        )],
    )?;
    let lock = ctx.primary.join("install.lock");
    if !fsx::exists_or_link(&ctx.root.join("install.lock")) && lock.is_file() {
        let _ = std::fs::copy(&lock, ctx.root.join("install.lock"));
    }
    shopware_search(ctx, &env_file, o, idle)?;
    o.shopware_domains = true;
    Ok(())
}

fn magento_search(ctx: &Ctx, c: &str, o: &mut DbOutcome, idle: &mut Vec<String>) {
    let rows =
        docker::mysql_text(c, &o.db_name, &["-B"], magento::SQL_SEARCH_READ).unwrap_or_default();
    let engine = magento::setting(&rows, "catalog/search/engine");
    let known = engine == "opensearch"
        || engine
            .strip_prefix("elasticsearch")
            .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()));
    if !known {
        let shown = if engine.is_empty() { "unset" } else { &engine };
        out::log(&format!(
            "search: the primary's catalog/search/engine is '{shown}', not elasticsearch or opensearch; this worktree keeps its own search"
        ));
        return;
    }
    let order = if engine == "opensearch" {
        ["opensearch", "elasticsearch"]
    } else {
        ["elasticsearch", "opensearch"]
    };
    let Some(sc) = order
        .iter()
        .map(|s| ddev::primary_container(&ctx.root, s))
        .find(|c| docker::exists(c))
    else {
        out::log(
            "search: the primary has no elasticsearch or opensearch container; this worktree keeps its own",
        );
        return;
    };
    let slug = git::worktree_slug(&ctx.root).unwrap_or_default();
    let prefix = magento::prefix(
        &magento::setting(&rows, &format!("catalog/search/{engine}_index_prefix")),
        &slug,
    );
    magento::search_record(&ctx.root, &prefix, &sc);
    idle.extend(["elasticsearch".into(), "opensearch".into()]);
    out::log(&format!(
        "search: {engine} on the primary's {sc}, index prefix {prefix} (drop this worktree's indices with: lazy-tree db search drop)"
    ));
    if !docker::running(&sc) {
        out::log(&format!(
            "search: the primary's {sc} is not running; run ddev start in {}, the reindex waits for it",
            ctx.primary.display()
        ));
    }
    o.magento_engine = engine;
    o.magento_search = sc;
    o.magento_prefix = prefix;
}

fn magento_env(ctx: &Ctx, c: &str, o: &mut DbOutcome, idle: &mut Vec<String>) {
    o.magento_clone = true;
    if matches!(ctx.settings.text("WTO_SEARCH").as_str(), "off" | "0" | "no") {
        out::log(
            "search: WTO_SEARCH=off, this worktree keeps its own search service and the database's search settings",
        );
    } else {
        magento_search(ctx, c, o, idle);
    }
    if magento::env_php_overrides(&ctx.root) {
        out::log(
            "magento: app/etc/env.php sets base URLs or search settings itself; those win over core_config_data, so the worktree's values may not apply",
        );
    }
}

fn prepare_primary_db(ctx: &Ctx, reclone: bool) -> Result<String> {
    let s = &ctx.settings;
    let mut c = s.text("WTO_SHARED_DB_CONTAINER");
    if c.is_empty() || c == format!("{}-shared-db", ctx.base_name) {
        c = ddev::primary_container(&ctx.root, "db");
    }
    if !docker::exists(&c) {
        bail!(
            "the database container {c} does not exist — run ddev start in {} first",
            ctx.primary.display()
        );
    }
    clonedb::unpause_stale(&ctx.root, &c)?;
    let clone = s.mode == DbMode::Clone;
    if clone && reclone {
        clonedb::drop_worktree_db(&ctx.root)?;
    }
    if clone && !docker::running(&c) {
        clonedb::clone_db(&ctx.root, s, &c)?;
    }
    if !docker::running(&c) {
        out::log(&format!("starting the primary's database container {c}"));
        if !docker::start(&c) {
            bail!(
                "could not start {c} — run ddev start in {} first",
                ctx.primary.display()
            );
        }
    }
    if !docker::wait_mysql(&c, 60) {
        bail!("database container {c} did not become ready");
    }
    if clone {
        clonedb::clone_db(&ctx.root, s, &c)?;
    }
    Ok(c)
}

fn switch_off(ctx: &Ctx, o: &mut DbOutcome, mut idle: Vec<String>) {
    let clone = matches!(ctx.settings.mode, DbMode::Clone | DbMode::Image);
    fsx::remove_file(&compose::pma_path(&ctx.root));
    if o.search_off {
        idle.extend(["opensearch".into(), "elasticsearch".into()]);
    }
    let off = compose::write_idle_override(&ctx.root, &idle);
    o.compose.idle_written = !off.is_empty();
    if ctx.settings.mode != DbMode::Clone {
        let left: Vec<String> = ddev::db_dependents(&ctx.root)
            .into_iter()
            .filter(|d| !off.contains(d))
            .collect();
        if left.is_empty() {
            o.compose.omit_db = true;
        } else {
            out::log(&format!(
                "keeping the worktree's own db container: still needed by {}",
                left.join(" ")
            ));
        }
    }
    if !off.is_empty() {
        out::log(&format!(
            "switched off in this worktree: {} (the primary's are used)",
            off.join(" ")
        ));
    }
    if !clone && let Some(url) = primary_pma_url(&ctx.root) {
        out::log(&format!("phpMyAdmin (the primary's, same data): {url}"));
    }
}

fn primary_pma_url(root: &Path) -> Option<String> {
    let p = git::primary_root(root)?;
    if !ddev::compose_services(&p).iter().any(|s| s == "phpmyadmin") {
        return None;
    }
    let text = [
        "docker-compose.phpmyadmin.yaml",
        "docker-compose.phpmyadmin.yml",
    ]
    .iter()
    .filter_map(|f| fsx::read_opt(&p.join(".ddev").join(f)))
    .collect::<String>();
    let port = text
        .lines()
        .find_map(|l| {
            l.split_once("HTTPS_EXPOSE=")
                .and_then(|(_, r)| r.split_once(':'))
                .map(|(n, _)| n.to_string())
        })
        .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| "8037".into());
    Some(format!("https://{}:{port}", hosts::worktree_host(&p)))
}

fn on_primary(ctx: &mut Ctx, o: &mut DbOutcome, reclone: bool) -> Result<()> {
    let c = prepare_primary_db(ctx, reclone)?;
    let clone = ctx.settings.mode == DbMode::Clone;
    o.db_name = db_name(&ctx.root, &ctx.settings);
    o.container.clone_from(&c);
    let host = if clone { "db".to_string() } else { c.clone() };
    ctx.settings.set("WTO_SHARED_DB_USER", "db");
    ctx.settings.set("WTO_SHARED_DB_PASSWORD", "db");
    wire_worktree(ctx, o, &c, &host)
}

pub fn on_own_container(ctx: &mut Ctx, o: &mut DbOutcome, c: &str) -> Result<()> {
    wire_worktree(ctx, o, c, c)
}

fn wire_worktree(ctx: &mut Ctx, o: &mut DbOutcome, c: &str, host: &str) -> Result<()> {
    let own_db = matches!(ctx.settings.mode, DbMode::Clone | DbMode::Image);
    let mut idle: Vec<String> = Vec::new();
    if ctx.project_type == "shopware6" {
        shopware_env(ctx, o, &mut idle)?;
    }
    if ctx.project_type == "magento2" && own_db {
        magento_env(ctx, c, o, &mut idle);
    }
    write_db_env(ctx, host, &o.db_name)?;
    verify_primary_env(ctx, host)?;
    idle.extend([
        "phpmyadmin".into(),
        "phpmyadmin_norouter".into(),
        "mydumper".into(),
    ]);
    let env_file = ctx.root.join(ctx.env_rel());
    if redis::share(ctx, &env_file) {
        o.shared.redis = true;
        idle.push("redis".into());
    }
    if rabbit::share(&ctx.root, &ctx.settings, &env_file) {
        o.shared.rabbit = true;
        idle.push("rabbitmq".into());
    }
    switch_off(ctx, o, idle);
    Ok(())
}

fn ddev_run_flags() -> Vec<String> {
    let id = |flag: &str| {
        crate::proc::Cmd::new("id")
            .arg(flag)
            .text()
            .unwrap_or_default()
    };
    let (uid, gid, user) = (id("-u"), id("-g"), id("-un"));
    vec![
        "--user".into(),
        format!("{uid}:{gid}"),
        "-e".into(),
        format!("DDEV_UID={uid}"),
        "-e".into(),
        format!("DDEV_GID={gid}"),
        "-e".into(),
        format!("USER={user}"),
        "-e".into(),
        format!("HOME=/home/{user}"),
        "-e".into(),
        "IS_DDEV_PROJECT=true".into(),
        "-e".into(),
        "DDEV_DATABASE_FAMILY=mysql".into(),
    ]
}

fn ensure_shared_container(s: &Settings, c: &str) -> Result<()> {
    if !docker::ok(&["network", "inspect", "ddev_default"]) {
        let _ = docker::run(&["network", "create", "ddev_default"]);
    }
    if docker::exists(c) {
        if !docker::running(c) {
            docker::start(c);
        }
        return Ok(());
    }
    let image = s.text("WTO_SHARED_DB_IMAGE");
    if !docker::image_exists(&image) {
        out::log(&format!("pulling {image} (not present locally)"));
        if !docker::cmd()
            .args(["pull", &image])
            .timeout(crate::proc::LONG)
            .ok()
        {
            bail!(
                "could not pull {image}.\n  Set db.image in .lazy-tree.toml (or WTO_SHARED_DB_IMAGE) to an image you already have."
            );
        }
    }
    let flags = if image.contains("ddev-dbserver") {
        ddev_run_flags()
    } else {
        Vec::new()
    };
    out::log(&format!("starting shared database container {c} ({image})"));
    docker::cmd()
        .args([
            "run",
            "-d",
            "--name",
            c,
            "--network",
            "ddev_default",
            "--restart",
            "unless-stopped",
            "-e",
            "MYSQL_ROOT_PASSWORD=root",
        ])
        .args(flags)
        .arg("-v")
        .arg(format!("{c}-data:/var/lib/mysql"))
        .arg(&image)
        .check()
        .with_context(|| format!("could not start {c}"))
}

fn standalone_pma(s: &Settings, c: &str) {
    if s.opt("WTO_SHARED_DB_PHPMYADMIN").is_some_and(|v| v != "1") {
        return;
    }
    let pma = format!("{c}-phpmyadmin");
    if docker::exists(&pma) {
        if !docker::running(&pma) {
            docker::start(&pma);
        }
        return;
    }
    let image = s
        .opt("WTO_PHPMYADMIN_IMAGE")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "phpmyadmin:5".into());
    let port = s
        .opt("WTO_PHPMYADMIN_PORT")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "8136".into());
    if !docker::image_exists(&image) {
        out::log(
            "phpmyadmin image is not present locally; skipping (set db.phpmyadmin = false to silence)",
        );
        return;
    }
    out::log(&format!("starting {pma} on http://localhost:{port}"));
    let host = format!("PMA_HOST={c}");
    let publish = format!("{port}:80");
    let started = docker::ok(&[
        "run",
        "-d",
        "--name",
        &pma,
        "--network",
        "ddev_default",
        "--restart",
        "unless-stopped",
        "-e",
        &host,
        "-e",
        "PMA_PORT=3306",
        "-e",
        "PMA_USER=root",
        "-e",
        "PMA_PASSWORD=root",
        "-e",
        "UPLOAD_LIMIT=4000M",
        "-p",
        &publish,
        &image,
    ]);
    if !started {
        out::log(&format!("could not start {pma} — carrying on without it"));
    }
}

fn shared_container(ctx: &Ctx, o: &mut DbOutcome) -> Result<()> {
    let s = &ctx.settings;
    o.db_name = db_name(&ctx.root, s);
    let c = s.text("WTO_SHARED_DB_CONTAINER");
    o.container.clone_from(&c);
    ensure_shared_container(s, &c)?;
    if !docker::wait_mysql(&c, 60) {
        bail!("shared database container {c} did not become ready");
    }
    let (db, user, pass) = (
        &o.db_name,
        s.text("WTO_SHARED_DB_USER"),
        s.text("WTO_SHARED_DB_PASSWORD"),
    );
    let sql = format!(
        "CREATE DATABASE IF NOT EXISTS `{db}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;\nCREATE USER IF NOT EXISTS '{user}'@'%' IDENTIFIED BY '{pass}';\nGRANT ALL PRIVILEGES ON `{db}`.* TO '{user}'@'%';\nFLUSH PRIVILEGES;\n"
    );
    docker::cmd()
        .args(["exec", "-i", &c, "mysql", "-uroot", "-proot"])
        .stdin(sql)
        .check()?;
    if !compose::write_pma_override(&ctx.root, &c) {
        standalone_pma(s, &c);
    }
    write_db_env(ctx, &c, &o.db_name)
}

pub fn run(ctx: &mut Ctx, reclone: bool) -> Result<DbOutcome> {
    let mut o = DbOutcome {
        search_off: search_unused(&ctx.root, &ctx.settings),
        ..DbOutcome::default()
    };
    let mode = ctx.settings.mode;
    if !matches!(mode, DbMode::PrimaryDdev | DbMode::Clone) && ctx.is_worktree {
        drop_search_lines(ctx);
    }
    match mode {
        DbMode::PrimaryDdev | DbMode::Clone if ctx.is_worktree => on_primary(ctx, &mut o, reclone)?,
        DbMode::PrimaryDdev | DbMode::Clone | DbMode::Off => {}
        DbMode::Isolated | DbMode::Primary => shared_container(ctx, &mut o)?,
        DbMode::Image => crate::imagedb::apply(ctx, &mut o, reclone)?,
    }
    Ok(o)
}

pub fn domains(ctx: &Ctx, o: &DbOutcome) -> Result<()> {
    if !o.shopware_domains {
        return Ok(());
    }
    let mut wt_hosts: Vec<String> = Vec::new();
    for (_, w) in &ctx.host_map {
        if !wt_hosts.contains(w) {
            wt_hosts.push(w.clone());
        }
    }
    let from: Vec<&str> = ctx.host_map.iter().map(|(h, _)| h.as_str()).collect();
    let cols = docker::mysql_text(&o.container, &o.db_name, &[], shopware::SQL_DOMAIN_COLUMNS)
        .with_context(|| format!("could not read sales_channel_domain from {}", o.container))?;
    let cols = cols.trim();
    if cols.is_empty() || cols == "NULL" {
        bail!(
            "no sales_channel_domain table in {} — is Shopware installed there?",
            o.container
        );
    }
    let sql = shopware::sql_add_domain_map(cols, &ctx.host_map);
    if ctx.settings.mode == DbMode::Clone {
        std::fs::write(clonedb::domains_sql(&ctx.root), sql)?;
        out::log(&format!(
            "sales channel domains: added for {} on ddev start (copied from {})",
            wt_hosts.join(" "),
            from.join(" ")
        ));
        return Ok(());
    }
    let n = docker::mysql_text(&o.container, &o.db_name, &[], &sql).with_context(|| {
        format!(
            "could not add the sales channel domains for {}",
            wt_hosts.join(" ")
        )
    })?;
    if ctx.settings.mode != DbMode::Image {
        for h in &wt_hosts {
            shopware::registry_add(&ctx.root, h);
        }
    }
    let count = n.lines().last().unwrap_or("0").trim().to_string();
    out::log(&format!(
        "sales channel domains: {count} on {} (copied from {})",
        wt_hosts.join(" "),
        from.join(" ")
    ));
    if count == "0" {
        out::warn(&format!(
            "no sales channel domain in {} uses {}; list the hosts the shop answers on in additional_hostnames or additional_fqdns",
            o.container,
            from.join(" ")
        ));
    }
    Ok(())
}

pub fn magento_files(ctx: &Ctx, o: &DbOutcome) -> Result<()> {
    if o.magento_clone {
        let mut text = magento::sql_urls(&ctx.host_map);
        if !o.magento_search.is_empty() {
            text.push_str(&magento::sql_search(
                &o.magento_engine,
                &o.magento_search,
                "9200",
                &o.magento_prefix,
            ));
        }
        if ctx.settings.mode == DbMode::Image {
            docker::mysql_text(&o.container, &o.db_name, &[], &text).with_context(|| {
                format!("could not rewrite the Magento settings in {}", o.container)
            })?;
            out::log(&format!(
                "magento: base URLs and cookie domain now name this worktree's hosts in {}",
                o.container
            ));
        } else {
            std::fs::write(clonedb::domains_sql(&ctx.root), text)?;
            out::log(
                "magento: base URLs and cookie domain go to this worktree's hosts in its own database on ddev start",
            );
        }
    }
    if o.magento_clone && !o.magento_search.is_empty() {
        let ids = ctx
            .settings
            .opt("WTO_MAGENTO_REINDEX")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "catalogsearch_fulltext".into());
        if !ids
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' ')
        {
            bail!("WTO_MAGENTO_REINDEX must be indexer ids separated by spaces (got: {ids})");
        }
        let host = if ctx.settings.mode == DbMode::Image {
            o.container.as_str()
        } else {
            "db"
        };
        magento::write_reindex(&ctx.root, &o.magento_prefix, &ids, &o.db_name, host);
    } else {
        fsx::remove_file(&magento::reindex_path(&ctx.root));
    }
    let keep_sql = ctx.settings.mode == DbMode::Clone && (o.shopware_domains || o.magento_clone);
    if !keep_sql {
        fsx::remove_file(&clonedb::domains_sql(&ctx.root));
    }
    Ok(())
}
