use crate::apply::Ctx;
use crate::dbstep::DbOutcome;
use crate::settings::DbMode;
use crate::{clonedb, compose, fsx, magento, mutagen, redis};
use std::fmt::Write;

pub fn name_cfg(ctx: &Ctx) -> String {
    let mut out = format!(
        "override_config: true\nname: {}\nadditional_fqdns: []\n",
        ctx.project_name
    );
    if ctx.is_worktree {
        let names = crate::hosts::worktree_hostnames(&ctx.root);
        if names.is_empty() {
            out.push_str("additional_hostnames: []\n");
        } else {
            out.push_str("additional_hostnames:\n");
            for n in names {
                let _ = writeln!(out, "    - \"{n}\"");
            }
        }
    }
    out
}

pub fn write_name_cfg(ctx: &Ctx) {
    let path = ctx.root.join(".ddev").join("config.local.yaml");
    let current = fsx::read_opt(&path).unwrap_or_default();
    if !current.starts_with(&ctx.name_cfg) {
        let _ = std::fs::write(&path, &ctx.name_cfg);
    }
}

fn redis_hooks(ctx: &Ctx) -> String {
    let cfg = ctx.root.join(".ddev").join("config.yaml");
    let all = redis::filter_hooks(&cfg, "^$");
    let kept = redis::filter_hooks(&cfg, "redis");
    if all == kept {
        String::new()
    } else {
        redis::hooks_with_noops(&all, &kept)
    }
}

pub fn local_config(ctx: &Ctx, o: &DbOutcome) {
    let mut out = ctx.name_cfg.clone();
    if o.compose.omit_db {
        out.push_str("omit_containers: [db]\n");
    }
    if o.shared.redis {
        out.push_str(&redis_hooks(ctx));
    }
    if o.shopware_domains
        || ctx.settings.mode == DbMode::Image && ctx.is_worktree
        || o.services.replaces_db()
    {
        out.push_str("disable_settings_management: true\n");
    }
    out.push_str(&web_environment(&o.services.web_env));
    if ctx.settings.flag("WTO_SHARE_DEPS") {
        let uploads = ctx.settings.list("WTO_UPLOAD_DIRS");
        if uploads.is_empty() {
            out.push_str("upload_dirs: []\n");
        } else {
            out.push_str("upload_dirs:\n");
            for u in uploads {
                let _ = writeln!(out, "    - {u}");
            }
        }
    }
    let _ = std::fs::write(ctx.root.join(".ddev").join("config.local.yaml"), out);
}

pub fn web_environment(vars: &[String]) -> String {
    if vars.is_empty() {
        return String::new();
    }
    let mut text = "web_environment:\n".to_string();
    for v in vars {
        let quoted = v.replace('\\', "\\\\").replace('"', "\\\"");
        let _ = writeln!(text, "    - \"{quoted}\"");
    }
    text
}

fn mounted_dirs(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let item = l.trim_start().strip_prefix('-')?.trim();
            let item = item.trim_matches('"');
            item.split_once(":/var/www/html/")
                .map(|(_, d)| d.to_string())
        })
        .filter(|d| !d.is_empty())
        .collect()
}

pub fn deps_compose(ctx: &Ctx, mounts: &[String]) {
    let path = compose::deps_path(&ctx.root);
    if let Some(text) = fsx::read_opt(&path) {
        for was in mounted_dirs(&text) {
            let still = mounts.iter().any(|m| {
                m.split_once(":/var/www/html/")
                    .is_some_and(|(_, d)| d == was)
            });
            if !still {
                mutagen::drop_ignore(&ctx.root, &was);
            }
        }
    }
    if mounts.is_empty() {
        fsx::remove_file(&path);
        return;
    }
    let mut out = String::from("services:\n  web:\n    volumes:\n");
    for m in mounts {
        let _ = writeln!(out, "      - \"{m}\"");
    }
    let _ = std::fs::write(&path, out);
}

fn magento_hooks(ctx: &Ctx, o: &DbOutcome) -> String {
    magento::write_deploy(&ctx.root);
    let mut out = String::from("hooks:\n    post-start:\n");
    if o.magento_clone && ctx.settings.mode == DbMode::Clone {
        let sql = fsx::name_of(&clonedb::domains_sql(&ctx.root));
        let _ = writeln!(
            out,
            "        - exec: mysql -uroot -proot {} < /mnt/ddev_config/{sql}\n          service: db",
            o.db_name
        );
    }
    let deploy = fsx::name_of(&magento::deploy_path(&ctx.root));
    let _ = writeln!(
        out,
        "        - exec: test -f bin/magento || php /mnt/ddev_config/{deploy}"
    );
    out.push_str("        - exec: test -f bin/magento || composer install --no-interaction\n");
    out.push_str("        - exec: test ! -f bin/magento || bin/magento cache:flush\n");
    if o.magento_clone && !o.magento_search.is_empty() {
        let _ = writeln!(
            out,
            "        - exec: sh /mnt/ddev_config/{}",
            fsx::name_of(&magento::reindex_path(&ctx.root))
        );
    }
    out
}

fn shopware_hooks(ctx: &Ctx, o: &DbOutcome) -> String {
    let mut out = String::from("hooks:\n    post-start:\n");
    if ctx.settings.mode == DbMode::Clone {
        let sql = fsx::name_of(&clonedb::domains_sql(&ctx.root));
        let _ = writeln!(
            out,
            "        - exec: mysql -uroot -proot {} < /mnt/ddev_config/{sql}\n          service: db",
            o.db_name
        );
    }
    out.push_str(
        "        - exec: test ! -f vendor/autoload_runtime.php || bin/console cache:clear\n",
    );
    out
}

pub fn hooks_config(ctx: &Ctx, o: &DbOutcome) {
    let path = ctx
        .root
        .join(".ddev")
        .join("config.worktree-optimizer.local.yaml");
    let text = if ctx.is_worktree && ctx.opted_in && ctx.project_type == "magento2" {
        magento_hooks(ctx, o)
    } else if o.shopware_domains {
        shopware_hooks(ctx, o)
    } else {
        fsx::remove_file(&path);
        return;
    };
    let _ = std::fs::write(&path, text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_environment_quotes_values() {
        assert_eq!(web_environment(&[]), "");
        assert_eq!(
            web_environment(&["A=x\"y".to_string()]),
            "web_environment:\n    - \"A=x\\\"y\"\n"
        );
    }

    #[test]
    fn reads_mounted_dirs() {
        let text = "services:\n  web:\n    volumes:\n      - \"/a/vendor:/var/www/html/vendor\"\n      - /b:/var/www/html/app/node_modules\n";
        assert_eq!(mounted_dirs(text), ["vendor", "app/node_modules"]);
    }
}
