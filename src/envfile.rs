use crate::fsx;
use anyhow::Result;
use std::path::Path;

fn read(path: &Path) -> String {
    fsx::read_opt(path).unwrap_or_default()
}

fn key_of<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.strip_prefix(key)?.strip_prefix('=')
}

pub fn raw(path: &Path, key: &str) -> Option<String> {
    read(path)
        .lines()
        .find_map(|l| key_of(l, key).map(String::from))
}

pub fn unquote(v: &str) -> String {
    let v = v.strip_prefix(['"', '\'']).unwrap_or(v);
    v.strip_suffix(['"', '\'']).unwrap_or(v).to_string()
}

pub fn value(path: &Path, key: &str) -> Option<String> {
    raw(path, key).map(|v| unquote(&v))
}

pub fn has_key(path: &Path, key: &str) -> bool {
    raw(path, key).is_some()
}

fn rebuild(text: &str, key: &str, line: &str) -> String {
    let mut out = String::new();
    let mut done = false;
    for l in text.lines() {
        if key_of(l, key).is_some() {
            if !done {
                out.push_str(line);
                out.push('\n');
            }
            done = true;
            continue;
        }
        out.push_str(l);
        out.push('\n');
    }
    if !done {
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub fn set(path: &Path, pairs: &[(&str, String)]) -> Result<()> {
    let mut text = read(path);
    for (k, v) in pairs {
        text = rebuild(&text, k, &format!("{k}={v}"));
    }
    std::fs::write(path, text)?;
    Ok(())
}

pub fn unset(path: &Path, keys: &[&str]) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let text = read(path);
    let mut out = String::new();
    for l in text.lines() {
        if keys.iter().any(|k| key_of(l, k).is_some()) {
            continue;
        }
        out.push_str(l);
        out.push('\n');
    }
    std::fs::write(path, out)?;
    Ok(())
}

pub fn remove_lines(path: &Path, drop: impl Fn(&str) -> bool) -> Result<bool> {
    let text = read(path);
    let kept: Vec<&str> = text.lines().filter(|l| !drop(l)).collect();
    if kept.len() == text.lines().count() {
        return Ok(false);
    }
    let mut out = kept.join("\n");
    if !kept.is_empty() {
        out.push('\n');
    }
    std::fs::write(path, out)?;
    Ok(true)
}

fn strip_export(line: &str) -> &str {
    match line.strip_prefix("export") {
        Some(rest) if rest.starts_with(char::is_whitespace) => rest.trim_start(),
        _ => line,
    }
}

fn dotenv_clean(v: &str) -> String {
    let mut v = v.to_string();
    if let Some(pos) = find_comment(&v) {
        v.truncate(pos);
    }
    let v = v.strip_prefix(['"', '\'']).unwrap_or(&v);
    let trimmed = v.trim_end();
    trimmed
        .strip_suffix(['"', '\''])
        .map_or_else(|| v.to_string(), String::from)
}

fn find_comment(v: &str) -> Option<usize> {
    let hash = v.find('#')?;
    let before = v.get(..hash)?;
    let start = before.trim_end().len();
    (start < hash).then_some(start)
}

fn dotenv_in(path: &Path, key: &str) -> Option<String> {
    let text = fsx::read_opt(path)?;
    let mut found = None;
    for l in text.lines() {
        if let Some(v) = key_of(strip_export(l), key) {
            found = Some(v.to_string());
        }
    }
    found.map(|v| dotenv_clean(&v))
}

pub fn dotenv_value(root: &Path, key: &str) -> Option<String> {
    let mut app_env = std::env::var("APP_ENV").unwrap_or_default();
    if app_env.is_empty() {
        for f in [".env", ".env.local"] {
            if let Some(v) = value(&root.join(f), "APP_ENV").filter(|v| !v.is_empty()) {
                app_env = v;
            }
        }
    }
    if app_env.is_empty() {
        app_env = "dev".into();
    }
    let files = [
        ".env".to_string(),
        ".env.local".to_string(),
        format!(".env.{app_env}"),
        format!(".env.{app_env}.local"),
    ];
    files
        .iter()
        .filter_map(|f| dotenv_in(&root.join(f), key))
        .next_back()
}

pub fn falsy(v: &str) -> bool {
    matches!(v.to_lowercase().as_str(), "0" | "false" | "off" | "no" | "")
}

fn sets_key(text: &str, key: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = text.get(start..).and_then(|t| t.find(key)) {
        let at = start + pos;
        let before_ok = text
            .get(..at)
            .and_then(|b| b.chars().next_back())
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        let after = text
            .get(at + key.len()..)
            .unwrap_or_default()
            .trim_start_matches([' ', '\t']);
        if before_ok && after.starts_with('=') {
            return true;
        }
        start = at + key.len();
    }
    false
}

pub fn ddev_sets_env(root: &Path, key: &str) -> bool {
    let dir = root.join(".ddev");
    fsx::entries(&dir).iter().any(|f| {
        let n = fsx::name_of(f);
        let wanted = (n.starts_with("config") && fsx::has_ext(&n, &["yaml", "yml"]))
            || n == ".env"
            || n.starts_with(".env.")
            || (n.starts_with("docker-compose.")
                && fsx::has_ext(&n, &["yaml", "yml"])
                && !n.starts_with("docker-compose.zz-worktree")
                && !n.starts_with("docker-compose.deps."));
        wanted && f.is_file() && text_lines_set(f, key)
    })
}

fn text_lines_set(f: &Path, key: &str) -> bool {
    fsx::read_opt(f).is_some_and(|t| t.lines().any(|l| sets_key(l, key)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str, body: &str) -> std::path::PathBuf {
        let f = std::env::temp_dir().join(format!("lt-env-{}-{name}", std::process::id()));
        std::fs::write(&f, body).unwrap();
        f
    }

    #[test]
    fn set_replaces_first_and_drops_duplicates() {
        let f = tmp("set", "A=1\nB=2\nA=3\n");
        set(&f, &[("A", "9".into()), ("C", "x".into())]).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "A=9\nB=2\nC=x\n");
    }

    #[test]
    fn value_strips_one_quote_each_side() {
        let f = tmp("val", "K=\"v\"\n");
        assert_eq!(value(&f, "K").as_deref(), Some("v"));
        assert_eq!(raw(&f, "K").as_deref(), Some("\"v\""));
    }

    #[test]
    fn dotenv_cleaning() {
        assert_eq!(dotenv_clean("\"0\"  # off"), "0");
        assert_eq!(dotenv_clean("a#b"), "a#b");
    }

    #[test]
    fn detects_assignments() {
        assert!(sets_key(
            "  - SHOPWARE_ES_ENABLED = 1",
            "SHOPWARE_ES_ENABLED"
        ));
        assert!(!sets_key("XSHOPWARE_ES_ENABLED=1", "SHOPWARE_ES_ENABLED"));
    }
}
