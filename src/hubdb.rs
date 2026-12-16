use crate::apply::{self, Options};
use crate::proc::{Cmd, LONG, pipe};
use crate::settings::{self, DbMode, Settings};
use crate::{clonedb, ddev, docker, git, imagedb, magento, out, shopware};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

pub struct Db {
    root: PathBuf,
    s: Settings,
    c: String,
    name: String,
    shared_by_all: bool,
}

fn load(dir: &Path) -> Result<(PathBuf, Settings)> {
    let root = git::toplevel(dir)
        .with_context(|| format!("not inside a git checkout: {}", dir.display()))?;
    if let Some(marker) = crate::apply::foreign_marker(&root) {
        bail!(
            "{} is managed by another tool ({marker} exists): lazy-tree leaves its database alone",
            root.display()
        );
    }
    let s = settings::load(&root)?
        .context("this repo has no .lazy-tree.toml or .ddev/worktree-optimizer.env")?;
    Ok((root, s))
}

pub fn sizes(dir: &Path) -> Result<()> {
    let (root, s) = load(dir)?;
    imagedb::print_sizes(&root, &s)
}

pub fn reseed(dir: &Path) -> Result<()> {
    let (root, s) = load(dir)?;
    if s.mode == DbMode::Image || s.image.is_some() {
        let tag = imagedb::seed(&root, &s, true)?;
        out::log(&format!(
            "rebuilt {tag}; lazy-tree db reclone in a worktree replaces its data with it"
        ));
        return Ok(());
    }
    if !clonedb::seed_enabled(&s) {
        bail!(
            "reseed needs WTO_DB_CLONE_SCHEMA_ONLY (db.schema_only in .lazy-tree.toml) or an [image] section"
        );
    }
    let mut src = s.text("WTO_SHARED_DB_CONTAINER");
    if src.is_empty() || src == format!("{}-shared-db", ddev::base_name(&root)) {
        src = ddev::primary_container(&root, "db");
    }
    let primary = git::primary_root(&root).unwrap_or_else(|| root.clone());
    let img = docker::inspect(&src, "{{.Config.Image}}").with_context(|| {
        format!(
            "the primary's database container {src} does not exist; run ddev start in {} first",
            primary.display()
        )
    })?;
    if !docker::running(&src) {
        out::log(&format!("starting the primary's database container {src}"));
        if !docker::start(&src) {
            bail!("could not start {src}");
        }
    }
    if !docker::wait_mysql(&src, 60) {
        bail!("database container {src} did not become ready");
    }
    clonedb::seed_run(
        &root,
        &s,
        &src,
        &img,
        Some("asked for (lazy-tree db reseed)"),
        None,
    )?;
    out::log(
        "worktrees cloned from now on get the new seed; lazy-tree db reclone in a worktree replaces its data with it",
    );
    Ok(())
}

pub fn search(dir: &Path, action: &str) -> Result<()> {
    let (root, _) = load(dir)?;
    let me = root.display().to_string();
    let entry = magento::search_entry(&root, &me)
        .with_context(|| format!("{me} has no index prefix of its own on the primary's search (only a Magento clone worktree has one)"))?;
    let (prefix, sc) = (
        crate::registry::field(&entry, 1),
        crate::registry::field(&entry, 2),
    );
    if !docker::running(&sc) {
        bail!("the primary's search container {sc} is not running");
    }
    match action {
        "list" => {
            for i in magento::search_indices(&sc, &prefix) {
                out::say(&i);
            }
        }
        "drop" => {
            let n = magento::search_drop(&sc, &prefix);
            out::log(&format!(
                "deleted {n} indices named {prefix}_* from {sc}; the next reindex in this worktree writes them again"
            ));
        }
        _ => bail!("usage: lazy-tree db search [list|drop]"),
    }
    Ok(())
}

pub fn reclone(dir: &Path) -> Result<()> {
    let (root, s) = load(dir)?;
    if !matches!(s.mode, DbMode::Clone | DbMode::Image) {
        bail!(
            "reclone only exists in db mode clone or image (this checkout: {})",
            s.mode.as_str()
        );
    }
    let opts = Options {
        mode: None,
        reclone: true,
    };
    apply::run(&root, &opts)?;
    if s.mode == DbMode::Clone {
        out::log("run ddev restart in this worktree to start on the fresh database");
    } else {
        out::log("the worktree's database is fresh from the seed");
    }
    Ok(())
}

