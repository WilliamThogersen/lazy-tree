use crate::{fsx, git};
use std::path::{Path, PathBuf};

pub fn config_yaml(root: &Path) -> PathBuf {
    root.join(".ddev").join("config.yaml")
}

fn top_value(file: &Path, key: &str) -> Option<String> {
    let text = fsx::read_opt(file)?;
    let prefix = format!("{key}:");
    let line = text.lines().find(|l| l.starts_with(&prefix))?;
    let rest = line.get(prefix.len()..)?.trim_start_matches(' ');
    let field = rest.split(':').next().unwrap_or_default();
    Some(field.chars().filter(|c| *c != '"' && *c != '\'').collect())
}

pub fn base_name(root: &Path) -> String {
    top_value(&config_yaml(root), "name")
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| fsx::name_of(root))
}

pub fn project_type(root: &Path) -> String {
    top_value(&config_yaml(root), "type")
        .map_or_default(|t| t.chars().filter(|c| !c.is_whitespace()).collect())
}

pub fn tld(root: &Path) -> String {
    top_value(&config_yaml(root), "project_tld")
        .map(|t| t.chars().filter(|c| !c.is_whitespace()).collect::<String>())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "ddev.site".into())
}

pub fn is_shopware(root: &Path) -> bool {
    project_type(root) == "shopware6"
        || fsx::read_opt(&root.join("composer.json"))
            .is_some_and(|t| t.contains("\"shopware/core\""))
}

pub fn primary_container(root: &Path, service: &str) -> String {
    let p = git::primary_root(root).unwrap_or_else(|| root.to_path_buf());
    format!("ddev-{}-{service}", base_name(&p))
}

fn clean_item(x: &str) -> String {
    x.trim_matches(|c: char| c.is_whitespace() || c == '"' || c == '\'')
        .to_string()
}

fn strip_comment(x: &str) -> &str {
    let bytes: Vec<(usize, char)> = x.char_indices().collect();
    for pair in bytes.windows(2) {
        if let [(_, a), (j, '#')] = pair
            && a.is_whitespace()
        {
            return x.get(..*j).unwrap_or(x).trim_end();
        }
    }
    x
}

pub fn yaml_list(file: &Path, key: &str) -> Vec<String> {
    let Some(text) = fsx::read_opt(file) else {
        return Vec::new();
    };
    let prefix = format!("{key}:");
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if !inside {
            let Some(rest) = line.strip_prefix(&prefix) else {
                continue;
            };
            let v = clean_item(strip_comment(rest));
            if let Some(flow) = v.strip_prefix('[') {
                let flow = flow.trim_end_matches(']');
                out.extend(flow.split(',').map(clean_item).filter(|x| !x.is_empty()));
                return out;
            }
            inside = true;
            continue;
        }
        let trimmed = line.trim_start();
        if let Some(item) = trimmed.strip_prefix('-') {
            out.push(clean_item(strip_comment(item)));
        } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
            break;
        }
    }
    out
}

pub fn config_files(root: &Path) -> Vec<PathBuf> {
    let mut files = vec![config_yaml(root)];
    let mut extra: Vec<PathBuf> = fsx::entries(&root.join(".ddev"))
        .into_iter()
        .filter(|p| {
            let n = fsx::name_of(p);
            n.starts_with("config.")
                && fsx::has_ext(&n, &["yaml"])
                && n != "config.yaml"
                && !matches!(
                    n.as_str(),
                    "config.local.yaml" | "config.worktree-optimizer.local.yaml"
                )
        })
        .collect();
    extra.sort();
    files.extend(extra);
    files.retain(|f| f.is_file());
    files
}

pub fn compose_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fsx::entries(&root.join(".ddev"))
        .into_iter()
        .filter(|p| {
            let n = fsx::name_of(p);
            p.is_file()
                && n.starts_with("docker-compose")
                && fsx::has_ext(&n, &["yaml", "yml"])
                && !n.starts_with("docker-compose.zz-worktree")
                && !n.starts_with("docker-compose.deps.")
        })
        .collect();
    files.sort();
    files
}

fn service_header(line: &str) -> Option<String> {
    let rest = line.strip_prefix("  ")?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        .collect();
    let after = rest.get(name.len()..)?;
    (!name.is_empty() && after.starts_with(':')).then_some(name)
}

fn ends_services(line: &str) -> bool {
    line.chars().next().is_some_and(|c| c != ' ' && c != '#')
}

pub fn compose_services(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for f in compose_files(root) {
        let Some(text) = fsx::read_opt(&f) else {
            continue;
        };
        let mut inside = false;
        for line in text.lines() {
            if line.starts_with("services:") {
                inside = true;
                continue;
            }
            if ends_services(line) {
                inside = false;
            }
            if inside {
                out.extend(service_header(line));
            }
        }
    }
    out
}

