use crate::common::{Fx, Run, is_link, read, write};
use std::fs;
use std::path::{Path, PathBuf};

const MUTAGEN: &str = "sync:\n  defaults:\n    mode: \"two-way-resolved\"\n    ignore:\n      paths:\n        - \"/.git\"\n        - \"/.idea\"\n";

const SHOP_YAML: &str = "name: shop\ntype: shopware6\nadditional_hostnames: [admin, \"*.wild\"]\nadditional_fqdns:\n    - Shop.localhost   # the one the data uses\ndatabase:\n    type: mysql\nhooks:\n    post-start:\n        - exec-host: echo own-hook\n";

const REDIS_ENV: &str = "REDIS_CACHE_HOST=\"redis\"\nREDIS_CACHE_PORT=\"6379\"\nREDIS_CACHE_DATABASE=\"0\"\nREDIS_HTTP_CACHE_DATABASE=\"1\"\n";

const AMQP_DSN: &str =
    "MESSENGER_TRANSPORT_DSN=\"amqp://rabbitmq:rabbitmq@rabbitmq:5672/%2f?connect_timeout=30\"";
const FAILURE_DSN: &str = "MESSENGER_TRANSPORT_FAILURE_DSN=doctrine://default?queue_name=failed";

struct App {
    fx: Fx,
    repo: PathBuf,
    wa: PathBuf,
    wb: PathBuf,
}

