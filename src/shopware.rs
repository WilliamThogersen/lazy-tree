use crate::settings::Settings;
use crate::{ddev, docker, git, hashing, hosts, proc, registry};
use md5::{Digest, Md5};
use std::collections::BTreeSet;
use std::path::Path;

const THEME_SQL: &str = "SELECT LOWER(HEX(ts.theme_id)), LOWER(HEX(ts.sales_channel_id)), COALESCE(
  JSON_UNQUOTE(JSON_EXTRACT((SELECT configuration_value FROM system_config WHERE configuration_key = 'storefront.themeSeed' AND sales_channel_id = ts.sales_channel_id), '$._value')),
  JSON_UNQUOTE(JSON_EXTRACT((SELECT configuration_value FROM system_config WHERE configuration_key = 'storefront.themeSeed' AND sales_channel_id IS NULL), '$._value')), '')
FROM theme_sales_channel ts;
";

pub fn theme_rows(root: &Path, s: &Settings) -> Option<String> {
    let custom = s.text("WTO_THEME_ROWS_CMD");
    if !custom.is_empty() {
        let out = proc::sh(&custom).run().ok()?;
        return out.ok().then(|| out.text());
    }
    let c = if s.mode.on_primary() && s.mode != crate::settings::DbMode::Image {
        let named = s.text("WTO_SHARED_DB_CONTAINER");
        if named.is_empty() {
            ddev::primary_container(root, "db")
        } else {
            named
        }
    } else {
        ddev::primary_container(root, "db")
    };
    if !docker::running(&c) {
        return None;
    }
    let db = s
        .opt("WTO_DB_NAME")
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "db".into());
    docker::mysql_text(&c, &db, &[], THEME_SQL)
}

pub fn theme_hashes(rows: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in rows.lines() {
        let parts: Vec<&str> = line.trim_end_matches('\r').split('\t').collect();
        let (Some(theme), Some(channel)) = (parts.first(), parts.get(1)) else {
            continue;
        };
        let seed = parts
            .get(2)
            .copied()
            .filter(|s| *s != "NULL")
            .unwrap_or_default();
        let xxh = xxhash_rust::xxh3::xxh3_128(format!("{theme}{channel}{seed}").as_bytes());
        out.push(format!("{xxh:032x}"));
        out.push(hashing::hex(&Md5::digest(
            format!("{theme}{channel}").as_bytes(),
        )));
    }
    out
}

pub fn live_theme_dirs(root: &Path, s: &Settings) -> Option<BTreeSet<String>> {
    let rows = theme_rows(root, s).filter(|r| !r.trim().is_empty())?;
    let set: BTreeSet<String> = theme_hashes(&rows).into_iter().collect();
    (!set.is_empty()).then_some(set)
}

pub fn sql_host_match(alias: &str, host: &str) -> String {
    let n = host.len();
    format!(
        "SUBSTRING({alias}.url, LOCATE('://', {alias}.url) + 3, {n}) = '{host}' AND SUBSTRING({alias}.url, LOCATE('://', {alias}.url) + 3 + {n}, 1) IN ('', '/', ':')"
    )
}

fn backticked(cols: &str, prefix: &str) -> String {
    cols.split(',')
        .map(|c| format!("{prefix}`{c}`"))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn sql_add_domains(cols: &str, wt: &str, from: &[&str]) -> String {
    let dcols = backticked(cols, "d.");
    let cols = backticked(cols, "");
    from.iter()
        .filter(|h| **h != wt)
        .map(|h| {
            let new = format!(
                "CONCAT(SUBSTRING_INDEX(d.url, '://', 1), '://', '{wt}', SUBSTRING(d.url, LOCATE('://', d.url) + 3 + {}))",
                h.len()
            );
            format!(
                "INSERT INTO sales_channel_domain (`id`, `url`, `created_at`, {cols}) SELECT UNHEX(REPLACE(UUID(), '-', '')), {new}, NOW(3), {dcols} FROM sales_channel_domain d WHERE {} AND NOT EXISTS (SELECT 1 FROM sales_channel_domain x WHERE x.url = {new});\n",
                sql_host_match("d", h)
            )
        })
        .collect::<Vec<_>>()
        .concat()
}

pub fn sql_add_domain_map(cols: &str, map: &[(String, String)]) -> String {
    let mut out = String::new();
    let mut seen: Vec<&str> = Vec::new();
    for (h, wt) in map {
        out.push_str(&sql_add_domains(cols, wt, &[h]));
        if !seen.contains(&wt.as_str()) {
            seen.push(wt);
        }
    }
    let cond: Vec<String> = seen
        .iter()
        .map(|w| format!("({})", sql_host_match("d", w)))
        .collect();
    let cond = if cond.is_empty() {
        "0".to_string()
    } else {
        cond.join(" OR ")
    };
    out.push_str("SELECT COUNT(*) FROM sales_channel_domain d WHERE ");
    out.push_str(&cond);
    out.push_str(";\n");
    out
}

pub const SQL_DOMAIN_COLUMNS: &str = "SELECT GROUP_CONCAT(column_name ORDER BY ordinal_position) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = 'sales_channel_domain' AND column_name NOT IN ('id', 'url', 'created_at', 'updated_at');\n";

pub const SQL_DOMAIN_HOSTS: &str = "SELECT DISTINCT LOWER(SUBSTRING_INDEX(SUBSTRING_INDEX(SUBSTRING(url, LOCATE('://', url) + 3), '/', 1), ':', 1)) FROM sales_channel_domain;\n";

pub fn sql_remove_domains(host: &str) -> String {
    format!(
        "DELETE d FROM sales_channel_domain d WHERE {};\n",
        sql_host_match("d", host)
    )
}

pub fn registry_add(root: &Path, host: &str) {
    if let Some(f) = registry::path(root, registry::DOMAINS) {
        registry::add_line(&f, host);
    }
}

pub fn registry_remove(root: &Path, host: &str) {
    if let Some(f) = registry::path(root, registry::DOMAINS) {
        registry::remove_line(&f, host);
    }
}

pub fn worktree_domain_hosts(primary: &Path, hosts_in_db: &str) -> Vec<(String, bool)> {
    let Some(regfile) = registry::path(primary, registry::DOMAINS) else {
        return Vec::new();
    };
    let reg = registry::lines(&regfile);
    let own = hosts::primary_hosts(primary);
    let live: Vec<String> = git::all_checkouts(primary)
        .into_iter()
        .filter(|c| c.is_dir() && git::is_linked_worktree(c))
        .flat_map(|c| hosts::worktree_hosts(&c))
        .collect();
    hosts_in_db
        .lines()
        .map(str::trim)
        .filter(|h| reg.iter().any(|r| r == h) && !own.iter().any(|o| o == h))
        .map(|h| (h.to_string(), live.iter().any(|l| l == h)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_php() {
        let h = theme_hashes("a\tb\tc");
        assert_eq!(h[0], "06b05ab6733a618578af5f94892f3950");
        assert_eq!(h[1], hashing::hex(&Md5::digest(b"ab")));
        assert_eq!(
            theme_hashes("ab\t\tNULL")[1],
            "187ef4436122d1cc2f40dc2b92f0eba0"
        );
    }

    #[test]
    fn host_match_is_exact() {
        let s = sql_host_match("d", "a.ddev.site");
        assert!(s.contains("+ 3, 11) = 'a.ddev.site'"));
    }
}
