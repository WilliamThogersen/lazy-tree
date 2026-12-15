use crate::{docker, fsx, git, registry};
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub const REINDEX_FLAG: &str = "wto/worktree/reindexed";

fn in_list(words: &[&str]) -> String {
    words
        .iter()
        .map(|w| format!("'{w}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn url_host(col: &str) -> String {
    format!(
        "LOWER(SUBSTRING_INDEX(SUBSTRING_INDEX(SUBSTRING({col}, LOCATE('://', {col}) + 3), '/', 1), ':', 1))"
    )
}

pub fn sql_urls(map: &[(String, String)]) -> String {
    if map.is_empty() {
        return String::new();
    }
    let cases: String = map
        .iter()
        .map(|(h, w)| format!(" WHEN '{h}' THEN '{w}'"))
        .collect::<Vec<_>>()
        .concat();
    let hosts: Vec<&str> = map.iter().map(|(h, _)| h.as_str()).collect();
    let list = in_list(&hosts);
    let expr = url_host("value");
    let mut out = format!(
        "UPDATE core_config_data SET value = CONCAT(SUBSTRING_INDEX(value, '://', 1), '://', CASE {expr}{cases} END, SUBSTRING(value, LOCATE('://', value) + 3 + CHAR_LENGTH({expr}))) WHERE value LIKE '%://%' AND {expr} IN ({list});\n"
    );
    let cookie = "LOWER(TRIM(LEADING '.' FROM TRIM(value)))";
    let _ = writeln!(
        out,
        "UPDATE core_config_data SET value = CONCAT(IF(LEFT(TRIM(value), 1) = '.', '.', ''), CASE {cookie}{cases} END) WHERE path = 'web/cookie/cookie_domain' AND value IS NOT NULL AND TRIM(value) <> '' AND {cookie} IN ({list});"
    );
    out
}

pub fn sql_search(engine: &str, host: &str, port: &str, prefix: &str) -> String {
    let mut out = String::new();
    for (key, val) in [
        ("server_hostname", host),
        ("server_port", port),
        ("index_prefix", prefix),
    ] {
        let _ = writeln!(
            out,
            "UPDATE core_config_data SET value = '{val}' WHERE path = 'catalog/search/{engine}_{key}';"
        );
        let _ = writeln!(
            out,
            "INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ('default', 0, 'catalog/search/{engine}_{key}', '{val}') ON DUPLICATE KEY UPDATE value = VALUES(value);"
        );
    }
    out
}

pub const SQL_SEARCH_READ: &str = "SELECT path, value FROM core_config_data WHERE scope = 'default' AND scope_id = 0 AND path LIKE 'catalog/search/%';\n";

pub fn setting(rows: &str, path: &str) -> String {
    rows.lines()
        .find_map(|l| {
            l.split_once('\t')
                .filter(|(p, _)| *p == path)
                .map(|(_, v)| v.to_string())
        })
        .unwrap_or_default()
}

pub fn prefix(primary_prefix: &str, slug: &str) -> String {
    let base = if primary_prefix.is_empty() {
        "magento2"
    } else {
        primary_prefix
    };
    let raw = format!("{base}_wt-{slug}").to_lowercase();
    let mut out = String::new();
    let mut in_bad = false;
    for c in raw.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            out.push(c);
            in_bad = false;
        } else if !in_bad {
            out.push('_');
            in_bad = true;
        }
    }
    out
}

pub fn deploy_path(root: &Path) -> PathBuf {
    root.join(".ddev").join("wto-magento-deploy.php")
}

pub fn reindex_path(root: &Path) -> PathBuf {
    root.join(".ddev").join("wto-magento-reindex.sh")
}

pub fn write_deploy(root: &Path) {
    let _ = std::fs::write(deploy_path(root), include_str!("assets/magento-deploy.php"));
}