pub fn open(dir: &Path) -> Result<Db> {
    let (root, s) = load(dir)?;
    if s.mode == DbMode::Off {
        bail!("the db mode is off for this repo — there is no shared database");
    }
    let mut c = s.text("WTO_SHARED_DB_CONTAINER");
    let db = crate::dbstep::db_name(&root, &s);
    let shared_by_all = matches!(s.mode, DbMode::Primary | DbMode::PrimaryDdev);
    let linked = git::is_linked_worktree(&root);
    let db = match s.mode {
        DbMode::Clone if linked => {
            c = clonedb::worktree_container(&root);
            ensure_exists(
                &c,
                &format!(
                    "{c} does not exist; run ddev start in {} first",
                    root.display()
                ),
            )?;
            db
        }
        DbMode::Image if linked => {
            c = imagedb::container(&root);
            ensure_exists(
                &c,
                &format!(
                    "{c} does not exist; run lazy-tree ddev apply in {} first",
                    root.display()
                ),
            )?;
            imagedb::config(&s)?.name
        }
        DbMode::PrimaryDdev => {
            let p = git::primary_root(&root).unwrap_or_else(|| root.clone());
            ensure_exists(
                &c,
                &format!(
                    "{c} does not exist — run ddev start in {} first",
                    p.display()
                ),
            )?;
            db
        }
        _ => {
            ensure_exists(
                &c,
                &format!("container {c} does not exist — run lazy-tree ddev apply first"),
            )?;
            db
        }
    };
    if !docker::running(&c) {
        docker::start(&c);
    }
    Ok(Db {
        root,
        s,
        c,
        name: db,
        shared_by_all,
    })
}

fn ensure_exists(c: &str, msg: &str) -> Result<()> {
    if docker::exists(c) {
        Ok(())
    } else {
        bail!("{msg}")
    }
}

impl Db {
    fn root_mysql(&self) -> Cmd {
        docker::cmd()
            .args(["exec", "-i", &self.c, "mysql", "-uroot", "-proot"])
            .timeout(LONG)
    }

    fn refuse_shared(&self, what: &str) -> Result<()> {
        let forced = std::env::var("HUB_DB_FORCE").is_ok_and(|v| v == "1")
            || std::env::var("LAZY_TREE_FORCE").is_ok_and(|v| v == "1");
        if self.shared_by_all && !forced {
            bail!(
                "refusing: db mode {}, so {} is shared by every worktree — {what}.\n  Re-run with LAZY_TREE_FORCE=1 if that is the intent.",
                self.s.mode.as_str(),
                self.name
            );
        }
        Ok(())
    }

    fn recreate(&self) -> Result<()> {
        let db = &self.name;
        let sql = format!(
            "DROP DATABASE IF EXISTS `{db}`; CREATE DATABASE `{db}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;"
        );
        self.root_mysql().arg("-e").arg(sql).check()
    }

    pub fn name(&self) {
        out::say(&self.name);
    }

    pub fn list(&self) -> Result<()> {
        let text = self
            .root_mysql()
            .args(["-N", "-e", "SHOW DATABASES"])
            .text()?;
        for l in text.lines().filter(|l| {
            !matches!(
                *l,
                "mysql" | "information_schema" | "performance_schema" | "sys"
            )
        }) {
            out::say(l);
        }
        Ok(())
    }

    pub fn cli(&self, args: &[String]) -> Result<()> {
        let tty = std::io::IsTerminal::is_terminal(&std::io::stdin())
            && std::io::IsTerminal::is_terminal(&std::io::stdout());
        let flag = if tty { "-it" } else { "-i" };
        let status = docker::cmd()
            .args([
                "exec",
                flag,
                "-e",
                "MYSQL_PWD=root",
                &self.c,
                "mysql",
                "-uroot",
                &self.name,
            ])
            .args(args.iter().cloned())
            .inherit()
            .timeout(crate::proc::INTERACTIVE)
            .run()?;
        if !status.ok() {
            bail!("mysql exited with {:?}", status.code);
        }
        Ok(())
    }

