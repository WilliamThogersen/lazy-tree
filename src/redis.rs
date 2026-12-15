use crate::apply::Ctx;
use crate::lock;
use crate::settings::Tri;
use crate::{ddev, docker, envfile, fsx, git, out, registry};
use std::path::{Path, PathBuf};

const KEYS: [&str; 3] = [
    "REDIS_CACHE_HOST",
    "REDIS_CACHE_DATABASE",
    "REDIS_HTTP_CACHE_DATABASE",
];

pub fn registry_file(root: &Path) -> Option<PathBuf> {
    registry::path(root, registry::REDIS)
}

pub fn entry_of(root: &Path, path: &str) -> Option<Vec<String>> {
    registry::first_where(&registry_file(root)?, 0, path)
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
    let live = git::all_checkouts(root);
    registry::rows(&f)
        .into_iter()
        .map(|r| registry::field(&r, 0))
        .filter(|p| !registry::live_linked(root, p, &live))
        .collect()
}

fn used_dbs(root: &Path) -> Vec<String> {
    let mut used = vec!["0".to_string(), "1".to_string()];
    let primary = git::primary_root(root).unwrap_or_else(|| root.to_path_buf());
    for f in [".env.local", ".env"] {
        let file = primary.join(f);
        used.extend(envfile::value(&file, "REDIS_CACHE_DATABASE"));
        used.extend(envfile::value(&file, "REDIS_HTTP_CACHE_DATABASE"));
    }
    let Some(reg) = registry_file(root).filter(|f| f.is_file()) else {
        return used;
    };
    let rows = registry::rows(&reg);
    for c in git::all_checkouts(root) {
        if !(c.is_dir() && git::is_linked_worktree(&c)) {
            continue;
        }
        let key = c.display().to_string();
        for r in rows.iter().filter(|r| registry::field(r, 0) == key) {
            used.push(registry::field(r, 1));
            used.push(registry::field(r, 2));
        }
    }
    used
}

pub fn free_pair(root: &Path, databases: u64) -> Option<(u64, u64)> {
    let used = used_dbs(root);
    let taken = |n: u64| used.iter().any(|u| u.trim() == n.to_string());
    let top = databases.saturating_sub(2);
    (2..=top)
        .step_by(2)
        .find(|n| !taken(*n) && !taken(n + 1))
        .map(|n| (n, n + 1))
}

fn wanted(ctx: &Ctx, env_file: &Path) -> bool {
    let tri = ctx.settings.tri("WTO_SHARE_REDIS");
    if tri == Tri::Off || !env_file.is_file() {
        return false;
    }
    tri == Tri::On || KEYS.iter().any(|k| envfile::has_key(env_file, k))
}

fn primary_redis_up(rc: &str) -> bool {
    if !docker::exists(rc) {
        out::log(&format!(
            "redis: the primary's container {rc} does not exist (run ddev start in the primary first); keeping this worktree's own redis"
        ));
        return false;
    }
    if docker::running(rc) {
        return true;
    }
    out::log(&format!("starting the primary's redis container {rc}"));
    if docker::start(rc) {
        return true;
    }
    out::log(&format!(
        "redis: could not start {rc}; keeping this worktree's own redis"
    ));
    false
}

fn take_pair(ctx: &Ctx, env_file: &Path, reg: &Path, rc: &str) -> Option<(String, String)> {
    let me = ctx.root.display().to_string();
    for p in stale(&ctx.root) {
        forget(&ctx.root, &p);
    }
    if let Some(e) = registry::first_where(reg, 0, &me) {
        return Some((registry::field(&e, 1), registry::field(&e, 2)));
    }
    let dbs = ctx.settings.number("WTO_REDIS_DATABASES", 16);
    let Some((cache, http)) = free_pair(&ctx.root, dbs) else {
        out::log(&format!(
            "redis: no free db number pair left on {rc} ({dbs} databases, 2 per worktree, 0 and 1 are the primary's); keeping this worktree's own redis"
        ));
        return None;
    };
    let orig = |k: &str| {
        envfile::raw(env_file, k)
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "-".into())
    };
    let (c, h) = (cache.to_string(), http.to_string());
    registry::append(
        reg,
        &[
            &me,
            &c,
            &h,
            &orig(KEYS[0]),
            &orig(KEYS[1]),
            &orig(KEYS[2]),
            &fsx::name_of(env_file),
        ],
    );
    Some((c, h))
}

pub fn share(ctx: &Ctx, env_file: &Path) -> bool {
    if !wanted(ctx, env_file) {
        return false;
    }
    let rc = ddev::primary_container(&ctx.root, "redis");
    if !primary_redis_up(&rc) {
        return false;
    }
    let Some(reg) = registry_file(&ctx.root) else {
        return false;
    };
    let Ok(held) = lock::lock_entry(&reg, 30) else {
        out::log("redis: the db number registry is locked; keeping this worktree's own redis");
        return false;
    };
    let pair = take_pair(ctx, env_file, &reg, &rc);
    held.release();
    let Some((cache, http)) = pair else {
        return false;
    };
    let _ = envfile::set(
        env_file,
        &[
            (KEYS[0], rc.clone()),
            (KEYS[1], cache.clone()),
            (KEYS[2], http.clone()),
        ],
    );
    out::log(&format!(
        "redis: using the primary's {rc}, db {cache} (cache) and {http} (http cache)"
    ));
    true
}