struct Shopware {
    fx: Fx,
    shop: PathBuf,
    s1: PathBuf,
    s2: PathBuf,
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

fn fake_docker(fx: &mut Fx) {
    fx.fake_from("docker", "db_modes-docker");
    let root = fx.root.clone();
    for (key, file) in [
        ("FAKE_LOG", "docker.log"),
        ("FAKE_STARTED", "started.log"),
        ("FAKE_ARGS", "args.log"),
        ("FAKE_PINGS", "pings"),
        ("FAKE_VOLS", "vols"),
    ] {
        fx.set_env(key, &s(&root.join(file)));
    }
    fs::create_dir_all(root.join("vols")).unwrap();
    fx.set_env("FAKE_RUNNING", "");
    fx.set_env("FAKE_STOPPED", "");
}

fn myapp() -> App {
    let mut fx = Fx::new();
    fake_docker(&mut fx);
    let dir = fx.path("myapp");
    write(&dir.join(".ddev/mutagen/mutagen.yml"), MUTAGEN);
    write(&dir.join("composer.lock"), "{\"a\":1}\n");
    write(&dir.join("package-lock.json"), "{\"b\":1}\n");
    let repo = fx.repo("myapp", "name: myapp\ntype: laravel\n");
    let wa = fx.worktree(&repo, "wt/a/feature");
    let wb = fx.worktree(&repo, "wt/b/feature");
    App { fx, repo, wa, wb }
}

fn shop() -> Shopware {
    let mut fx = Fx::new();
    fake_docker(&mut fx);
    write(
        &fx.path("shop/.env.local"),
        "APP_URL=https://shop.ddev.site\n",
    );
    let shop = fx.repo("shop", SHOP_YAML);
    write(&shop.join("install.lock"), "x\n");
    fs::create_dir_all(shop.join("public/theme/abc")).unwrap();
    let s1 = fx.worktree(&shop, "wt/one");
    let s2 = fx.worktree(&shop, "wt/two");
    fs::copy(shop.join(".env.local"), s1.join(".env.local")).unwrap();
    Shopware { fx, shop, s1, s2 }
}

fn ap(fx: &Fx, dir: &Path, mode: &str) -> Run {
    if mode.is_empty() {
        return fx.apply(dir);
    }
    fx.lt(dir, &["ddev", "apply", "--db-mode", mode, &s(dir)])
}

fn loud(fx: &mut Fx, dir: &Path, mode: &str) -> Run {
    fx.set_env("WTO_QUIET", "0");
    let run = ap(fx, dir, mode);
    fx.set_env("WTO_QUIET", "1");
    run
}

fn line(path: &Path, prefix: &str) -> String {
    read(path)
        .lines()
        .find(|l| l.starts_with(prefix))
        .unwrap_or_default()
        .to_string()
}

fn lines(path: &Path, prefix: &str) -> String {
    read(path)
        .lines()
        .filter(|l| l.starts_with(prefix))
        .collect::<Vec<_>>()
        .join("\n")
}

fn has_line(path: &Path, exact: &str) -> bool {
    read(path).lines().any(|l| l == exact)
}

fn after(path: &Path, start: &str, n: usize) -> String {
    let text = read(path);
    let all: Vec<&str> = text.lines().collect();
    let mut out: Vec<&str> = Vec::new();
    for (i, l) in all.iter().enumerate() {
        if l.starts_with(start) {
            out.extend(all.iter().skip(i).take(n + 1).copied());
        }
    }
    out.join("\n")
}

fn lock_hash(fx: &Fx, file: &Path) -> String {
    let f = s(file);
    fx.sh(
        &fx.root,
        &format!("{{ sha256sum '{f}' 2>/dev/null || shasum -a 256 '{f}'; }} | cut -c1-12"),
    )
    .out
}

fn shared(dir: &Path, name: &str) -> bool {
    let entry = format!("\"{}/{name}:/var/www/html/{name}\"", s(dir));
    read(&dir.join(".ddev/docker-compose.deps.yaml")).contains(&entry)
}

fn local_yaml(dir: &Path) -> PathBuf {
    dir.join(".ddev/config.local.yaml")
}

fn idle(dir: &Path) -> PathBuf {
    dir.join(".ddev/docker-compose.zz-worktree-idle.yaml")
}

fn addon(dir: &Path, svc: &str, extra: &str) {
    write(
        &dir.join(format!(".ddev/docker-compose.{svc}.yaml")),
        &format!("#ddev-generated\nservices:\n  {svc}:\n    image: x\n{extra}"),
    );
}

fn env_file(dir: &Path, text: &str) {
    write(&dir.join(".ddev/worktree-optimizer.env"), text);
}

#[test]
fn database_modes() {
    let mut app = myapp();
    app.fx.set_env("FAKE_RUNNING", "myapp-shared-db");
    env_file(&app.repo, "WTO_ENABLED=1\nWTO_DB_MODE=isolated\n");
    let name = app.fx.lt(&app.wa, &["db", "-C", &s(&app.wa), "name"]);
    assert_eq!(
        name.out,
        "myapp_feature",
        "isolated -> the worktree's own database: {}",
        name.all()
    );
    env_file(&app.repo, "WTO_ENABLED=1\nWTO_DB_MODE=primary\n");
    let name = app.fx.lt(&app.wa, &["db", "-C", &s(&app.wa), "name"]);
    assert_eq!(
        name.out,
        "myapp",
        "primary  -> the PRIMARY checkout's database: {}",
        name.all()
    );
    fs::remove_file(app.repo.join(".ddev/worktree-optimizer.env")).unwrap();
    ap(&app.fx, &app.wa, "off");
    assert!(
        !read(&local_yaml(&app.wa))
            .lines()
            .any(|l| l.starts_with("omit_containers:")),
        "mode off leaves ddev's own db container"
    );
    let before = read(&local_yaml(&app.wa));
    assert!(
        !before.is_empty(),
        "idempotent: first run wrote the override"
    );
    ap(&app.fx, &app.wa, "");
    assert_eq!(
        read(&local_yaml(&app.wa)),
        before,
        "second run changes nothing"
    );
}

fn primary_shares(app: &App, extra: &str) {
    env_file(
        &app.repo,
        &format!(
            "WTO_ENABLED=1\nWTO_SHARE_DEPS=1\nWTO_DEPS=\"vendor:composer.lock node_modules:package-lock.json\"\n{extra}WTO_DB_MODE=off\n"
        ),
    );
}

fn real_deps(dir: &Path) {
    let _ = fs::remove_dir_all(dir.join("vendor"));
    let _ = fs::remove_dir_all(dir.join("node_modules"));
    fs::create_dir_all(dir.join("vendor/pkg1")).unwrap();
    fs::create_dir_all(dir.join("node_modules/m1")).unwrap();
    write(&dir.join("vendor/autoload.php"), "x\n");
    write(&dir.join("node_modules/.package-lock.json"), "{}\n");
}

fn seeded_myapp() -> App {
    let app = myapp();
    primary_shares(&app, "");
    real_deps(&app.repo);
    write(&app.repo.join("vendor/autoload.php"), "x\n");
    ap(&app.fx, &app.repo, "");
    app
}

#[test]
fn a_worktrees_own_opt_in_beats_the_primarys() {
    let app = seeded_myapp();
    primary_shares(&app, "WTO_UPLOAD_DIRS=\"../storage/app/public\"\n");
    env_file(
        &app.wb,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\n",
    );
    real_deps(&app.wb);
    ap(&app.fx, &app.wb, "");
    assert!(
        !is_link(&app.wb.join("vendor")),
        "worktree opting out keeps a real vendor/"
    );
    assert!(
        !is_link(&app.wb.join("node_modules")),
        "worktree opting out keeps a real node_modules/"
    );
    assert!(
        !read(&local_yaml(&app.wb))
            .lines()
            .any(|l| l.starts_with("upload_dirs")),
        "upload_dirs untouched when this checkout shares nothing"
    );
}

#[test]
fn an_opted_out_worktree_still_sheds_store_symlinks() {
    let app = seeded_myapp();
    env_file(
        &app.wb,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\n",
    );
    ap(&app.fx, &app.wb, "");
    let ch = lock_hash(&app.fx, &app.repo.join("composer.lock"));
    let nh = lock_hash(&app.fx, &app.repo.join("package-lock.json"));
    let store = app.fx.path(&format!("store/myapp/vendor-{ch}/vendor"));
    assert!(store.is_dir(), "setup: the store entry exists");
    let oldroot = app
        .fx
        .path(&format!("oldstore/myapp/node_modules-{nh}/node_modules"));
    fs::create_dir_all(oldroot.join("m1")).unwrap();
    write(&oldroot.join("m1/index.js"), "keep\n");
    let _ = fs::remove_dir_all(app.wb.join("vendor"));
    let _ = fs::remove_dir_all(app.wb.join("node_modules"));
    std::os::unix::fs::symlink(&store, app.wb.join("vendor")).unwrap();
    std::os::unix::fs::symlink(&oldroot, app.wb.join("node_modules")).unwrap();
    ap(&app.fx, &app.wb, "");
    assert!(
        app.wb.join("vendor").is_dir() && !is_link(&app.wb.join("vendor")),
        "opted-out worktree: vendor symlink becomes a real dir"
    );
    assert!(
        app.wb.join("node_modules").is_dir() && !is_link(&app.wb.join("node_modules")),
        "opted-out worktree: node_modules symlink becomes a real dir"
    );
}

#[test]
fn the_primarys_opt_in_is_still_the_fallback() {
    let app = seeded_myapp();
    real_deps(&app.wb);
    write(&app.wb.join("composer.lock"), "{\"a\":3}\n");
    write(&app.wb.join("package-lock.json"), "{\"n\":3}\n");
    ap(&app.fx, &app.wb, "");
    assert!(
        shared(&app.wb, "vendor"),
        "no local file -> the primary's share-deps policy still applies"
    );
}

fn sharing_wa() -> App {
    let app = seeded_myapp();
    real_deps(&app.wa);
    write(&app.wa.join("composer.lock"), "{\"a\":9}\n");
    write(&app.wa.join("package-lock.json"), "{\"n\":9}\n");
    ap(&app.fx, &app.wa, "");
    app
}

#[test]
fn opting_out_reclaims_directories_that_were_already_shared() {
    let app = sharing_wa();
    assert!(shared(&app.wa, "vendor"), "precondition: vendor is shared");
    env_file(
        &app.wa,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\n",
    );
    ap(&app.fx, &app.wa, "");
    assert!(
        !is_link(&app.wa.join("vendor")),
        "vendor reclaimed on opt-out"
    );
    assert!(
        !is_link(&app.wa.join("node_modules")),
        "node_modules reclaimed on opt-out"
    );
    assert!(
        app.wa.join("vendor/pkg1").is_dir(),
        "the shared content came back with it"
    );
    assert!(
        !app.wa.join(".ddev/docker-compose.deps.yaml").exists(),
        "dependency mount removed"
    );
    let ch9 = lock_hash(&app.fx, &app.wa.join("composer.lock"));
    assert!(
        app.fx.path(&format!("store/myapp/vendor-{ch9}")).is_dir(),
        "the store is left intact for other checkouts"
    );
}

#[test]
fn reconcile_reclaims_a_custom_dir_dropped_from_the_list() {
    let app = sharing_wa();
    fs::create_dir_all(app.wa.join("assets/img")).unwrap();
    write(&app.wa.join("yarn.lock"), "{\"y\":1}\n");
    env_file(
        &app.wa,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=1\nWTO_DEPS=\"vendor:composer.lock node_modules:package-lock.json assets:yarn.lock\"\nWTO_DB_MODE=off\n",
    );
    ap(&app.fx, &app.wa, "");
    assert!(
        shared(&app.wa, "assets") && app.wa.join("assets/img").is_dir(),
        "custom dir gets shared like vendor/node_modules"
    );
    env_file(
        &app.wa,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=1\nWTO_DEPS=\"vendor:composer.lock node_modules:package-lock.json\"\nWTO_DB_MODE=off\n",
    );
    ap(&app.fx, &app.wa, "");
    assert!(
        !is_link(&app.wa.join("assets")),
        "custom dir reclaimed once dropped from WTO_DEPS"
    );
    assert!(
        app.wa.join("assets/img").is_dir(),
        "its content came back with it"
    );
    assert!(
        shared(&app.wa, "vendor"),
        "vendor, still configured, stays shared"
    );
    assert!(
        !read(&app.wa.join(".ddev/docker-compose.deps.yaml")).contains("assets"),
        "assets mount removed"
    );
}

fn skip_bit(app: &App) -> String {
    app.fx
        .git(&app.wa, &["ls-files", "-v", ".ddev/mutagen/mutagen.yml"])
        .chars()
        .take(1)
        .collect()
}

#[test]
fn dropping_the_last_mutagen_ignore_clears_skip_worktree() {
    let app = seeded_myapp();
    write(&app.wa.join("composer.lock"), "{\"a\":9}\n");
    write(&app.wa.join("package-lock.json"), "{\"n\":9}\n");
    ap(&app.fx, &app.wa, "");
    let mfile = read(&app.wa.join(".ddev/mutagen/mutagen.yml"));
    assert!(
        mfile.contains("\"/vendor\"") && mfile.contains("\"/node_modules\""),
        "setup: both dirs are mutagen-ignored: {mfile}"
    );
    env_file(
        &app.wa,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=1\nWTO_DEPS=\"node_modules:package-lock.json\"\nWTO_DB_MODE=off\n",
    );
    ap(&app.fx, &app.wa, "");
    assert!(
        !read(&app.wa.join(".ddev/mutagen/mutagen.yml")).contains("\"/vendor\""),
        "setup: the vendor ignore is dropped"
    );
    assert_eq!(
        skip_bit(&app),
        "S",
        "node_modules still ignored -> skip-worktree stays set"
    );
    env_file(
        &app.wa,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\n",
    );
    ap(&app.fx, &app.wa, "");
    assert_eq!(
        skip_bit(&app),
        "H",
        "last ignore dropped -> skip-worktree cleared"
    );
}

fn status_row(fx: &Fx, dir: &Path) -> serde_json::Value {
    let run = fx.lt(dir, &["status", "--json"]);
    let rows: serde_json::Value = serde_json::from_str(&run.out).unwrap();
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == s(dir).as_str())
        .cloned()
        .unwrap_or_default()
}

