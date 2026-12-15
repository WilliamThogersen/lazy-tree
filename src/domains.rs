use crate::settings::Settings;
use crate::{docker, fsx, git, hosts, out, services};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

const MAX_FILES: usize = 64;
const MAX_STATEMENTS: usize = 32;
const MAX_HOSTS: usize = 32;
const MAX_HOST_LEN: usize = 253;
const MARKER: &str = "lazy-tree-domains";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Domains {
    #[serde(default)]
    pub hosts: BTreeMap<String, String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub sql: Vec<String>,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub exec: Vec<String>,
}

pub enum Target<'a> {
    Mysql { container: &'a str, db: &'a str },
    Unavailable(&'a str),
}

pub fn parse(table: Option<&toml::Table>) -> Result<Option<Domains>> {
    let Some(table) = table else {
        return Ok(None);
    };
    let d: Domains = toml::Value::Table(table.clone())
        .try_into()
        .context("invalid [domains]")?;
    if d.files.len() > MAX_FILES || d.sql.len() > MAX_STATEMENTS || d.hosts.len() > MAX_HOSTS {
        bail!(
            "[domains] allows at most {MAX_FILES} files, {MAX_STATEMENTS} sql statements and {MAX_HOSTS} hosts"
        );
    }
    for f in &d.files {
        let p = Path::new(f);
        if f.is_empty()
            || p.is_absolute()
            || p.components().any(|c| matches!(c, Component::ParentDir))
        {
            bail!("[domains] files must be paths inside the checkout (got: {f})");
        }
    }
    if d.service.is_some() == d.exec.is_empty() {
        bail!(
            "[domains] service and exec go together: exec is the command that runs the sql in that service"
        );
    }
    for from in d.hosts.keys() {
        if !is_host(from) {
            bail!("[domains] hosts: {from} is not a hostname");
        }
    }
    Ok(Some(d))
}

pub fn is_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= MAX_HOST_LEN
        && !h.starts_with(['.', '-'])
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

fn host_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '.'
}

fn ends_host(rest: &str) -> bool {
    let mut it = rest.chars();
    match it.next() {
        None => true,
        Some('.') => !it.next().is_some_and(|c| c.is_ascii_alphanumeric()),
        Some(c) => !(c.is_ascii_alphanumeric() || c == '-'),
    }
}

pub fn replace_hosts(text: &str, pairs: &[(String, String)]) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut prev: Option<char> = None;
    let mut i = 0;
    while i < text.len() {
        let rest = text.get(i..).unwrap_or_default();
        let at_start = !prev.is_some_and(host_char);
        let hit = pairs.iter().find(|(from, _)| {
            at_start
                && rest.starts_with(from.as_str())
                && ends_host(rest.get(from.len()..).unwrap_or_default())
        });
        if let Some((from, to)) = hit {
            out.push_str(to);
            i += from.len();
            prev = from.chars().last();
            count += 1;
            continue;
        }
        let Some(c) = rest.chars().next() else {
            break;
        };
        out.push(c);
        prev = Some(c);
        i += c.len_utf8();
    }
    (out, count)
}

pub fn pairs(root: &Path, host_map: &[(String, String)], d: &Domains) -> Vec<(String, String)> {
    let slug = git::worktree_slug(root).unwrap_or_default();
    let project = hosts::project_name(root);
    let mut all: Vec<(String, String)> = host_map.to_vec();
    for (from, to) in &d.hosts {
        let to = to
            .replace("{{slug}}", &slug)
            .replace("{{project}}", &project);
        if is_host(&to) {
            all.retain(|(f, _)| f != from);
            all.push((from.clone(), to));
        } else {
            out::warn(&format!(
                "[domains] hosts: {from} -> {to} is not a hostname; skipped"
            ));
        }
    }
    all.retain(|(f, t)| f != t && is_host(f) && is_host(t));
    all.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
    all
}

pub fn files(root: &Path, d: &Domains, pairs: &[(String, String)]) -> Result<usize> {
    let mut changed = 0;
    for rel in &d.files {
        let path = root.join(rel);
        if !path.is_file() {
            out::log(&format!("domains: no {rel} here; skipped"));
            continue;
        }
        if git::is_tracked(root, rel) {
            out::warn(&format!(
                "domains: {rel} is tracked by git, so a worktree's hostnames there would be committed; skipped. Use an ignored file such as .env.local"
            ));
            continue;
        }
        let text = fsx::read_capped(&path)?;
        let (new, n) = replace_hosts(&text, pairs);
        if n > 0 {
            std::fs::write(&path, new).with_context(|| format!("cannot write {rel}"))?;
            out::log(&format!(
                "domains: {rel}: {n} hostnames now name this worktree"
            ));
            changed += 1;
        }
    }
    Ok(changed)
}

pub fn statements(d: &Domains, pairs: &[(String, String)]) -> String {
    let mut sql = String::new();
    for (from, to) in pairs {
        for template in &d.sql {
            let s = template.replace("{{from}}", from).replace("{{to}}", to);
            let s = s.trim().trim_end_matches(';');
            if !s.is_empty() {
                sql.push_str(s);
                sql.push_str(";\n");
            }
        }
    }
    sql
}

fn marker_file(root: &Path) -> Option<PathBuf> {
    git::absolute_git_dir(root).map(|g| g.join(MARKER))
}

fn already_ran(root: &Path, stamp: &str) -> bool {
    marker_file(root)
        .and_then(|f| fsx::read_opt(&f))
        .is_some_and(|t| t.trim() == stamp)
}

fn remember(root: &Path, stamp: &str) {
    if let Some(f) = marker_file(root) {
        let _ = std::fs::write(f, stamp);
    }
}

