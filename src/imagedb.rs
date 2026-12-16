use crate::apply::Ctx;
use crate::dbstep::DbOutcome;
use crate::lock;
use crate::proc::{CONTAINER_START, Cmd, LONG, SHORT};
use crate::settings::Settings;
use crate::{docker, fsx, git, glob, hashing, hosts, out};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

const DATADIR: &str = "/lazy-tree/data";
const SEED_FORMAT: u32 = 7;
const SYSTEM_TABLESPACE: &str = "--innodb-data-file-path=ibdata1:5M:autoextend";
const AUTOEXTEND: &str = "--innodb-autoextend-increment=1";
const REDO_CAPACITY: &str = "8388608";
const LISTING_CAP: usize = 200_000;
pub const SPARE_LABEL: &str = "lazy-tree.spare";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageCfg {
    pub source: String,
    #[serde(default)]
    pub source_dir: Option<String>,
    #[serde(default = "default_engine")]
    pub engine: String,
    #[serde(default = "default_loader")]
    pub loader: String,
    #[serde(default = "default_db")]
    pub name: String,
    #[serde(default = "default_db")]
    pub user: String,
    #[serde(default = "default_db")]
    pub password: String,
    #[serde(default = "default_buffer_pool")]
    pub buffer_pool: String,
    #[serde(default = "default_cpus")]
    pub cpus: String,
    #[serde(default)]
    pub schema_only: Vec<String>,
    #[serde(default)]
    pub skip_data_file: Option<String>,
    #[serde(default)]
    pub post_seed: Vec<String>,
    #[serde(default)]
    pub post_seed_files: Vec<String>,
    #[serde(default = "default_loader_args")]
    pub loader_args: Vec<String>,
    #[serde(default = "default_load_timeout")]
    pub load_timeout_minutes: u64,
    #[serde(default)]
    pub spare: bool,
}

fn default_engine() -> String {
    "mirror.gcr.io/library/mysql:8.0".into()
}
fn default_loader() -> String {
    "mydumper/mydumper:latest".into()
}
fn default_db() -> String {
    "db".into()
}
fn default_buffer_pool() -> String {
    "32M".into()
}
fn default_cpus() -> String {
    "2".into()
}
fn default_loader_args() -> Vec<String> {
    vec!["--skip-triggers".into(), "--skip-post".into()]
}
fn default_load_timeout() -> u64 {
    90
}

pub fn config(s: &Settings) -> Result<ImageCfg> {
    let table = s
        .image
        .clone()
        .context("db.mode = \"image\" needs an [image] section in .lazy-tree.toml")?;
    toml::Value::Table(table)
        .try_into()
        .context("invalid [image] section in .lazy-tree.toml")
}

fn server_flags(buffer_pool: &str) -> Vec<String> {
    let mut f = vec![
        format!("--datadir={DATADIR}"),
        format!("--innodb-buffer-pool-size={buffer_pool}"),
        SYSTEM_TABLESPACE.to_string(),
        AUTOEXTEND.to_string(),
        format!("--innodb-redo-log-capacity={REDO_CAPACITY}"),
    ];
    f.extend(
        [
            "--skip-log-bin",
            "--performance-schema=OFF",
            "--innodb-doublewrite=OFF",
            "--max-allowed-packet=1G",
            "--max-connections=64",
            "--table-open-cache=512",
            "--table-definition-cache=1024",
            "--innodb-log-buffer-size=4M",
            "--thread-cache-size=4",
            "--tmp-table-size=16M",
            "--max-heap-table-size=16M",
            "--innodb-change-buffering=none",
            "--innodb-buffer-pool-dump-at-shutdown=OFF",
            "--innodb-buffer-pool-load-at-startup=OFF",
            "--innodb-read-io-threads=1",
            "--innodb-write-io-threads=1",
            "--innodb-purge-threads=1",
            "--innodb-page-cleaners=1",
            "--event-scheduler=OFF",
        ]
        .map(String::from),
    );
    f
}