#[test]
fn primary_ddev_hosts_and_names() {
    let mut sh = shop();
    sh.fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    write(
        &sh.s2.join(".env.local"),
        "APP_URL=https://shop.ddev.site\n",
    );
    let yaml = sh.s2.join(".ddev/config.yaml");
    write(&yaml, &format!("{}project_tld: test\n", read(&yaml)));
    ap(&sh.fx, &sh.s2, "primary-ddev");
    assert_eq!(
        line(&sh.s2.join(".env.local"), "APP_URL="),
        "APP_URL=https://shop-two.test",
        "project_tld is honoured"
    );
    ap(&sh.fx, &sh.s1, "primary-ddev");
    assert_eq!(
        line(&sh.s1.join(".env.local"), "APP_URL="),
        "APP_URL=https://shop-one.ddev.site",
        "worktree host"
    );
    env_file(&sh.shop, "WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\n");
    let row = status_row(&sh.fx, &sh.s1);
    assert_eq!(
        row["db_container"], "ddev-shop-db",
        "primary db container: {row}"
    );
    let name = sh.fx.lt(&sh.s1, &["db", "-C", &s(&sh.s1), "name"]);
    assert_eq!(
        name.out,
        "db",
        "primary-ddev -> DDEV's own db: {}",
        name.all()
    );
}

#[test]
fn primary_ddev_needs_the_primary_db() {
    let mut sh = shop();
    let run = ap(&sh.fx, &sh.s1, "primary-ddev");
    assert!(!run.ok(), "no primary db container -> apply fails");
    let want = format!("run ddev start in {} first", s(&sh.shop));
    assert!(
        run.all().contains(&want),
        "and says to run ddev start in the primary: {}",
        run.all()
    );
    assert_eq!(
        read(&sh.s1.join(".env.local")),
        "APP_URL=https://shop.ddev.site\n",
        "nothing written while the primary is down"
    );
    sh.fx.set_env("FAKE_STOPPED", "ddev-shop-db");
    let run = ap(&sh.fx, &sh.s1, "primary-ddev");
    assert_eq!(
        run.code,
        0,
        "stopped primary db container -> apply succeeds: {}",
        run.all()
    );
    assert_eq!(
        read(&sh.fx.path("started.log")).trim_end(),
        "ddev-shop-db",
        "and starts exactly that container"
    );
    assert!(
        read(&sh.fx.path("args.log"))
            .lines()
            .any(|l| l.starts_with("ping exec ddev-shop-db mysqladmin ping")),
        "it waits for mysqld after starting it"
    );
    write(&sh.fx.path("pings"), "0\n");
    write(&sh.fx.path("docker.log"), "");
    sh.fx.set_env("FAKE_PING_FAILS", "2");
    let run = ap(&sh.fx, &sh.s1, "primary-ddev");
    sh.fx.unset_env("FAKE_PING_FAILS");
    assert_eq!(
        run.code,
        0,
        "apply rides out a db that is not ready yet: {}",
        run.all()
    );
    assert_eq!(
        read(&sh.fx.path("pings")).trim_end(),
        "2",
        "after the failed pings the ping count is 2"
    );
    assert!(
        read(&sh.fx.path("docker.log"))
            .lines()
            .any(|l| l.starts_with("INSERT INTO sales_channel_domain")),
        "domain SQL ran after the wait"
    );
}

fn shop_up() -> Shopware {
    let mut sh = shop();
    sh.fx
        .set_env("FAKE_RUNNING", "ddev-shop-db ddev-shop-opensearch");
    let run = ap(&sh.fx, &sh.s1, "primary-ddev");
    assert_eq!(
        run.code,
        0,
        "apply succeeds with the primary up: {}",
        run.all()
    );
    sh
}

#[test]
fn primary_ddev_rewrites_the_env_and_hooks() {
    let sh = shop_up();
    let env = sh.s1.join(".env.local");
    assert_eq!(
        line(&env, "DATABASE_URL="),
        "DATABASE_URL=mysql://db:db@ddev-shop-db:3306/db",
        "DATABASE_URL -> the primary's DDEV db"
    );
    assert_eq!(
        line(&env, "APP_URL="),
        "APP_URL=https://shop-one.ddev.site",
        "APP_URL -> the worktree host"
    );
    assert_eq!(
        line(&env, "OPENSEARCH_URL="),
        "OPENSEARCH_URL=http://ddev-shop-opensearch:9200",
        "search -> the primary's container"
    );
    assert!(
        sh.s1.join("install.lock").is_file(),
        "install.lock copied from the primary"
    );
    assert!(
        has_line(&local_yaml(&sh.s1), "disable_settings_management: true"),
        "DDEV settings management off (it would reset DATABASE_URL)"
    );
    let hooks = read(&sh.s1.join(".ddev/config.worktree-optimizer.local.yaml"));
    assert!(
        hooks.contains("bin/console cache:clear"),
        "shopware worktree gets a cache:clear post-start hook: {hooks}"
    );
    assert!(
        !hooks.contains("override_config"),
        "hook file merges with the repo's own hooks (no override_config)"
    );
    assert!(
        !read(&local_yaml(&sh.s1)).contains("hooks"),
        "the override file carries no hooks, so the repo's own survive"
    );
    let mount = format!(
        "\"{}/public/theme:/var/www/html/public/theme\"",
        s(&sh.shop)
    );
    assert!(
        read(&sh.s1.join(".ddev/docker-compose.deps.yaml")).contains(&mount),
        "the primary's compiled theme is bind-mounted (seed lives in the shared db)"
    );
    let before = read(&env);
    ap(&sh.fx, &sh.s1, "primary-ddev");
    assert_eq!(read(&env), before, "re-run leaves .env.local as it was");
}

#[test]
fn primary_ddev_copies_domains_to_the_worktree_host() {
    let sh = shop_up();
    let log = read(&sh.fx.path("docker.log"));
    let inserts: Vec<&str> = log.lines().filter(|l| l.starts_with("INSERT")).collect();
    assert_eq!(
        log.lines()
            .filter(|l| l.starts_with("INSERT INTO sales_channel_domain"))
            .count(),
        3,
        "one INSERT per primary host"
    );
    assert!(
        inserts
            .iter()
            .any(|l| l.contains("'://', 'shop-one.ddev.site'")),
        "rows are copied to the worktree host: {log}"
    );
    assert_eq!(
        inserts.iter().filter(|l| l.contains("NOT EXISTS")).count(),
        3,
        "every insert is guarded by NOT EXISTS (idempotent)"
    );
    assert!(
        inserts.iter().any(|l| l.contains("= 'shop.localhost'")),
        "matches the exact primary host: {log}"
    );
    assert!(
        !log.lines()
            .any(|l| l.starts_with("UPDATE") || l.starts_with("DELETE")),
        "existing rows are never rewritten"
    );
}

fn drift(env: &Path) {
    let text = read(env)
        .replace("@ddev-shop-db:", "@ddev-shop-one-db:")
        .replace("//ddev-shop-opensearch:", "//ddev-shop-one-elasticsearch:");
    write(env, &text);
}

#[test]
fn primary_ddev_repairs_a_drifted_env() {
    let mut sh = shop_up();
    let env = sh.s1.join(".env.local");
    drift(&env);
    assert!(
        read(&env).contains("ddev-shop-one-db"),
        "drift set up: .env.local names the worktree's own db"
    );
    let run = ap(&sh.fx, &sh.s1, "primary-ddev");
    assert_eq!(run.code, 0, "drifted .env.local: apply succeeds");
    assert_eq!(
        line(&env, "DATABASE_URL="),
        "DATABASE_URL=mysql://db:db@ddev-shop-db:3306/db",
        "drifted DATABASE_URL repaired to the primary's db"
    );
    assert_eq!(
        line(&env, "OPENSEARCH_URL="),
        "OPENSEARCH_URL=http://ddev-shop-opensearch:9200",
        "drifted OPENSEARCH_URL repaired to the primary's search"
    );
    drift(&env);
    sh.fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    let run = loud(&mut sh.fx, &sh.s1.clone(), "primary-ddev");
    assert_eq!(
        run.code, 0,
        "drift with the primary's search stopped: apply succeeds"
    );
    assert_eq!(
        line(&env, "OPENSEARCH_URL="),
        "OPENSEARCH_URL=http://ddev-shop-elasticsearch:9200",
        "OPENSEARCH_URL still points at the primary's search"
    );
    let all = run.all();
    let at = all.find("ddev-shop-elasticsearch is not running");
    assert!(
        at.is_some_and(|i| all.get(i..).unwrap_or_default().contains("ddev start")),
        "and logs that the primary's search must be started: {all}"
    );
}

