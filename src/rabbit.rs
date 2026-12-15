use crate::settings::{Settings, Tri};
use crate::{ddev, docker, envfile, fsx, git, out, registry};
use std::path::{Path, PathBuf};

pub fn registry_file(root: &Path) -> Option<PathBuf> {
    registry::path(root, registry::RABBIT)
}

pub fn vhost(root: &Path) -> String {
    format!(
        "wto_{}",
        git::worktree_slug(root)
            .unwrap_or_default()
            .replace('-', "_")
    )
}

pub fn amqp_keys(env_file: &Path) -> Vec<String> {
    let Some(text) = fsx::read_opt(env_file) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|l| {
            let (k, v) = l.split_once('=')?;
            let valid_key = k.starts_with("MESSENGER_")
                && k.ends_with("DSN")
                && k.chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
            let v = v.trim_start_matches(['"', '\'']);
            (valid_key && (v.starts_with("amqp://") || v.starts_with("amqps://")))
                .then(|| k.to_string())
        })
        .collect()
}

pub fn rewrite(dsn: &str, host: &str, vhost: &str) -> String {
    let (scheme, rest) = dsn.split_once("://").unwrap_or(("", dsn));
    let (rest, query) = match rest.split_once('?') {
        Some((r, q)) => (r, format!("?{q}")),
        None => (rest, String::new()),
    };
    let (auth, rest) = match rest.rsplit_once('@') {
        Some((a, r)) => (format!("{a}@"), r),
        None => (String::new(), rest),
    };
    let (hp, path) = match rest.split_once('/') {
        Some((h, p)) => (h, p),
        None => (rest, ""),
    };
    let port = hp.rsplit_once(':').map_or("5672", |(_, p)| p);
    let tail = path
        .split_once('/')
        .map_or_default(|(_, t)| format!("/{t}"));
    format!("{scheme}://{auth}{host}:{port}/{vhost}{tail}{query}")
}

pub fn user(dsn: &str) -> String {
    let rest = dsn.split_once("://").map_or(dsn, |(_, r)| r);
    match rest.rsplit_once('@') {
        Some((auth, _)) => auth.split(':').next().unwrap_or_default().to_string(),
        None => "guest".into(),
    }
}

fn ready(c: &str) -> bool {
    docker::wait_until(60, || {
        docker::ok(&["exec", c, "rabbitmq-diagnostics", "-q", "check_running"])
    })
}

fn ensure_vhost(c: &str, vhost: &str, user: &str) -> bool {
    let script = format!(
        "rabbitmqctl -q add_vhost '{vhost}' >/dev/null && rabbitmqctl -q set_permissions -p '{vhost}' '{user}' '.*' '.*' '.*' >/dev/null"
    );
    docker::ok(&["exec", c, "sh", "-c", &script])
}

pub fn drop_vhost(c: &str, vhost: &str) {
    let _ = docker::run(&["exec", c, "rabbitmqctl", "-q", "delete_vhost", vhost]);
}

pub fn saved(root: &Path, path: &str) -> Vec<Vec<String>> {
    registry_file(root).map_or_default(|f| {
        registry::rows(&f)
            .into_iter()
            .filter(|r| registry::field(r, 0) == path)
            .collect()
    })
}

pub fn forget(root: &Path, path: &str) {
    if let Some(f) = registry_file(root) {
        registry::drop_where(&f, 0, path);
    }
}

pub fn stale(root: &Path) -> Vec<String> {
    let Some(f) = registry_file(root).filter(|f| f.is_file()) else {
        return Vec::new();
    };
    let mut paths: Vec<String> = registry::rows(&f)
        .iter()
        .map(|r| registry::field(r, 0))
        .collect();
    paths.sort();
    paths.dedup();
    paths
        .into_iter()
        .filter(|p| !p.is_empty() && !Path::new(p).is_dir())
        .collect()
}

pub fn vhost_live(root: &Path, vh: &str) -> bool {
    git::all_checkouts(root)
        .into_iter()
        .skip(1)
        .any(|p| p.is_dir() && vhost(&p) == vh)
}

fn broker_up(rc: &str) -> bool {
    if !docker::exists(rc) {
        out::log(&format!(
            "rabbitmq: the primary's container {rc} does not exist (run ddev start in the primary first); keeping this worktree's own rabbitmq"
        ));
        return false;
    }
    if !docker::running(rc) {
        out::log(&format!("starting the primary's rabbitmq container {rc}"));
        if !docker::start(rc) {
            out::log(&format!(
                "rabbitmq: could not start {rc}; keeping this worktree's own rabbitmq"
            ));
            return false;
        }
    }
    if !ready(rc) {
        out::log(&format!(
            "rabbitmq: {rc} did not come up; keeping this worktree's own rabbitmq"
        ));
        return false;
    }
    true
}