fn seed_flags() -> Vec<String> {
    [
        "--skip-log-bin",
        "--performance-schema=OFF",
        "--innodb-buffer-pool-size=1G",
        "--innodb-redo-log-capacity=128M",
        "--innodb-flush-log-at-trx-commit=0",
        "--innodb-doublewrite=OFF",
        "--innodb-change-buffering=none",
        "--innodb-buffer-pool-dump-at-shutdown=OFF",
        "--max-allowed-packet=1G",
    ]
    .iter()
    .map(|f| (*f).to_string())
    .chain([
        format!("--datadir={DATADIR}"),
        SYSTEM_TABLESPACE.to_string(),
        AUTOEXTEND.to_string(),
    ])
    .collect()
}

pub fn project(root: &Path) -> String {
    let p = git::primary_root(root).unwrap_or_else(|| root.to_path_buf());
    crate::ddev::base_name(&p)
}

fn repo_file(root: &Path, rel: &str) -> Result<String> {
    fsx::read_capped(&crate::settings::repo_file(root, rel))
}

fn local_id(image: &str) -> Option<String> {
    docker::cmd()
        .args(["image", "inspect", "--format", "{{.Id}}", image])
        .text()
        .ok()
        .filter(|id| !id.is_empty())
}

pub fn seed_tag(root: &Path, cfg: &ImageCfg, known_id: Option<String>) -> Result<String> {
    let source_id = known_id
        .ok_or(())
        .or_else(|()| {
            docker::cmd()
                .args(["manifest", "inspect", &cfg.source])
                .text()
                .map(|m| hashing::sha256_hex(m.as_bytes()))
        })
        .with_context(|| format!("cannot find {}; log in to its registry", cfg.source))?;
    let recipe = serde_json::json!({
        "format": SEED_FORMAT,
        "engine": cfg.engine,
        "source": source_id,
        "source_dir": cfg.source_dir,
        "name": cfg.name,
        "user": cfg.user,
        "schema_only": cfg.schema_only,
        "post_seed": cfg.post_seed,
        "skip_data": cfg.skip_data_file.as_ref().map(|f| repo_file(root, f)).transpose()?,
        "post_seed_files": cfg.post_seed_files.iter().map(|f| repo_file(root, f)).collect::<Result<Vec<_>>>()?,
        "loader_args": cfg.loader_args,
    });
    let key: String = hashing::sha256_hex(recipe.to_string().as_bytes())
        .chars()
        .take(12)
        .collect();
    Ok(format!("lazy-tree/{}-seed:{key}", project(root)))
}

pub struct Cleanup {
    pub containers: Vec<String>,
    pub networks: Vec<String>,
    pub images: Vec<String>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        for c in &self.containers {
            let _ = docker::run(&["rm", "-f", "-v", c]);
        }
        for n in &self.networks {
            let _ = docker::run(&["network", "rm", n]);
        }
        for i in &self.images {
            let _ = docker::run(&["rmi", i]);
        }
    }
}

pub fn pull(image: &str) -> Result<()> {
    out::log(&format!("pull {image}"));
    docker::cmd()
        .args(["pull", "-q", image])
        .timeout(LONG)
        .check()
}

fn find_dump_dir(cfg: &ImageCfg, src: &str) -> Result<String> {
    if let Some(d) = &cfg.source_dir {
        return Ok(d.clone());
    }
    let volumes = docker::cmd()
        .args([
            "image",
            "inspect",
            "--format",
            "{{json .Config.Volumes}}",
            &cfg.source,
        ])
        .text()?;
    let volumes: serde_json::Value = serde_json::from_str(&volumes).unwrap_or_default();
    let roots: Vec<String> = volumes
        .as_object()
        .map_or_default(|o| o.keys().cloned().collect());
    if roots.is_empty() {
        bail!("{} declares no volume; set image.source_dir", cfg.source);
    }
    let script: String = roots
        .iter()
        .map(|r| {
            format!("for d in {r} {r}/*; do if [ -f \"$d/metadata\" ]; then echo \"$d\"; fi; done;")
        })
        .collect::<Vec<_>>()
        .concat();
    let found = docker::cmd()
        .args([
            "run",
            "--rm",
            "--volumes-from",
            src,
            "--entrypoint",
            "sh",
            &cfg.loader,
            "-c",
            &script,
        ])
        .text()?;
    found
        .lines()
        .next()
        .map(String::from)
        .context("no mydumper metadata file in the source image; set image.source_dir")
}

fn valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