#[test]
fn primary_ddev_leaves_the_primary_checkout_alone() {
    let sh = shop_up();
    write(&sh.fx.path("docker.log"), "");
    let before = read(&sh.shop.join(".env.local"));
    ap(&sh.fx, &sh.shop, "primary-ddev");
    assert_eq!(
        read(&sh.shop.join(".env.local")),
        before,
        "primary checkout: .env.local untouched"
    );
    assert!(
        !sh.shop
            .join(".ddev/config.worktree-optimizer.local.yaml")
            .exists(),
        "primary gets no hook file"
    );
    assert!(
        read(&sh.fx.path("docker.log")).is_empty(),
        "primary adds no domains"
    );
}

#[test]
fn primary_ddev_container_and_database_overrides() {
    let mut sh = shop_up();
    sh.fx.set_env("FAKE_RUNNING", "custom-db");
    write(&sh.fx.path("started.log"), "");
    write(&sh.fx.path("args.log"), "");
    write(&sh.s2.join(".env.local"), "DATABASE_URL=x\n");
    env_file(
        &sh.s2,
        "WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\nWTO_SHARED_DB_CONTAINER=custom-db\nWTO_DB_NAME=shopdb\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\n",
    );
    ap(&sh.fx, &sh.s2, "");
    assert_eq!(
        line(&sh.s2.join(".env.local"), "DATABASE_URL="),
        "DATABASE_URL=mysql://db:db@custom-db:3306/shopdb",
        "WTO_SHARED_DB_CONTAINER + WTO_DB_NAME override host and database"
    );
    let args = read(&sh.fx.path("args.log"));
    assert_eq!(
        args.lines()
            .filter(|l| l.contains("custom-db") && l.ends_with(" shopdb"))
            .count(),
        3,
        "domain SQL and the live theme query go to the overridden container and database: {args}"
    );
    assert!(
        !args.lines().any(|l| l.ends_with(" db")),
        "no SQL hits the default db under the override: {args}"
    );
}

#[test]
fn primary_ddev_for_laravel() {
    let mut app = seeded_myapp();
    app.fx.set_env("FAKE_RUNNING", "ddev-myapp-db");
    write(&app.fx.path("docker.log"), "");
    write(&app.wa.join(".env"), "DB_HOST=db\n");
    ap(&app.fx, &app.wa, "primary-ddev");
    let env = app.wa.join(".env");
    assert_eq!(
        line(&env, "DB_HOST="),
        "DB_HOST=ddev-myapp-db",
        "laravel: DB_HOST -> the primary's DDEV db"
    );
    assert_eq!(
        line(&env, "DB_DATABASE="),
        "DB_DATABASE=db",
        "laravel: DB_DATABASE=db"
    );
    assert!(
        read(&app.fx.path("docker.log")).is_empty(),
        "non-shopware: no domain step"
    );
    assert!(
        !app.wa
            .join(".ddev/config.worktree-optimizer.local.yaml")
            .exists(),
        "non-shopware: no hook file"
    );
    assert!(
        !read(&local_yaml(&app.wa)).contains("disable_settings_management"),
        "non-shopware keeps DDEV settings management"
    );
    assert!(
        !read(&app.wa.join(".ddev/docker-compose.deps.yaml")).contains("public/theme"),
        "non-shopware: no theme mount"
    );
}

#[test]
fn primary_ddev_mount_from_primary_empty_mounts_nothing() {
    let mut sh = shop_up();
    sh.fx.set_env("WTO_MOUNT_FROM_PRIMARY", "");
    sh.fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    ap(&sh.fx, &sh.s1, "primary-ddev");
    assert!(
        !sh.s1.join(".ddev/docker-compose.deps.yaml").exists(),
        "WTO_MOUNT_FROM_PRIMARY=\"\" mounts nothing"
    );
}

fn idle_addons(sh: &Shopware) {
    addon(
        &sh.s1,
        "phpmyadmin",
        "    environment:\n      - HTTPS_EXPOSE=8037:80\n    depends_on:\n      - db\n",
    );
    addon(
        &sh.s1,
        "mydumper",
        "    depends_on:\n      db:\n        condition: service_started\n",
    );
    addon(&sh.s1, "elasticsearch", "");
    addon(&sh.s1, "rabbitmq", "");
    addon(
        &sh.shop,
        "phpmyadmin",
        "    environment:\n      - HTTPS_EXPOSE=8137:80\n",
    );
}

fn shop_idle() -> (Shopware, Run) {
    let mut sh = shop_up();
    idle_addons(&sh);
    sh.fx
        .set_env("FAKE_RUNNING", "ddev-shop-db ddev-shop-elasticsearch");
    let s1 = sh.s1.clone();
    let run = loud(&mut sh.fx, &s1, "primary-ddev");
    (sh, run)
}

#[test]
fn primary_ddev_switches_idle_services_off() {
    let (sh, run) = shop_idle();
    let file = idle(&sh.s1);
    for svc in ["phpmyadmin", "mydumper", "elasticsearch"] {
        assert!(
            after(&file, &format!("  {svc}:"), 1).contains("profiles: [wto-disabled]"),
            "{svc} is switched off: {}",
            read(&file)
        );
    }
    assert!(!read(&file).contains("rabbitmq"), "rabbitmq stays on");
    for svc in ["phpmyadmin", "mydumper"] {
        assert!(
            after(&file, &format!("  {svc}:"), 2).contains("depends_on: !reset []"),
            "{svc} drops its depends_on: db: {}",
            read(&file)
        );
    }
    assert!(
        !after(&file, "  elasticsearch:", 2).contains("depends_on"),
        "elasticsearch keeps its depends_on untouched"
    );
    assert!(
        has_line(&local_yaml(&sh.s1), "omit_containers: [db]"),
        "the worktree's own db is omitted"
    );
    assert!(
        run.all().contains("https://shop.ddev.site:8137"),
        "apply prints the primary's phpmyadmin URL: {}",
        run.all()
    );
    assert!(
        !sh.s1.join(".ddev/docker-compose.zz-worktree.yaml").exists(),
        "no PMA_HOST repoint for a switched-off phpmyadmin"
    );
    ap(&sh.fx, &sh.shop, "primary-ddev");
    assert!(
        !idle(&sh.shop).exists(),
        "primary checkout switches nothing off"
    );
    assert!(
        !read(&local_yaml(&sh.shop)).contains("omit_containers"),
        "primary checkout keeps its db"
    );
}

fn approot(fx: &Fx, name: &str) -> String {
    let text = read(&fx.path("project_list.yaml"));
    let mut key = String::new();
    for l in text.lines() {
        if l.starts_with(|c: char| !c.is_whitespace() && c != '#') && l.contains(':') {
            key = l
                .split(':')
                .next()
                .unwrap_or_default()
                .replace(['"', '\''], "");
        } else if let Some(a) = l.trim_start().strip_prefix("approot:")
            && key == name
        {
            return a.trim().trim_matches(['"', '\'']).to_string();
        }
    }
    String::new()
}

fn list_with(fx: &Fx, text: &str) {
    write(&fx.path("project_list.yaml"), text);
}

