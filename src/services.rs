use crate::imagedb::{self, Cleanup};
use crate::proc::{CONTAINER_START, Cmd, LONG, SHORT};
use crate::settings::{Settings, repo_file};
use crate::{docker, envfile, fsx, git, hashing, lock, out};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SEED_FORMAT: u32 = 1;
const MAX_SERVICES: usize = 16;
const MAX_NAME: usize = 128;
const STAGE: &str = "/lazy-tree/seed";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeedFrom {
    pub image: String,
    pub path: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub name: String,
    pub image: String,
    pub data: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub ready: Vec<String>,
    #[serde(default)]
    pub seed_from: Option<SeedFrom>,
    #[serde(default)]
    pub seed_files: Vec<String>,
    #[serde(default)]
    pub seed: Vec<Vec<String>>,
    #[serde(default)]
    pub export: BTreeMap<String, String>,
    #[serde(default)]
    pub env_file: Option<String>,
    #[serde(default)]
    pub web_env: BTreeMap<String, String>,
    #[serde(default)]
    pub ddev_replaces: Vec<String>,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default = "default_cpus")]
    pub cpus: String,
    #[serde(default)]
    pub memory: Option<String>,
    #[serde(default = "default_ready_secs")]
    pub ready_timeout_secs: u64,
    #[serde(default = "default_seed_minutes")]
    pub seed_timeout_minutes: u64,
}

fn default_mode() -> String {
    "layer".into()
}
fn default_cpus() -> String {
    "2".into()
}
fn default_ready_secs() -> u64 {
    120
}
fn default_seed_minutes() -> u64 {
    60
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn parse(raw: Option<&toml::Value>) -> Result<Vec<Service>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let list: Vec<Service> = raw
        .clone()
        .try_into()
        .context("invalid [[service]] in .lazy-tree.toml (see docs/config.md)")?;
    if list.len() > MAX_SERVICES {
        bail!("at most {MAX_SERVICES} [[service]] entries");
    }
    for (i, s) in list.iter().enumerate() {
        if !valid_name(&s.name) {
            bail!(
                "service name '{}' must be lowercase letters, digits and dashes",
                s.name
            );
        }
        if list.iter().take(i).any(|o| o.name == s.name) {
            bail!("service '{}' is listed twice", s.name);
        }
        if !matches!(s.mode.as_str(), "layer" | "off") {
            bail!("service '{}': mode must be layer or off", s.name);
        }
        if !s.data.starts_with('/') {
            bail!(
                "service '{}': data must be an absolute path in the container",
                s.name
            );
        }
    }
    Ok(list)
}

pub fn of(s: &Settings) -> Result<Vec<Service>> {
    parse(s.services.as_ref())
}

pub fn container(root: &Path, svc: &Service) -> String {
    let checkout = if git::is_linked_worktree(root) {
        git::worktree_slug(root).unwrap_or_else(|| "worktree".into())
    } else {
        "primary".into()
    };
    let name = format!("lt-{}-{checkout}-{}", imagedb::project(root), svc.name);
    name.chars().take(MAX_NAME).collect()
}

fn image_id(image: &str) -> Result<String> {
    docker::cmd()
        .args(["image", "inspect", "--format", "{{.Id}}", image])
        .text()
        .with_context(|| format!("cannot find image {image}"))
}

fn ensure_image(image: &str) -> Result<()> {
    if docker::image_exists(image) {
        return Ok(());
    }
    imagedb::pull(image)
}

pub fn seed_tag(root: &Path, svc: &Service) -> Result<String> {
    let files = svc
        .seed_files
        .iter()
        .map(|f| fsx::read_capped(&repo_file(root, f)).map(|t| hashing::sha256_hex(t.as_bytes())))
        .collect::<Result<Vec<_>>>()?;
    let from = svc
        .seed_from
        .as_ref()
        .map(|f| image_id(&f.image))
        .transpose()?;
    let recipe = serde_json::json!({
        "format": SEED_FORMAT,
        "image": image_id(&svc.image)?,
        "data": svc.data,
        "env": svc.env,
        "command": svc.command,
        "seed": svc.seed,
        "seed_from": from,
        "seed_from_path": svc.seed_from.as_ref().map(|f| &f.path),
        "seed_files": files,
    });
    let key = hashing::short(&hashing::sha256_hex(recipe.to_string().as_bytes()), 12);
    Ok(format!(
        "lazy-tree/{}-{}-seed:{key}",
        imagedb::project(root),
        svc.name
    ))
}

fn declared_volumes(image: &str) -> Vec<String> {
    let raw = docker::text(&[
        "image",
        "inspect",
        "--format",
        "{{json .Config.Volumes}}",
        image,
    ]);
    serde_json::from_str::<BTreeMap<String, serde_json::Value>>(&raw)
        .map_or_default(|m| m.into_keys().collect())
}

