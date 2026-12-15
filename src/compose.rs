use crate::{ddev, fsx};
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub fn pma_path(root: &Path) -> PathBuf {
    root.join(".ddev").join("docker-compose.zz-worktree.yaml")
}

pub fn idle_path(root: &Path) -> PathBuf {
    root.join(".ddev")
        .join("docker-compose.zz-worktree-idle.yaml")
}

pub fn ports_path(root: &Path) -> PathBuf {
    root.join(".ddev")
        .join("docker-compose.zz-worktree-ports.yaml")
}

pub fn deps_path(root: &Path) -> PathBuf {
    root.join(".ddev").join("docker-compose.deps.yaml")
}

fn has_pma_service(file: &Path) -> bool {
    fsx::read_opt(file).is_some_and(|t| {
        t.lines().any(|l| {
            l.trim_start()
                .strip_prefix("phpmyadmin")
                .is_some_and(|r| r.trim_start().starts_with(':'))
        })
    })
}

pub fn write_pma_override(root: &Path, container: &str) -> bool {
    let local = root.join(".ddev").join("docker-compose.phpmyadmin.yaml");
    let path = pma_path(root);
    if container.is_empty() || !has_pma_service(&local) {
        fsx::remove_file(&path);
        return false;
    }
    let text =
        format!("services:\n  phpmyadmin:\n    environment:\n      - PMA_HOST={container}\n");
    std::fs::write(&path, text).is_ok()
}

pub fn services_path(root: &Path) -> PathBuf {
    root.join(".ddev")
        .join("docker-compose.zz-worktree-services.yaml")
}

pub fn write_idle_override(root: &Path, wanted: &[String]) -> Vec<String> {
    write_profile_override(&idle_path(root), root, wanted)
}

pub fn write_services_override(root: &Path, wanted: &[String]) -> Vec<String> {
    write_profile_override(&services_path(root), root, wanted)
}

fn write_profile_override(path: &Path, root: &Path, wanted: &[String]) -> Vec<String> {
    let defined = ddev::compose_services(root);
    let dependents = ddev::db_dependents(root);
    let mut off: Vec<String> = Vec::new();
    for s in wanted {
        if defined.contains(s) {
            off.push(s.clone());
        }
    }
    if off.is_empty() {
        fsx::remove_file(path);
        return off;
    }
    let mut text = "services:\n".to_string();
    for s in &off {
        let _ = writeln!(text, "  {s}:\n    profiles: [wto-disabled]");
        if dependents.contains(s) {
            let _ = writeln!(text, "    depends_on: !reset []");
        }
    }
    let _ = std::fs::write(path, text);
    off
}

pub fn idle_services(root: &Path) -> Vec<String> {
    let Some(text) = fsx::read_opt(&idle_path(root)) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|l| l.strip_prefix("  "))
        .filter(|l| !l.starts_with(' '))
        .filter_map(|l| l.split(':').next())
        .filter(|n| {
            !n.is_empty()
                && n.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        })
        .map(String::from)
        .collect()
}

pub fn write_ports_override(root: &Path, services: &[String]) {
    let path = ports_path(root);
    if services.is_empty() {
        fsx::remove_file(&path);
        return;
    }
    let mut text = "services:\n".to_string();
    for s in services {
        let _ = writeln!(text, "  {s}:\n    ports: !reset []");
    }
    let _ = std::fs::write(&path, text);
}

fn clean(x: &str) -> String {
    let x = x.split(" #").next().unwrap_or(x);
    x.trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '-' | ','))
        .to_string()
}

fn host_port(x: &str) -> String {
    let x = clean(x);
    let x = x
        .strip_suffix("/tcp")
        .or_else(|| x.strip_suffix("/udp"))
        .unwrap_or(&x);
    if x.contains("${") {
        return x.to_string();
    }
    let parts: Vec<&str> = x.split(':').collect();
    match parts.as_slice() {
        [h, _] | [_, h, _] if !h.is_empty() => (*h).to_string(),
        _ => String::new(),
    }
}

#[derive(Default)]
struct PortScan {
    order: Vec<String>,
    ports: Vec<(String, Vec<String>)>,
    svc: String,
    in_ports: bool,
}

impl PortScan {
    fn add(&mut self, h: String) {
        if h.is_empty() || self.svc.is_empty() {
            return;
        }
        match self.ports.iter_mut().find(|(s, _)| *s == self.svc) {
            Some((_, list)) => list.push(h),
            None => self.ports.push((self.svc.clone(), vec![h])),
        }
    }