#[test]
fn a_worktree_nested_in_a_registered_project_is_registered() {
    let mut sh = shop_up();
    sh.fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    let (shop, s1) = (s(&sh.shop), s(&sh.s1));
    list_with(&sh.fx, &format!("shop:\n    approot: {shop}\n"));
    ap(&sh.fx, &sh.s1, "primary-ddev");
    assert_eq!(
        approot(&sh.fx, "shop-one"),
        s1,
        "nested worktree registered at its own path"
    );
    assert_eq!(approot(&sh.fx, "shop"), shop, "the primary's entry is kept");
    let before = read(&sh.fx.path("project_list.yaml"));
    ap(&sh.fx, &sh.s1, "primary-ddev");
    assert_eq!(
        read(&sh.fx.path("project_list.yaml")),
        before,
        "a second run adds nothing"
    );
    list_with(&sh.fx, &format!("shop:\n    approot: {shop}\n"));
    ap(&sh.fx, &sh.shop, "primary-ddev");
    assert_eq!(
        read(&sh.fx.path("project_list.yaml"))
            .matches("approot")
            .count(),
        1,
        "the primary checkout registers nothing"
    );
    list_with(&sh.fx, "other:\n    approot: /nowhere/other\n");
    ap(&sh.fx, &sh.s1, "primary-ddev");
    assert_eq!(
        approot(&sh.fx, "shop-one"),
        "",
        "a worktree under no registered project is left to ddev start"
    );
    list_with(&sh.fx, &format!("shop:\n    approot: {shop}"));
    ap(&sh.fx, &sh.s1, "primary-ddev");
    assert_eq!(
        approot(&sh.fx, "shop"),
        shop,
        "a list without a final newline keeps the primary's entry"
    );
    assert_eq!(
        approot(&sh.fx, "shop-one"),
        s1,
        "and gets the worktree's entry on its own line"
    );
}

#[test]
fn the_project_list_is_written_under_a_lock() {
    let mut sh = shop_up();
    sh.fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    let list = sh.fx.path("project_list.yaml");
    let lock = sh.fx.path("project_list.yaml.lock");
    list_with(&sh.fx, &format!("shop:\n    approot: {}\n", s(&sh.shop)));
    write(&lock.join("pid"), &format!("{}\n", std::process::id()));
    sh.fx.set_env("WTO_LOCK_WAIT", "0");
    let run = ap(&sh.fx, &sh.s1, "primary-ddev");
    sh.fx.unset_env("WTO_LOCK_WAIT");
    assert!(!run.ok(), "a held project-list lock fails apply");
    assert_eq!(
        approot(&sh.fx, "shop-one"),
        "",
        "and registers nothing while it is held"
    );
    fs::remove_dir_all(&lock).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| ap(&sh.fx, &sh.s1, "primary-ddev"));
        scope.spawn(|| ap(&sh.fx, &sh.s2, "primary-ddev"));
    });
    assert_eq!(
        approot(&sh.fx, "shop-one"),
        s(&sh.s1),
        "two worktrees applied at once: the first is registered"
    );
    assert_eq!(
        approot(&sh.fx, "shop-two"),
        s(&sh.s2),
        "two worktrees applied at once: the second is registered"
    );
    assert!(!lock.exists(), "the project-list lock is released");
    fs::remove_file(&list).unwrap();
    ap(&sh.fx, &sh.s1, "primary-ddev");
    assert!(!list.exists(), "no project list -> none created");
}

fn search_off_in(file: &Path) -> bool {
    after(file, "  elasticsearch:", 1).contains("wto-disabled")
}

#[test]
fn primary_ddev_reads_the_primarys_search_even_when_stopped() {
    let (mut sh, _) = shop_idle();
    sh.fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    ap(&sh.fx, &sh.s1, "primary-ddev");
    assert!(
        search_off_in(&idle(&sh.s1)),
        "enabled search, primary stopped: own search stays off"
    );
    assert_eq!(
        line(&sh.s1.join(".env.local"), "OPENSEARCH_URL="),
        "OPENSEARCH_URL=http://ddev-shop-elasticsearch:9200",
        "enabled search, primary stopped: OPENSEARCH_URL -> the primary's search"
    );
}

#[test]
fn primary_search_off_keeps_the_worktrees_own_search() {
    let (mut sh, _) = shop_idle();
    write(&sh.shop.join(".env"), "SHOPWARE_ES_ENABLED=0\n");
    env_file(&sh.shop, "WTO_ENABLED=1\nWTO_DB_MODE=off\n");
    write(&sh.s1.join(".env"), "SHOPWARE_ES_ENABLED=1\n");
    sh.fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    let s1 = sh.s1.clone();
    let run = loud(&mut sh.fx, &s1, "primary-ddev");
    assert!(
        !read(&idle(&s1))
            .lines()
            .any(|l| l.starts_with("  elasticsearch:")),
        "primary search off, worktree search on: the worktree keeps its own search"
    );
    assert!(
        line(&s1.join(".env.local"), "OPENSEARCH_URL=").is_empty(),
        "and no OPENSEARCH_URL to the primary"
    );
    let all = run.all();
    let at = all.find("primary has search switched off");
    assert!(
        at.is_some_and(|i| all.get(i..).unwrap_or_default().contains("WTO_SEARCH=on")),
        "and says to set WTO_SEARCH=on in the primary: {all}"
    );
}

fn search_env_off() -> Shopware {
    let (mut sh, _) = shop_idle();
    write(&sh.s1.join(".env"), "SHOPWARE_ES_ENABLED=0\n");
    write(&sh.shop.join(".env"), "SHOPWARE_ES_ENABLED=0\n");
    sh.fx
        .set_env("FAKE_RUNNING", "ddev-shop-db ddev-shop-elasticsearch");
    ap(&sh.fx, &sh.s1, "primary-ddev");
    sh
}

#[test]
fn search_switched_off_in_the_env() {
    let sh = search_env_off();
    assert!(
        search_off_in(&idle(&sh.s1)),
        "search off: the worktree's search is switched off"
    );
    assert!(
        line(&sh.s1.join(".env.local"), "OPENSEARCH_URL=").is_empty(),
        "search off: no OPENSEARCH_URL pointing at a search nobody reads"
    );
    addon(&sh.shop, "elasticsearch", "");
    env_file(&sh.shop, "WTO_ENABLED=1\nWTO_DB_MODE=off\n");
    ap(&sh.fx, &sh.shop, "");
    assert!(
        search_off_in(&idle(&sh.shop)),
        "search off: the primary's search is switched off too"
    );
    assert!(
        !read(&idle(&sh.shop)).contains("phpmyadmin"),
        "the primary loses only its search"
    );
    ap(&sh.fx, &sh.s1, "off");
    assert!(
        search_off_in(&idle(&sh.s1)),
        "search off applies in db mode off"
    );
}

#[test]
fn search_kept_on_by_settings_and_real_env() {
    let mut sh = search_env_off();
    let file = idle(&sh.s1);
    primary_search_addon(&sh);
    sh.fx.set_env("WTO_SEARCH", "on");
    ap(&sh.fx, &sh.s1, "off");
    sh.fx.unset_env("WTO_SEARCH");
    assert!(!file.exists(), "WTO_SEARCH=on keeps search");
    write(&sh.s1.join(".env"), "SHOPWARE_ES_ENABLED=1\n");
    ap(&sh.fx, &sh.s1, "off");
    assert!(!file.exists(), "env back to enabled brings search back");
    write(&sh.s1.join(".env"), "SHOPWARE_ES_ENABLED=0\n");
    let web_env = sh.s1.join(".ddev/config.web-env.yaml");
    write(&web_env, "web_environment:\n  - SHOPWARE_ES_ENABLED=1\n");
    ap(&sh.fx, &sh.s1, "off");
    assert!(
        !file.exists(),
        "web_environment setting the key keeps search on"
    );
    fs::remove_file(&web_env).unwrap();
    let env_web = sh.s1.join(".ddev/.env.web");
    write(&env_web, "SHOPWARE_ES_ENABLED=1\n");
    ap(&sh.fx, &sh.s1, "off");
    assert!(
        !file.exists(),
        ".ddev/.env.web setting the key keeps search on"
    );
    fs::remove_file(&env_web).unwrap();
    let extra = sh.s1.join(".ddev/docker-compose.extra.yaml");
    write(
        &extra,
        "services:\n  web:\n    environment:\n      - SHOPWARE_ADMIN_ES_ENABLED=1\n",
    );
    ap(&sh.fx, &sh.s1, "off");
    assert!(
        !file.exists(),
        "a compose environment setting the key keeps search on"
    );
    fs::remove_file(&extra).unwrap();
}

