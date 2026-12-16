mod agents;
mod apply;
mod cleanup;
mod clonedb;
mod compose;
mod dbstep;
mod ddev;
mod deps;
mod docker;
mod doctor;
mod domains;
mod envfile;
mod files;
mod fsx;
mod git;
mod glob;
mod hashing;
mod hook;
mod hosts;
mod hubdb;
mod idle;
mod imagedb;
mod init;
mod lock;
mod magento;
mod measure;
mod mutagen;
mod out;
mod proc;
mod prune;
mod prunestore;
mod rabbit;
mod redis;
mod registry;
mod render;
mod services;
mod settings;
mod shellscan;
mod shopware;
mod status;
mod teardown;
mod tomlmap;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "lazy-tree",
    version,
    about = "Many cheap git worktrees of one project: shared dependencies and a copy-on-write database or service per worktree"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Write a starter .lazy-tree.toml and the agent guide in AGENTS.md")]
    Init {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        force: bool,
    },
    #[command(
        about = "Prepare this checkout: names, hostnames, deps, files, database, services, domains"
    )]
    Up {
        #[arg(long)]
        reclone: bool,
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    #[command(about = "DDEV-specific setup, with a per-checkout database mode")]
    Ddev {
        #[command(subcommand)]
        command: DdevCmd,
    },
    #[command(
        about = "Claude Code hooks: prepare a checkout before ddev start, tell agents to use lazy-tree"
    )]
    Hook {
        #[arg(long)]
        session_end: bool,
        #[arg(long, conflicts_with = "session_end")]
        context: bool,
    },
    #[command(about = "Print the agent guide, or write it into AGENTS.md with --write")]
    Agents {
        #[arg(long)]
        write: bool,
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    #[command(about = "Stop this checkout's databases, services and DDEV project; data is kept")]
    Down {
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    #[command(
        about = "Remove a linked worktree's containers, volumes and DDEV project; --worktree also removes the checkout"
    )]
    Rm {
        #[arg(long)]
        worktree: bool,
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    #[command(about = "Every checkout with its database container, state and port")]
    Status {
        #[arg(long)]
        json: bool,
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    #[command(about = "Docker runtime, storage and the best database mode for this machine")]
    Doctor {
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Remove what removed worktrees left behind (dry run without --apply)")]
    Prune {
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        images: bool,
        #[arg(long, default_value_t = 24)]
        min_age_hours: u64,
    },
    #[command(
        about = "Database of this checkout: name, port, cli, import, dump, reclone, reseed, sizes"
    )]
    Db {
        #[arg(short = 'C', value_name = "DIR")]
        dir: Option<PathBuf>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    #[command(about = "[[service]] containers of this checkout: list, up, stop, rm, reclone, seed")]
    Service {
        #[arg(short = 'C', value_name = "DIR")]
        dir: Option<PathBuf>,
        #[arg(default_value = "list")]
        verb: String,
        name: Option<String>,
    },
    #[command(about = "Stop databases and services of worktrees nobody has used for a while")]
    Idle {
        #[arg(long, default_value_t = 20)]
        minutes: u64,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        watch: bool,
        #[arg(long)]
        prune: bool,
    },
    #[command(hide = true)]
    FillSpare { entry: PathBuf, dir: String },
    #[command(hide = true)]
    FillDbSpares { dir: PathBuf, primary: PathBuf },
    #[command(about = "Disk used by the store, seeds and volumes")]
    Measure {
        #[arg(default_value = "report")]
        command: String,
        path: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum DdevCmd {
    Apply {
        #[arg(long, value_name = "MODE")]
        db_mode: Option<String>,
        #[arg(long)]
        isolated_db: bool,
        #[arg(long)]
        reclone_db: bool,
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
}

fn absolute(p: &Path) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    fsx::abs(&p.display().to_string(), &cwd)
}

fn db_shared(cmd: &str, dir: &Path, rest: &[String]) -> Option<Result<()>> {
    match cmd {
        "reseed" | "seed" => Some(hubdb::reseed(dir)),
        "search" => Some(hubdb::search(
            dir,
            rest.first().map_or("list", String::as_str),
        )),
        "reclone" => Some(hubdb::reclone(dir)),
        "sizes" => Some(hubdb::sizes(dir)),
        _ => None,
    }
}

fn db(dir: Option<PathBuf>, args: &[String]) -> Result<()> {
    let dir = dir.map_or_else(
        || std::env::current_dir().unwrap_or_default(),
        |d| absolute(&d),
    );
    let cmd = args.first().map_or("name", String::as_str);
    let rest = args.get(1..).unwrap_or_default();
    if let Some(done) = db_shared(cmd, &dir, rest) {
        return done;
    }
    let arg = |what: &str| {
        rest.first()
            .cloned()
            .with_context(|| format!("usage: lazy-tree db {cmd} <{what}>"))
    };
    let h = hubdb::open(&dir)?;
    match cmd {
        "name" => h.name(),
        "list" => h.list()?,
        "port" => h.port(),
        "cli" => h.cli(rest)?,
        "drop" => h.drop_db()?,
        "import" => h.import(Path::new(&arg("file[.gz]")?))?,
        "dump" => h.dump(rest.first().map(Path::new))?,
        "copy" => h.copy(&arg("from-db")?)?,
        "seed-from" => h.seed_from(Path::new(&arg("checkout-path")?))?,
        "domains" => h.domains(rest.first().map_or("list", String::as_str))?,
        other => bail!(
            "unknown db command: {other} (name, list, port, cli, import, dump, copy, drop, seed-from, domains, reclone, reseed, sizes, search)"
        ),
    }
    Ok(())
}

fn service(dir: Option<PathBuf>, verb: &str, name: Option<&str>) -> Result<()> {
    let start = absolute(&dir.unwrap_or_else(|| PathBuf::from(".")));
    let root = git::toplevel(&start).context("not inside a git checkout")?;
    let s =
        settings::load(&root)?.context("this repo has no .lazy-tree.toml with enabled = true")?;
    services::command(&root, &s, verb, name)
}

fn ddev_cmd(command: DdevCmd) -> Result<()> {
    let DdevCmd::Apply {
        db_mode,
        isolated_db,
        reclone_db,
        dir,
    } = command;
    let mode = if isolated_db {
        Some("isolated".to_string())
    } else {
        db_mode
    };
    apply::run(
        &absolute(&dir),
        &apply::Options {
            mode,
            reclone: reclone_db,
        },
    )
}

fn run(cli: Cli) -> Result<i32> {
    match cli.command {
        Command::Init { path, force } => init::run(&absolute(&path), force)?,
        Command::Ddev { command } => ddev_cmd(command)?,
        Command::Up { reclone, dir } => apply::run(
            &absolute(&dir),
            &apply::Options {
                mode: None,
                reclone,
            },
        )?,
        Command::Hook { context: true, .. } => return Ok(hook::context()),
        Command::Hook {
            session_end: true, ..
        } => return Ok(hook::session_end()),
        Command::Hook { .. } => return Ok(hook::run()),
        Command::Down { dir } => {
            teardown::down(&absolute(&dir))?;
        }
        Command::Rm { worktree, dir } => teardown::rm(&absolute(&dir), worktree)?,
        Command::Agents { write, dir } => agents::run(&absolute(&dir), write)?,
        Command::Status { json, path } => status::run(&absolute(&path), json)?,
        Command::Doctor { json } => {
            let report = doctor::run();
            if json {
                out::say(&serde_json::to_string_pretty(&report)?);
            } else {
                doctor::print(&report);
            }
        }
        Command::Prune {
            apply,
            dry_run,
            images,
            min_age_hours,
        } => {
            prune::run(prune::Opts {
                apply: apply && !dry_run,
                images,
                min_age_hours,
            })?;
        }
        Command::Db { dir, args } => db(dir, &args)?,
        Command::Service { dir, verb, name } => service(dir, &verb, name.as_deref())?,
        Command::Idle {
            minutes,
            apply,
            watch,
            prune,
        } => idle::run(&idle::Opts {
            minutes,
            apply,
            watch,
            prune,
        }),
        Command::FillDbSpares { dir, primary } => imagedb::fill_db_spares(&dir, &primary)?,
        Command::FillSpare { entry, dir } => deps::fill_spare(&entry, &dir)?,
        Command::Measure { command, path } => measure::run(&command, path.as_deref())?,
    }
    Ok(0)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(e) => {
            out::warn(&format!("{e:#}"));
            ExitCode::FAILURE
        }
    }
}