    fn line(&mut self, line: &str) {
        if let Some(rest) = line.strip_prefix("    ports:") {
            let rest = rest.trim_start();
            if let Some(flow) = rest.strip_prefix('[') {
                let flow = flow.split(']').next().unwrap_or_default();
                for item in flow.split(',') {
                    self.add(host_port(item));
                }
                self.in_ports = false;
            } else {
                self.in_ports = true;
            }
            return;
        }
        if line.starts_with("    ")
            && !line.starts_with("     ")
            && !line.trim_start().starts_with('-')
        {
            self.in_ports = false;
        }
        if !self.in_ports {
            return;
        }
        self.port_item(line);
    }

    fn port_item(&mut self, line: &str) {
        let t = line.trim_start();
        let is_key = ["target:", "published:", "protocol:", "mode:", "host_ip:"]
            .iter()
            .any(|k| t.contains(k));
        if let Some(item) = t.strip_prefix('-')
            && !is_key
            && item
                .trim_start()
                .trim_start_matches(['"', '\''])
                .split_whitespace()
                .next()
                .is_some_and(|w| w.contains(':'))
        {
            self.add(host_port(item));
            return;
        }
        if let Some((_, v)) = t.split_once("published:") {
            self.add(clean(v));
        }
    }
}

fn service_name(line: &str) -> Option<String> {
    let rest = line.strip_prefix("  ")?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        .collect();
    (!name.is_empty() && rest.get(name.len()..)?.starts_with(':')).then_some(name)
}

fn scan_ports(text: &str) -> Vec<(String, String)> {
    let mut scan = PortScan::default();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("services:") {
            inside = true;
            continue;
        }
        if line.chars().next().is_some_and(|c| c != ' ' && c != '#') {
            inside = false;
        }
        if !inside {
            continue;
        }
        if let Some(name) = service_name(line) {
            scan.svc.clone_from(&name);
            scan.in_ports = false;
            scan.order.push(name);
            continue;
        }
        scan.line(line);
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for s in &scan.order {
        let Some((_, list)) = scan.ports.iter().find(|(n, _)| n == s) else {
            continue;
        };
        if !out.iter().any(|(n, _)| n == s) {
            out.push((s.clone(), list.join(" ")));
        }
    }
    out
}

pub fn fixed_port_services(root: &Path) -> Vec<(String, String)> {
    ddev::compose_files(root)
        .iter()
        .filter_map(|f| fsx::read_opt(f))
        .flat_map(|t| scan_ports(&t))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_fixed_ports_in_all_forms() {
        let text = "services:\n  es:\n    ports:\n      - \"9202:9200\"\n      - 9300\n  kib:\n    ports: [\"127.0.0.1:5601:5601\"]\n  long:\n    ports:\n      - target: 80\n        published: 8080\n  eph:\n    ports:\n      - \"9200\"\n";
        assert_eq!(
            scan_ports(text),
            [
                ("es".to_string(), "9202".to_string()),
                ("kib".to_string(), "5601".to_string()),
                ("long".to_string(), "8080".to_string())
            ]
        );
    }

    #[test]
    fn pma_override_repoints_only_a_local_addon() {
        let base = std::env::temp_dir().join(format!("lt-compose-pma-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (wa, wb) = (base.join("wa"), base.join("wb"));
        std::fs::create_dir_all(wa.join(".ddev")).unwrap();
        std::fs::create_dir_all(wb.join(".ddev")).unwrap();
        let addon = wa.join(".ddev").join("docker-compose.phpmyadmin.yaml");
        std::fs::write(
            &addon,
            "services:\n  phpmyadmin:\n    image: phpmyadmin:5\n    environment:\n      - PMA_HOST=db\n    depends_on:\n      - db\n",
        )
        .unwrap();
        assert!(
            write_pma_override(&wa, "myapp-shared-db"),
            "returns success when a local add-on exists"
        );
        let text = std::fs::read_to_string(pma_path(&wa)).unwrap_or_default();
        assert!(pma_path(&wa).is_file(), "override file written");
        assert_eq!(
            text.lines().find(|l| l.contains("PMA_HOST")),
            Some("      - PMA_HOST=myapp-shared-db"),
            "override points at the shared container, not local db"
        );
        assert!(
            std::fs::read_to_string(&addon)
                .unwrap()
                .contains("depends_on:"),
            "the add-on's own depends_on: db is untouched"
        );
        assert!(
            !write_pma_override(&wb, "myapp-shared-db"),
            "returns failure when no add-on present"
        );
        assert!(!pma_path(&wb).exists(), "no override left behind");
        assert!(
            !write_pma_override(&wa, ""),
            "empty container name -> failure (mode off)"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn host_port_shapes() {
        assert_eq!(host_port("9202:9200/tcp"), "9202");
        assert_eq!(host_port("9200"), "");
        assert_eq!(host_port("${ES_PORT:-9200}:9200"), "${ES_PORT:-9200}:9200");
    }
}