fn inside(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    path == dir || path.starts_with(&format!("{dir}/"))
}

pub fn check_data_path(svc: &Service) -> Result<()> {
    if let Some(v) = declared_volumes(&svc.image)
        .into_iter()
        .find(|v| inside(&svc.data, v))
    {
        bail!(
            "service '{}': {} is inside the volume {v} that {} declares, so every worktree would get a full copy.\n  Point the server at a path outside it, for example data = \"/lazy-tree/data\" with the server's data dir set to it in env.",
            svc.name,
            svc.data,
            svc.image
        );
    }
    Ok(())
}

fn exec(container: &str, argv: &[String], timeout: Duration) -> Result<()> {
    let out = docker::cmd()
        .args(["exec", container])
        .args(argv)
        .timeout(timeout)
        .run()?;
    if out.ok() {
        return Ok(());
    }
    bail!(
        "{} failed in {container}: {}",
        argv.join(" "),
        out.err_text()
    )
}

fn is_ready(container: &str, svc: &Service) -> bool {
    if svc.ready.is_empty() {
        return docker::running(container);
    }
    docker::cmd()
        .args(["exec", container])
        .args(&svc.ready)
        .timeout(SHORT)
        .ok()
}

pub fn wait_ready(container: &str, svc: &Service) -> Result<()> {
    if docker::wait_until(svc.ready_timeout_secs, || is_ready(container, svc)) {
        return Ok(());
    }
    let logs = docker::cmd()
        .args(["logs", "--tail", "20", container])
        .run()
        .map_or_default(|o| o.err_text());
    bail!(
        "{container} not ready after {}s:\n{logs}",
        svc.ready_timeout_secs
    )
}

fn env_args(svc: &Service) -> Vec<String> {
    svc.env
        .iter()
        .flat_map(|(k, v)| ["-e".to_string(), format!("{k}={v}")])
        .collect()
}

fn stage_dir(root: &Path, svc: &Service, cleanup: &mut Cleanup) -> Result<PathBuf> {
    let base = std::env::temp_dir().join(format!(
        "lazy-tree-stage-{}-{}",
        std::process::id(),
        svc.name
    ));
    let _ = std::fs::remove_dir_all(&base);
    let seed_dir = base.join("lazy-tree").join("seed");
    std::fs::create_dir_all(&seed_dir)?;
    for rel in &svc.seed_files {
        let src = repo_file(root, rel);
        std::fs::copy(&src, seed_dir.join(fsx::name_of(&src)))
            .with_context(|| format!("cannot read {}", src.display()))?;
    }
    if let Some(from) = &svc.seed_from {
        ensure_image(&from.image)?;
        let tmp = format!("lt-seedfrom-{}-{}", std::process::id(), svc.name);
        docker::cmd()
            .args(["create", "--name", &tmp, &from.image, "true"])
            .check()?;
        cleanup.containers.push(tmp.clone());
        docker::cmd()
            .args(["cp", &format!("{tmp}:{}", from.path)])
            .arg(seed_dir.join("from"))
            .timeout(LONG)
            .check()
            .with_context(|| format!("cannot copy {} out of {}", from.path, from.image))?;
    }
    Ok(base)
}

struct StageGuard(PathBuf);

impl Drop for StageGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn build(root: &Path, svc: &Service, tag: &str) -> Result<()> {
    let mut cleanup = Cleanup {
        containers: Vec::new(),
        networks: Vec::new(),
        images: Vec::new(),
    };
    let stage = StageGuard(stage_dir(root, svc, &mut cleanup)?);
    let name = format!("lt-seed-{}-{}", imagedb::project(root), svc.name);
    let _ = docker::run(&["rm", "-f", "-v", &name]);
    docker::cmd()
        .args(["create", "--name", &name])
        .args(env_args(svc))
        .arg(&svc.image)
        .args(&svc.command)
        .check()
        .with_context(|| format!("cannot create {name}"))?;
    cleanup.containers.push(name.clone());
    docker::cmd()
        .args(["cp"])
        .arg(stage.0.join("lazy-tree"))
        .arg(format!("{name}:/"))
        .timeout(LONG)
        .check()?;
    if !docker::start(&name) {
        bail!("cannot start {name}");
    }
    wait_ready(&name, svc)?;
    let limit = Duration::from_secs(svc.seed_timeout_minutes.saturating_mul(60));
    for step in &svc.seed {
        out::log(&format!("service {}: {}", svc.name, step.join(" ")));
        exec(&name, step, limit)?;
    }
    exec(&name, &["rm".into(), "-rf".into(), STAGE.into()], SHORT)?;
    docker::cmd()
        .args(["stop", "-t", "300", &name])
        .timeout(Duration::from_secs(360))
        .check()?;
    docker::cmd()
        .args(["commit", &name, tag])
        .timeout(LONG)
        .check()
        .with_context(|| format!("cannot commit {tag}"))
}

