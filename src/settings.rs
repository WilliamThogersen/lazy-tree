use crate::{ddev, fsx, git};
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const TOML_FILE: &str = ".lazy-tree.toml";
pub const LEGACY_FILE: &str = ".ddev/worktree-optimizer.env";
const MODES: [&str; 6] = [
    "off",
    "isolated",
    "primary",
    "primary-ddev",
    "clone",
    "image",
];

const DEFAULTS: &[(&str, &str)] = &[
    ("WTO_ENABLED", "0"),
    ("WTO_SHARE_DEPS", "0"),
    ("WTO_DEPS", ""),
    ("WTO_DEPS_SPARE", "0"),
    ("WTO_MOUNT_DEPS", "0"),
    ("WTO_MOUNT_DEPS_DIRS", "vendor node_modules"),
    ("WTO_UPLOAD_DIRS", ""),
    ("WTO_COPY_FROM_PRIMARY", ""),
    ("WTO_LINK_TO_PRIMARY", ""),
    ("WTO_DB_MODE", "off"),
    ("WTO_SHARED_DB", "0"),
    ("WTO_SHARED_DB_CONTAINER", ""),
    ("WTO_DB_NAME", ""),
    ("WTO_DB_CLONE_SCHEMA_ONLY", ""),
    ("WTO_DB_SEED_MAX_AGE", "7d"),
    ("WTO_DB_ENV_STYLE", "laravel"),
    ("WTO_SHARE_REDIS", "auto"),
    ("WTO_REDIS_DATABASES", "16"),
    ("WTO_SHARE_RABBITMQ", "auto"),
    ("WTO_RESET_PORTS", "1"),
    ("WTO_MAGENTO_REINDEX", "catalogsearch_fulltext"),
    ("WTO_DB_ENV_FILE", ".env"),
    (
        "WTO_SHARED_DB_IMAGE",
        "ddev/ddev-dbserver-mysql-8.0:v1.25.3",
    ),
    ("WTO_SHARED_DB_USER", "db"),
    ("WTO_SHARED_DB_PASSWORD", "db"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbMode {
    Off,
    Isolated,
    Primary,
    PrimaryDdev,
    Clone,
    Image,
}

impl DbMode {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "off" => Self::Off,
            "isolated" => Self::Isolated,
            "primary" => Self::Primary,
            "primary-ddev" => Self::PrimaryDdev,
            "clone" => Self::Clone,
            "image" => Self::Image,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Isolated => "isolated",
            Self::Primary => "primary",
            Self::PrimaryDdev => "primary-ddev",
            Self::Clone => "clone",
            Self::Image => "image",
        }
    }

    pub fn on_primary(self) -> bool {
        matches!(self, Self::PrimaryDdev | Self::Clone | Self::Image)
    }
}

pub fn modes_text() -> String {
    let mut all: Vec<&str> = MODES.to_vec();
    let last = all.pop().unwrap_or_default();
    format!("{} or {last}", all.join(", "))
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub vars: BTreeMap<String, String>,
    pub mode: DbMode,
    pub source: PathBuf,
    pub image: Option<toml::Table>,
    pub services: Option<toml::Value>,
    pub domains: Option<toml::Table>,
}

impl Settings {
    pub fn text(&self, key: &str) -> String {
        self.vars.get(key).cloned().unwrap_or_default()
    }

    pub fn opt(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }

    pub fn flag(&self, key: &str) -> bool {
        self.text(key) == "1"
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        self.text(key)
            .split_whitespace()
            .map(String::from)
            .collect()
    }

    pub fn number(&self, key: &str, default: u64) -> u64 {
        self.text(key).trim().parse().unwrap_or(default)
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.vars.insert(key.to_string(), value.into());
    }

    pub fn store_root(&self) -> PathBuf {
        PathBuf::from(self.text("WTO_STORE_ROOT"))
    }