#[test]
fn search_follows_the_dotenv_of_app_env() {
    let mut sh = search_env_off();
    let file = idle(&sh.s1);
    primary_search_addon(&sh);
    write(&sh.s1.join(".env"), "SHOPWARE_ES_ENABLED=0\n");
    write(&sh.s1.join(".env.dev"), "SHOPWARE_ES_ENABLED=1\n");
    ap(&sh.fx, &sh.s1, "off");
    assert!(!file.exists(), ".env.dev override keeps search on");
    write(&sh.s1.join(".env"), "SHOPWARE_ES_ENABLED=0\nAPP_ENV=prod\n");
    ap(&sh.fx, &sh.s1, "off");
    assert!(
        read(&file).contains("wto-disabled"),
        "APP_ENV=prod ignores .env.dev: search off"
    );
    write(
        &sh.s1.join(".env"),
        "SHOPWARE_ES_ENABLED=0\nSHOPWARE_ADMIN_ES_ENABLED=1\n",
    );
    fs::remove_file(sh.s1.join(".env.dev")).unwrap();
    ap(&sh.fx, &sh.s1, "off");
    assert!(
        !file.exists(),
        "SHOPWARE_ADMIN_ES_ENABLED=1 keeps search on"
    );
    fs::remove_file(sh.s1.join(".env")).unwrap();
    fs::remove_file(sh.shop.join(".env")).unwrap();
    sh.fx.set_env("WTO_SEARCH", "off");
    ap(&sh.fx, &sh.s1, "off");
    sh.fx.unset_env("WTO_SEARCH");
    assert!(
        read(&file).contains("wto-disabled"),
        "WTO_SEARCH=off forces search off"
    );
}

fn primary_search_addon(sh: &Shopware) {
    addon(&sh.shop, "elasticsearch", "");
    env_file(&sh.shop, "WTO_ENABLED=1\nWTO_DB_MODE=off\n");
    ap(&sh.fx, &sh.shop, "");
}

#[test]
fn a_service_that_needs_the_db_keeps_it() {
    let (mut sh, _) = shop_idle();
    sh.fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    ap(&sh.fx, &sh.s1, "primary-ddev");
    addon(&sh.s1, "worker", "    depends_on: [db]\n");
    let s1 = sh.s1.clone();
    let run = loud(&mut sh.fx, &s1, "primary-ddev");
    assert!(
        !read(&local_yaml(&s1)).contains("omit_containers"),
        "db is kept when a remaining service depends on it"
    );
    assert!(
        run.all().contains("still needed by worker"),
        "and says which one: {}",
        run.all()
    );
    fs::remove_file(s1.join(".ddev/docker-compose.worker.yaml")).unwrap();
    let held = sh.fx.path("held");
    fs::create_dir_all(&held).unwrap();
    let moved: Vec<PathBuf> = fs::read_dir(s1.join(".ddev"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy().to_string();
            n.starts_with("docker-compose.")
                && Path::new(&n).extension().is_some_and(|e| e == "yaml")
        })
        .collect();
    for p in &moved {
        fs::rename(p, held.join(p.file_name().unwrap())).unwrap();
    }
    ap(&sh.fx, &s1, "primary-ddev");
    assert!(!idle(&s1).exists(), "no add-ons -> no idle override");
    assert!(
        has_line(&local_yaml(&s1), "omit_containers: [db]"),
        "no add-ons -> db still omitted"
    );
}

#[test]
fn mode_off_hands_everything_back() {
    let (mut sh, _) = shop_idle();
    sh.fx
        .set_env("FAKE_RUNNING", "ddev-shop-db ddev-shop-elasticsearch");
    ap(&sh.fx, &sh.s1, "primary-ddev");
    ap(&sh.fx, &sh.s1, "off");
    assert!(!idle(&sh.s1).exists(), "mode off removes the idle override");
    assert!(
        !read(&local_yaml(&sh.s1)).contains("omit_containers"),
        "mode off brings the db back"
    );
    for svc in ["phpmyadmin", "mydumper", "elasticsearch", "rabbitmq"] {
        fs::remove_file(sh.s1.join(format!(".ddev/docker-compose.{svc}.yaml"))).unwrap();
    }
    fs::remove_file(sh.shop.join(".ddev/docker-compose.phpmyadmin.yaml")).unwrap();
    ap(&sh.fx, &sh.s1, "off");
    let env = sh.s1.join(".env.local");
    assert!(
        line(&env, "OPENSEARCH_URL=").is_empty(),
        "mode off drops OPENSEARCH_URL from the env file: {}",
        read(&env)
    );
    assert!(
        !line(&env, "DATABASE_URL=").is_empty(),
        "other env keys survive the switch back"
    );
    assert!(
        !sh.s1
            .join(".ddev/config.worktree-optimizer.local.yaml")
            .exists(),
        "mode off removes the hook file"
    );
    assert!(
        !read(&local_yaml(&sh.s1)).contains("disable_settings_management"),
        "mode off hands settings management back to DDEV"
    );
}

fn redis_lines(env: &Path) -> String {
    lines(env, "REDIS_")
}

fn redis_registry(sh: &Shopware) -> PathBuf {
    sh.shop.join(".git/wto-worktree-redis")
}

fn rabbit_registry(sh: &Shopware) -> PathBuf {
    sh.shop.join(".git/wto-worktree-rabbitmq")
}

fn saved_lines(file: &Path, dir: &Path) -> usize {
    let key = format!("{}\t", s(dir));
    read(file).lines().filter(|l| l.starts_with(&key)).count()
}

fn redis_shop() -> (Shopware, PathBuf, Run) {
    let mut sh = shop_up();
    let s3 = sh.fx.worktree(&sh.shop, "wt/three");
    write(
        &sh.s1.join(".env.local"),
        &format!("DATABASE_URL=x\n{REDIS_ENV}"),
    );
    let yaml = sh.s1.join(".ddev/config.yaml");
    let text = read(&yaml).replace(
        "        - exec-host: echo own-hook\n",
        "        - exec-host: echo own-hook\n        - exec-host: \"ddev exec -s redis redis-cli CONFIG SET maxmemory-policy volatile-lfu\"\n",
    );
    write(
        &yaml,
        &format!(
            "{text}    post-import-db:\n        - exec-host: echo imported\n        - exec: redis-cli flushall\n          service: redis\n"
        ),
    );
    addon(&sh.s1, "redis", "");
    addon(&sh.s1, "rabbitmq", "");
    sh.fx
        .set_env("FAKE_RUNNING", "ddev-shop-db ddev-shop-redis");
    let s1 = sh.s1.clone();
    let run = loud(&mut sh.fx, &s1, "primary-ddev");
    (sh, s3, run)
}

#[test]
fn redis_uses_the_primarys_with_own_db_numbers() {
    let (sh, _, run) = redis_shop();
    let env = sh.s1.join(".env.local");
    assert_eq!(run.code, 0, "redis: apply succeeds: {}", run.all());
    assert_eq!(
        line(&env, "REDIS_CACHE_HOST="),
        "REDIS_CACHE_HOST=ddev-shop-redis",
        "redis: host -> the primary's container"
    );
    assert_eq!(
        line(&env, "REDIS_CACHE_DATABASE="),
        "REDIS_CACHE_DATABASE=2",
        "redis: cache db is the first free pair (0 and 1 are the primary's)"
    );
    assert_eq!(
        line(&env, "REDIS_HTTP_CACHE_DATABASE="),
        "REDIS_HTTP_CACHE_DATABASE=3",
        "redis: http cache db is the other half"
    );
    assert_eq!(
        line(&env, "REDIS_CACHE_PORT="),
        "REDIS_CACHE_PORT=\"6379\"",
        "redis: the port is left as it was"
    );
    assert!(
        after(&idle(&sh.s1), "  redis:", 1).contains("profiles: [wto-disabled]"),
        "redis: the worktree's own redis is switched off"
    );
    assert!(
        !read(&idle(&sh.s1)).contains("rabbitmq"),
        "redis: rabbitmq stays per worktree"
    );
    assert!(
        run.all()
            .contains("using the primary's ddev-shop-redis, db 2"),
        "redis: apply says what it did: {}",
        run.all()
    );
}

