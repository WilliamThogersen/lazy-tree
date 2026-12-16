use anyhow::{Result, bail};
use std::collections::BTreeMap;
use std::fmt::Write;
use toml::{Table, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Flag,
    List,
    Text,
}

const MAP: &[(&str, &str, Kind)] = &[
    ("enabled", "WTO_ENABLED", Kind::Flag),
    ("store.root", "WTO_STORE_ROOT", Kind::Text),
    ("deps.share", "WTO_SHARE_DEPS", Kind::Flag),
    ("deps.dirs", "WTO_DEPS", Kind::List),
    ("deps.spare", "WTO_DEPS_SPARE", Kind::Flag),
    ("deps.mount", "WTO_MOUNT_DEPS", Kind::Flag),
    ("deps.mount_dirs", "WTO_MOUNT_DEPS_DIRS", Kind::List),
    ("deps.upload_dirs", "WTO_UPLOAD_DIRS", Kind::List),
    ("files.copy", "WTO_COPY_FROM_PRIMARY", Kind::List),
    ("files.clone", "WTO_CLONE_FROM_PRIMARY", Kind::List),
    ("files.link", "WTO_LINK_TO_PRIMARY", Kind::List),
    ("files.mount", "WTO_MOUNT_FROM_PRIMARY", Kind::List),
    ("db.mode", "WTO_DB_MODE", Kind::Text),
    ("db.container", "WTO_SHARED_DB_CONTAINER", Kind::Text),
    ("db.name", "WTO_DB_NAME", Kind::Text),
    ("db.schema_only", "WTO_DB_CLONE_SCHEMA_ONLY", Kind::List),
    ("db.seed_max_age", "WTO_DB_SEED_MAX_AGE", Kind::Text),
    ("db.full_copy", "WTO_DB_CLONE_FULL_COPY", Kind::Flag),
    ("db.env_style", "WTO_DB_ENV_STYLE", Kind::Text),
    ("db.env_file", "WTO_DB_ENV_FILE", Kind::Text),
    ("db.image", "WTO_SHARED_DB_IMAGE", Kind::Text),
    ("db.user", "WTO_SHARED_DB_USER", Kind::Text),
    ("db.password", "WTO_SHARED_DB_PASSWORD", Kind::Text),
    ("db.phpmyadmin", "WTO_SHARED_DB_PHPMYADMIN", Kind::Flag),
    ("db.phpmyadmin_image", "WTO_PHPMYADMIN_IMAGE", Kind::Text),
    ("db.phpmyadmin_port", "WTO_PHPMYADMIN_PORT", Kind::Text),
    ("services.share_redis", "WTO_SHARE_REDIS", Kind::Text),
    (
        "services.redis_databases",
        "WTO_REDIS_DATABASES",
        Kind::Text,
    ),
    ("services.share_rabbitmq", "WTO_SHARE_RABBITMQ", Kind::Text),
    ("services.search", "WTO_SEARCH", Kind::Text),
    ("services.reset_ports", "WTO_RESET_PORTS", Kind::Flag),
    (
        "services.magento_reindex",
        "WTO_MAGENTO_REINDEX",
        Kind::List,
    ),
];

fn lookup<'a>(table: &'a Table, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let mut current = table.get(parts.next()?)?;
    for part in parts {
        current = current.as_table()?.get(part)?;
    }
    Some(current)
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Boolean(b) => Some(if *b { "1" } else { "0" }.into()),
        _ => None,
    }
}

fn render(path: &str, v: &Value, kind: Kind) -> Result<String> {
    if kind == Kind::List
        && let Value::Array(items) = v
    {
        let parts: Option<Vec<String>> = items.iter().map(scalar).collect();
        return parts.map(|p| p.join(" ")).ok_or_else(|| bad(path));
    }
    scalar(v).ok_or_else(|| bad(path))
}

fn bad(path: &str) -> anyhow::Error {
    anyhow::anyhow!("{path} in .lazy-tree.toml has the wrong type")
}

fn known(path: &str) -> bool {
    MAP.iter().any(|(p, _, _)| *p == path)
}