pub fn parse_listing(listing: &str) -> Result<(String, Vec<String>)> {
    let mut dbs = BTreeSet::new();
    let mut tables = Vec::new();
    for name in listing.lines().take(LISTING_CAP) {
        let Some((stem, _)) = name.split_once("-schema.sql") else {
            continue;
        };
        let Some((db, table)) = stem.split_once('.') else {
            continue;
        };
        if !valid_ident(db) || !valid_ident(table) {
            continue;
        }
        dbs.insert(db.to_string());
        tables.push(table.to_string());
    }
    if dbs.len() != 1 {
        bail!("expected one database in the dump, found {dbs:?}");
    }
    Ok((dbs.into_iter().next().unwrap_or_default(), tables))
}

fn skipped_tables(root: &Path, cfg: &ImageCfg, tables: &[String]) -> Result<Vec<String>> {
    let mut skip: Vec<String> = tables
        .iter()
        .filter(|t| {
            let neg = cfg
                .schema_only
                .iter()
                .filter_map(|p| p.strip_prefix('!'))
                .any(|p| glob::matches(p, t));
            !neg && cfg
                .schema_only
                .iter()
                .filter(|p| !p.starts_with('!'))
                .any(|p| glob::matches(p, t))
        })
        .cloned()
        .collect();
    if let Some(file) = &cfg.skip_data_file {
        for line in repo_file(root, file)?.lines().map(str::trim) {
            if valid_ident(line)
                && tables.iter().any(|t| t == line)
                && !skip.iter().any(|s| s == line)
            {
                skip.push(line.to_string());
            }
        }
    }
    Ok(skip)
}

fn mysql_root(container: &str, database: &str, sql: &str) -> Result<String> {
    docker::cmd()
        .args([
            "exec",
            "-i",
            container,
            "mysql",
            "-h127.0.0.1",
            "-uroot",
            "-proot",
            "-N",
            "-B",
            database,
        ])
        .stdin(sql)
        .timeout(LONG)
        .text()
}

fn wait_ready(container: &str, secs: u64) -> Result<()> {
    let ok = docker::wait_until(secs, || mysql_root(container, "mysql", "SELECT 1").is_ok());
    if ok {
        return Ok(());
    }
    let logs = docker::cmd()
        .args(["logs", "--tail", "20", container])
        .run()
        .map_or_default(|o| o.err_text());
    bail!("{container} not ready after {secs}s:\n{logs}")
}

const UNDO_SPACES: [&str; 2] = ["innodb_undo_001", "innodb_undo_002"];
const UNDO_SPARE: &str = "lt_undo_swap";
const UNDO_WAIT_SECS: u64 = 120;

fn undo_empty(server: &str, space: &str) -> bool {
    mysql_root(
        server,
        "mysql",
        &format!("SELECT STATE FROM information_schema.INNODB_TABLESPACES WHERE NAME = '{space}'"),
    )
    .is_ok_and(|state| state.trim() == "empty")
}

fn cycle_undo(server: &str, space: &str) -> bool {
    mysql_root(
        server,
        "mysql",
        &format!("ALTER UNDO TABLESPACE {space} SET INACTIVE"),
    )
    .is_ok()
        && docker::wait_until(UNDO_WAIT_SECS, || undo_empty(server, space))
}

fn shrink_undo(server: &str) {
    let created = mysql_root(
        server,
        "mysql",
        &format!(
            "SET GLOBAL innodb_undo_log_truncate = ON; CREATE UNDO TABLESPACE {UNDO_SPARE} ADD DATAFILE '{UNDO_SPARE}.ibu'"
        ),
    );
    if created.is_err() {
        return;
    }
    for space in UNDO_SPACES {
        let _ = cycle_undo(server, space);
        let _ = mysql_root(
            server,
            "mysql",
            &format!("ALTER UNDO TABLESPACE {space} SET ACTIVE"),
        );
    }
    if cycle_undo(server, UNDO_SPARE) {
        let _ = mysql_root(
            server,
            "mysql",
            &format!("DROP UNDO TABLESPACE {UNDO_SPARE}"),
        );
    }
}

struct Build<'a> {
    cfg: &'a ImageCfg,
    root: &'a Path,
    src: String,
    server: String,
    net: String,
}