fn drop_stale(root: &Path, rc: &str) {
    for p in stale(root) {
        let sv = saved(root, &p)
            .first()
            .map_or_default(|r| registry::field(r, 1));
        if !sv.is_empty() && !vhost_live(root, &sv) {
            drop_vhost(rc, &sv);
        }
        forget(root, &p);
    }
}

pub fn share(root: &Path, s: &Settings, env_file: &Path) -> bool {
    let tri = s.tri("WTO_SHARE_RABBITMQ");
    if tri == Tri::Off {
        return false;
    }
    let keys = amqp_keys(env_file);
    if keys.is_empty() {
        if tri == Tri::On {
            out::log(&format!(
                "rabbitmq: no amqp:// MESSENGER_*DSN in {}; keeping this worktree's own rabbitmq",
                fsx::name_of(env_file)
            ));
        }
        return false;
    }
    let rc = ddev::primary_container(root, "rabbitmq");
    if !broker_up(&rc) {
        return false;
    }
    let Some(reg) = registry_file(root) else {
        return false;
    };
    drop_stale(root, &rc);
    let vh = vhost(root);
    let me = root.display().to_string();
    let rel = env_file.strip_prefix(root).map_or_else(
        |_| env_file.display().to_string(),
        |p| p.display().to_string(),
    );
    let mut account = String::new();
    for k in &keys {
        let raw = envfile::raw(env_file, k).unwrap_or_default();
        let val = envfile::value(env_file, k).unwrap_or_default();
        if account.is_empty() {
            account = user(&val);
        }
        if !saved(root, &me).iter().any(|r| registry::field(r, 3) == *k) {
            registry::append(&reg, &[&me, &vh, &rel, k, &raw]);
        }
        let _ = envfile::set(env_file, &[(k, rewrite(&val, &rc, &vh))]);
    }
    if !ensure_vhost(&rc, &vh, &account) {
        out::log(&format!(
            "rabbitmq: could not create vhost {vh} on {rc}; keeping this worktree's own rabbitmq"
        ));
        restore(root, true);
        return false;
    }
    out::log(&format!("rabbitmq: using the primary's {rc}, vhost {vh}"));
    true
}

pub fn restore(root: &Path, quiet: bool) {
    let me = root.display().to_string();
    let rows = saved(root, &me);
    if rows.is_empty() {
        return;
    }
    for r in &rows {
        let file = root.join(registry::field(r, 2));
        if file.is_file() {
            let _ = envfile::set(&file, &[(&registry::field(r, 3), registry::field(r, 4))]);
        }
    }
    forget(root, &me);
    if !quiet {
        out::log("rabbitmq: this worktree uses its own rabbitmq again");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_host_port_and_vhost() {
        assert_eq!(
            rewrite(
                "amqp://guest:guest@rabbitmq:5672/%2f/messages?x=1",
                "ddev-p-rabbitmq",
                "wto_a"
            ),
            "amqp://guest:guest@ddev-p-rabbitmq:5672/wto_a/messages?x=1"
        );
        assert_eq!(rewrite("amqp://rabbitmq", "h", "v"), "amqp://h:5672/v");
        assert_eq!(user("amqp://u:p@h/"), "u");
        assert_eq!(user("amqp://h/"), "guest");
    }

    #[test]
    fn rewrites_the_shapes_a_dsn_comes_in() {
        assert_eq!(
            rewrite(
                "amqp://u:p@rabbitmq:5672/%2f/messages?heartbeat=100",
                "ddev-shop-rabbitmq",
                "wto_x"
            ),
            "amqp://u:p@ddev-shop-rabbitmq:5672/wto_x/messages?heartbeat=100",
            "amqp: host and vhost replaced, exchange and query kept"
        );
        assert_eq!(
            rewrite("amqp://u:p@rabbitmq", "h", "v"),
            "amqp://u:p@h:5672/v",
            "amqp: no port, no path"
        );
        assert_eq!(
            rewrite("amqp://rabbitmq:5673/%2f?a=1", "h", "v"),
            "amqp://h:5673/v?a=1",
            "amqp: no credentials"
        );
        assert_eq!(
            user("amqp://rabbitmq:secret@rabbitmq:5672/%2f"),
            "rabbitmq",
            "amqp: user from the DSN"
        );
    }
}