pub fn unknown_keys(table: &Table) -> Vec<String> {
    let mut out = Vec::new();
    for (k, v) in table {
        match v {
            Value::Table(_) if k == "image" || k == "domains" => {}
            Value::Array(_) if k == "service" => {}
            Value::Table(inner) => {
                out.extend(
                    inner
                        .keys()
                        .map(|f| format!("{k}.{f}"))
                        .filter(|p| !known(p)),
                );
            }
            _ if known(k) => {}
            _ => out.push(k.clone()),
        }
    }
    out
}

pub fn apply(table: &Table, vars: &mut BTreeMap<String, String>) -> Result<()> {
    let unknown = unknown_keys(table);
    if !unknown.is_empty() {
        bail!(
            "unknown keys in .lazy-tree.toml: {} (see docs/config.md)",
            unknown.join(", ")
        );
    }
    vars.insert("WTO_ENABLED".into(), "1".into());
    for (path, key, kind) in MAP {
        if let Some(v) = lookup(table, path) {
            vars.insert((*key).to_string(), render(path, v, *kind)?);
        }
    }
    if let Some(Value::String(root)) = lookup(table, "store.root") {
        let expanded = crate::fsx::expand_home(root).display().to_string();
        vars.insert("WTO_STORE_ROOT".into(), expanded);
    }
    Ok(())
}

fn toml_value(raw: &str, kind: Kind) -> String {
    match kind {
        Kind::Flag => if raw == "1" { "true" } else { "false" }.into(),
        Kind::List => {
            let items: Vec<String> = raw.split_whitespace().map(quote).collect();
            format!("[{}]", items.join(", "))
        }
        Kind::Text => quote(raw),
    }
}

fn quote(s: &str) -> String {
    Value::String(s.to_string()).to_string()
}

pub fn from_legacy(vars: &BTreeMap<String, String>) -> Result<String> {
    if vars.get("WTO_ENABLED").map(String::as_str) != Some("1") {
        bail!("the legacy file does not set WTO_ENABLED=1");
    }
    let mut sections: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (path, key, kind) in MAP {
        let Some(raw) = vars.get(*key) else { continue };
        let Some((section, field)) = path.split_once('.') else {
            continue;
        };
        sections
            .entry(section)
            .or_default()
            .push(format!("{field} = {}", toml_value(raw, *kind)));
    }
    let mut out = String::new();
    for (section, lines) in sections {
        let _ = writeln!(out, "[{section}]");
        for l in lines {
            let _ = writeln!(out, "{l}");
        }
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typos_are_reported() {
        let t: Table =
            toml::from_str("[db]\nmode = \"image\"\nmdoe = 1\n[image]\nsource = \"x\"\n").unwrap();
        assert_eq!(unknown_keys(&t), vec!["db.mdoe".to_string()]);
    }

    #[test]
    fn maps_sections_to_keys() {
        let table: Table = toml::from_str(
            r#"
            [deps]
            share = true
            dirs = ["vendor:composer.lock", "node_modules:package-lock.json"]
            [db]
            mode = "primary-ddev"
            schema_only = ["sales_*", "!sales_sequence_*"]
            "#,
        )
        .unwrap();
        let mut vars = BTreeMap::new();
        apply(&table, &mut vars).unwrap();
        assert_eq!(vars["WTO_ENABLED"], "1");
        assert_eq!(vars["WTO_SHARE_DEPS"], "1");
        assert_eq!(
            vars["WTO_DEPS"],
            "vendor:composer.lock node_modules:package-lock.json"
        );
        assert_eq!(vars["WTO_DB_MODE"], "primary-ddev");
        assert_eq!(
            vars["WTO_DB_CLONE_SCHEMA_ONLY"],
            "sales_* !sales_sequence_*"
        );
    }

    #[test]
    fn legacy_round_trips() {
        let mut vars = BTreeMap::new();
        vars.insert("WTO_ENABLED".to_string(), "1".to_string());
        vars.insert("WTO_SHARE_DEPS".to_string(), "1".to_string());
        vars.insert("WTO_DEPS".to_string(), "vendor:composer.lock".to_string());
        let text = from_legacy(&vars).unwrap();
        let table: Table = toml::from_str(&text).unwrap();
        let mut back = BTreeMap::new();
        apply(&table, &mut back).unwrap();
        assert_eq!(back["WTO_DEPS"], "vendor:composer.lock");
        assert_eq!(back["WTO_SHARE_DEPS"], "1");
    }
}