#[test]
fn redis_hooks_and_registry() {
    let (sh, _, _) = redis_shop();
    let lc = read(&local_yaml(&sh.s1));
    assert!(
        lc.contains("echo own-hook") && lc.contains("echo imported"),
        "redis: the repo's other hooks are carried over: {lc}"
    );
    let hooks: Vec<&str> = lc
        .lines()
        .skip_while(|l| !l.starts_with("hooks:"))
        .collect();
    assert!(
        !hooks.join("\n").to_lowercase().contains("redis"),
        "redis: hooks that use the switched-off redis are dropped: {lc}"
    );
    assert!(
        lc.lines().any(|l| l.starts_with("override_config: true")),
        "redis: override_config replaces the repo's hooks"
    );
    let before = read(&sh.s1.join(".env.local"));
    ap(&sh.fx, &sh.s1, "primary-ddev");
    assert_eq!(
        read(&sh.s1.join(".env.local")),
        before,
        "redis: a restart keeps the same pair and env"
    );
    assert_eq!(
        saved_lines(&redis_registry(&sh), &sh.s1),
        1,
        "redis: one saved line per worktree"
    );
    assert_eq!(
        saved_lines(&redis_registry(&sh), &sh.shop),
        0,
        "redis: the primary checkout has no pair"
    );
}

fn redis_env_file(dir: &Path) {
    write(
        &dir.join(".env.local"),
        &format!("DATABASE_URL=x\n{REDIS_ENV}"),
    );
}

#[test]
fn redis_next_pair_and_no_pair_left() {
    let (mut sh, s3, _) = redis_shop();
    redis_env_file(&s3);
    addon(&s3, "redis", "");
    ap(&sh.fx, &s3, "primary-ddev");
    assert_eq!(
        lines(&s3.join(".env.local"), "REDIS_CACHE_DATABASE=")
            + "|"
            + &lines(&s3.join(".env.local"), "REDIS_HTTP_CACHE_DATABASE="),
        "REDIS_CACHE_DATABASE=4|REDIS_HTTP_CACHE_DATABASE=5",
        "redis: the next worktree gets the next pair"
    );
    redis_env_file(&s3);
    ap(&sh.fx, &s3, "off");
    env_file(
        &s3,
        "WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\nWTO_REDIS_DATABASES=4\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\n",
    );
    let run = loud(&mut sh.fx, &s3, "default");
    assert_eq!(
        run.code,
        0,
        "redis: no free pair -> apply still succeeds: {}",
        run.all()
    );
    let all = run.all();
    let at = all.find("no free db number pair left on ddev-shop-redis");
    assert!(
        at.is_some_and(|i| {
            all.get(i..)
                .unwrap_or_default()
                .contains("keeping this worktree's own redis")
        }),
        "redis: the fallback is logged: {all}"
    );
    assert_eq!(
        redis_lines(&s3.join(".env.local")),
        REDIS_ENV.trim_end(),
        "redis: the fallback leaves the env values alone"
    );
    assert!(
        !read(&idle(&s3)).lines().any(|l| l.starts_with("  redis:")),
        "redis: the fallback keeps its own redis service"
    );
}

#[test]
fn redis_missing_stopped_or_unused() {
    let (mut sh, s3, _) = redis_shop();
    redis_env_file(&s3);
    addon(&s3, "redis", "");
    sh.fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    let run = loud(&mut sh.fx, &s3, "primary-ddev");
    assert!(
        run.all()
            .contains("container ddev-shop-redis does not exist"),
        "redis: a missing primary redis is logged: {}",
        run.all()
    );
    assert_eq!(
        redis_lines(&s3.join(".env.local")),
        REDIS_ENV.trim_end(),
        "redis: and the env stays"
    );
    sh.fx
        .set_env("FAKE_RUNNING", "ddev-shop-db ddev-shop-redis");
    write(&s3.join(".env.local"), "DATABASE_URL=x\n");
    ap(&sh.fx, &s3, "primary-ddev");
    assert!(
        !read(&s3.join(".env.local")).contains("REDIS"),
        "redis: a repo without the keys is unchanged"
    );
    sh.fx.set_env("FAKE_STOPPED", "ddev-shop-redis");
    sh.fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    write(&sh.fx.path("started.log"), "");
    redis_env_file(&s3);
    ap(&sh.fx, &s3, "primary-ddev");
    assert!(
        has_line(&sh.fx.path("started.log"), "ddev-shop-redis"),
        "redis: a stopped primary redis is started"
    );
}

#[test]
fn redis_mode_off_restores_and_frees() {
    let (sh, _, _) = redis_shop();
    let env = sh.s1.join(".env.local");
    ap(&sh.fx, &sh.s1, "off");
    assert_eq!(
        redis_lines(&env),
        REDIS_ENV.trim_end(),
        "redis: mode off restores the env values"
    );
    assert!(
        !read(&idle(&sh.s1))
            .lines()
            .any(|l| l.starts_with("  redis:")),
        "redis: mode off switches its own redis back on"
    );
    assert!(
        !read(&local_yaml(&sh.s1))
            .lines()
            .any(|l| l.starts_with("hooks")),
        "redis: mode off hands the repo's hooks back"
    );
    assert_eq!(
        saved_lines(&redis_registry(&sh), &sh.s1),
        0,
        "redis: mode off frees the pair"
    );
    ap(&sh.fx, &sh.s1, "primary-ddev");
    assert_eq!(
        line(&env, "REDIS_CACHE_DATABASE="),
        "REDIS_CACHE_DATABASE=2",
        "redis: a freed pair is handed out again"
    );
}

fn prune_redis_only(fx: &mut Fx, apply: bool) -> Vec<String> {
    for key in [
        "WTO_PRUNE_DOMAINS",
        "WTO_PRUNE_SEARCH",
        "WTO_PRUNE_THEMES",
        "WTO_PRUNE_VOLUMES",
        "WTO_PRUNE_PROJECTS",
        "WTO_PRUNE_SEEDS",
        "LAZY_TREE_PRUNE_IMAGE_DBS",
    ] {
        fx.set_env(key, "0");
    }
    let root = fx.root.clone();
    let args: &[&str] = if apply {
        &["prune", "--apply"]
    } else {
        &["prune"]
    };
    let run = fx.lt(&root, args);
    assert!(run.ok(), "prune runs: {}", run.all());
    run.out
        .lines()
        .filter_map(|l| l.strip_prefix("redis\t"))
        .map(|l| l.split('\t').next().unwrap_or_default().to_string())
        .collect()
}

#[test]
fn redis_gone_worktrees_are_stale() {
    let (mut sh, s3, _) = redis_shop();
    list_with(&sh.fx, &format!("shop:\n    approot: {}\n", s(&sh.shop)));
    let reg = redis_registry(&sh);
    let gone = s(&sh.fx.path("gone-worktree"));
    let gone_line = format!("{gone}\t8\t9\t-\t-\t-\t.env.local");
    write(&reg, &format!("{}{gone_line}\n", read(&reg)));
    assert_eq!(
        prune_redis_only(&mut sh.fx, false),
        [gone],
        "redis: a gone worktree is stale, live ones are not"
    );
    redis_env_file(&s3);
    addon(&s3, "redis", "");
    ap(&sh.fx, &s3, "primary-ddev");
    assert_eq!(
        line(&s3.join(".env.local"), "REDIS_CACHE_DATABASE=")
            + " "
            + &line(&s3.join(".env.local"), "REDIS_HTTP_CACHE_DATABASE="),
        "REDIS_CACHE_DATABASE=4 REDIS_HTTP_CACHE_DATABASE=5",
        "redis: its numbers are free"
    );
    let kept: Vec<String> = read(&reg)
        .lines()
        .filter(|l| *l != gone_line)
        .map(String::from)
        .collect();
    assert_eq!(
        saved_lines(&reg, &sh.s1),
        1,
        "setup: the live pair is saved"
    );
    prune_redis_only(&mut sh.fx, true);
    assert_eq!(
        read(&reg).lines().map(String::from).collect::<Vec<_>>(),
        kept,
        "redis: forgetting drops only that line"
    );
}