    pub fn tri(&self, key: &str) -> Tri {
        Tri::parse(&self.text(key))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    Auto,
    On,
    Off,
}

impl Tri {
    pub fn parse(v: &str) -> Self {
        match v {
            "1" | "on" | "yes" => Self::On,
            "0" | "off" | "no" => Self::Off,
            _ => Self::Auto,
        }
    }
}

pub fn default_store_root() -> PathBuf {
    fsx::home().join(".cache").join("ddev-worktree-deps")
}

fn base_vars() -> BTreeMap<String, String> {
    let mut vars: BTreeMap<String, String> = std::env::vars()
        .filter(|(k, _)| k.starts_with("WTO_"))
        .collect();
    vars.remove("WTO_CLONE_FROM_PRIMARY");
    for (k, v) in DEFAULTS {
        vars.insert((*k).to_string(), (*v).to_string());
    }
    if vars.get("WTO_STORE_ROOT").is_none_or(String::is_empty) {
        vars.insert(
            "WTO_STORE_ROOT".into(),
            default_store_root().display().to_string(),
        );
    }
    vars
}

pub fn config_file(root: &Path) -> Option<PathBuf> {
    let primary = git::primary_root(root);
    let homes: Vec<&Path> = std::iter::once(root).chain(primary.as_deref()).collect();
    [TOML_FILE, LEGACY_FILE]
        .iter()
        .flat_map(|name| homes.iter().map(move |home| home.join(name)))
        .find(|c| c.is_file())
}

pub fn repo_file(root: &Path, rel: &str) -> PathBuf {
    let own = root.join(rel);
    if own.is_file() {
        return own;
    }
    git::primary_root(root)
        .map(|p| p.join(rel))
        .filter(|p| p.is_file())
        .unwrap_or(own)
}

pub fn load(root: &Path) -> Result<Option<Settings>> {
    let Some(source) = config_file(root) else {
        return Ok(None);
    };
    let mut vars = base_vars();
    let text = fsx::read_capped(&source)?;
    let mut image = None;
    let mut services = None;
    let mut domains = None;
    if source.extension().is_some_and(|e| e == "toml") {
        let table: toml::Table =
            toml::from_str(&text).with_context(|| format!("invalid {}", source.display()))?;
        image = table.get("image").and_then(|v| v.as_table()).cloned();
        services = table.get("service").cloned();
        domains = table.get("domains").and_then(|v| v.as_table()).cloned();
        crate::tomlmap::apply(&table, &mut vars)?;
    } else {
        apply_legacy(&text, &mut vars);
    }
    if vars.get("WTO_ENABLED").map(String::as_str) != Some("1") {
        return Ok(None);
    }
    finish(root, vars, source, (image, services, domains)).map(Some)
}

pub fn not_opted_in(root: &Path) -> Result<Settings> {
    let mut vars = base_vars();
    vars.insert("WTO_SHARE_DEPS".into(), "0".into());
    vars.insert("WTO_SHARED_DB".into(), "0".into());
    finish(root, vars, PathBuf::new(), (None, None, None))
}

fn finish(
    root: &Path,
    mut vars: BTreeMap<String, String>,
    source: PathBuf,
    (image, services, domains): (
        Option<toml::Table>,
        Option<toml::Value>,
        Option<toml::Table>,
    ),
) -> Result<Settings> {
    if let Some(store) = vars.get_mut("WTO_STORE_ROOT") {
        while store.len() > 1 && store.ends_with('/') {
            store.pop();
        }
    }
    if !vars.contains_key("WTO_CLONE_FROM_PRIMARY") {
        vars.insert("WTO_CLONE_FROM_PRIMARY".into(), default_clone_dirs(root));
    }
    let mut mode_text = vars.get("WTO_DB_MODE").cloned().unwrap_or_default();
    if mode_text == "off" && vars.get("WTO_SHARED_DB").map(String::as_str) == Some("1") {
        mode_text = "isolated".into();
    }
    if let Some(own) = checkout_mode(root) {
        mode_text = own;
    }
    let Some(mode) = DbMode::parse(&mode_text) else {
        bail!("WTO_DB_MODE must be {} (got: {mode_text})", modes_text());
    };
    vars.insert("WTO_DB_MODE".into(), mode.as_str().into());
    let mut settings = Settings {
        vars,
        mode,
        source,
        image,
        services,
        domains,
    };
    default_container(root, &mut settings);
    Ok(settings)
}

pub fn default_container(root: &Path, s: &mut Settings) {
    if !s.text("WTO_SHARED_DB_CONTAINER").is_empty() {
        return;
    }
    let value = if matches!(s.mode, DbMode::PrimaryDdev | DbMode::Clone) {
        ddev::primary_container(root, "db")
    } else {
        format!("{}-shared-db", ddev::base_name(root))
    };
    s.set("WTO_SHARED_DB_CONTAINER", value);
}

pub fn default_clone_dirs(root: &Path) -> String {
    if ddev::is_shopware(root) {
        "public/theme public/bundles public/css public/js public/fonts".into()
    } else {
        String::new()
    }
}

pub fn apply_legacy(text: &str, vars: &mut BTreeMap<String, String>) {
    for line in text.lines() {
        if let Some((k, v)) = parse_assignment(line) {
            vars.insert(k, v);
        }
    }
}

pub fn parse_assignment(line: &str) -> Option<(String, String)> {
    let line = line.trim_start();
    let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
    if line.starts_with('#') {
        return None;
    }
    let (key, rest) = line.split_once('=')?;
    let valid = !key.is_empty()
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !key.starts_with(|c: char| c.is_ascii_digit());
    valid.then(|| (key.to_string(), shell_value(rest)))
}

fn shell_value(rest: &str) -> String {
    let mut out = String::new();
    let mut chars = rest.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, c) if c.is_whitespace() => break,
            (Some('"') | None, '\\') => {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            (_, c) => out.push(c),
        }
    }
    expand_vars(&out)
}

