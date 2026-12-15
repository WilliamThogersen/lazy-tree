use crate::{ddev, git};
use std::collections::BTreeSet;
use std::path::Path;

pub const NAME_MAX: usize = 63;

pub fn project_name(root: &Path) -> String {
    let base = ddev::base_name(root);
    if !git::is_linked_worktree(root) {
        return base;
    }
    let slug = git::worktree_slug(root).unwrap_or_default();
    join_capped(&base, &slug)
}

fn join_capped(base: &str, slug: &str) -> String {
    let name = format!("{base}-{slug}");
    if name.chars().count() <= NAME_MAX {
        return name;
    }
    let slug_len = slug.chars().count();
    match NAME_MAX.checked_sub(slug_len + 1).filter(|m| *m >= 1) {
        Some(max) => format!("{}-{slug}", take(base, max)),
        None => take(slug, NAME_MAX),
    }
}

fn take(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn last(s: &str, n: usize) -> String {
    let count = s.chars().count();
    s.chars().skip(count.saturating_sub(n)).collect()
}

pub fn worktree_hostname(slug: &str, host: &str) -> String {
    let (wild, h) = match host.strip_prefix("*.") {
        Some(rest) => ("*.", rest),
        None => ("", host),
    };
    let name = format!("{slug}-{h}");
    if wild.len() + name.chars().count() <= NAME_MAX {
        return format!("{wild}{name}");
    }
    let slug_len = slug.chars().count();
    let Some(max) = NAME_MAX
        .checked_sub(wild.len() + slug_len + 1)
        .filter(|m| *m >= 1)
    else {
        return format!("{wild}{}", take(slug, NAME_MAX - wild.len()));
    };
    let tail = last(h, max);
    let tail = tail.trim_start_matches(['.', '-']);
    if tail.is_empty() {
        format!("{wild}{slug}")
    } else {
        format!("{wild}{slug}-{tail}")
    }
}

fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    items
        .into_iter()
        .filter(|i| !i.is_empty() && seen.insert(i.clone()))
        .collect()
}

pub fn fqdn_label(fqdn: &str, base: &str) -> Option<String> {
    let label = fqdn.split('.').next()?.to_lowercase();
    let valid = !label.is_empty()
        && label
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    (valid && label != base.to_lowercase() && fqdn.contains('.')).then_some(label)
}

pub fn worktree_hostnames(root: &Path) -> Vec<String> {
    let Some(slug) = git::worktree_slug(root) else {
        return Vec::new();
    };
    let p = git::primary_root(root).unwrap_or_else(|| root.to_path_buf());
    let base = ddev::base_name(&p);
    let files = ddev::config_files(root);
    let all = files
        .iter()
        .flat_map(|f| ddev::yaml_list(f, "additional_hostnames"))
        .chain(
            files
                .iter()
                .flat_map(|f| ddev::yaml_list(f, "additional_fqdns"))
                .filter_map(|h| fqdn_label(&h, &base)),
        )
        .collect::<Vec<_>>();
    unique(all)
        .iter()
        .map(|h| worktree_hostname(&slug, h))
        .collect()
}

pub fn worktree_host(root: &Path) -> String {
    format!("{}.{}", project_name(root), ddev::tld(root))
}

fn plain_host(h: &str) -> bool {
    !h.is_empty()
        && h.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
}

pub fn primary_hosts(p: &Path) -> Vec<String> {
    let tld = ddev::tld(p);
    let mut all = vec![format!("{}.{tld}", ddev::base_name(p))];
    for f in ddev::config_files(p) {
        all.extend(
            ddev::yaml_list(&f, "additional_hostnames")
                .into_iter()
                .map(|h| format!("{h}.{tld}")),
        );
        all.extend(ddev::yaml_list(&f, "additional_fqdns"));
    }
    unique(
        all.into_iter()
            .map(|h| h.to_lowercase())
            .filter(|h| plain_host(h)),
    )
}

pub fn host_map(root: &Path) -> Vec<(String, String)> {
    let p = git::primary_root(root).unwrap_or_else(|| root.to_path_buf());
    let Some(slug) = git::worktree_slug(root) else {
        return Vec::new();
    };
    let (tld, wtld) = (ddev::tld(&p), ddev::tld(root));
    let main = worktree_host(root);
    let base = ddev::base_name(&p);
    let mut pairs = vec![(format!("{base}.{tld}"), main.clone())];
    let files = ddev::config_files(&p)
        .into_iter()
        .chain(ddev::config_files(root));
    for f in files {
        for h in ddev::yaml_list(&f, "additional_hostnames") {
            pairs.push((
                format!("{h}.{tld}"),
                format!("{}.{wtld}", worktree_hostname(&slug, &h)),
            ));
        }
        for h in ddev::yaml_list(&f, "additional_fqdns") {
            let to = fqdn_label(&h, &base).map_or_else(
                || main.clone(),
                |label| format!("{}.{wtld}", worktree_hostname(&slug, &label)),
            );
            pairs.push((h, to));
        }
    }
    finish_map(pairs)
}