impl Build<'_> {
    fn start_server(&self) -> Result<()> {
        let c = self.cfg;
        let mut cmd =
            docker::cmd().args(["run", "-d", "--name", &self.server, "--network", &self.net]);
        for e in [
            "MYSQL_ROOT_PASSWORD=root".to_string(),
            format!("MYSQL_DATABASE={}", c.name),
            format!("MYSQL_USER={}", c.user),
            format!("MYSQL_PASSWORD={}", c.password),
        ] {
            cmd = cmd.arg("-e").arg(e);
        }
        cmd.arg(&c.engine)
            .args(seed_flags())
            .timeout(CONTAINER_START)
            .check()?;
        wait_ready(&self.server, 180)
    }

    fn load(&self, dump_dir: &str, src_db: &str, skip: &[String]) -> Result<()> {
        let c = self.cfg;
        let removals: String = skip
            .iter()
            .map(|t| format!("rm -f /tmp/d/{src_db}.{t}.*\n"))
            .collect::<Vec<_>>()
            .concat();
        let threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZero::get)
            .to_string();
        let script = format!(
            "set -e\nmkdir -p /tmp/d\nfor f in {dump_dir}/*; do ln -s \"$f\" /tmp/d/; done\n{removals}rm -f /tmp/d/metadata\nprintf '[config]\\nhost={server}\\nuser=root\\ndatabase={name}\\n\\n[mydumper]\\n' > /tmp/d/metadata\nexec myloader -h {server} -u root -p root -d /tmp/d -B {name} --skip-create-database {args} -t {threads} -v 1",
            server = self.server,
            name = c.name,
            args = c.loader_args.join(" ")
        );
        let timeout = std::time::Duration::from_secs(c.load_timeout_minutes.saturating_mul(60));
        let volumes = format!("{}:ro", self.src);
        let out = docker::cmd()
            .args([
                "run",
                "--rm",
                "--network",
                &self.net,
                "--volumes-from",
                &volumes,
                "--entrypoint",
                "sh",
                &c.loader,
                "-c",
                &script,
            ])
            .timeout(timeout)
            .run()?;
        if out.timed_out {
            bail!(
                "myloader did not finish within {} minutes; it was stopped (raise image.load_timeout_minutes if the dump is that big)",
                c.load_timeout_minutes
            );
        }
        if !out.ok() {
            bail!("myloader failed: {}", out.err_text());
        }
        Ok(())
    }

    fn post_seed(&self) -> Result<()> {
        let c = self.cfg;
        for sql in &c.post_seed {
            out::log(&format!("post_seed {sql}"));
            mysql_root(&self.server, &c.name, sql)?;
        }
        for file in &c.post_seed_files {
            out::log(&format!("post_seed {file}"));
            mysql_root(&self.server, &c.name, &repo_file(self.root, file)?)?;
        }
        Ok(())
    }

    fn commit(&self, tag: &str) -> Result<String> {
        let c = self.cfg;
        let tables = mysql_root(
            &self.server,
            "information_schema",
            &format!(
                "SELECT COUNT(*) FROM tables WHERE table_schema='{}'",
                c.name
            ),
        )?;
        let mb = docker::text(&[
            "exec",
            &self.server,
            "du",
            "-sm",
            &format!("{DATADIR}/{}", c.name),
        ]);
        let mb = mb.split_whitespace().next().unwrap_or("?");
        let size = format!("{} tables, {mb} MB on disk", tables.trim());
        shrink_undo(&self.server);
        mysql_root(
            &self.server,
            "mysql",
            &format!(
                "SET GLOBAL innodb_redo_log_capacity = {REDO_CAPACITY}; SET GLOBAL innodb_fast_shutdown = 0"
            ),
        )?;
        docker::cmd()
            .args(["stop", "-t", "600", &self.server])
            .timeout(LONG)
            .check()?;
        let cmd = serde_json::to_string(
            &std::iter::once("mysqld".to_string())
                .chain(server_flags(&c.buffer_pool))
                .collect::<Vec<_>>(),
        )?;
        docker::cmd()
            .args(["commit", "--change"])
            .arg(format!("CMD {cmd}"))
            .arg("--change")
            .arg(format!("LABEL lazy-tree.project={}", project(self.root)))
            .args([&self.server, tag])
            .timeout(LONG)
            .check()?;
        Ok(size)
    }
}