fn messenger(env: &Path) -> String {
    lines(env, "MESSENGER")
}

fn amqp_shop() -> (Shopware, PathBuf, Run) {
    let mut sh = shop_up();
    let s3 = sh.fx.worktree(&sh.shop, "wt/three");
    write(
        &s3.join(".env.local"),
        &format!("DATABASE_URL=x\n{AMQP_DSN}\n{FAILURE_DSN}\n"),
    );
    addon(&s3, "rabbitmq", "");
    sh.fx
        .set_env("FAKE_RUNNING", "ddev-shop-db ddev-shop-rabbitmq");
    write(&sh.fx.path("args.log"), "");
    let run = loud(&mut sh.fx, &s3, "primary-ddev");
    (sh, s3, run)
}

#[test]
fn rabbitmq_uses_the_primarys_with_own_vhost() {
    let (sh, s3, run) = amqp_shop();
    let env = s3.join(".env.local");
    assert_eq!(run.code, 0, "rabbitmq: apply succeeds: {}", run.all());
    let dsn = line(&env, "MESSENGER_TRANSPORT_DSN=");
    assert!(
        dsn.contains("@ddev-shop-rabbitmq:5672/wto_three?"),
        "amqp: vhost from the slug: {dsn}"
    );
    assert_eq!(
        dsn,
        "MESSENGER_TRANSPORT_DSN=amqp://rabbitmq:rabbitmq@ddev-shop-rabbitmq:5672/wto_three?connect_timeout=30",
        "rabbitmq: the amqp DSN points at the primary's container and own vhost"
    );
    assert_eq!(
        line(&env, "MESSENGER_TRANSPORT_FAILURE_DSN="),
        FAILURE_DSN,
        "rabbitmq: a non-amqp DSN is left alone"
    );
    let args = read(&sh.fx.path("args.log"));
    assert!(
        args.lines().any(|l| {
            l.split_once("exec ddev-shop-rabbitmq sh -c rabbitmqctl -q add_vhost 'wto_three'")
                .is_some_and(|(_, rest)| rest.contains("set_permissions -p 'wto_three' 'rabbitmq'"))
        }),
        "rabbitmq: the vhost is created with rights for the DSN's user: {args}"
    );
    assert!(
        after(&idle(&s3), "  rabbitmq:", 1).contains("wto-disabled"),
        "rabbitmq: the worktree's own rabbitmq is switched off"
    );
    assert!(
        run.all()
            .contains("rabbitmq: using the primary's ddev-shop-rabbitmq, vhost wto_three"),
        "rabbitmq: apply says what it did: {}",
        run.all()
    );
    let before = read(&env);
    ap(&sh.fx, &s3, "primary-ddev");
    assert_eq!(read(&env), before, "rabbitmq: a restart keeps the same env");
    assert_eq!(
        saved_lines(&rabbit_registry(&sh), &s3),
        1,
        "rabbitmq: one saved line per key"
    );
}

fn amqp_lines() -> String {
    format!("{AMQP_DSN}\n{FAILURE_DSN}")
}

#[test]
fn rabbitmq_mode_off_and_fallbacks() {
    let (mut sh, s3, _) = amqp_shop();
    let env = s3.join(".env.local");
    ap(&sh.fx, &s3, "off");
    assert_eq!(
        messenger(&env),
        amqp_lines(),
        "rabbitmq: mode off restores the DSN as written"
    );
    assert!(
        !read(&idle(&s3))
            .lines()
            .any(|l| l.starts_with("  rabbitmq:")),
        "rabbitmq: mode off switches its own back on"
    );
    assert_eq!(
        saved_lines(&rabbit_registry(&sh), &s3),
        0,
        "rabbitmq: mode off forgets the saved lines"
    );
    sh.fx.set_env("FAKE_RUNNING", "ddev-shop-db");
    let run = loud(&mut sh.fx, &s3, "primary-ddev");
    assert!(
        run.all()
            .contains("rabbitmq: the primary's container ddev-shop-rabbitmq does not exist"),
        "rabbitmq: a missing primary rabbitmq is logged: {}",
        run.all()
    );
    assert_eq!(messenger(&env), amqp_lines(), "rabbitmq: and the env stays");
    sh.fx
        .set_env("FAKE_RUNNING", "ddev-shop-db ddev-shop-rabbitmq");
    env_file(
        &s3,
        "WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\nWTO_SHARE_RABBITMQ=0\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\n",
    );
    ap(&sh.fx, &s3, "");
    assert_eq!(
        messenger(&env),
        amqp_lines(),
        "rabbitmq: WTO_SHARE_RABBITMQ=0 leaves the env alone"
    );
}

#[test]
fn rabbitmq_drops_a_removed_worktrees_vhost() {
    let (sh, s3, _) = amqp_shop();
    ap(&sh.fx, &s3, "off");
    let reg = rabbit_registry(&sh);
    let gone = s(&sh.fx.path("gone-worktree"));
    write(
        &reg,
        &format!(
            "{}{gone}\twto_gone\t.env.local\tMESSENGER_TRANSPORT_DSN\tx\n",
            read(&reg)
        ),
    );
    write(&sh.fx.path("args.log"), "");
    ap(&sh.fx, &s3, "primary-ddev");
    let args = read(&sh.fx.path("args.log"));
    assert!(
        args.contains("exec ddev-shop-rabbitmq rabbitmqctl -q delete_vhost wto_gone"),
        "rabbitmq: a removed worktree's vhost is dropped: {args}"
    );
    let stale: Vec<String> = read(&reg)
        .lines()
        .map(|l| l.split('\t').next().unwrap_or_default().to_string())
        .filter(|p| !p.is_empty() && !Path::new(p).is_dir())
        .collect();
    assert!(
        stale.is_empty(),
        "rabbitmq: and its lines forgotten: {stale:?}"
    );
}

fn mode_of(fx: &Fx, dir: &Path) -> String {
    status_row(fx, dir)["db_mode"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[test]
fn a_db_mode_is_saved_per_checkout() {
    let sh = shop_up();
    let s3 = sh.fx.worktree(&sh.shop, "wt/three");
    env_file(
        &s3,
        "WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\n",
    );
    let saved =
        PathBuf::from(sh.fx.git(&s3, &["rev-parse", "--absolute-git-dir"])).join("wto-db-mode");
    ap(&sh.fx, &s3, "off");
    assert_eq!(
        read(&saved).trim_end(),
        "off",
        "saved: in the worktree's own git dir"
    );
    assert_eq!(
        mode_of(&sh.fx, &s3),
        "off",
        "saved: it beats the repo's WTO_DB_MODE"
    );
    ap(&sh.fx, &s3, "");
    assert_eq!(
        mode_of(&sh.fx, &s3),
        "off",
        "saved: a plain run (the hook's ddev start) keeps it"
    );
    ap(&sh.fx, &s3, "default");
    assert_eq!(
        mode_of(&sh.fx, &s3),
        "primary-ddev",
        "saved: --db-mode default goes back to the repo's"
    );
    let run = ap(&sh.fx, &s3, "bogus");
    assert_eq!(
        run.code,
        1,
        "saved: an unknown mode is refused: {}",
        run.all()
    );
    assert!(!saved.exists(), "saved: and not saved");
}