pub fn seed(root: &Path, svc: &Service, rebuild: bool) -> Result<String> {
    ensure_image(&svc.image)?;
    check_data_path(svc)?;
    let lock_name = format!("lazy-tree-service-seed-{}", svc.name);
    let lock_path = crate::registry::path(root, &lock_name).context("no git dir")?;
    let held = lock::lock_entry(&lock_path, 3600).map_err(|_| {
        anyhow::anyhow!(
            "another seed build of service {} is running; retry",
            svc.name
        )
    })?;
    let tag = seed_tag(root, svc)?;
    if docker::image_exists(&tag) && !rebuild {
        held.release();
        return Ok(tag);
    }
    let started = Instant::now();
    out::log(&format!("service {}: building {tag}", svc.name));
    build(root, svc, &tag)?;
    out::log(&format!(
        "service {}: seed built in {}s",
        svc.name,
        started.elapsed().as_secs()
    ));
    held.release();
    Ok(tag)
}

fn run_args(root: &Path, svc: &Service, name: &str) -> Vec<String> {
    let mut a: Vec<String> = ["run", "-d", "--name", name, "--network", "ddev_default"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    if let Some(p) = svc.port {
        a.extend(["-p".into(), format!("127.0.0.1::{p}")]);
    }
    a.extend(["--cpus".into(), svc.cpus.clone()]);
    if let Some(m) = &svc.memory {
        a.extend(["--memory".into(), m.clone()]);
    }
    a.extend([
        "--label".into(),
        format!("lazy-tree.worktree={}", root.display()),
        "--label".into(),
        format!("lazy-tree.service={}", svc.name),
    ]);
    a
}

pub fn up(root: &Path, svc: &Service, fresh: bool) -> Result<String> {
    let name = container(root, svc);
    if fresh {
        let _ = docker::run(&["rm", "-f", "-v", &name]);
    }
    if docker::exists(&name) {
        if !docker::running(&name) && !docker::start(&name) {
            bail!("could not start {name}");
        }
    } else {
        let image = seed(root, svc, false)?;
        imagedb::ensure_network();
        docker::cmd()
            .args(run_args(root, svc, &name))
            .args(env_args(svc))
            .arg(&image)
            .args(&svc.command)
            .timeout(CONTAINER_START)
            .check()
            .with_context(|| format!("could not start {name}"))?;
        out::log(&format!(
            "service {}: {name} is a copy-on-write layer on {image}",
            svc.name
        ));
    }
    wait_ready(&name, svc)?;
    Ok(name)
}

pub fn host_port(name: &str, port: u16) -> Option<String> {
    Cmd::new("docker")
        .args(["port", name, &format!("{port}/tcp")])
        .timeout(SHORT)
        .text()
        .ok()?
        .lines()
        .next()
        .and_then(|l| l.rsplit(':').next())
        .map(String::from)
}

pub fn render(template: &str, vars: &[(&str, String)]) -> String {
    let mut s = template.to_string();
    for (k, v) in vars {
        s = s.replace(&format!("{{{{{k}}}}}"), v);
    }
    s
}

fn placeholders(svc: &Service, name: &str) -> [(&'static str, String); 4] {
    let port = svc.port.map_or_default(|p| p.to_string());
    let host_port = svc
        .port
        .and_then(|p| host_port(name, p))
        .unwrap_or_default();
    [
        ("host", name.to_string()),
        ("port", port),
        ("host_port", host_port),
        ("container", name.to_string()),
    ]
}

fn export(root: &Path, svc: &Service, name: &str, default_env: &str) -> Result<()> {
    if svc.export.is_empty() {
        return Ok(());
    }
    let vars = placeholders(svc, name);
    let pairs: Vec<(&str, String)> = svc
        .export
        .iter()
        .map(|(k, v)| (k.as_str(), render(v, &vars)))
        .collect();
    let file = root.join(svc.env_file.as_deref().unwrap_or(default_env));
    envfile::set(&file, &pairs).with_context(|| format!("cannot write {}", file.display()))
}

#[derive(Debug, Default, Clone)]
pub struct Applied {
    pub started: usize,
    pub replaces: Vec<String>,
    pub web_env: Vec<String>,
}

impl Applied {
    pub fn replaces_db(&self) -> bool {
        self.replaces.iter().any(|r| r == "db")
    }

    pub fn other_replaced(&self) -> Vec<String> {
        self.replaces
            .iter()
            .filter(|r| *r != "db")
            .cloned()
            .collect()
    }
}

pub fn apply(root: &Path, s: &Settings, default_env: &str, fresh: bool) -> Result<Applied> {
    let mut done = Applied::default();
    for svc in of(s)?.iter().filter(|v| v.mode == "layer") {
        let name = up(root, svc, fresh)?;
        export(root, svc, &name, default_env)?;
        let vars = placeholders(svc, &name);
        done.web_env.extend(
            svc.web_env
                .iter()
                .map(|(k, v)| format!("{k}={}", render(v, &vars))),
        );
        done.replaces.extend(svc.ddev_replaces.iter().cloned());
        done.started += 1;
    }
    Ok(done)
}

fn pick<'a>(list: &'a [Service], only: Option<&str>) -> Result<Vec<&'a Service>> {
    let picked: Vec<&Service> = list
        .iter()
        .filter(|v| only.is_none_or(|n| v.name == n))
        .collect();
    if let (Some(n), true) = (only, picked.is_empty()) {
        bail!("no [[service]] named {n} in .lazy-tree.toml");
    }
    Ok(picked)
}