    pub fn drop_db(&self) -> Result<()> {
        self.refuse_shared("dropping it drops it for all of them")?;
        self.root_mysql()
            .arg("-e")
            .arg(format!("DROP DATABASE IF EXISTS `{}`", self.name))
            .check()?;
        out::log(&format!("dropped {}", self.name));
        Ok(())
    }

    pub fn import(&self, file: &Path) -> Result<()> {
        if !file.is_file() {
            bail!("no such file: {}", file.display());
        }
        self.refuse_shared("importing replaces the database every worktree reads")?;
        self.recreate()?;
        let gz = file.extension().is_some_and(|e| e == "gz");
        let reader = if gz {
            Cmd::new("gunzip").arg("-c").arg(file)
        } else {
            Cmd::new("cat").arg(file)
        };
        let (a, b) = pipe(&reader, &self.root_mysql().arg(&self.name), LONG)?;
        if !a.ok() || !b.ok() {
            bail!("import failed: {} {}", a.err_text(), b.err_text());
        }
        out::log(&format!("imported {} into {}", file.display(), self.name));
        Ok(())
    }

    pub fn dump(&self, file: Option<&Path>) -> Result<()> {
        let stamp = Cmd::new("date")
            .args(["-u", "+%Y%m%d%H%M%S"])
            .text()
            .unwrap_or_default();
        let f = file.map_or_else(
            || PathBuf::from(format!("{}-{stamp}.sql.gz", self.name)),
            Path::to_path_buf,
        );
        let dumper = docker::cmd().args([
            "exec",
            &self.c,
            "mysqldump",
            "-uroot",
            "-proot",
            "--single-transaction",
            "--no-tablespaces",
            &self.name,
        ]);
        let gz = crate::proc::sh(&format!(
            "gzip > '{}'",
            f.display().to_string().replace('\'', "'\\''")
        ));
        let (a, b) = pipe(&dumper, &gz, LONG)?;
        if !a.ok() || !b.ok() {
            bail!("dump failed: {} {}", a.err_text(), b.err_text());
        }
        out::log(&format!("wrote {}", f.display()));
        Ok(())
    }

    pub fn copy(&self, src: &str) -> Result<()> {
        if !src
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            bail!("not a database name: {src}");
        }
        self.refuse_shared("copying over it replaces the database every worktree reads")?;
        self.recreate()?;
        let script = format!(
            "mysqldump -uroot -proot --single-transaction --no-tablespaces '{src}' | mysql -uroot -proot '{}'",
            self.name
        );
        docker::cmd()
            .args(["exec", &self.c, "sh", "-c", &script])
            .timeout(LONG)
            .check()?;
        out::log(&format!("copied {src} -> {}", self.name));
        Ok(())
    }

    pub fn seed_from(&self, other: &Path) -> Result<()> {
        let oroot =
            git::toplevel(other).with_context(|| format!("not a checkout: {}", other.display()))?;
        self.copy(&crate::dbstep::db_name(&oroot, &self.s))
    }

    pub fn domains(&self, action: &str) -> Result<()> {
        if self.s.mode != DbMode::PrimaryDdev {
            bail!("worktree domains only exist in db mode primary-ddev (a clone's go with it)");
        }
        let primary = git::primary_root(&self.root).unwrap_or_else(|| self.root.clone());
        let in_db = docker::mysql_text(&self.c, &self.name, &[], shopware::SQL_DOMAIN_HOSTS)
            .unwrap_or_default();
        let hosts = shopware::worktree_domain_hosts(&primary, &in_db);
        match action {
            "list" => {
                for (h, live) in hosts {
                    out::say(&format!("{h} {}", if live { "live" } else { "stale" }));
                }
            }
            "prune" => {
                for (h, _) in hosts.into_iter().filter(|(_, live)| !live) {
                    let _ =
                        docker::mysql(&self.c, &self.name, &[], &shopware::sql_remove_domains(&h));
                    shopware::registry_remove(&primary, &h);
                    out::log(&format!("removed the sales channel domains of {h}"));
                }
            }
            _ => bail!("usage: lazy-tree db domains [list|prune]"),
        }
        Ok(())
    }

    pub fn port(&self) {
        if let Some(p) = imagedb::host_port(&self.c) {
            out::say(&format!("127.0.0.1:{p}"));
        }
    }
}