fn build(root: &Path, cfg: &ImageCfg, tag: &str, pulled: bool) -> Result<()> {
    for image in [&cfg.engine, &cfg.loader] {
        if !docker::image_exists(image) {
            pull(image)?;
        }
    }
    let p = project(root);
    let b = Build {
        cfg,
        root,
        src: format!("lt-{p}-seed-src"),
        server: format!("lt-{p}-seed-db"),
        net: format!("lt-{p}-seed-net"),
    };
    let mut cleanup = Cleanup {
        containers: vec![b.src.clone(), b.server.clone()],
        networks: vec![b.net.clone()],
        images: Vec::new(),
    };
    for c in &cleanup.containers {
        let _ = docker::run(&["rm", "-f", "-v", c]);
    }
    let _ = docker::run(&["network", "rm", &b.net]);
    docker::cmd().args(["network", "create", &b.net]).check()?;
    docker::cmd()
        .args(["run", "--name", &b.src, &cfg.source, "true"])
        .timeout(LONG)
        .check()?;
    let dump_dir = find_dump_dir(cfg, &b.src)?;
    let listing = docker::cmd()
        .args([
            "run",
            "--rm",
            "--volumes-from",
            &b.src,
            "--entrypoint",
            "sh",
            &cfg.loader,
            "-c",
            &format!("ls {dump_dir}"),
        ])
        .text()?;
    let (src_db, tables) = parse_listing(&listing)?;
    let skip = skipped_tables(root, cfg, &tables)?;
    out::log(&format!(
        "dump {dump_dir}: {} tables in `{src_db}`, {} schema-only",
        tables.len(),
        skip.len()
    ));
    b.start_server()?;
    b.load(&dump_dir, &src_db, &skip)?;
    b.post_seed()?;
    let size = b.commit(tag)?;
    if pulled {
        cleanup.images.push(cfg.source.clone());
    }
    out::log(&format!("seed {tag}: {size}"));
    Ok(())
}

pub fn seed(root: &Path, s: &Settings, rebuild: bool) -> Result<String> {
    let cfg = config(s)?;
    let lock_path = crate::registry::path(root, "lazy-tree-image-seed").context("no git dir")?;
    let held = lock::lock_entry(&lock_path, 3600)
        .map_err(|_| anyhow::anyhow!("another seed build of this repo is running; retry"))?;
    let mut source_id = local_id(&cfg.source);
    let pulled = source_id.is_none();
    if pulled {
        pull(&cfg.source)?;
        source_id = local_id(&cfg.source);
    }
    let tag = seed_tag(root, &cfg, source_id)?;
    if docker::image_exists(&tag) && !rebuild {
        if pulled {
            let _ = docker::run(&["rmi", &cfg.source]);
        }
        held.release();
        return Ok(tag);
    }
    let started = Instant::now();
    out::log(&format!("db seed: building {tag}"));
    build(root, &cfg, &tag, pulled)?;
    out::log(&format!(
        "db seed: built in {}s",
        started.elapsed().as_secs()
    ));
    held.release();
    Ok(tag)
}

pub fn container(root: &Path) -> String {
    format!("lt-{}-db", hosts::project_name(root))
}

pub fn ensure_network() {
    if !docker::ok(&["network", "inspect", "ddev_default"]) {
        let _ = docker::run(&["network", "create", "ddev_default"]);
    }
}

fn run_db(name: &str, image: &str, cfg: &ImageCfg, label: &str) -> Result<()> {
    docker::cmd()
        .args([
            "run",
            "-d",
            "--name",
            name,
            "--network",
            "ddev_default",
            "-p",
            "127.0.0.1::3306",
            "--cpus",
            &cfg.cpus,
        ])
        .args(["--label", label, image, "mysqld"])
        .args(server_flags(&cfg.buffer_pool))
        .timeout(CONTAINER_START)
        .check()
        .with_context(|| format!("could not start {name}"))
}

pub fn spare_name(image: &str) -> String {
    format!("lt-spare-{}", image.replace(['/', ':'], "-"))
}

pub fn claims_file() -> std::path::PathBuf {
    std::env::var("WTO_STORE_ROOT")
        .ok()
        .filter(|v| !v.is_empty())
        .map_or_else(
            crate::settings::default_store_root,
            std::path::PathBuf::from,
        )
        .join("image-claims.tsv")
}

fn claim_spare(root: &Path, name: &str, image: &str) -> bool {
    if !docker::ok(&["rename", &spare_name(image), name]) {
        return false;
    }
    let file = claims_file();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    crate::registry::drop_where(&file, 0, name);
    crate::registry::append(&file, &[name, &root.display().to_string()]);
    true
}

