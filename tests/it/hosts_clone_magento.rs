use crate::common::{Fx, Run, exe, is_link, read, write};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const SHOP_YAML: &str = "name: shop
type: shopware6
additional_hostnames: [admin, \"*.wild\"]
additional_fqdns:
    - Shop.localhost   # the one the data uses
database:
    type: mysql
hooks:
    post-start:
        - exec-host: echo own-hook
";

const SHOP_TABLES: &str = "sales_order\tBASE TABLE\nsales_order_grid\tBASE TABLE\nquote\tBASE TABLE\nquote_item\tBASE TABLE\ncustomer_entity\tBASE TABLE\ncustomer_visitor\tBASE TABLE\nreport_viewed\tBASE TABLE\nreport_view_v\tVIEW\ncore_config_data\tBASE TABLE\n";

const CLONE_ENV: &str = "WTO_ENABLED=1\nWTO_DB_MODE=clone\n";

fn q(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn lt_env(fx: &Fx, vars: &str, args: &[&str]) -> Run {
    let words: Vec<String> = args.iter().map(|a| q(a)).collect();
    fx.sh(
        &fx.root,
        &format!("{vars} {} {}", q(exe()), words.join(" ")),
    )
}

fn ap(fx: &Fx, vars: &str, flags: &[&str], dir: &Path) -> Run {
    let d = dir.display().to_string();
    let mut args = vec!["ddev", "apply"];
    args.extend_from_slice(flags);
    args.push(&d);
    lt_env(fx, vars, &args)
}

fn db(fx: &Fx, vars: &str, dir: &Path, rest: &[&str]) -> Run {
    let d = dir.display().to_string();
    let mut args = vec!["db", "-C", &d];
    args.extend_from_slice(rest);
    lt_env(fx, vars, &args)
}

fn docker_fx() -> Fx {
    let mut fx = Fx::new();
    fx.fake_from("docker", "hosts_clone_magento-docker");
    fs::create_dir_all(fx.path("vols")).unwrap();
    write(&fx.path("tables"), SHOP_TABLES);
    for (k, f) in [
        ("FAKE_LOG", "docker.log"),
        ("FAKE_ARGS", "args.log"),
        ("FAKE_STARTED", "started.log"),
        ("FAKE_PINGS", "pings"),
        ("FAKE_VOLS", "vols"),
        ("FAKE_TABLES", "tables"),
        ("FAKE_MAGENTO_SEARCH", "magento-search"),
    ] {
        let p = fx.path(f).display().to_string();
        fx.set_env(k, &p);
    }
    fx.set_env("FAKE_RUNNING", "");
    fx.set_env("FAKE_STOPPED", "");
    fx.set_env("WTO_THEME_ROWS_CMD", "false");
    fx
}

fn args(fx: &Fx) -> String {
    read(&fx.path("args.log"))
}

fn clear(fx: &Fx, name: &str) {
    fs::write(fx.path(name), "").unwrap();
}

fn vol(fx: &Fx, name: &str) -> PathBuf {
    fx.path("vols").join(name)
}

fn vol_text(fx: &Fx, name: &str) -> String {
    read(&vol(fx, name)).trim_end().to_string()
}

fn rm(p: &Path) {
    let _ = fs::remove_file(p);
}

fn count_prefix(text: &str, prefix: &str) -> usize {
    text.lines().filter(|l| l.starts_with(prefix)).count()
}

fn builds(fx: &Fx) -> usize {
    count_prefix(&args(fx), "rund ")
}

fn line_has(text: &str, first: &str, then: &str) -> bool {
    text.lines().any(|l| {
        l.find(first)
            .is_some_and(|i| l[i + first.len()..].contains(then))
    })
}

fn in_order(text: &str, parts: &[&str]) -> bool {
    let mut rest = text;
    for p in parts {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    true
}

fn post_start(file: &Path) -> String {
    let text = read(file);
    let mut on = false;
    let mut out = Vec::new();
    for l in text.lines() {
        if on {
            out.push(l.trim_start_matches(' ').to_string());
        } else if l.contains("post-start:") {
            on = true;
        }
    }
    out.join("|")
}

fn after(text: &str, header: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    match lines.iter().position(|l| *l == header) {
        Some(i) => lines[i..lines.len().min(i + n + 1)].join("\n"),
        None => String::new(),
    }
}

fn addon(dir: &Path, name: &str, extra: &str) {
    write(
        &dir.join(".ddev")
            .join(format!("docker-compose.{name}.yaml")),
        &format!("#ddev-generated\nservices:\n  {name}:\n    image: x\n{extra}"),
    );
}

fn common(fx: &Fx, dir: &Path, name: &str) -> PathBuf {
    PathBuf::from(fx.git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ))
    .join(name)
}

fn git_dir(fx: &Fx, dir: &Path) -> PathBuf {
    PathBuf::from(fx.git(dir, &["rev-parse", "--absolute-git-dir"]))
}

fn status(fx: &Fx, dir: &Path) -> String {
    fx.git(dir, &["status", "--porcelain", "--untracked-files=all"])
}

fn env_file(dir: &Path, text: &str) {
    write(&dir.join(".ddev").join("worktree-optimizer.env"), text);
}

fn shop(fx: &Fx) -> PathBuf {
    let shop = fx.path("shop");
    write(&shop.join(".env.local"), "APP_URL=https://shop.ddev.site\n");
    fx.repo("shop", SHOP_YAML);
    write(&shop.join("install.lock"), "x\n");
    fs::create_dir_all(shop.join("public/theme/abc")).unwrap();
    fx.worktree(&shop, "wt/one");
    fx.worktree(&shop, "wt/two");
    addon(
        &shop,
        "phpmyadmin",
        "    environment:\n      - HTTPS_EXPOSE=8137:80\n",
    );
    shop
}

fn shop_worktree(fx: &Fx, shop: &Path, leaf: &str) -> PathBuf {
    let wt = fx.worktree(shop, &format!("wt/{leaf}"));
    write(
        &wt.join(".env.local"),
        "DATABASE_URL=mysql://db:db@db:3306/db\n",
    );
    wt
}

#[test]
fn clone_from_the_primary() {
    let mut fx = docker_fx();
    let shop = shop(&fx);
    let s4 = shop_worktree(&fx, &shop, "four");
    clone_db_name(&mut fx, &s4);
    fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    clone_first_apply(&fx, &shop, &s4);
    clone_restart_and_reclone(&fx, &s4);
    clone_failures(&fx, &s4);
    clone_stopped_and_paused(&mut fx, &s4);
}

fn clone_db_name(fx: &mut Fx, s4: &Path) {
    env_file(s4, CLONE_ENV);
    fx.set_env("FAKE_RUNNING", "ddev-shop-four-db");
    let r = db(fx, "", s4, &["name"]);
    assert_eq!(r.out, "db", "clone -> DDEV's own db name: {}", r.all());
    rm(&s4.join(".ddev/worktree-optimizer.env"));
}

fn clone_first_apply(fx: &Fx, shop: &Path, s4: &Path) {
    clear(fx, "args.log");
    let r = ap(fx, "WTO_QUIET=0", &["--db-mode", "clone"], s4);
    assert_eq!(r.code, 0, "clone: apply succeeds: {}", r.all());
    assert!(
        vol(fx, "shop-four-mariadb").is_file(),
        "clone: DDEV's volume name is shop-four-mariadb: {}",
        args(fx)
    );
    assert_eq!(
        vol_text(fx, "shop-four-mariadb"),
        "data",
        "clone: the volume is filled"
    );
    let seq: Vec<String> = args(fx)
        .lines()
        .filter(|l| {
            l.starts_with("pause ") || l.starts_with("unpause ") || l.contains("reflink=always")
        })
        .map(|l| {
            if l.starts_with("run ") {
                "copy".to_string()
            } else {
                l.to_string()
            }
        })
        .collect();
    assert_eq!(
        seq.join("|"),
        "pause ddev-shop-db|copy|unpause ddev-shop-db",
        "clone: pause, reflink copy, unpause, in that order"
    );
    assert!(
        line_has(
            &args(fx),
            "ddev-shop-db-vol:/src:ro",
            "shop-four-mariadb:/dst"
        ),
        "clone: from the primary's datadir volume into the worktree's: {}",
        args(fx)
    );
    assert!(
        read(&s4.join(".env.local"))
            .lines()
            .any(|l| l == "DATABASE_URL=mysql://db:db@db:3306/db"),
        "clone: DATABASE_URL is DDEV's own db"
    );
    assert!(
        r.all()
            .contains("db clone: shop-four-mariadb is a copy-on-write clone"),
        "clone: apply says what it did: {}",
        r.all()
    );
    let projects = read(&common(fx, s4, "wto-worktree-projects"));
    assert!(
        projects
            .lines()
            .any(|l| l == format!("shop-four\t{}", s4.display())),
        "apply records the worktree's ddev project for prune.sh: {projects}"
    );
    clone_hooks(fx, shop, s4);
}

fn clone_hooks(fx: &Fx, shop: &Path, s4: &Path) {
    addon(s4, "phpmyadmin", "    depends_on:\n      - db\n");
    ap(fx, "", &["--db-mode", "clone"], s4);
    let idle = read(&s4.join(".ddev/docker-compose.zz-worktree-idle.yaml"));
    assert!(
        after(&idle, "  phpmyadmin:", 1).contains("wto-disabled"),
        "clone: phpmyadmin is switched off too (web and db only): {idle}"
    );
    assert!(
        !read(&s4.join(".ddev/config.local.yaml")).contains("omit_containers"),
        "clone: the worktree keeps its db container"
    );
    assert_eq!(
        post_start(&s4.join(".ddev/config.worktree-optimizer.local.yaml")),
        "- exec: mysql -uroot -proot db < /mnt/ddev_config/wto-worktree-domains.sql|service: db|- exec: test ! -f vendor/autoload_runtime.php || bin/console cache:clear",
        "clone: domains hook in the db service, before cache:clear"
    );
    assert!(
        read(&s4.join(".ddev/wto-worktree-domains.sql")).contains("shop-four.ddev.site"),
        "clone: the domain SQL names the worktree host"
    );
    assert!(
        !read(&common(fx, shop, "wto-worktree-domains")).contains("shop-four"),
        "clone: its domains are not registered for pruning"
    );
    let log = read(&fx.path("docker.log"));
    assert!(
        !(log.contains("INSERT") && log.contains("shop-four")),
        "clone: no domain row goes into the primary"
    );
    assert!(
        !status(fx, s4).contains("wto-worktree-domains"),
        "clone: the domain SQL stays out of git status"
    );
}

fn clone_restart_and_reclone(fx: &Fx, s4: &Path) {
    clear(fx, "args.log");
    ap(fx, "", &["--db-mode", "clone"], s4);
    assert_eq!(
        count_prefix(&args(fx), "pause"),
        0,
        "clone: a restart never clones over the worktree's data"
    );
    clear(fx, "args.log");
    ap(fx, "", &["--db-mode", "clone", "--reclone-db"], s4);
    let a = args(fx);
    assert!(
        count_prefix(&a, "rm ddev-shop-four-db") > 0 && count_prefix(&a, "pause ddev-shop-db") > 0,
        "clone: --reclone-db removes the worktree's db and clones again: {a}"
    );
    fs::write(vol(fx, "shop-four-mariadb"), "incomplete\n").unwrap();
    clear(fx, "args.log");
    ap(fx, "", &["--db-mode", "clone"], s4);
    assert_eq!(
        vol_text(fx, "shop-four-mariadb"),
        "data",
        "clone: an interrupted clone is cloned again"
    );
}

fn clone_failures(fx: &Fx, s4: &Path) {
    rm(&vol(fx, "shop-four-mariadb"));
    ap(fx, "", &["--db-mode", "default"], s4);
    rm(&vol(fx, "shop-four-mariadb"));
    clear(fx, "args.log");
    let r = ap(fx, "FAKE_PAUSE_FAILS=1", &["--db-mode", "clone"], s4);
    let state = if vol(fx, "shop-four-mariadb").is_file() {
        vol_text(fx, "shop-four-mariadb")
    } else {
        "missing".to_string()
    };
    assert_eq!(
        format!("{} {state}", r.code),
        "1 empty",
        "clone: a failed pause stops the clone, the volume stays empty for the next run"
    );
    assert!(
        !args(fx).contains("reflink"),
        "clone: nothing is copied unpaused"
    );
    rm(&vol(fx, "shop-four-mariadb"));
    clear(fx, "args.log");
    let r = ap(fx, "FAKE_NO_REFLINK=1", &["--db-mode", "clone"], s4);
    assert_eq!(r.code, 1, "clone: no reflink -> apply fails: {}", r.all());
    assert_ne!(
        read(&git_dir(fx, s4).join("wto-db-mode")).trim(),
        "clone",
        "clone: a failed run does not save the mode"
    );
    assert!(
        r.all().contains("WTO_DB_CLONE_FULL_COPY=1"),
        "clone: the failure names the way out: {}",
        r.all()
    );
    assert!(
        count_prefix(&args(fx), "unpause ddev-shop-db") > 0,
        "clone: the primary is unpaused after a failed copy"
    );
    env_file(
        s4,
        "WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_DB_CLONE_FULL_COPY=1\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\n",
    );
    rm(&vol(fx, "shop-four-mariadb"));
    let r = ap(fx, "FAKE_NO_REFLINK=1", &[], s4);
    assert_eq!(
        format!("{} {}", r.code, vol_text(fx, "shop-four-mariadb")),
        "0 data",
        "clone: WTO_DB_CLONE_FULL_COPY=1 falls back to a full copy"
    );
    rm(&s4.join(".ddev/worktree-optimizer.env"));
    rm(&vol(fx, "shop-four-mariadb"));
}

fn clone_stopped_and_paused(fx: &mut Fx, s4: &Path) {
    fx.set_env("FAKE_RUNNING", "");
    fx.set_env("FAKE_STOPPED", "ddev-shop-db");
    clear(fx, "args.log");
    clear(fx, "started.log");
    ap(fx, "", &["--db-mode", "clone"], s4);
    assert_eq!(
        count_prefix(&args(fx), "pause"),
        0,
        "clone: a stopped primary is copied without a pause"
    );
    assert_eq!(
        format!(
            "{}|{}",
            vol_text(fx, "shop-four-mariadb"),
            read(&fx.path("started.log")).trim_end()
        ),
        "data|ddev-shop-db",
        "clone: and started afterwards"
    );
    fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    fx.set_env("FAKE_STOPPED", "");
    clear(fx, "args.log");
    let r = ap(
        fx,
        "FAKE_PAUSED=ddev-shop-db WTO_QUIET=0",
        &["--db-mode", "clone"],
        s4,
    );
    assert!(
        args(fx).lines().any(|l| l == "unpause ddev-shop-db"),
        "clone: a primary left paused by a killed clone is unpaused: {}",
        args(fx)
    );
    assert!(
        r.all().contains("left paused by an interrupted db clone"),
        "clone: and that is logged: {}",
        r.all()
    );
    ap(fx, "", &["--db-mode", "off"], s4);
    assert!(
        !s4.join(".ddev/wto-worktree-domains.sql").exists(),
        "clone: mode off drops the domain SQL"
    );
}

struct Seed {
    shop: PathBuf,
    s4: PathBuf,
    s5: PathBuf,
    s6: PathBuf,
    meta: PathBuf,
}

fn seedenv(dir: &Path, extra: &str) {
    env_file(
        dir,
        &format!(
            "WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\nWTO_DB_CLONE_SCHEMA_ONLY=\"report_* customer_visitor quote* sales_*\"\n{extra}"
        ),
    );
    write(
        &dir.join(".env.local"),
        "DATABASE_URL=mysql://db:db@db:3306/db\n",
    );
}

fn seed_fx() -> (Fx, Seed) {
    let mut fx = docker_fx();
    let shop = shop(&fx);
    let s4 = shop_worktree(&fx, &shop, "four");
    let s5 = fx.worktree(&shop, "wt/five");
    let s6 = fx.worktree(&shop, "wt/six");
    seedenv(&s5, "");
    seedenv(&s6, "");
    let meta = common(&fx, &shop, "wto-db-seed");
    fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    let seed = Seed {
        shop,
        s4,
        s5,
        s6,
        meta,
    };
    (fx, seed)
}

fn seeded() -> (Fx, Seed) {
    let (fx, sd) = seed_fx();
    let r = ap(&fx, "", &[], &sd.s5);
    assert_eq!(r.code, 0, "setup: the first seed build: {}", r.all());
    let r = ap(&fx, "", &[], &sd.s6);
    assert_eq!(r.code, 0, "setup: the second worktree's copy: {}", r.all());
    (fx, sd)
}

fn meta_value(meta: &Path, key: &str) -> String {
    let prefix = format!("{key}=");
    read(meta)
        .lines()
        .find_map(|l| l.strip_prefix(&prefix).map(String::from))
        .unwrap_or_default()
}

fn set_built(meta: &Path, value: u64) {
    let text: Vec<String> = read(meta)
        .lines()
        .map(|l| {
            if l.starts_with("built=") {
                format!("built={value}")
            } else {
                l.to_string()
            }
        })
        .collect();
    fs::write(meta, format!("{}\n", text.join("\n"))).unwrap();
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn clone_with_schema_only_seed() {
    let (fx, sd) = seed_fx();
    clear(&fx, "args.log");
    clear(&fx, "docker.log");
    let r = ap(&fx, "WTO_QUIET=0", &[], &sd.s5);
    assert_eq!(r.code, 0, "seed: apply succeeds: {}", r.all());
    assert_eq!(
        vol_text(&fx, "shop-five-mariadb"),
        "data",
        "seed: the worktree's volume is filled"
    );
    let a = args(&fx);
    assert_eq!(
        count_prefix(&a, "pause"),
        0,
        "seed: the primary is never paused"
    );
    assert_eq!(builds(&fx), 1, "seed: built once");
    let rund: Vec<&str> = a.lines().filter(|l| l.starts_with("rund ")).collect();
    assert!(
        rund.iter().any(|l| l.contains("--name shop-wto-db-seed-build -v shop-wto-db-seed:/var/lib/mysql --user 501:20 -v /fake/ddev-config:/mnt/ddev_config:ro dbimage")),
        "seed: loaded by a throwaway server from the primary's image, user and config: {rund:?}"
    );
    assert!(
        !rund.iter().any(|l| l.contains("ddev-shop-db-vol")),
        "seed: the primary's volume is never mounted"
    );
    assert!(
        a.lines()
            .any(|l| l.starts_with("volume create") && l.ends_with(" shop-wto-db-seed")),
        "seed: the volume is named after the primary: {a}"
    );
    assert!(
        a.contains(&format!(
            "label dev.lazy-tree.db-seed-root={} shop-wto-db-seed",
            sd.shop.display()
        )),
        "seed: its volume is labelled with the repo: {a}"
    );
    seed_dumps(&fx, &sd, &r);
    seed_reused(&fx, &sd);
}

fn seed_dumps(fx: &Fx, sd: &Seed, r: &Run) {
    let a = args(fx);
    let dumps: Vec<&str> = a.lines().filter(|l| l.starts_with("dump ")).collect();
    assert_eq!(
        dumps.first().copied().unwrap_or_default(),
        "dump ddev-shop-db --no-data --triggers db sales_order sales_order_grid quote quote_item customer_visitor report_viewed",
        "seed: the schema-only tables go into a --no-data pass, first"
    );
    assert_eq!(
        dumps.get(1).copied().unwrap_or_default(),
        "dump ddev-shop-db --routines --triggers --events --ignore-table=db.sales_order --ignore-table=db.sales_order_grid --ignore-table=db.quote --ignore-table=db.quote_item --ignore-table=db.customer_visitor --ignore-table=db.report_viewed db",
        "seed: every other table keeps its rows; the trimmed ones are ignored there"
    );
    assert_eq!(
        a.lines()
            .filter(|l| *l == "exec -i shop-wto-db-seed-build mysql -uroot -proot db")
            .count(),
        2,
        "seed: both passes are loaded into the seed's server"
    );
    assert!(
        read(&fx.path("docker.log"))
            .contains("CREATE DATABASE `db` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci"),
        "seed: the database keeps the primary's charset"
    );
    assert!(
        count_prefix(
            &a,
            "builder exec shop-wto-db-seed-build mysqladmin -uroot -proot shutdown"
        ) > 0,
        "seed: its server is shut down cleanly"
    );
    assert!(
        line_has(&a, "shop-wto-db-seed:/src:ro", "shop-five-mariadb:/dst")
            && a.lines()
                .filter(|l| l.contains("shop-five-mariadb:/dst"))
                .any(|l| l.contains("reflink=always")),
        "seed: the worktree's volume is a copy-on-write copy of the seed: {a}"
    );
    assert_eq!(
        meta_value(&sd.meta, "list"),
        "customer_visitor quote* report_* sales_*",
        "seed: the record names the list"
    );
    assert_eq!(
        meta_value(&sd.meta, "tables"),
        "sales_order sales_order_grid quote quote_item customer_visitor report_viewed",
        "seed: the record names the trimmed tables"
    );
    seed_logs(r);
}

fn seed_logs(r: &Run) {
    let out = r.all();
    assert!(
        out.contains(
            "db seed: building shop-wto-db-seed from ddev-shop-db, because there is no seed yet"
        ),
        "seed: the build and why is logged: {out}"
    );
    assert!(
        out.contains("6 tables get their structure only, no rows: sales_order"),
        "seed: the trimmed tables are logged: {out}"
    );
    assert!(
        out.contains("shop-five-mariadb is a copy-on-write copy of the seed shop-wto-db-seed"),
        "seed: the copy is logged: {out}"
    );
}

fn seed_reused(fx: &Fx, sd: &Seed) {
    clear(fx, "args.log");
    let r = ap(fx, "WTO_QUIET=0", &[], &sd.s6);
    let a = args(fx);
    assert_eq!(
        format!(
            "{} {} {} {}",
            r.code,
            builds(fx),
            count_prefix(&a, "dump "),
            count_prefix(&a, "pause")
        ),
        "0 0 0 0",
        "seed: a second worktree reuses it (no build, no dump, no pause)"
    );
    assert_eq!(
        vol_text(fx, "shop-six-mariadb"),
        "data",
        "seed: and gets its own copy"
    );
    assert!(
        in_order(
            &r.all(),
            &[
                "db seed: reusing shop-wto-db-seed, built ",
                " ago (WTO_DB_SEED_MAX_AGE=7d"
            ]
        ),
        "seed: reuse and age are logged: {}",
        r.all()
    );
}

#[test]
fn seed_freshness() {
    let (fx, sd) = seeded();
    set_built(&sd.meta, now() - 8 * 86_400);
    clear(&fx, "args.log");
    ap(&fx, "", &[], &sd.s6);
    assert_eq!(
        format!(
            "{} {}",
            builds(&fx),
            args(&fx).lines().filter(|l| l.contains(":/dst")).count()
        ),
        "0 0",
        "seed: a worktree with data keeps it, even with a stale seed"
    );
    rm(&vol(&fx, "shop-six-mariadb"));
    clear(&fx, "args.log");
    let r = ap(&fx, "WTO_QUIET=0", &[], &sd.s6);
    assert_eq!(
        format!("{} {}", builds(&fx), vol_text(&fx, "shop-six-mariadb")),
        "1 data",
        "seed: older than WTO_DB_SEED_MAX_AGE (default 7d) -> rebuilt first"
    );
    assert!(
        r.all()
            .contains("because it is 8d 0h old, older than WTO_DB_SEED_MAX_AGE=7d"),
        "seed: the age rebuild says why: {}",
        r.all()
    );
    set_built(&sd.meta, 1);
    seedenv(&sd.s6, "WTO_DB_SEED_MAX_AGE=0\n");
    let r = fresh_run(&fx, &sd, "");
    assert_eq!(
        format!("{} {}", builds(&fx), vol_text(&fx, "shop-six-mariadb")),
        "0 data",
        "seed: WTO_DB_SEED_MAX_AGE=0 never expires: {}",
        r.all()
    );
    seedenv(&sd.s6, "WTO_DB_SEED_MAX_AGE=2d\n");
    fresh_run(&fx, &sd, "");
    assert_eq!(
        builds(&fx),
        1,
        "seed: WTO_DB_SEED_MAX_AGE=2d rebuilds an older one"
    );
    seed_bad_age_and_list(&fx, &sd);
}

fn fresh_run(fx: &Fx, sd: &Seed, vars: &str) -> Run {
    rm(&vol(fx, "shop-six-mariadb"));
    clear(fx, "args.log");
    ap(fx, vars, &[], &sd.s6)
}

fn lock_dir(sd: &Seed) -> PathBuf {
    PathBuf::from(format!("{}.lock", sd.meta.display()))
}

fn seed_bad_age_and_list(fx: &Fx, sd: &Seed) {
    seedenv(&sd.s6, "WTO_DB_SEED_MAX_AGE=soon\n");
    let r = fresh_run(fx, sd, "");
    assert_eq!(
        format!("{} {}", r.code, builds(fx)),
        "1 0",
        "seed: a bad WTO_DB_SEED_MAX_AGE is refused"
    );
    assert!(
        r.all().contains("WTO_DB_SEED_MAX_AGE must be like"),
        "seed: and says so: {}",
        r.all()
    );
    assert!(!lock_dir(sd).is_dir(), "seed: a refused run leaves no lock");
    seedenv(
        &sd.s6,
        "WTO_DB_CLONE_SCHEMA_ONLY=\"report_* customer_visitor quote* sales_* customer_log\"\n",
    );
    let r = fresh_run(fx, sd, "WTO_QUIET=0");
    assert_eq!(builds(fx), 1, "seed: a changed list rebuilds it");
    assert!(
        r.all().contains("because WTO_DB_CLONE_SCHEMA_ONLY changed"),
        "seed: the list rebuild says why: {}",
        r.all()
    );
    seedenv(&sd.s6, "");
}

#[test]
fn seed_lock() {
    let (fx, sd) = seeded();
    let lock = lock_dir(&sd);
    fs::create_dir(&lock).unwrap();
    write(&lock.join("pid"), &format!("{}\n", std::process::id()));
    let r = fresh_run(&fx, &sd, "WTO_QUIET=0 WTO_DB_SEED_LOCK_WAIT=0");
    assert_eq!(
        format!(
            "{} {} {}",
            r.code,
            builds(&fx),
            args(&fx).lines().filter(|l| l.contains(":/dst")).count()
        ),
        "1 0 0",
        "seed: a held lock is waited for, then the run fails without touching anything"
    );
    assert!(
        in_order(
            &r.all(),
            &[
                "waiting up to 0s",
                "still locked after 0s",
                "WTO_DB_SEED_LOCK_WAIT"
            ]
        ),
        "seed: the wait and the way out are logged: {}",
        r.all()
    );
    assert!(lock.is_dir(), "seed: another holder's lock is left alone");
    fs::remove_dir_all(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    write(&lock.join("pid"), "999999\n");
    let r = ap(&fx, "WTO_DB_SEED_LOCK_WAIT=0", &[], &sd.s6);
    assert_eq!(
        format!("{} {}", r.code, vol_text(&fx, "shop-six-mariadb")),
        "0 data",
        "seed: a lock whose holder died is taken over: {}",
        r.all()
    );
    assert!(!lock.is_dir(), "seed: the lock is released");
    seed_lock_concurrent(&fx, &sd);
}

fn seed_lock_concurrent(fx: &Fx, sd: &Seed) {
    rm(&vol(fx, "shop-five-mariadb"));
    rm(&vol(fx, "shop-six-mariadb"));
    rm(&sd.meta);
    clear(fx, "args.log");
    let cmd = |d: &Path| {
        format!(
            "{} ddev apply {} >/dev/null 2>&1",
            q(exe()),
            q(&d.display().to_string())
        )
    };
    let r = fx.sh(
        &fx.root,
        &format!(
            "{} & p1=$!; {} & p2=$!; wait $p1; r1=$?; wait $p2; r2=$?; echo \"$r1 $r2\"",
            cmd(&sd.s5),
            cmd(&sd.s6)
        ),
    );
    assert_eq!(
        format!(
            "{} {} {} {}",
            r.out,
            builds(fx),
            vol_text(fx, "shop-five-mariadb"),
            vol_text(fx, "shop-six-mariadb")
        ),
        "0 0 1 data data",
        "seed: two worktrees at once build it once and both get a copy"
    );
}

#[test]
fn seed_full_copy_failed_build_and_db_commands() {
    let (fx, sd) = seeded();
    let r = fresh_run(&fx, &sd, "WTO_QUIET=0 FAKE_NO_REFLINK=1");
    assert_eq!(
        format!(
            "{} {} {}",
            r.code,
            vol_text(&fx, "shop-six-mariadb"),
            count_prefix(&args(&fx), "pause")
        ),
        "0 data 0",
        "seed: without reflink a plain copy, no WTO_DB_CLONE_FULL_COPY needed"
    );
    assert!(
        r.all()
            .contains("is a full copy (this Docker disk has no copy-on-write) of the seed"),
        "seed: the full copy is logged: {}",
        r.all()
    );
    rm(&sd.meta);
    let r = fresh_run(&fx, &sd, "FAKE_DUMP_FAILS=1");
    assert_eq!(
        format!(
            "{} {}",
            r.code,
            if sd.meta.is_file() {
                "present"
            } else {
                "absent"
            }
        ),
        "1 absent",
        "seed: a failed dump fails the run and records no seed"
    );
    assert!(
        args(&fx).lines().any(|l| l == "rm shop-wto-db-seed-build"),
        "seed: and removes its throwaway server: {}",
        args(&fx)
    );
    assert!(!lock_dir(&sd).is_dir(), "seed: and releases the lock");
    rm(&sd.meta);
    let r = fresh_run(&fx, &sd, "FAKE_BUILDER_EXIT=1");
    assert_eq!(
        format!(
            "{} {}",
            r.code,
            if sd.meta.is_file() {
                "present"
            } else {
                "absent"
            }
        ),
        "1 absent",
        "seed: a server that stops with an error fails the run and records no seed"
    );
    assert!(
        r.all().contains("did not shut down cleanly (exit 1"),
        "seed: and says how it stopped: {}",
        r.all()
    );
    seed_db_commands(&fx, &sd);
}

fn seed_db_commands(fx: &Fx, sd: &Seed) {
    clear(fx, "args.log");
    let r = db(fx, "WTO_QUIET=0", &sd.s5, &["reseed"]);
    assert_eq!(
        format!("{} {}", r.code, builds(fx)),
        "0 1",
        "hub-db reseed: rebuilds the seed: {}",
        r.all()
    );
    assert!(
        r.all().contains("because asked for (lazy-tree db reseed)"),
        "hub-db reseed: says why: {}",
        r.all()
    );
    assert!(
        !args(fx).contains(":/dst"),
        "hub-db reseed: copies into no worktree"
    );
    clear(fx, "args.log");
    db(fx, "", &sd.s5, &["reseed"]);
    assert_eq!(builds(fx), 1, "hub-db reseed: rebuilds even a fresh seed");
    clear(fx, "args.log");
    let r = db(fx, "", &sd.s5, &["reclone"]);
    let a = args(fx);
    assert!(
        count_prefix(&a, "rm ddev-shop-five-db") > 0
            && line_has(&a, "shop-wto-db-seed:/src:ro", "shop-five-mariadb:/dst")
            && count_prefix(&a, "pause") == 0,
        "hub-db reclone: a fresh copy of the seed, no pause: {} {a}",
        r.code
    );
    env_file(&sd.s4, CLONE_ENV);
    let r = db(fx, "", &sd.s4, &["reseed"]);
    assert!(
        r.code == 1 && r.all().contains("reseed needs WTO_DB_CLONE_SCHEMA_ONLY"),
        "hub-db reseed: refused without the setting: {} {}",
        r.code,
        r.all()
    );
}

fn domains_list(fx: &Fx, dir: &Path, hosts: &str) -> String {
    write(&fx.path("domain-hosts"), hosts);
    let vars = format!(
        "FAKE_DOMAIN_HOSTS={}",
        q(&fx.path("domain-hosts").display().to_string())
    );
    let r = db(fx, &vars, dir, &["domains", "list"]);
    assert_eq!(r.code, 0, "setup: lazy-tree db domains list: {}", r.all());
    r.out
}

#[test]
fn worktree_domain_clean_up() {
    let mut fx = docker_fx();
    let shop = shop(&fx);
    let s1 = shop.join("wt/one");
    let s2 = shop.join("wt/two");
    fx.set_env("FAKE_RUNNING", "ddev-shop-db ddev-shop-opensearch");
    let r = ap(&fx, "", &["--db-mode", "primary-ddev"], &s1);
    assert_eq!(r.code, 0, "setup: shop-one is applied: {}", r.all());
    env_file(&s1, "WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\n");
    let registry = common(&fx, &shop, "wto-worktree-domains");
    let mut reg = read(&registry);
    reg.push_str("shop-gone.ddev.site\nshop-two.ddev.site\n");
    fs::write(&registry, reg).unwrap();
    let live = domains_list(
        &fx,
        &s1,
        "shop.localhost\nshop-one.ddev.site\nshop-gone.ddev.site\nshop-dk.ddev.site\nadmin.ddev.site\nother.dk\n",
    );
    assert_eq!(
        live.replace('\n', "|"),
        "shop-one.ddev.site live|shop-gone.ddev.site stale",
        "registered worktree is live, a removed one is stale, look-alikes ignored"
    );
    fx.git(
        &shop,
        &["worktree", "remove", "--force", &s2.display().to_string()],
    );
    assert_eq!(
        domains_list(&fx, &s1, "shop-two.ddev.site\n"),
        "shop-two.ddev.site stale",
        "a worktree removed from git turns stale"
    );
    clear(&fx, "docker.log");
    write(
        &fx.path("domain-hosts"),
        "shop-gone.ddev.site\nshop-two.ddev.site\n",
    );
    let vars = format!(
        "FAKE_DOMAIN_HOSTS={}",
        q(&fx.path("domain-hosts").display().to_string())
    );
    let r = db(&fx, &vars, &s1, &["domains", "prune"]);
    assert_eq!(r.code, 0, "setup: lazy-tree db domains prune: {}", r.all());
    assert_eq!(
        domains_list(&fx, &s1, "shop-two.ddev.site\n"),
        "",
        "a pruned host leaves the registry"
    );
    assert!(
        read(&fx.path("docker.log")).lines().any(|l| l.starts_with(
            "DELETE d FROM sales_channel_domain d WHERE SUBSTRING(d.url, LOCATE('://', d.url) + 3, 19) = 'shop-gone.ddev.site'"
        )),
        "removal deletes only that host's rows: {}",
        read(&fx.path("docker.log"))
    );
}

#[test]
fn prune_removes_old_domains_when_the_primary_moved_to_image_mode() {
    let mut fx = docker_fx();
    let shop = shop(&fx);
    fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    let hosts = fx.path("domain-hosts").display().to_string();
    fx.set_env("FAKE_DOMAIN_HOSTS", &hosts);
    write(&fx.path("domain-hosts"), "shop-gone.ddev.site\nother.dk\n");
    write(
        &fx.path("project_list.yaml"),
        &format!("shop:\n    approot: {}\n", shop.display()),
    );
    write(
        &shop.join(".lazy-tree.toml"),
        "[db]\nmode = \"image\"\n\n[image]\nsource = \"x\"\n",
    );
    write(
        &common(&fx, &shop, "wto-worktree-domains"),
        "shop-gone.ddev.site\n",
    );
    let r = fx.lt(&shop, &["prune", "--apply"]);
    let log = read(&fx.path("docker.log"));
    assert!(
        log.contains("DELETE d FROM sales_channel_domain") && log.contains("'shop-gone.ddev.site'"),
        "the removed worktree's domains leave the primary's database: {} {log}",
        r.all()
    );
    assert!(
        !log.contains("'other.dk'"),
        "unregistered domains stay: {log}"
    );
}

fn long70() -> String {
    "a".repeat(70)
}

fn long_host() -> String {
    format!("one-{}", "a".repeat(59))
}

fn acme(fx: &Fx) -> (PathBuf, PathBuf) {
    let acme = fx.path("acme");
    addon(
        &acme,
        "elasticsearch",
        "    ports:\n      - \"9202:9200\"\n",
    );
    addon(&acme, "adminer", "    ports: [\"9100:8080\"]\n");
    addon(&acme, "mailer", "    ports:\n      - 8025\n");
    fx.repo(
        "acme",
        &format!(
            "name: acme\ntype: magento2\ndocroot: pub\nadditional_hostnames:\n    - acme\n    - acme-nordic\n    - Acme-baltic\n    - {}\ndatabase:\n    type: mysql\n    version: \"8.0\"\n",
            long70()
        ),
    );
    env_file(&acme, CLONE_ENV);
    let m1 = fx.worktree(&acme, "wt/one");
    env_file(&m1, CLONE_ENV);
    (acme, m1)
}

#[test]
fn name_and_hostnames_before_the_database_step() {
    let mut fx = docker_fx();
    let (_, m1) = acme(&fx);
    let cfg = m1.join(".ddev/config.local.yaml");
    fx.set_env("FAKE_RUNNING", "ddev-acme-db");
    clear(&fx, "args.log");
    let r = ap(&fx, "FAKE_NO_REFLINK=1 WTO_QUIET=0", &[], &m1);
    assert_eq!(r.code, 1, "a failing clone fails the run: {}", r.all());
    let text = read(&cfg);
    assert_eq!(
        text.lines()
            .find(|l| l.starts_with("name:"))
            .unwrap_or_default(),
        "name: acme-one",
        "but the worktree is already on its own name"
    );
    let block: Vec<&str> = text
        .lines()
        .skip_while(|l| !l.starts_with("additional_hostnames:"))
        .collect();
    assert_eq!(
        block.join("|"),
        format!(
            "additional_hostnames:|    - \"one-acme\"|    - \"one-acme-nordic\"|    - \"one-Acme-baltic\"|    - \"{}\"",
            long_host()
        ),
        "and on its own hostnames"
    );
    assert_eq!(
        text.lines()
            .find(|l| l.starts_with("additional_fqdns"))
            .unwrap_or_default(),
        "additional_fqdns: []",
        "additional_fqdns cleared there too"
    );
    assert!(
        r.all().contains("hostnames: acme.ddev.site -> acme-one.ddev.site, acme-nordic.ddev.site -> one-acme-nordic.ddev.site"),
        "the host map is logged: {}",
        r.all()
    );
    assert_eq!(
        read(&git_dir(&fx, &m1).join("wto-host-map"))
            .trim_end()
            .replace('\n', "|"),
        format!(
            "acme.ddev.site acme-one.ddev.site|acme-nordic.ddev.site one-acme-nordic.ddev.site|acme-baltic.ddev.site one-acme-baltic.ddev.site|{}.ddev.site {}.ddev.site",
            long70(),
            long_host()
        ),
        "the host map is recorded in the worktree's git dir"
    );
}

const ES7_SEARCH: &str = "catalog/search/engine\telasticsearch7\ncatalog/search/elasticsearch7_server_hostname\telasticsearch\ncatalog/search/elasticsearch7_server_port\t9200\ncatalog/search/elasticsearch7_index_prefix\tacme-group_local\n";

struct Mag {
    m1: PathBuf,
    sql: PathBuf,
    hk: PathBuf,
    rx: PathBuf,
    idle: PathBuf,
    ports: PathBuf,
}

fn magento_fx() -> (Fx, PathBuf, Mag) {
    let mut fx = docker_fx();
    let (acme, m1) = acme(&fx);
    fx.set_env("FAKE_RUNNING", "ddev-acme-db");
    ap(&fx, "FAKE_NO_REFLINK=1", &[], &m1);
    rm(&vol(&fx, "acme-one-mariadb"));
    write(&fx.path("magento-search"), ES7_SEARCH);
    write(&m1.join("app/etc/env.php"), "<?php return ['db' => []];\n");
    fx.set_env("FAKE_RUNNING", "ddev-acme-db ddev-acme-elasticsearch");
    let dd = m1.join(".ddev");
    let mag = Mag {
        sql: dd.join("wto-worktree-domains.sql"),
        hk: dd.join("config.worktree-optimizer.local.yaml"),
        rx: dd.join("wto-magento-reindex.sh"),
        idle: dd.join("docker-compose.zz-worktree-idle.yaml"),
        ports: dd.join("docker-compose.zz-worktree-ports.yaml"),
        m1,
    };
    (fx, acme, mag)
}

#[test]
fn magento_clone_base_urls_cookie_and_search() {
    let (fx, acme, mg) = magento_fx();
    clear(&fx, "args.log");
    let r = ap(&fx, "WTO_QUIET=0", &[], &mg.m1);
    assert_eq!(r.code, 0, "magento clone: apply succeeds: {}", r.all());
    assert_eq!(
        vol_text(&fx, "acme-one-mariadb"),
        "data",
        "magento clone: the worktree's volume is a clone"
    );
    magento_urls(&mg);
    magento_search_sql(&fx, &acme, &mg, &r);
    magento_files(&fx, &mg, &r);
    magento_reindex_runs(&fx, &mg);
    magento_reruns(&fx, &mg);
    magento_engines(&fx, &mg);
    magento_search_off(&fx, &acme, &mg);
    magento_search_commands(&fx, &mg);
}

fn magento_urls(mg: &Mag) {
    let sql = read(&mg.sql);
    let urls: Vec<&str> = sql
        .lines()
        .filter(|l| {
            l.starts_with(
                "UPDATE core_config_data SET value = CONCAT(SUBSTRING_INDEX(value, '://', 1)",
            )
        })
        .collect();
    let urls = urls.join("\n");
    for pair in [
        "'acme.ddev.site' THEN 'acme-one.ddev.site'",
        "'acme-nordic.ddev.site' THEN 'one-acme-nordic.ddev.site'",
        "'acme-baltic.ddev.site' THEN 'one-acme-baltic.ddev.site'",
    ] {
        assert!(
            urls.contains(&format!("WHEN {pair}")),
            "base URLs: {pair}: {urls}"
        );
    }
    assert!(
        !urls.contains("path IN"),
        "URLs: every path whose value names a primary host, base URLs and module settings alike: {urls}"
    );
    assert!(
        !urls.contains("scope"),
        "base URLs: at every scope (default, website, store): {urls}"
    );
    assert!(
        urls.contains("value LIKE '%://%'"),
        "base URLs: placeholder values ({{{{unsecure_base_url}}}}) are never touched: {urls}"
    );
    assert!(
        urls.contains("CHAR_LENGTH("),
        "base URLs: the scheme, port and path are kept: {urls}"
    );
    let cookie: Vec<&str> = sql
        .lines()
        .filter(|l| l.contains("web/cookie/cookie_domain"))
        .collect();
    assert!(
        in_order(
            &cookie.join("\n"),
            &[
                "IF(LEFT(TRIM(value), 1) = '.', '.', '')",
                "WHEN 'acme.ddev.site' THEN 'acme-one.ddev.site'",
                "TRIM(value) <> ''"
            ]
        ),
        "cookie domain: a non-empty one naming a primary host is rewritten, its leading dot kept: {cookie:?}"
    );
}

fn magento_search_sql(fx: &Fx, acme: &Path, mg: &Mag, r: &Run) {
    let sql = read(&mg.sql);
    assert_eq!(
        sql.lines()
            .filter(|l| l.contains("catalog/search/elasticsearch7_"))
            .count(),
        6,
        "search: host, port and prefix, at every scope and as a default row"
    );
    assert!(
        sql.contains("SET value = 'ddev-acme-elasticsearch' WHERE path = 'catalog/search/elasticsearch7_server_hostname'"),
        "search: host is the primary's container"
    );
    assert!(
        sql.contains("SET value = '9200' WHERE path = 'catalog/search/elasticsearch7_server_port'"),
        "search: port 9200 (inside Docker, not the host's 9202)"
    );
    assert!(
        sql.contains("SET value = 'acme-group_local_wt-one' WHERE path = 'catalog/search/elasticsearch7_index_prefix'"),
        "search: prefix <primary prefix>_wt-<slug>"
    );
    assert!(
        sql.contains("INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ('default', 0, 'catalog/search/elasticsearch7_index_prefix', 'acme-group_local_wt-one') ON DUPLICATE KEY UPDATE"),
        "search: a missing default row is inserted"
    );
    let me = mg.m1.display().to_string();
    let entry = read(&common(fx, acme, "wto-worktree-search"))
        .lines()
        .find(|l| l.split('\t').next() == Some(me.as_str()))
        .unwrap_or_default()
        .to_string();
    assert_eq!(
        entry,
        format!("{me}\tacme-group_local_wt-one\tddev-acme-elasticsearch"),
        "search: the prefix is recorded in the git common dir"
    );
    let log = read(&fx.path("docker.log"));
    assert!(
        !((log.contains("INSERT") || log.contains("UPDATE")) && log.contains("acme-one")),
        "nothing is written into the primary's database"
    );
    assert!(
        r.all().contains("index prefix acme-group_local_wt-one (drop this worktree's indices with: lazy-tree db search drop)"),
        "search: apply says how to drop the indices: {}",
        r.all()
    );
}

fn magento_files(fx: &Fx, mg: &Mag, r: &Run) {
    let idle = read(&mg.idle);
    assert!(
        after(&idle, "  elasticsearch:", 1).contains("profiles: [wto-disabled]"),
        "search: the worktree's own elasticsearch is switched off: {idle}"
    );
    let ports: Vec<String> = read(&mg.ports)
        .lines()
        .filter(|l| l.starts_with("  "))
        .map(String::from)
        .collect();
    assert_eq!(
        ports.join("|"),
        "  adminer:|    ports: !reset []",
        "ports: only a kept service with a fixed host port is reset"
    );
    assert!(
        r.all().contains(
            "host ports: dropped in this worktree, the primary publishes them: adminer (9100)"
        ),
        "ports: and logged: {}",
        r.all()
    );
    assert_eq!(
        post_start(&mg.hk),
        "- exec: mysql -uroot -proot db < /mnt/ddev_config/wto-worktree-domains.sql|service: db|- exec: test -f bin/magento || php /mnt/ddev_config/wto-magento-deploy.php|- exec: test -f bin/magento || composer install --no-interaction|- exec: test ! -f bin/magento || bin/magento cache:flush|- exec: sh /mnt/ddev_config/wto-magento-reindex.sh",
        "hook: the SQL in the db service, then composer, cache:flush and the reindex in web"
    );
    assert!(
        !read(&mg.hk).contains("override_config"),
        "hook: appended to the repo's own hooks (no override_config)"
    );
    assert!(
        read(&mg.rx).contains("bin/magento indexer:reindex catalogsearch_fulltext; then"),
        "reindex: WTO_MAGENTO_REINDEX defaults to catalogsearch_fulltext: {}",
        read(&mg.rx)
    );
    let st: Vec<String> = status(fx, &mg.m1)
        .lines()
        .filter(|l| {
            l.contains("wto-")
                || l.contains("zz-worktree")
                || l.contains("config.local")
                || l.contains("config.worktree")
        })
        .map(String::from)
        .collect();
    assert!(
        st.is_empty(),
        "magento files stay out of git status: {st:?}"
    );
}

fn install(fixture: &str, dest: &Path) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fakes")
        .join(fixture);
    write(dest, &fs::read_to_string(src).unwrap());
    fs::set_permissions(dest, fs::Permissions::from_mode(0o755)).unwrap();
}

fn reindex(fx: &Fx, mk: &Path, rx: &Path) -> i32 {
    let script = format!(
        "MK={m} PATH={m}/path:\"$PATH\" sh {} >/dev/null 2>&1",
        q(&rx.display().to_string()),
        m = q(&mk.display().to_string())
    );
    fx.sh(mk, &script).code
}

fn magento_reindex_runs(fx: &Fx, mg: &Mag) {
    let mk = fx.path("magento-run");
    install("hosts_clone_magento-magento", &mk.join("bin/magento"));
    install("hosts_clone_magento-mysql", &mk.join("path/mysql"));
    reindex(fx, &mk, &mg.rx);
    reindex(fx, &mk, &mg.rx);
    assert_eq!(
        read(&mk.join("magento.log")).trim_end(),
        "indexer:reindex catalogsearch_fulltext",
        "reindex: once per fresh database, then the flag row stops it"
    );
    assert_eq!(
        read(&mk.join("flag")).trim_end(),
        "acme-group_local_wt-one",
        "reindex: the flag names the prefix"
    );
    rm(&mk.join("flag"));
    rm(&mk.join("magento.log"));
    reindex(fx, &mk, &mg.rx);
    assert_eq!(
        read(&mk.join("magento.log")).trim_end(),
        "indexer:reindex catalogsearch_fulltext",
        "reindex: a fresh clone (no flag) reindexes again"
    );
    rm(&mk.join("flag"));
    rm(&mk.join("magento.log"));
    install("hosts_clone_magento-magento-fails", &mk.join("bin/magento"));
    let rc = reindex(fx, &mk, &mg.rx);
    let flag = fs::metadata(mk.join("flag")).is_ok_and(|m| m.len() > 0);
    assert_eq!(
        format!("{rc} {}", if flag { "flag" } else { "noflag" }),
        "0 noflag",
        "reindex: a failed reindex never fails the start, and sets no flag"
    );
}

fn magento_reruns(fx: &Fx, mg: &Mag) {
    clear(fx, "args.log");
    ap(fx, "", &[], &mg.m1);
    assert_eq!(
        count_prefix(&args(fx), "pause"),
        0,
        "magento clone: a restart never clones over the data"
    );
    let before = read(&mg.sql);
    ap(fx, "", &[], &mg.m1);
    assert_eq!(
        read(&mg.sql),
        before,
        "magento clone: a re-run writes the same SQL (idempotent)"
    );
    assert!(
        !read(&mg.sql).contains("WHEN 'acme-one.ddev.site'"),
        "the worktree's own hosts are never a source, so a second pass changes nothing"
    );
    env_file(
        &mg.m1,
        "WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_MAGENTO_REINDEX=\"catalogsearch_fulltext acme_search_order\"\n",
    );
    ap(fx, "", &[], &mg.m1);
    assert!(
        read(&mg.rx)
            .contains("bin/magento indexer:reindex catalogsearch_fulltext acme_search_order; then"),
        "reindex: WTO_MAGENTO_REINDEX adds custom search indexers: {}",
        read(&mg.rx)
    );
    env_file(
        &mg.m1,
        "WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_MAGENTO_REINDEX=\"x; rm -rf /\"\n",
    );
    let r = ap(fx, "", &[], &mg.m1);
    assert_eq!(
        r.code,
        1,
        "reindex: anything but indexer ids is refused: {}",
        r.all()
    );
}

fn search_values(sql: &str, engine: &str) -> String {
    let mut out = Vec::new();
    for k in ["server_hostname", "server_port", "index_prefix"] {
        let tail = format!("' WHERE path = 'catalog/search/{engine}_{k}';");
        for l in sql.lines() {
            if let Some(v) = l
                .strip_prefix("UPDATE core_config_data SET value = '")
                .and_then(|r| r.strip_suffix(tail.as_str()))
                .filter(|v| !v.contains('\''))
            {
                out.push(v.to_string());
            }
        }
    }
    out.join("|")
}

fn magento_engines(fx: &Fx, mg: &Mag) {
    for engine in ["opensearch", "elasticsearch8"] {
        let sc = if engine == "opensearch" {
            "ddev-acme-opensearch"
        } else {
            "ddev-acme-elasticsearch"
        };
        write(
            &fx.path("magento-search"),
            &format!(
                "catalog/search/engine\t{engine}\ncatalog/search/{engine}_index_prefix\tacme\n"
            ),
        );
        env_file(&mg.m1, CLONE_ENV);
        ap(
            fx,
            &format!("FAKE_RUNNING='ddev-acme-db {sc}'"),
            &[],
            &mg.m1,
        );
        assert_eq!(
            search_values(&read(&mg.sql), engine),
            format!("{sc}|9200|acme_wt-one"),
            "{engine}: host, port and prefix under its own paths"
        );
    }
    write(
        &fx.path("magento-search"),
        "catalog/search/engine\topensearch\n",
    );
    ap(
        fx,
        "FAKE_RUNNING='ddev-acme-db ddev-acme-opensearch'",
        &[],
        &mg.m1,
    );
    assert!(
        read(&mg.sql).contains(
            "SET value = 'magento2_wt-one' WHERE path = 'catalog/search/opensearch_index_prefix'"
        ),
        "no prefix in the primary's database: Magento's default magento2"
    );
    write(&fx.path("magento-search"), "catalog/search/engine\tmysql\n");
    ap(fx, "WTO_QUIET=0", &[], &mg.m1);
    assert!(
        !read(&mg.sql).contains("catalog/search"),
        "another engine: search settings untouched"
    );
    assert!(
        read(&mg.sql).contains("acme.ddev.site"),
        "another engine: base URLs still rewritten"
    );
}

fn magento_search_off(fx: &Fx, acme: &Path, mg: &Mag) {
    write(
        &fx.path("magento-search"),
        "catalog/search/engine\telasticsearch7\n",
    );
    env_file(&mg.m1, "WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_SEARCH=off\n");
    let r = ap(
        fx,
        "FAKE_RUNNING='ddev-acme-db ddev-acme-elasticsearch' WTO_QUIET=0",
        &[],
        &mg.m1,
    );
    assert_eq!(r.code, 0, "WTO_SEARCH=off: apply succeeds: {}", r.all());
    assert!(
        !read(&mg.idle).contains("elasticsearch"),
        "WTO_SEARCH=off: elasticsearch stays on"
    );
    assert!(
        !read(&mg.sql).contains("catalog/search"),
        "WTO_SEARCH=off: the database's search settings are untouched"
    );
    assert!(
        !mg.rx.exists(),
        "WTO_SEARCH=off: no reindex script, no reindex hook"
    );
    assert!(
        !read(&mg.hk).contains("reindex"),
        "WTO_SEARCH=off: the hook has no reindex"
    );
    let mut svcs: Vec<String> = read(&mg.ports)
        .lines()
        .filter_map(|l| l.strip_prefix("  ").and_then(|r| r.strip_suffix(':')))
        .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_lowercase()))
        .map(String::from)
        .collect();
    svcs.sort();
    assert_eq!(
        svcs.join(" "),
        "adminer elasticsearch",
        "WTO_SEARCH=off: its elasticsearch gives up the host port instead"
    );
    assert!(
        !acme
            .join(".ddev/docker-compose.zz-worktree-idle.yaml")
            .is_file(),
        "WTO_SEARCH=off never switches the primary's search off (magento always needs it)"
    );
    env_file(
        &mg.m1,
        "WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_RESET_PORTS=0\nWTO_SEARCH=off\n",
    );
    ap(fx, "", &[], &mg.m1);
    assert!(!mg.ports.exists(), "WTO_RESET_PORTS=0 keeps every port");
}

fn magento_search_commands(fx: &Fx, mg: &Mag) {
    let r = db(
        fx,
        "FAKE_RUNNING=ddev-acme-opensearch WTO_QUIET=0",
        &mg.m1,
        &["search", "drop"],
    );
    assert!(
        r.code == 0
            && r.all()
                .contains("deleted 0 indices named magento2_wt-one_* from ddev-acme-opensearch"),
        "hub-db search drop: this worktree's prefix in the primary's search: {} {}",
        r.code,
        r.all()
    );
    let r = db(fx, "", &mg.m1, &["search", "list"]);
    assert!(
        r.code == 1 && r.all().contains("is not running"),
        "hub-db search: refused while the primary's search is down: {} {}",
        r.code,
        r.all()
    );
    let shop = shop(fx);
    let s4 = shop_worktree(fx, &shop, "four");
    env_file(&s4, CLONE_ENV);
    let r = db(fx, "", &s4, &["search"]);
    assert!(
        r.code == 1 && r.all().contains("has no index prefix of its own"),
        "hub-db search: refused in a worktree without a prefix: {} {}",
        r.code,
        r.all()
    );
}

#[test]
fn magento_seed_path_primary_ddev_and_the_primary() {
    let mut fx = docker_fx();
    let (acme, _) = acme(&fx);
    let m2 = fx.worktree(&acme, "wt/two");
    write(
        &fx.path("magento-search"),
        "catalog/search/engine\telasticsearch7\ncatalog/search/elasticsearch7_index_prefix\tacme\n",
    );
    env_file(
        &m2,
        "WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_DB_CLONE_SCHEMA_ONLY=\"sales_* quote* !sales_sequence_*\"\n",
    );
    fx.set_env("FAKE_RUNNING", "ddev-acme-db ddev-acme-elasticsearch");
    clear(&fx, "args.log");
    let r = ap(&fx, "", &[], &m2);
    assert_eq!(
        format!("{} {}", r.code, count_prefix(&args(&fx), "pause")),
        "0 0",
        "seed copy: apply succeeds without pausing: {}",
        r.all()
    );
    let sql = read(&m2.join(".ddev/wto-worktree-domains.sql"));
    assert!(
        sql.contains("THEN 'acme-two.ddev.site'") && sql.contains("'acme_wt-two'"),
        "seed copy: gets the same base URL and search SQL: {sql}"
    );
    ap(&fx, "", &["--db-mode", "primary-ddev"], &m2);
    assert!(
        !m2.join(".ddev/wto-worktree-domains.sql").exists(),
        "primary-ddev: no base URL SQL, the database is the primary's"
    );
    assert_eq!(
        post_start(&m2.join(".ddev/config.worktree-optimizer.local.yaml")),
        "- exec: test -f bin/magento || php /mnt/ddev_config/wto-magento-deploy.php|- exec: test -f bin/magento || composer install --no-interaction|- exec: test ! -f bin/magento || bin/magento cache:flush",
        "primary-ddev: composer and cache:flush only"
    );
    assert!(
        read(&m2.join(".ddev/config.local.yaml"))
            .lines()
            .any(|l| l == "    - \"two-acme-nordic\""),
        "primary-ddev: still its own hostnames"
    );
    ap(&fx, "", &["--db-mode", "off"], &m2);
    ap(&fx, "", &[], &acme);
    assert!(
        !read(&acme.join(".ddev/config.local.yaml")).contains("additional_hostnames"),
        "the primary keeps the repo's own hostnames"
    );
    for f in [
        "docker-compose.zz-worktree-ports.yaml",
        "config.worktree-optimizer.local.yaml",
        "wto-worktree-domains.sql",
    ] {
        assert!(
            !acme.join(".ddev").join(f).exists(),
            "the primary gets no {f}"
        );
    }
}

#[test]
fn seed_exclusions_in_the_no_data_pass() {
    let mut fx = docker_fx();
    let (acme, _) = acme(&fx);
    let m2 = fx.worktree(&acme, "wt/two");
    write(
        &fx.path("tables"),
        "sales_order\tBASE TABLE\nsales_order_status\tBASE TABLE\nsales_order_status_label\tBASE TABLE\nsales_sequence_meta\tBASE TABLE\nsales_sequence_profile\tBASE TABLE\nsequence_order_1\tBASE TABLE\nquote\tBASE TABLE\nreport_event\tBASE TABLE\nreport_event_types\tBASE TABLE\ncustomer_log\tBASE TABLE\ncore_config_data\tBASE TABLE\n",
    );
    write(
        &fx.path("magento-search"),
        "catalog/search/engine\telasticsearch7\ncatalog/search/elasticsearch7_index_prefix\tacme\n",
    );
    env_file(
        &m2,
        "WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_DB_CLONE_SCHEMA_ONLY=\"sales_* quote* report_* customer_visitor customer_log !sales_order_status* !sales_sequence_* !report_event_types\"\n",
    );
    ap(&fx, "", &["--db-mode", "default"], &m2);
    clear(&fx, "args.log");
    fx.set_env("FAKE_RUNNING", "ddev-acme-db ddev-acme-elasticsearch");
    ap(&fx, "", &[], &m2);
    assert_eq!(
        args(&fx)
            .lines()
            .find(|l| l.starts_with("dump "))
            .unwrap_or_default(),
        "dump ddev-acme-db --no-data --triggers db sales_order quote report_event customer_log",
        "exclusions: the seed's --no-data pass leaves them out"
    );
}

fn myapp(fx: &Fx) -> (PathBuf, PathBuf, PathBuf) {
    let repo = fx.path("myapp");
    write(
        &repo.join(".ddev/mutagen/mutagen.yml"),
        "sync:\n  defaults:\n    mode: \"two-way-resolved\"\n    ignore:\n      paths:\n        - \"/.git\"\n        - \"/.idea\"\n",
    );
    write(&repo.join("composer.lock"), "{\"a\":1}\n");
    write(&repo.join("package-lock.json"), "{\"b\":1}\n");
    fx.repo("myapp", "name: myapp\ntype: laravel\n");
    let wa = fx.worktree(&repo, "wt/a/feature");
    let wb = fx.worktree(&repo, "wt/b/feature");
    (repo, wa, wb)
}

#[test]
fn every_project_type_gets_worktree_hostnames() {
    let mut fx = docker_fx();
    let (_, wa, _) = myapp(&fx);
    ap(&fx, "", &[], &wa);
    assert_eq!(
        read(&wa.join(".ddev/config.local.yaml"))
            .lines()
            .find(|l| l.starts_with("additional_hostnames"))
            .unwrap_or_default(),
        "additional_hostnames: []",
        "laravel worktree without hostnames: an empty list"
    );
    let shop = shop(&fx);
    let s1 = shop.join("wt/one");
    fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    clear(&fx, "docker.log");
    ap(&fx, "", &["--db-mode", "primary-ddev"], &s1);
    shopware_hosts(&fx, &shop, &s1);
}

fn shopware_hosts(fx: &Fx, shop: &Path, s1: &Path) {
    let cfg = read(&s1.join(".ddev/config.local.yaml"));
    let mut block = Vec::new();
    for (i, l) in cfg
        .lines()
        .skip_while(|l| !l.starts_with("additional_hostnames:"))
        .enumerate()
    {
        let end = i > 0 && l.chars().next().is_some_and(|c| c.is_ascii_lowercase());
        if l.starts_with("additional") || l.starts_with("    -") {
            block.push(l);
        }
        if end {
            break;
        }
    }
    assert_eq!(
        block.join("|"),
        "additional_hostnames:|    - \"one-admin\"|    - \"*.one-wild\"",
        "shopware worktree: its own copy of each hostname, wildcards too"
    );
    let log = read(&fx.path("docker.log"));
    let inserts: Vec<&str> = log.lines().filter(|l| l.starts_with("INSERT")).collect();
    assert!(
        inserts.iter().any(
            |l| l.contains("'://', 'one-admin.ddev.site'") && l.contains("= 'admin.ddev.site'")
        ),
        "shopware: admin.ddev.site rows are copied to one-admin.ddev.site: {inserts:?}"
    );
    assert!(
        inserts
            .iter()
            .any(|l| l.contains("'://', 'shop-one.ddev.site'") && l.contains("= 'shop.localhost'")),
        "shopware: an additional_fqdn's rows go to the worktree's main host: {inserts:?}"
    );
    assert!(
        read(&common(fx, shop, "wto-worktree-domains"))
            .lines()
            .any(|l| l == "one-admin.ddev.site"),
        "shopware: every worktree host is registered for pruning"
    );
    env_file(s1, "WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\n");
    assert_eq!(
        domains_list(fx, s1, "one-admin.ddev.site\n"),
        "one-admin.ddev.site live",
        "shopware: a registered worktree hostname counts as live"
    );
}

fn ignored(mfy: &Path, dir: &str) -> bool {
    let want = format!("/{dir}");
    read(mfy).lines().any(|l| {
        l.trim()
            .strip_prefix('-')
            .map(str::trim)
            .map(|v| v.trim_matches(|c| c == '"' || c == '\''))
            .is_some_and(|v| v == want)
    })
}

fn shared(root: &Path, dir: &str) -> bool {
    read(&root.join(".ddev/docker-compose.deps.yaml"))
        .contains(&format!("\"{}/{dir}:/var/www/html/{dir}\"", root.display()))
}

fn mount_fx() -> (Fx, PathBuf, PathBuf) {
    let fx = docker_fx();
    let (_, wa, wb) = myapp(&fx);
    fs::create_dir_all(wa.join("vendor/pkg1")).unwrap();
    fs::create_dir_all(wa.join("node_modules/m1")).unwrap();
    write(&wa.join("vendor/marker-a"), "own\n");
    env_file(
        &wa,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_MOUNT_DEPS=1\nWTO_DB_MODE=off\n",
    );
    let _ = fs::remove_dir_all(fx.path("store"));
    ap(&fx, "", &["--db-mode", "default"], &wa);
    ap(&fx, "", &[], &wa);
    (fx, wa, wb)
}

#[test]
fn mount_deps_mounts_the_checkouts_own_dirs() {
    let (fx, wa, wb) = mount_fx();
    let mfy = wa.join(".ddev/mutagen/mutagen.yml");
    assert!(
        shared(&wa, "vendor") && shared(&wa, "node_modules"),
        "MOUNT_DEPS mounts the checkout's own vendor and node_modules: {}",
        read(&wa.join(".ddev/docker-compose.deps.yaml"))
    );
    assert!(
        ignored(&mfy, "vendor") && ignored(&mfy, "node_modules"),
        "Mutagen ignores both in this checkout: {}",
        read(&mfy)
    );
    assert!(
        wa.join("vendor").is_dir()
            && !is_link(&wa.join("vendor"))
            && wa.join("vendor/marker-a").is_file(),
        "vendor stays a real directory with its content"
    );
    assert!(!fx.path("store").exists(), "no dependency store is written");
    assert!(
        !wb.join("vendor/marker-a").exists(),
        "another worktree's vendor does not see the marker"
    );
    assert!(
        !ignored(&mfy, "vendor_x")
            && !read(&wb.join(".ddev/docker-compose.deps.yaml"))
                .contains(&wa.join("vendor").display().to_string()),
        "the other worktree mounts nothing of this one"
    );
    ap(&fx, "", &[], &wa);
    assert_eq!(
        read(&mfy)
            .lines()
            .filter(|l| l.contains("\"/vendor\""))
            .count(),
        1,
        "second run keeps one ignore line per dir"
    );
    fs::remove_dir_all(wa.join("node_modules")).unwrap();
    ap(&fx, "", &[], &wa);
    assert!(
        wa.join("node_modules").is_dir(),
        "a missing dir is created on the host"
    );
    fs::remove_dir_all(wa.join("node_modules")).unwrap();
    fs::create_dir_all(fx.path("elsewhere")).unwrap();
    std::os::unix::fs::symlink(fx.path("elsewhere"), wa.join("node_modules")).unwrap();
    ap(&fx, "", &[], &wa);
    assert!(
        !shared(&wa, "node_modules"),
        "a symlinked dir is not mounted"
    );
    rm(&wa.join("node_modules"));
    fs::create_dir_all(wa.join("node_modules/m1")).unwrap();
    mount_deps_custom_list(&fx, &wa);
}

fn mount_deps_custom_list(fx: &Fx, wa: &Path) {
    let mfy = wa.join(".ddev/mutagen/mutagen.yml");
    env_file(
        wa,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_MOUNT_DEPS=1\nWTO_MOUNT_DEPS_DIRS=\"vendor\"\nWTO_DB_MODE=off\n",
    );
    ap(fx, "", &[], wa);
    assert!(
        shared(wa, "vendor") && !shared(wa, "node_modules"),
        "WTO_MOUNT_DEPS_DIRS limits what is mounted: {}",
        read(&wa.join(".ddev/docker-compose.deps.yaml"))
    );
    assert!(
        !ignored(&mfy, "node_modules"),
        "a dir dropped from the list is synced by Mutagen again"
    );
}

#[test]
fn mount_deps_off_and_switching_modes() {
    let (fx, wa, _) = mount_fx();
    let mfy = wa.join(".ddev/mutagen/mutagen.yml");
    let deps = wa.join(".ddev/docker-compose.deps.yaml");
    env_file(
        &wa,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_MOUNT_DEPS=0\nWTO_DB_MODE=off\n",
    );
    ap(&fx, "", &[], &wa);
    assert!(!deps.is_file(), "off removes the mount");
    assert!(
        !ignored(&mfy, "vendor") && !ignored(&mfy, "node_modules"),
        "off removes the Mutagen ignore: {}",
        read(&mfy)
    );
    assert!(
        wa.join("vendor/marker-a").is_file(),
        "off leaves the host content in place"
    );
    env_file(
        &wa,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_MOUNT_DEPS=1\nWTO_DB_MODE=off\n",
    );
    ap(&fx, "", &[], &wa);
    assert!(
        shared(&wa, "vendor") && ignored(&mfy, "vendor"),
        "switching back on mounts again"
    );
    env_file(
        &wa,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=1\nWTO_DEPS=\"vendor:composer.lock\"\nWTO_MOUNT_DEPS=1\nWTO_DB_MODE=off\n",
    );
    ap(&fx, "", &[], &wa);
    let text = read(&deps);
    assert_eq!(
        format!(
            "{} {}",
            text.lines()
                .filter(|l| l.contains("vendor:/var/www/html/vendor"))
                .count(),
            text.lines()
                .filter(|l| l.contains("node_modules:/var/www/html"))
                .count()
        ),
        "1 0",
        "SHARE_DEPS=1 wins: one mount line for vendor, none for node_modules"
    );
    env_file(&wa, "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\n");
    ap(&fx, "", &[], &wa);
    assert!(
        !deps.is_file() && !ignored(&mfy, "vendor"),
        "store mode off and mount off leaves Mutagen in charge"
    );
}

const EXCLUDE_BEGIN: &str = "# >>> ddev-worktree-optimizer (generated, do not edit)";

#[test]
fn git_exclude_block() {
    let fx = docker_fx();
    let (repo, wa, wb) = myapp(&fx);
    let ex = repo.join(".git/info/exclude");
    write(&ex, "# user line\n*.keep\n");
    ap(&fx, "", &[], &wa);
    ap(&fx, "", &[], &repo);
    let count = |line: &str| read(&ex).lines().filter(|l| *l == line).count();
    assert_eq!(count(EXCLUDE_BEGIN), 1, "block written once");
    assert_eq!(count("*.keep"), 1, "user lines survive");
    let before = read(&ex);
    ap(&fx, "", &[], &wb);
    assert_eq!(read(&ex), before, "second run is a no-op");
    let kept: Vec<&str> = before
        .lines()
        .filter(|l| *l != "/.ddev/config.local.yaml")
        .collect();
    fs::write(&ex, format!("{}\n", kept.join("\n"))).unwrap();
    ap(&fx, "", &[], &wa);
    assert_eq!(
        format!(
            "{} {}",
            count(EXCLUDE_BEGIN),
            count("/.ddev/config.local.yaml")
        ),
        "1 1",
        "stale block is rewritten, still one block"
    );
    git_exclude_status(&fx, &wa);
}

fn git_exclude_status(fx: &Fx, wa: &Path) {
    fs::create_dir_all(wa.join(".ddev/.webimageBuild")).unwrap();
    for f in [
        "docker-compose.deps.yaml",
        "config.local.yaml",
        ".webimageBuild/Dockerfile",
    ] {
        write(&wa.join(".ddev").join(f), "");
    }
    let hidden: Vec<String> = status(fx, wa)
        .lines()
        .filter(|l| {
            l.contains("deps.yaml") || l.contains("config.local") || l.contains("webimageBuild")
        })
        .map(String::from)
        .collect();
    assert!(
        hidden.is_empty(),
        "generated files are hidden in a worktree: {hidden:?}"
    );
    write(&wa.join(".ddev/docker-compose.redis.yaml"), "");
    write(&wa.join(".ddev/config.new.yaml"), "");
    let shown: Vec<String> = status(fx, wa)
        .lines()
        .filter(|l| l.contains("config.new") || l.contains("compose.redis"))
        .map(|l| format!("{l}|"))
        .collect();
    assert_eq!(
        shown.concat(),
        "?? .ddev/config.new.yaml|?? .ddev/docker-compose.redis.yaml|",
        "other .ddev files stay visible"
    );
    rm(&wa.join(".ddev/docker-compose.redis.yaml"));
    rm(&wa.join(".ddev/config.new.yaml"));
    let mut cfg = read(&wa.join(".ddev/config.yaml"));
    cfg.push_str("x: 1\n");
    fs::write(wa.join(".ddev/config.yaml"), cfg).unwrap();
    assert_eq!(
        fx.git(wa, &["status", "--porcelain"])
            .lines()
            .next()
            .unwrap_or_default(),
        " M .ddev/config.yaml",
        "tracked .ddev files still show when changed"
    );
}

fn measured(fx: &Fx) -> PathBuf {
    let mrepo = fx.path("measured");
    write(
        &mrepo.join(".ddev/worktree-optimizer.env"),
        &format!(
            "WTO_ENABLED=1\nWTO_SHARE_DEPS=1\nWTO_DB_MODE=off\nWTO_DEPS=\"vendor:composer.lock\"\nWTO_STORE_ROOT=\"{}\"\n",
            fx.path("mstore").display()
        ),
    );
    write(&mrepo.join("composer.lock"), "{}\n");
    write(&mrepo.join("vendor/pkg/blob"), &"\0".repeat(20_480));
    fx.repo("measured", "name: measured\ntype: laravel\n");
    fs::create_dir_all(fx.path("mstore")).unwrap();
    mrepo
}

fn measure(fx: &Fx, args: &[&str]) -> Run {
    let mut all = vec!["measure"];
    all.extend_from_slice(args);
    fx.lt(&fx.root, &all)
}

#[test]
fn measure_reports() {
    let fx = docker_fx();
    let mrepo = measured(&fx);
    let tmp = fx.root.display().to_string();
    let used = measure(&fx, &["used", &tmp]).out;
    assert!(
        !used.is_empty() && used.chars().all(|c| c.is_ascii_digit()),
        "used prints KiB: {used}"
    );
    let reflink = measure(&fx, &["reflink", &tmp]).out;
    assert!(
        reflink == "yes" || reflink == "no",
        "reflink answers yes or no: {reflink}"
    );
    let m = mrepo.display().to_string();
    let mout = measure(&fx, &["report", &m]).all();
    assert_eq!(
        mout.lines()
            .filter(|l| l.contains(&format!("{m}/vendor")))
            .count(),
        1,
        "report lists the checkout's vendor: {mout}"
    );
    assert!(
        mout.lines()
            .any(|l| l.contains("APPARENT") || l.contains("apparent")),
        "report labels sizes apparent: {mout}"
    );
    assert_eq!(
        mout.lines()
            .filter(|l| l
                .strip_prefix("project")
                .is_some_and(|r| r.starts_with(' ') && r.trim_start() == "measured"))
            .count(),
        1,
        "report names the project: {mout}"
    );
    measure_volumes(&fx, &m);
    let ro = fx.path("readonly");
    fs::create_dir_all(&ro).unwrap();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
    let writable = fx
        .sh(
            &fx.root,
            &format!("[ -w {} ]", q(&ro.display().to_string())),
        )
        .ok();
    if !writable {
        assert_eq!(
            measure(&fx, &["reflink", &ro.display().to_string()]).out,
            "unknown",
            "reflink says unknown for an unwritable directory"
        );
    }
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
}

fn measure_volumes(fx: &Fx, m: &str) {
    fx.fake_from("docker", "hosts_clone_magento-measure-docker");
    let vout = measure(fx, &["report", m]).all();
    let vsec: Vec<&str> = vout
        .lines()
        .skip_while(|l| !l.starts_with("Docker volumes per project"))
        .collect();
    let hits = |names: &[&str]| {
        vsec.iter()
            .filter(|l| names.iter().any(|n| l.contains(n)))
            .count()
    };
    assert_eq!(
        hits(&[
            "measured-mariadb",
            "measured_project_mutagen",
            "ddev-measured_redis",
            "ddev-measured-snapshots",
            "measured_rabbitmq"
        ]),
        5,
        "volumes: every shape of the project is listed: {vout}"
    );
    assert_eq!(
        hits(&["measured2-mariadb", "unrelated"]),
        0,
        "volumes: another project's volume is not claimed: {vout}"
    );
    assert_eq!(
        vsec.iter()
            .filter(|l| l.find("192.2MB").is_some_and(|i| {
                let rest = &l[i + "192.2MB".len()..];
                rest.starts_with(' ') && rest.trim_start().starts_with("measured-mariadb")
            }))
            .count(),
        1,
        "volumes: size comes from docker: {vout}"
    );
}

#[test]
fn magento_deploy_script_puts_base_files_in_place() {
    let (fx, _, mg) = magento_fx();
    let r = ap(&fx, "", &[], &mg.m1);
    assert_eq!(r.code, 0, "setup: magento apply: {}", r.all());
    if !fx.sh(&fx.root, "command -v php >/dev/null 2>&1").ok() {
        return;
    }
    let dep = fx.path("deploy");
    let b = dep.join("vendor/magento/magento2-base");
    for d in ["bin", "pub", "dev/tools"] {
        fs::create_dir_all(b.join(d)).unwrap();
    }
    fs::create_dir_all(dep.join("pub")).unwrap();
    write(
        &dep.join(".ddev/wto-magento-deploy.php"),
        &read(&mg.m1.join(".ddev/wto-magento-deploy.php")),
    );
    write(&b.join("bin/magento"), "#!/usr/bin/env php\n");
    fs::set_permissions(b.join("bin/magento"), fs::Permissions::from_mode(0o644)).unwrap();
    write(&b.join("pub/index.php"), "base index\n");
    write(&b.join("dev/tools/a.php"), "tool\n");
    write(&b.join(".htaccess"), "base htaccess\n");
    write(&dep.join(".htaccess"), "repo htaccess\n");
    write(
        &b.join("composer.json"),
        "{\"extra\": {\"map\": [[\"bin/magento\", \"bin/magento\"], [\"pub/index.php\", \"pub/index.php\"], [\".htaccess\", \".htaccess\"], [\"dev/tools\", \"dev/tools\"], [\"missing.txt\", \"missing.txt\"]],\n \"chmod\": [{\"mask\": \"0755\", \"path\": \"bin/magento\"}]}}\n",
    );
    deploy_runs(&fx, &dep);
}

fn deploy_runs(fx: &Fx, dep: &Path) {
    let php = || fx.sh(dep, "php .ddev/wto-magento-deploy.php");
    let out = php().all();
    let yes = |b: bool| if b { "yes" } else { "" };
    assert_eq!(
        format!(
            "{} {} {}",
            yes(dep.join("bin/magento").is_file()),
            yes(read(&dep.join("pub/index.php")).contains("base index")),
            yes(dep.join("dev/tools/a.php").is_file())
        ),
        "yes yes yes",
        "deploy: copies the missing files, also inside mapped folders: {out}"
    );
    assert_eq!(
        read(&dep.join(".htaccess")).trim_end(),
        "repo htaccess",
        "deploy: never overwrites a file that exists"
    );
    assert_eq!(
        crate::common::mode(&dep.join("bin/magento")),
        0o755,
        "deploy: applies the package's chmod list"
    );
    assert!(
        out.contains("deployed 3 Magento base file(s)"),
        "deploy: says how many it copied: {out}"
    );
    let out = php().all();
    assert!(
        out.contains("deployed 0 Magento base file(s)"),
        "deploy: a second run copies nothing: {out}"
    );
    fs::remove_dir_all(dep.join("vendor")).unwrap();
    let r = php();
    assert_eq!(
        r.code,
        0,
        "deploy: without magento2-base it says so and does not fail the start: {}",
        r.all()
    );
}