fn expand_vars(value: &str) -> String {
    let home = fsx::home().display().to_string();
    value.replace("${HOME}", &home).replace("$HOME", &home)
}

pub fn checkout_mode_file(root: &Path) -> Option<PathBuf> {
    git::absolute_git_dir(root).map(|g| g.join("wto-db-mode"))
}

pub fn checkout_mode(root: &Path) -> Option<String> {
    let text = fsx::read_opt(&checkout_mode_file(root)?)?;
    let mode: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    (!mode.is_empty()).then_some(mode)
}

pub fn save_checkout_mode(root: &Path, mode: &str) {
    let Some(f) = checkout_mode_file(root) else {
        return;
    };
    if mode == "default" {
        fsx::remove_file(&f);
    } else {
        let _ = std::fs::write(&f, format!("{mode}\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_shell_assignments() {
        assert_eq!(
            parse_assignment(
                r#"WTO_DEPS="vendor:composer.lock node_modules:package-lock.json"   # Laravel"#
            ),
            Some((
                "WTO_DEPS".into(),
                "vendor:composer.lock node_modules:package-lock.json".into()
            ))
        );
        assert_eq!(
            parse_assignment("WTO_ENABLED=1"),
            Some(("WTO_ENABLED".into(), "1".into()))
        );
        assert_eq!(
            parse_assignment("export WTO_X='a b'"),
            Some(("WTO_X".into(), "a b".into()))
        );
        assert_eq!(parse_assignment("# WTO_X=1"), None);
        assert_eq!(
            parse_assignment("WTO_X="),
            Some(("WTO_X".into(), String::new()))
        );
        assert_eq!(
            parse_assignment("WTO_X=\"\""),
            Some(("WTO_X".into(), String::new()))
        );
    }

    #[test]
    fn mode_names_round_trip() {
        for m in MODES {
            assert_eq!(DbMode::parse(m).map(DbMode::as_str), Some(m));
        }
    }

    fn clone_cfg(root: &Path, env: &str) -> String {
        std::fs::write(root.join(LEGACY_FILE), env).unwrap();
        load(root).unwrap().unwrap().text("WTO_CLONE_FROM_PRIMARY")
    }

    #[test]
    fn clone_from_primary_defaults() {
        let root =
            std::env::temp_dir().join(format!("lt-settings-clonecfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".ddev")).unwrap();
        let config = root.join(".ddev/config.yaml");
        std::fs::write(&config, "name: myapp\ntype: laravel\n").unwrap();
        let base = "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\n";
        let shop = "public/theme public/bundles public/css public/js public/fonts";
        assert_eq!(
            clone_cfg(&root, base),
            "",
            "non-Shopware project: default is empty"
        );
        std::fs::write(
            root.join("composer.json"),
            "{\"require\":{\"shopware/core\":\"6.6.*\"}}\n",
        )
        .unwrap();
        assert_eq!(
            clone_cfg(&root, base),
            shop,
            "Shopware detected from composer.json: default list"
        );
        std::fs::remove_file(root.join("composer.json")).unwrap();
        std::fs::write(&config, "name: myapp\ntype: shopware6\n").unwrap();
        assert_eq!(
            clone_cfg(&root, base),
            shop,
            "Shopware detected from the ddev type: default list"
        );
        let default = clone_cfg(&root, base);
        assert!(
            !default
                .split_whitespace()
                .any(|d| d == "public/media" || d == "public/thumbnail"),
            "default excludes public/media and public/thumbnail"
        );
        let empty = format!("{base}WTO_CLONE_FROM_PRIMARY=\"\"\n");
        assert_eq!(
            clone_cfg(&root, &empty),
            "",
            "explicit empty value turns the Shopware default off"
        );
        let listed = format!("{base}WTO_CLONE_FROM_PRIMARY=\"public/theme\"\n");
        assert_eq!(
            clone_cfg(&root, &listed),
            "public/theme",
            "explicit list overrides the Shopware default"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