fn refill_spare(image: &str, cfg: &ImageCfg) {
    let label = format!("{SPARE_LABEL}={image}");
    let _ = run_db(&spare_name(image), image, cfg, &label);
}

fn drop_old_spares(root: &Path, keep: &str) {
    let prefix = format!("lazy-tree/{}-seed:", project(root));
    let label = format!("label={SPARE_LABEL}");
    let format = format!("{{{{.Names}}}}\t{{{{.Label \"{SPARE_LABEL}\"}}}}");
    let rows = docker::text(&["ps", "-a", "--filter", &label, "--format", &format]);
    for (name, image) in rows.lines().filter_map(|l| l.split_once('\t')) {
        if image.starts_with(&prefix) && image != keep && name == spare_name(image) {
            let _ = docker::run(&["rm", "-f", "-v", name]);
        }
    }
}

fn current_tag(root: &Path, cfg: &ImageCfg) -> Option<String> {
    let id = local_id(&cfg.source)?;
    seed_tag(root, cfg, Some(id)).ok()
}

fn ready_now(name: &str) -> bool {
    mysql_root(name, "mysql", "SELECT 1").is_ok()
}

fn take_spare(root: &Path, cfg: &ImageCfg, name: &str) -> Result<bool> {
    let Some(tag) = current_tag(root, cfg) else {
        return Ok(false);
    };
    if !claim_spare(root, name, &tag) {
        return Ok(false);
    }
    out::log(&format!("db: {name} took over the warm spare on {tag}"));
    let ready = std::thread::scope(|scope| {
        scope.spawn(|| refill_spare(&tag, cfg));
        ready_now(name)
    });
    if !ready {
        let _ = docker::start(name);
        wait_ready(name, 120)?;
    }
    Ok(true)
}

fn fresh_container(root: &Path, s: &Settings, cfg: &ImageCfg, name: &str) -> Result<()> {
    let image = seed(root, s, false)?;
    ensure_network();
    let label = format!("lazy-tree.worktree={}", root.display());
    run_db(name, &image, cfg, &label)?;
    out::log(&format!("db: {name} is a copy-on-write layer on {image}"));
    if cfg.spare && !docker::exists(&spare_name(&image)) {
        drop_old_spares(root, &image);
        refill_spare(&image, cfg);
    }
    wait_ready(name, 120)
}

pub fn up(root: &Path, s: &Settings, fresh: bool) -> Result<String> {
    let cfg = config(s)?;
    let name = container(root);
    if fresh {
        let _ = docker::run(&["rm", "-f", "-v", &name]);
    }
    if docker::exists(&name) {
        if !docker::running(&name) && !docker::start(&name) {
            bail!("could not start {name}");
        }
        wait_ready(&name, 120)?;
    } else if !(cfg.spare && take_spare(root, &cfg, &name)?) {
        fresh_container(root, s, &cfg, &name)?;
    }
    Ok(name)
}

pub fn host_port(name: &str) -> Option<String> {
    let mapped = Cmd::new("docker")
        .args(["port", name, "3306/tcp"])
        .timeout(SHORT)
        .text()
        .ok()?;
    mapped
        .lines()
        .next()
        .and_then(|l| l.rsplit(':').next())
        .map(String::from)
}

pub fn apply(ctx: &mut Ctx, o: &mut DbOutcome, reclone: bool) -> Result<()> {
    if !ctx.is_worktree {
        return Ok(());
    }
    let cfg = config(&ctx.settings)?;
    let c = up(&ctx.root, &ctx.settings, reclone)?;
    o.container.clone_from(&c);
    o.db_name.clone_from(&cfg.name);
    ctx.settings.set("WTO_SHARED_DB_USER", cfg.user.clone());
    ctx.settings
        .set("WTO_SHARED_DB_PASSWORD", cfg.password.clone());
    crate::dbstep::on_own_container(ctx, o, &c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mydumper_listing() {
        let listing = "app-schema-create.sql.gz\napp.order-schema.sql.gz\napp.order.00000.sql.gz\napp.order-metadata\napp.product-schema.sql.zst\nmetadata\n";
        let (db, tables) = parse_listing(listing).unwrap();
        assert_eq!(db, "app");
        assert_eq!(tables, ["order", "product"]);
    }
}