pub fn command(root: &Path, s: &Settings, verb: &str, only: Option<&str>) -> Result<()> {
    let list = of(s)?;
    if list.is_empty() {
        bail!("no [[service]] in .lazy-tree.toml (see docs/config.md)");
    }
    let env = {
        let v = s.text("WTO_DB_ENV_FILE");
        if v.is_empty() { ".env".to_string() } else { v }
    };
    for svc in pick(&list, only)? {
        let name = container(root, svc);
        match verb {
            "up" => {
                let c = up(root, svc, false)?;
                export(root, svc, &c, &env)?;
            }
            "reclone" => {
                let c = up(root, svc, true)?;
                export(root, svc, &c, &env)?;
            }
            "seed" => out::say(&seed(root, svc, true)?),
            "stop" => {
                let _ = docker::run(&["stop", &name]);
                out::log(&format!("service {}: {name} stopped", svc.name));
            }
            "rm" => {
                let _ = docker::run(&["rm", "-f", "-v", &name]);
                out::log(&format!("service {}: {name} removed", svc.name));
            }
            "list" => list_row(root, svc),
            other => bail!("unknown service command: {other} (list, up, stop, rm, reclone, seed)"),
        }
    }
    Ok(())
}

fn list_row(root: &Path, svc: &Service) {
    let name = container(root, svc);
    let state = if docker::running(&name) {
        "running"
    } else if docker::exists(&name) {
        "stopped"
    } else {
        "absent"
    };
    let port = svc
        .port
        .and_then(|p| host_port(&name, p))
        .map_or_default(|p| format!(" 127.0.0.1:{p}"));
    out::say(&format!("{:<12} {:<8} {name}{port}", svc.name, state));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_text(t: &str) -> Result<Vec<Service>> {
        let table: toml::Table = toml::from_str(t).unwrap();
        parse(table.get("service"))
    }

    #[test]
    fn parses_services() {
        let list = parse_text(
            "[[service]]\nname = \"pg\"\nimage = \"postgres:16\"\ndata = \"/lazy-tree/data\"\nport = 5432\nenv = { PGDATA = \"/lazy-tree/data\" }\nexport = { DATABASE_URL = \"postgres://app@{{host}}:{{port}}/app\" }\n",
        )
        .unwrap();
        assert_eq!(list[0].name, "pg");
        assert_eq!(list[0].mode, "layer");
        assert_eq!(list[0].port, Some(5432));
    }

    #[test]
    fn rejects_bad_services() {
        assert!(parse_text("[[service]]\nname = \"Pg\"\nimage = \"x\"\ndata = \"/d\"\n").is_err());
        assert!(parse_text("[[service]]\nname = \"pg\"\nimage = \"x\"\ndata = \"d\"\n").is_err());
        assert!(
            parse_text("[[service]]\nname = \"pg\"\nimage = \"x\"\ndata = \"/d\"\nmdoe = \"x\"\n")
                .is_err()
        );
        assert!(
            parse_text("[[service]]\nname = \"a\"\nimage = \"x\"\ndata = \"/d\"\n[[service]]\nname = \"a\"\nimage = \"x\"\ndata = \"/d\"\n")
                .is_err()
        );
    }

    #[test]
    fn renders_placeholders() {
        let v = [
            ("host", "lt-x-pg".to_string()),
            ("port", "5432".to_string()),
        ];
        assert_eq!(
            render("pg://{{host}}:{{port}}/a", &v),
            "pg://lt-x-pg:5432/a"
        );
    }

    #[test]
    fn data_inside_volume() {
        assert!(inside(
            "/var/lib/postgresql/data",
            "/var/lib/postgresql/data"
        ));
        assert!(inside("/data/x", "/data/"));
        assert!(!inside("/lazy-tree/data", "/var/lib/postgresql/data"));
        assert!(!inside("/database", "/data"));
    }
}