fn inline_depends_on_db(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("    depends_on:") else {
        return false;
    };
    let rest = rest.trim_start();
    if !rest.starts_with('[') {
        return false;
    }
    let squeezed: String = rest
        .chars()
        .filter(|c| !matches!(c, '"' | '\'' | ' '))
        .collect();
    ["[db]", "[db,", ",db,", ",db]"]
        .iter()
        .any(|p| squeezed.contains(p))
}

fn dependency_is_db(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("      ") else {
        return false;
    };
    let rest = rest.trim_start_matches('-').trim_start();
    let rest = strip_comment(rest).trim_end();
    let rest = rest.trim_end_matches(':');
    rest.trim_matches(|c| c == '"' || c == '\'') == "db"
}

pub fn db_dependents(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for f in compose_files(root) {
        let Some(text) = fsx::read_opt(&f) else {
            continue;
        };
        scan_dependents(&text, &mut out);
    }
    out
}

fn scan_dependents(text: &str, out: &mut Vec<String>) {
    let (mut inside, mut in_deps) = (false, false);
    let mut svc = String::new();
    for line in text.lines() {
        if line.starts_with("services:") {
            inside = true;
            continue;
        }
        if ends_services(line) {
            inside = false;
        }
        if !inside {
            continue;
        }
        if let Some(name) = service_header(line) {
            svc = name;
            in_deps = false;
        } else if inline_depends_on_db(line) {
            out.push(svc.clone());
        } else if line.starts_with("    depends_on:") {
            in_deps = true;
        } else if line.starts_with("    ") && !line.starts_with("     ") {
            in_deps = false;
        } else if in_deps && dependency_is_db(line) {
            out.push(svc.clone());
        }
    }
}

pub fn foreign_routes(root: &Path, project: &str) -> Vec<PathBuf> {
    fsx::entries(&root.join(".ddev").join("traefik").join("config"))
        .into_iter()
        .filter(|f| {
            fsx::has_ext(&fsx::name_of(f), &["yaml"])
                && f.file_stem().is_some_and(|stem| stem != project)
                && fsx::read_opt(f).is_some_and(|t| {
                    t.lines()
                        .next()
                        .is_some_and(|l| l.starts_with("#ddev-generated"))
                })
        })
        .collect()
}

pub fn project_list_path() -> PathBuf {
    std::env::var_os("WTO_DDEV_PROJECT_LIST").map_or_else(
        || fsx::home().join(".ddev").join("project_list.yaml"),
        PathBuf::from,
    )
}

fn unquote(s: &str) -> String {
    s.trim()
        .trim_start_matches(['"', '\''])
        .trim_end_matches(['"', '\''])
        .to_string()
}

pub fn projects() -> Vec<(String, String)> {
    let Some(text) = fsx::read_opt(&project_list_path()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut key = String::new();
    for line in text.lines() {
        let first = line.chars().next();
        if first.is_some_and(|c| !c.is_whitespace() && c != '#') && line.contains(':') {
            key = line
                .split(':')
                .next()
                .unwrap_or_default()
                .replace(['"', '\''], "");
        } else if let Some(a) = line.trim_start().strip_prefix("approot:")
            && first.is_some_and(char::is_whitespace)
        {
            out.push((key.clone(), unquote(a)));
        }
    }
    out
}

pub fn approots() -> Vec<String> {
    projects().into_iter().map(|(_, a)| a).collect()
}

pub fn approot_of(name: &str) -> Option<String> {
    projects()
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, a)| a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str, body: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lt-ddev-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("f.yaml");
        std::fs::write(&f, body).unwrap();
        f
    }

    #[test]
    fn reads_flow_and_block_lists() {
        let f = tmp("flow", "additional_hostnames: [a, \"b\"]\n");
        assert_eq!(yaml_list(&f, "additional_hostnames"), ["a", "b"]);
        let f = tmp(
            "block",
            "additional_hostnames:\n  - a # c\n\n  - 'b'\nother: 1\n",
        );
        assert_eq!(yaml_list(&f, "additional_hostnames"), ["a", "b"]);
    }

    #[test]
    fn reads_the_shop_config_lists() {
        let f = tmp(
            "shop",
            "name: shop\ntype: shopware6\nadditional_hostnames: [admin, \"*.wild\"]\nadditional_fqdns:\n    - Shop.localhost   # the one the data uses\ndatabase:\n    type: mysql\n",
        );
        assert_eq!(
            yaml_list(&f, "additional_hostnames").join(" "),
            "admin *.wild",
            "yaml flow list"
        );
        assert_eq!(
            yaml_list(&f, "additional_fqdns").join(" "),
            "Shop.localhost",
            "yaml block list, comment stripped"
        );
    }

    #[test]
    fn finds_db_dependents_in_every_form() {
        let mut out = Vec::new();
        scan_dependents(
            "services:\n  pma:\n    depends_on: [db, web]\n  dumper:\n    depends_on:\n      - db\n  x:\n    depends_on:\n      db:\n        condition: x\n  web:\n    image: a\n",
            &mut out,
        );
        assert_eq!(out, ["pma", "dumper", "x"]);
    }
}