pub fn write_reindex(root: &Path, prefix: &str, ids: &str, db: &str, host: &str) {
    let text = include_str!("assets/magento-reindex.sh")
        .replace("@PREFIX@", prefix)
        .replace("@IDS@", ids)
        .replace("@DB@", db)
        .replace("@HOST@", host)
        .replace("@FLAG@", REINDEX_FLAG);
    let _ = std::fs::write(reindex_path(root), text);
}

pub fn search_registry(root: &Path) -> Option<PathBuf> {
    registry::path(root, registry::SEARCH)
}

pub fn search_record(root: &Path, prefix: &str, container: &str) {
    let Some(f) = search_registry(root) else {
        return;
    };
    let me = root.display().to_string();
    let mut rows: Vec<Vec<String>> = registry::rows(&f)
        .into_iter()
        .filter(|r| registry::field(r, 0) != me)
        .collect();
    rows.push(vec![me, prefix.to_string(), container.to_string()]);
    registry::write_rows(&f, &rows);
}

pub fn search_entry(root: &Path, path: &str) -> Option<Vec<String>> {
    registry::first_where(&search_registry(root)?, 0, path)
}

pub fn search_forget(root: &Path, path: &str) {
    if let Some(f) = search_registry(root).filter(|f| f.is_file()) {
        registry::drop_where(&f, 0, path);
    }
}

pub fn search_stale(root: &Path) -> Vec<Vec<String>> {
    let Some(f) = search_registry(root).filter(|f| f.is_file()) else {
        return Vec::new();
    };
    let live = git::all_checkouts(root);
    registry::rows(&f)
        .into_iter()
        .filter(|r| {
            let p = registry::field(r, 0);
            !p.is_empty() && !registry::live_linked(root, &p, &live)
        })
        .collect()
}

pub fn search_prefix_live(root: &Path, prefix: &str) -> bool {
    let Some(f) = search_registry(root).filter(|f| f.is_file()) else {
        return false;
    };
    let stale: Vec<String> = search_stale(root)
        .iter()
        .map(|r| registry::field(r, 0))
        .collect();
    registry::rows(&f)
        .iter()
        .any(|r| registry::field(r, 1) == prefix && !stale.contains(&registry::field(r, 0)))
}

fn valid_prefix(p: &str) -> bool {
    let has_wt = p.find("_wt-").is_some_and(|i| p.len() > i + 4);
    has_wt
        && !p.is_empty()
        && p.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub fn search_indices(container: &str, prefix: &str) -> Vec<String> {
    if !valid_prefix(prefix) {
        return Vec::new();
    }
    let url = format!("http://localhost:9200/_cat/indices/{prefix}_*?h=index");
    let text = docker::text(&["exec", container, "curl", "-s", &url]);
    let want = format!("{prefix}_");
    let mut out: Vec<String> = text
        .lines()
        .filter_map(|l| l.trim_end_matches('\r').split_whitespace().next())
        .filter(|i| {
            i.starts_with(&want)
                && i.chars().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-')
                })
        })
        .map(String::from)
        .collect();
    out.sort();
    out.dedup();
    out
}

pub fn search_drop(container: &str, prefix: &str) -> usize {
    search_indices(container, prefix)
        .iter()
        .filter(|i| {
            docker::ok(&[
                "exec",
                container,
                "curl",
                "-s",
                "-XDELETE",
                &format!("http://localhost:9200/{i}"),
            ])
        })
        .count()
}

pub fn env_php_overrides(root: &Path) -> bool {
    fsx::read_opt(&root.join("app/etc/env.php")).is_some_and(|t| {
        ["base_url", "_server_hostname", "_index_prefix"]
            .iter()
            .any(|k| t.contains(k))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_is_safe() {
        assert_eq!(prefix("", "one"), "magento2_wt-one");
        assert_eq!(prefix("Shop.X", "a"), "shop_x_wt-a");
    }

    #[test]
    fn indices_need_a_worktree_prefix() {
        assert!(valid_prefix("m_wt-a"));
        assert!(!valid_prefix("m_wt-"));
        assert!(!valid_prefix("magento2"));
    }
}