pub fn restore(root: &Path) {
    let me = root.display().to_string();
    let Some(entry) = entry_of(root, &me) else {
        return;
    };
    let rel = Some(registry::field(&entry, 6))
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| ".env.local".into());
    let file = root.join(rel);
    if file.is_file() {
        for (i, k) in KEYS.iter().enumerate() {
            let v = registry::field(&entry, i + 3);
            if v.is_empty() || v == "-" {
                let _ = envfile::unset(&file, &[k]);
            } else {
                let _ = envfile::set(&file, &[(k, v)]);
            }
        }
    }
    forget(root, &me);
    out::log("redis: this worktree uses its own redis again; its db numbers are freed");
}

fn hooks_block(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("hooks:") {
            inside = true;
            continue;
        }
        if inside && line.chars().next().is_some_and(|c| c != ' ' && c != '#') {
            break;
        }
        if inside {
            out.push(line);
        }
    }
    out
}

#[derive(Default)]
struct HookFilter {
    out: String,
    event: String,
    header: String,
    had_items: bool,
    item: String,
    item_indent: Option<usize>,
}

impl HookFilter {
    fn flush_item(&mut self, word: &str) {
        if !self.item.is_empty() && !matches_word(&self.item, word) {
            self.event.push_str(&self.item);
        }
        self.item.clear();
    }

    fn flush_event(&mut self, word: &str) {
        self.flush_item(word);
        if !self.header.is_empty() && (!self.had_items || !self.event.is_empty()) {
            self.out.push_str(&self.header);
            self.out.push_str(&self.event);
        }
        self.event.clear();
        self.header.clear();
        self.had_items = false;
        self.item_indent = None;
    }

    fn line(&mut self, line: &str, word: &str) {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            return;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        if line.trim_start_matches(' ').starts_with("- ") {
            if self.item_indent.is_none_or(|i| indent <= i) {
                self.flush_item(word);
                self.item_indent = Some(indent);
                self.had_items = true;
            }
            self.item.push_str(line);
            self.item.push('\n');
            return;
        }
        if !self.item.is_empty() && self.item_indent.is_some_and(|i| indent > i) {
            self.item.push_str(line);
            self.item.push('\n');
            return;
        }
        self.flush_event(word);
        self.header = format!("{line}\n");
    }
}

fn matches_word(item: &str, word: &str) -> bool {
    if word == "^$" {
        return item.is_empty();
    }
    item.to_lowercase().contains(&word.to_lowercase())
}

pub fn filter_hooks(config: &Path, word: &str) -> String {
    let Some(text) = fsx::read_opt(config) else {
        return String::new();
    };
    let mut f = HookFilter::default();
    for line in hooks_block(&text) {
        f.line(line, word);
    }
    f.flush_event(word);
    if f.out.is_empty() {
        String::new()
    } else {
        format!("hooks:\n{}", f.out)
    }
}

fn event_names(all: &str, indent: &str) -> Vec<String> {
    all.lines()
        .filter_map(|l| l.strip_prefix(indent))
        .filter(|l| !l.starts_with(' '))
        .filter_map(|l| l.split_once(':').map(|(n, _)| n))
        .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphabetic() || c == '-'))
        .map(String::from)
        .collect()
}

pub fn hooks_with_noops(all: &str, kept: &str) -> String {
    let mut out = if kept.is_empty() {
        "hooks:".to_string()
    } else {
        kept.trim_end_matches('\n').to_string()
    };
    let indent: String = all
        .lines()
        .nth(1)
        .map(|l| l.chars().take_while(|c| *c == ' ').collect())
        .filter(|s: &String| !s.is_empty())
        .unwrap_or_else(|| "    ".into());
    for ev in event_names(all, &indent) {
        if kept
            .lines()
            .any(|l| l.starts_with(&format!("{indent}{ev}:")))
        {
            continue;
        }
        out.push_str(
            &[
                "\n",
                &indent,
                &ev,
                ":\n",
                &indent,
                &indent,
                "- exec-host: \"true\"",
            ]
            .concat(),
        );
    }
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_redis_items_and_adds_noops() {
        let dir = std::env::temp_dir().join(format!("lt-redis-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.yaml");
        std::fs::write(
            &cfg,
            "name: x\nhooks:\n    post-start:\n        - exec: redis-cli flushall\n    pre-start:\n        - exec-host: echo hi\n          service: web\nother: 1\n",
        )
        .unwrap();
        let all = filter_hooks(&cfg, "^$");
        let kept = filter_hooks(&cfg, "redis");
        assert_eq!(
            kept,
            "hooks:\n    pre-start:\n        - exec-host: echo hi\n          service: web\n"
        );
        let merged = hooks_with_noops(&all, &kept);
        assert!(merged.ends_with("    post-start:\n        - exec-host: \"true\"\n"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn noops_fill_every_emptied_event() {
        let all = "hooks:\n    post-start:\n        - exec-host: \"ddev exec -s redis redis-cli x\"\n    post-import-db:\n        - exec-host: echo imported";
        let kept = "hooks:\n    post-import-db:\n        - exec-host: echo imported";
        assert_eq!(
            hooks_with_noops(all, kept),
            "hooks:\n    post-import-db:\n        - exec-host: echo imported\n    post-start:\n        - exec-host: \"true\"\n",
            "hooks: an event left empty gets a no-op, so DDEV replaces it"
        );
        assert_eq!(
            hooks_with_noops("hooks:\n  post-start: [redis-cli x]\n", ""),
            "hooks:\n  post-start:\n    - exec-host: \"true\"\n",
            "hooks: 2-space indentation is kept"
        );
        assert_eq!(
            hooks_with_noops("hooks:\n    post-start:\n        - exec-host: redis", ""),
            "hooks:\n    post-start:\n        - exec-host: \"true\"\n",
            "hooks: nothing kept at all"
        );
    }
}