fn finish_map(pairs: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    let lowered: Vec<(String, String)> = pairs
        .into_iter()
        .map(|(a, b)| (a.to_lowercase(), b.to_lowercase()))
        .filter(|(a, b)| plain_host(a) && plain_host(b))
        .filter(|(a, _)| seen.insert(a.clone()))
        .collect();
    let targets: BTreeSet<String> = lowered.iter().map(|(_, b)| b.clone()).collect();
    lowered
        .into_iter()
        .filter(|(a, _)| !targets.contains(a))
        .collect()
}

pub fn worktree_hosts(root: &Path) -> Vec<String> {
    unique(host_map(root).into_iter().map(|(_, b)| b))
}

pub fn host_map_path(root: &Path) -> Option<std::path::PathBuf> {
    git::absolute_git_dir(root).map(|g| g.join("wto-host-map"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fqdn_labels() {
        assert_eq!(
            fqdn_label("shop-se.localhost", "shop").as_deref(),
            Some("shop-se")
        );
        assert_eq!(fqdn_label("Shop.localhost", "shop"), None);
        assert_eq!(fqdn_label("localhost", "shop"), None);
    }

    #[test]
    fn hostname_keeps_slug_and_suffix() {
        assert_eq!(
            worktree_hostname("one", "acme-group-nordic"),
            "one-acme-group-nordic"
        );
        assert_eq!(worktree_hostname("one", "*.shop"), "*.one-shop");
        let long = "a".repeat(70);
        let h = worktree_hostname("slug", &format!("{long}.nordic"));
        assert!(h.starts_with("slug-"));
        assert!(h.ends_with(".nordic"));
        assert_eq!(h.chars().count(), NAME_MAX);
    }

    #[test]
    fn worktree_hostnames_are_slug_dash_host_capped_at_63() {
        assert_eq!(
            worktree_hostname("one", "acme-nordic"),
            "one-acme-nordic",
            "a hostname gets the slug in front, so its end still matches store routing"
        );
        assert_eq!(
            worktree_hostname("one", "*.shop"),
            "*.one-shop",
            "a wildcard keeps its *. in front"
        );
        let capped = worktree_hostname("one", &"a".repeat(70));
        assert_eq!(
            format!(
                "{} {} {}",
                capped.chars().count(),
                take(&capped, 4),
                last(&capped, 4)
            ),
            "63 one- aaaa",
            "a long hostname is trimmed to 63 from its start: the slug and the host's end kept"
        );
        assert_eq!(
            worktree_hostname(&"s".repeat(59), "abcdefg.hij"),
            format!("{}-hij", "s".repeat(59)),
            "trimming never leaves a dangling dot or hyphen"
        );
        assert_eq!(
            worktree_hostname(&"s".repeat(70), "x").chars().count(),
            63,
            "a slug of 63 or more is the whole name"
        );
    }

    #[test]
    fn long_names_trim_the_base() {
        let base = "b".repeat(70);
        let name = join_capped(&base, "slug");
        assert_eq!(name.chars().count(), NAME_MAX);
        assert!(name.ends_with("-slug"));
    }

    #[test]
    fn primary_hosts_drop_wildcards() {
        let p = std::env::temp_dir().join(format!("lt-hosts-primary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join(".ddev")).unwrap();
        std::fs::write(
            p.join(".ddev").join("config.yaml"),
            "name: shop\ntype: shopware6\nadditional_hostnames: [admin, \"*.wild\"]\nadditional_fqdns:\n    - Shop.localhost   # the one the data uses\n",
        )
        .unwrap();
        assert_eq!(
            primary_hosts(&p).join(" "),
            "shop.ddev.site admin.ddev.site shop.localhost",
            "primary hosts: name, hostnames, fqdns; wildcards dropped"
        );
        std::fs::remove_dir_all(&p).unwrap();
    }

    #[test]
    fn map_drops_hosts_that_are_targets() {
        let m = finish_map(vec![
            ("a.ddev.site".into(), "b.ddev.site".into()),
            ("b.ddev.site".into(), "c.ddev.site".into()),
        ]);
        assert_eq!(m, [("a.ddev.site".to_string(), "b.ddev.site".to_string())]);
    }
}