fn stamp(id: &str, sql: &str) -> String {
    format!("{id} {}", crate::hashing::sha256_hex(sql.as_bytes()))
}

fn service_container(root: &Path, s: &Settings, name: &str) -> Result<String> {
    let svc = services::of(s)?
        .into_iter()
        .find(|v| v.name == name)
        .with_context(|| format!("[domains] service = \"{name}\" names no [[service]]"))?;
    Ok(services::container(root, &svc))
}

fn exec_sql(container: &str, exec: &[String], sql: &str) -> Result<()> {
    let mut args: Vec<&str> = vec!["exec", container];
    args.extend(exec.iter().map(String::as_str));
    args.push(sql);
    docker::cmd()
        .args(args)
        .check()
        .with_context(|| format!("the [domains] sql failed in {container}"))
}

fn sql_container(
    root: &Path,
    s: &Settings,
    d: &Domains,
    target: &Target,
) -> Result<Option<String>> {
    match (&d.service, target) {
        (Some(name), _) => service_container(root, s, name).map(Some),
        (None, Target::Mysql { container, .. }) => Ok(Some((*container).to_string())),
        (None, Target::Unavailable(why)) => {
            out::warn(&format!("domains: sql skipped: {why}"));
            Ok(None)
        }
    }
}

fn run_sql(root: &Path, s: &Settings, d: &Domains, sql: &str, target: &Target) -> Result<()> {
    let Some(container) = sql_container(root, s, d, target)? else {
        return Ok(());
    };
    let Some(id) = docker::inspect(&container, "{{.Id}}").filter(|i| !i.trim().is_empty()) else {
        bail!("domains: {container} is not running, so its hostnames cannot be rewritten");
    };
    let stamp = stamp(id.trim(), sql);
    if already_ran(root, &stamp) {
        return Ok(());
    }
    match (&d.service, target) {
        (None, Target::Mysql { db, .. }) => {
            docker::mysql_text(&container, db, &[], sql)
                .with_context(|| format!("the [domains] sql failed in {container}"))?;
        }
        _ => exec_sql(&container, &d.exec, sql)?,
    }
    remember(root, &stamp);
    out::log(&format!("domains: sql ran in {container}"));
    Ok(())
}

pub fn apply(
    root: &Path,
    s: &Settings,
    host_map: &[(String, String)],
    target: &Target,
) -> Result<()> {
    let Some(d) = parse(s.domains.as_ref())? else {
        return Ok(());
    };
    let pairs = pairs(root, host_map, &d);
    if pairs.is_empty() {
        out::log("domains: no hostnames to rewrite in this worktree");
        return Ok(());
    }
    files(root, &d, &pairs)?;
    let sql = statements(&d, &pairs);
    if !sql.is_empty() {
        run_sql(root, s, &d, &sql, target)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter()
            .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
            .collect()
    }

    #[test]
    fn replaces_whole_hostnames_only() {
        let p = map(&[("shop.test", "feat-shop.test")]);
        let (t, n) = replace_hosts(
            "APP_URL=https://shop.test/\nCDN=cdn.shop.test\nX=shop.test.evil\nY=myshop.test\nZ=shop.test",
            &p,
        );
        assert_eq!(n, 2);
        assert_eq!(
            t,
            "APP_URL=https://feat-shop.test/\nCDN=cdn.shop.test\nX=shop.test.evil\nY=myshop.test\nZ=feat-shop.test"
        );
    }

    #[test]
    fn running_twice_changes_nothing_more() {
        let p = map(&[
            ("shop.test", "feat-shop.test"),
            ("shop.se", "feat-se.shop.test"),
        ]);
        let (once, _) = replace_hosts("a=shop.test b=shop.se. c=\"//shop.se/x\"", &p);
        let (twice, n) = replace_hosts(&once, &p);
        assert_eq!(n, 0);
        assert_eq!(once, twice);
        assert_eq!(
            once,
            "a=feat-shop.test b=feat-se.shop.test. c=\"//feat-se.shop.test/x\""
        );
    }

    #[test]
    fn longest_host_wins() {
        let mut p = map(&[("shop.test", "a.test"), ("api.shop.test", "b.test")]);
        p.sort_by_key(|x| std::cmp::Reverse(x.0.len()));
        assert_eq!(
            replace_hosts("api.shop.test shop.test", &p).0,
            "b.test a.test"
        );
    }

    #[test]
    fn statements_render_per_pair() {
        let d = Domains {
            sql: vec!["UPDATE t SET u = REPLACE(u, '{{from}}', '{{to}}');".into()],
            ..Domains::default()
        };
        let p = map(&[("a.test", "x-a.test"), ("b.test", "x-b.test")]);
        assert_eq!(
            statements(&d, &p),
            "UPDATE t SET u = REPLACE(u, 'a.test', 'x-a.test');\nUPDATE t SET u = REPLACE(u, 'b.test', 'x-b.test');\n"
        );
    }

    #[test]
    fn rejects_bad_config() {
        let t = |s: &str| parse(Some(&toml::from_str::<toml::Table>(s).unwrap()));
        assert!(t("files = [\"../x\"]").is_err());
        assert!(t("files = [\"/etc/hosts\"]").is_err());
        assert!(t("service = \"pg\"").is_err());
        assert!(t("exec = [\"psql\"]").is_err());
        assert!(t("hosts = { \"a b\" = \"x\" }").is_err());
        assert!(t("bogus = 1").is_err());
        assert!(
            t("files = [\".env.local\"]\nsql = [\"SELECT 1\"]")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn hostnames_are_plain() {
        assert!(is_host("shop-feature-a.ddev.site"));
        assert!(!is_host("shop.test'; DROP TABLE x; --"));
        assert!(!is_host("-x.test"));
        assert!(!is_host(""));
    }
}
