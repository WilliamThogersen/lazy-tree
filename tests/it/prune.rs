use crate::common::{Fx, Run, is_link, read, write};
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SHOP_ENV: &str =
    "WTO_ENABLED=1\nWTO_SHARE_DEPS=1\nWTO_DEPS=\"vendor:composer.lock\"\nWTO_DB_MODE=off\n";
const OLD_ORPHAN: &str = "shop/vendor-deadbeef0001";
const FRESH_ORPHAN: &str = "shop/vendor-deadbeef0002";
const GONEPROJ_ORPHAN: &str = "goneproj/vendor-deadbeef0003";
const T_DEAD: &str = "shop/vendor-bbbbbbbbbbbb.tmp.99999999";
const T_NESTED: &str = "vendor.tmp.99999998";
const SEARCH_OFF: [&str; 5] = [
    "WTO_PRUNE_VOLUMES",
    "WTO_PRUNE_PROJECTS",
    "WTO_PRUNE_DOMAINS",
    "WTO_PRUNE_REDIS",
    "WTO_PRUNE_SEEDS",
];

fn old(p: &Path) {
    set_mtime(p, UNIX_EPOCH + Duration::from_hours(438_288));
}

fn set_mtime(p: &Path, t: SystemTime) {
    fs::File::open(p).unwrap().set_modified(t).unwrap();
}

fn mkdir(p: &Path) {
    fs::create_dir_all(p).unwrap();
}

fn kept(name: &str, p: &Path) {
    assert!(
        p.exists(),
        "{name}: expected present, deleted: {}",
        p.display()
    );
}

fn gone(name: &str, p: &Path) {
    assert!(
        !p.exists(),
        "{name}: expected deleted, still present: {}",
        p.display()
    );
}

fn has(name: &str, out: &str, needle: &str) {
    assert!(
        out.contains(needle),
        "{name}: expected {needle:?} in:\n{out}"
    );
}

fn lacks(name: &str, out: &str, needle: &str) {
    assert!(
        !out.contains(needle),
        "{name}: unexpected {needle:?} in:\n{out}"
    );
}

fn lock_hash(file: &Path) -> String {
    let digest = Sha256::digest(fs::read(file).unwrap());
    let mut hex = String::new();
    for b in digest.iter().take(6) {
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn legacy_link(checkout: &Path, entry: &Path) {
    let vendor = checkout.join("vendor");
    if is_link(&vendor) {
        fs::remove_file(&vendor).unwrap();
    } else if vendor.exists() {
        fs::remove_dir_all(&vendor).unwrap();
    }
    symlink(entry.join("vendor"), &vendor).unwrap();
}

fn link_of(p: &Path) -> Option<PathBuf> {
    fs::read_link(p).ok()
}

fn piped<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> String {
    let mut out = String::new();
    for item in items {
        out.push_str(item.as_ref());
        out.push('|');
    }
    out
}

fn col1(file: &Path) -> String {
    read(file)
        .lines()
        .map(|l| l.split('\t').next().unwrap_or_default().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

fn append(file: &Path, text: &str) {
    let mut all = read(file);
    all.push_str(text);
    write(file, &all);
}

fn chmod(p: &Path, mode: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
}

fn age_secs(p: &Path) -> u64 {
    let m = fs::metadata(p).unwrap().modified().unwrap();
    SystemTime::now()
        .duration_since(m)
        .unwrap_or_default()
        .as_secs()
}

fn docker_fx() -> Fx {
    let mut fx = Fx::new();
    fx.fake_from("docker", "prune-docker.sh");
    for (key, file) in [
        ("FAKE_OBJS", "docker-objs"),
        ("FAKE_RM", "docker-rm"),
        ("FAKE_SEEDS", "docker-seeds"),
        ("FAKE_LABELS", "docker-labels"),
        ("FAKE_SIZES", "docker-sizes"),
    ] {
        let path = fx.path(file).display().to_string();
        fx.set_env(key, &path);
    }
    write(&fx.path("docker-objs"), "");
    fx
}

fn prune(fx: &Fx, args: &[&str]) -> Run {
    let mut all = vec!["prune"];
    all.extend_from_slice(args);
    fx.lt(&fx.root, &all)
}

fn prune_with(fx: &mut Fx, off: &[&str], args: &[&str]) -> Run {
    for key in off {
        fx.set_env(key, "0");
    }
    let run = prune(fx, args);
    for key in off {
        fx.unset_env(key);
    }
    run
}

fn share(fx: &Fx, checkout: &Path, project: &str) -> PathBuf {
    mkdir(&checkout.join("vendor/pkg"));
    write(&checkout.join("vendor/autoload.php"), "x\n");
    fx.apply(checkout);
    let hash = lock_hash(&checkout.join("composer.lock"));
    fx.path("store").join(format!("{project}/vendor-{hash}"))
}

struct Shop {
    fx: Fx,
    repo: PathBuf,
    wt: PathBuf,
    hub: PathBuf,
    store: PathBuf,
    e_primary: PathBuf,
    e_worktree: PathBuf,
    e_mount: PathBuf,
}

impl Shop {
    fn new() -> Self {
        let fx = docker_fx();
        let store = fx.path("store");
        let repo = fx.repo("shop", "name: shop\ntype: laravel\n");
        write(&repo.join(".ddev/worktree-optimizer.env"), SHOP_ENV);
        write(&repo.join("composer.lock"), "{\"a\":1}\n");
        fx.commit_all(&repo, "init");
        let e_primary = share(&fx, &repo, "shop");
        legacy_link(&repo, &e_primary);
        let wt = fx.worktree(&repo, ".claude/worktrees/feature");
        write(&wt.join("composer.lock"), "{\"a\":2}\n");
        let e_worktree = share(&fx, &wt, "shop");
        legacy_link(&wt, &e_worktree);
        let hub = fx.path("hub");
        let e_mount = store.join("hub/node_modules-aaaaaaaaaaaa");
        let s = Self {
            fx,
            repo,
            wt,
            hub,
            store,
            e_primary,
            e_worktree,
            e_mount,
        };
        s.mount_hub();
        s.write_list();
        s.orphans();
        for e in [&s.e_primary, &s.e_worktree, &s.e_mount] {
            old(e);
        }
        s
    }

    fn mount_hub(&self) {
        mkdir(&self.hub.join(".ddev"));
        mkdir(&self.hub.join("node_modules"));
        mkdir(&self.e_mount.join("node_modules/m"));
        write(
            &self.hub.join(".ddev/docker-compose.deps.yaml"),
            &format!(
                "services:\n  web:\n    volumes:\n      - \"{}:/var/www/html/node_modules\"\n",
                self.e_mount.join("node_modules").display()
            ),
        );
    }

    fn write_list(&self) {
        write(
            &self.list(),
            &format!(
                "shop:\n    approot: {}\nhub:\n    approot: {}\ndeleted-long-ago:\n    approot: {}\n",
                self.repo.display(),
                self.hub.display(),
                self.fx.path("does-not-exist").display()
            ),
        );
    }

    fn orphans(&self) {
        for (rel, age) in [
            (OLD_ORPHAN, true),
            (FRESH_ORPHAN, false),
            (GONEPROJ_ORPHAN, true),
        ] {
            mkdir(&self.e(rel).join("vendor/pkg"));
            if age {
                old(&self.e(rel));
            }
        }
        mkdir(&self.e(T_DEAD).join("x"));
        old(&self.e(T_DEAD));
        mkdir(&self.t_live().join("x"));
        mkdir(&self.e_primary.join(T_NESTED).join("x"));
        old(&self.e_primary.join(T_NESTED));
    }

    fn later() -> Self {
        let mut s = Self::new();
        let feature = s.wt.display().to_string();
        s.fx.git(&s.repo, &["worktree", "remove", "--force", &feature]);
        s.wt = s.fx.worktree(&s.repo, ".claude/worktrees/redis-live");
        s
    }

    fn e(&self, rel: &str) -> PathBuf {
        self.store.join(rel)
    }

    fn t_live(&self) -> PathBuf {
        self.e(&format!(
            "shop/vendor-cccccccccccc.tmp.{}",
            std::process::id()
        ))
    }

    fn list(&self) -> PathBuf {
        self.fx.path("project_list.yaml")
    }

    fn reg(&self, name: &str) -> PathBuf {
        self.repo.join(".git").join(name)
    }

    fn prune(&self, args: &[&str]) -> Run {
        prune(&self.fx, args)
    }

    fn removed(&self) -> String {
        read(&self.fx.path("docker-rm"))
    }

    fn clear_removed(&self) {
        write(&self.fx.path("docker-rm"), "");
    }
}

#[test]
fn precondition_and_dry_run() {
    let s = Shop::new();
    assert_eq!(
        link_of(&s.repo.join("vendor")),
        Some(s.e_primary.join("vendor")),
        "primary links its entry"
    );
    assert_eq!(
        link_of(&s.wt.join("vendor")),
        Some(s.e_worktree.join("vendor")),
        "worktree links its own entry"
    );
    let run = s.prune(&[]);
    assert_eq!(run.code, 0, "dry run exits 0: {}", run.all());
    let out = run.all();
    has(
        "dry run lists the old orphan",
        &out,
        &format!("prune\t{}\t", s.e(OLD_ORPHAN).display()),
    );
    lacks(
        "dry run does not list a referenced entry",
        &out,
        &format!("\t{}\t", s.e_primary.display()),
    );
    kept("dry run leaves the old orphan", &s.e(OLD_ORPHAN));
    kept("dry run leaves the dead tmp", &s.e(T_DEAD));
}

#[test]
fn refuses_without_the_ddev_project_list() {
    let s = Shop::new();
    fs::rename(s.list(), s.fx.path("list.bak")).unwrap();
    let run = s.prune(&["--apply"]);
    assert!(!run.ok(), "apply exits non-zero: {}", run.all());
    kept(
        "nothing deleted when checkouts are unknowable",
        &s.e(OLD_ORPHAN),
    );
}

fn check_apply(s: &Shop) {
    let run = s.prune(&["--apply"]);
    assert_eq!(run.code, 0, "apply exits 0: {}", run.all());
    gone("old orphan removed", &s.e(OLD_ORPHAN));
    gone(
        "orphan of a project no longer on disk removed",
        &s.e(GONEPROJ_ORPHAN),
    );
    gone("its now-empty project dir removed", &s.e("goneproj"));
    kept("fresh orphan kept by the age gate", &s.e(FRESH_ORPHAN));
    kept(
        "entry linked by a registered project kept",
        &s.e_primary.join("vendor/pkg"),
    );
    kept(
        "entry linked by an unregistered worktree of it kept",
        &s.e_worktree.join("vendor/pkg"),
    );
    kept(
        "entry referenced only by a compose mount kept",
        &s.e_mount.join("node_modules/m"),
    );
    gone("tmp from a dead process removed", &s.e(T_DEAD));
    gone(
        "tmp inside a referenced entry removed",
        &s.e_primary.join(T_NESTED),
    );
    kept("tmp from a live process kept", &s.t_live());
    assert!(
        s.repo.join("vendor/pkg").is_dir(),
        "primary still resolves its vendor"
    );
}

#[test]
fn apply() {
    let s = Shop::new();
    check_apply(&s);
}

#[test]
fn age_gate_is_tunable_and_a_removed_worktree_frees_its_entry() {
    let s = Shop::new();
    check_apply(&s);
    s.prune(&["--apply", "--min-age-hours", "0"]);
    gone(
        "fresh orphan removed at --min-age-hours 0",
        &s.e(FRESH_ORPHAN),
    );
    kept(
        "referenced entry still kept",
        &s.e_primary.join("vendor/pkg"),
    );
    let wt = s.wt.display().to_string();
    s.fx.git(&s.repo, &["worktree", "remove", "--force", &wt]);
    old(&s.e_worktree);
    s.prune(&["--apply"]);
    gone("entry of a removed worktree reclaimed", &s.e_worktree);
    kept("primary's entry untouched", &s.e_primary.join("vendor/pkg"));
}

#[test]
fn no_store_and_unknown_flag() {
    let mut s = Shop::new();
    let nowhere = s.fx.path("nowhere").display().to_string();
    s.fx.set_env("WTO_STORE_ROOT", &nowhere);
    let run = s.prune(&["--apply"]);
    assert_eq!(run.code, 0, "missing store exits 0: {}", run.all());
    let store = s.store.display().to_string();
    s.fx.set_env("WTO_STORE_ROOT", &store);
    let run = s.prune(&["--aply"]);
    assert!(!run.ok(), "typo'd flag exits non-zero: {}", run.all());
}

#[test]
fn links_spelled_differently_and_a_symlinked_store_root() {
    let mut s = Shop::new();
    let e_slash = s.e("shop/vendor-dddddddddddd");
    mkdir(&e_slash.join("vendor/pkg"));
    old(&e_slash);
    let slashed = format!("{}//shop/vendor-dddddddddddd/vendor", s.store.display());
    symlink(slashed, s.hub.join("vendor")).unwrap();
    let alias = s.fx.path("store-alias");
    symlink(&s.store, &alias).unwrap();
    let e_alias = s.e("shop/vendor-eeeeeeeeeeee");
    mkdir(&e_alias.join("vendor/pkg"));
    old(&e_alias);
    symlink(
        alias.join("shop/vendor-eeeeeeeeeeee/vendor"),
        s.hub.join("assets"),
    )
    .unwrap();
    s.prune(&["--apply"]);
    kept(
        "double-slash link keeps its entry",
        &e_slash.join("vendor/pkg"),
    );
    kept(
        "link through a store alias keeps its entry",
        &e_alias.join("vendor/pkg"),
    );
    let e_viaroot = s.e("shop/vendor-ffffffffffff");
    mkdir(&e_viaroot.join("vendor"));
    old(&e_viaroot);
    s.fx.set_env("WTO_STORE_ROOT", &format!("{}/", alias.display()));
    s.prune(&["--apply"]);
    gone("orphan found through a symlinked store root", &e_viaroot);
    kept(
        "referenced entries survive the aliased run",
        &s.e_primary.join("vendor/pkg"),
    );
    kept(
        "  including the double-slash one",
        &e_slash.join("vendor/pkg"),
    );
}

fn make_solo(s: &Shop) -> PathBuf {
    let solo = s.fx.path("solo");
    mkdir(&solo.join(".ddev"));
    s.fx.git(&solo, &["init", "-q"]);
    write(
        &solo.join(".ddev/config.yaml"),
        "name: solo\ntype: laravel\n",
    );
    write(&solo.join(".ddev/worktree-optimizer.env"), SHOP_ENV);
    write(&solo.join("composer.lock"), "{\"s\":1}\n");
    solo
}

fn check_back_reference(s: &Shop, solo: &Path) {
    let e_solo = share(&s.fx, solo, "solo");
    legacy_link(solo, &e_solo);
    let users = fs::read_dir(e_solo.join(".users")).map_or(0, Iterator::count);
    assert!(
        users > 0,
        "apply.sh recorded the checkout using the entry: {}/.users is empty",
        e_solo.display()
    );
    old(&e_solo);
    s.prune(&["--apply"]);
    kept("unlisted checkout's entry kept", &e_solo.join("vendor/pkg"));
    fs::remove_file(solo.join("vendor")).unwrap();
    fs::remove_file(solo.join(".ddev/docker-compose.deps.yaml")).unwrap();
    s.prune(&["--apply"]);
    gone("a stale back-reference does not keep the entry", &e_solo);
}

fn check_flat_entry(s: &Shop, solo: &Path) {
    let e_flat = s.e("solo/vendor-343434343434");
    mkdir(&e_flat.join("pkg"));
    old(&e_flat);
    let vendor = solo.join("vendor");
    if vendor.exists() {
        fs::remove_dir_all(&vendor).unwrap();
    }
    symlink(&e_flat, &vendor).unwrap();
    fs::remove_file(solo.join("composer.lock")).unwrap();
    s.fx.apply(solo);
    assert!(
        !e_flat.join(".users").exists(),
        "flat entry not written into"
    );
    assert!(
        vendor.is_dir() && !is_link(&vendor) && vendor.join("pkg").is_dir(),
        "flat-entry symlink converted to a real clone"
    );
    s.prune(&["--apply"]);
    gone("an aged flat entry nobody links is reclaimed", &e_flat);
    assert!(
        vendor.join("pkg").is_dir(),
        "the checkout's clone survives its entry"
    );
}

fn check_vanished_entry(s: &Shop, solo: &Path) {
    let target = s.e("solo/vendor-0f0f0f0f0f0f/vendor");
    s.fx.sh(
        &s.fx.root,
        &format!(
            "ln -sfn '{}' '{}'",
            target.display(),
            solo.join("vendor").display()
        ),
    );
    let run = s.fx.apply(solo);
    assert_eq!(run.code, 0, "apply.sh still succeeds: {}", run.all());
    lacks(
        "vanished entry not mounted",
        &read(&solo.join(".ddev/docker-compose.deps.yaml")),
        "vendor-0f0f0f0f0f0f",
    );
    gone("no empty entry recreated", &s.e("solo/vendor-0f0f0f0f0f0f"));
}

#[test]
fn unlisted_checkout_back_reference_flat_entry_and_vanished_entry() {
    let s = Shop::new();
    let solo = make_solo(&s);
    check_back_reference(&s, &solo);
    check_flat_entry(&s, &solo);
    check_vanished_entry(&s, &solo);
}

#[test]
fn every_apply_bumps_its_entry() {
    let s = Shop::new();
    old(&s.e_primary);
    s.fx.apply(&s.repo);
    assert!(
        age_secs(&s.e_primary) < 3600,
        "re-applied entry is fresh again: age {}s",
        age_secs(&s.e_primary)
    );
}

#[test]
fn a_git_failure_on_a_registered_repo_aborts() {
    let s = Shop::new();
    let e_canary = s.e("shop/vendor-121212121212");
    mkdir(&e_canary.join("vendor"));
    old(&e_canary);
    let broken = s.fx.path("broken");
    write(
        &broken.join(".git"),
        &format!("gitdir: {}/nowhere\n", s.fx.root.display()),
    );
    append(
        &s.list(),
        &format!("broken:\n    approot: {}\n", broken.display()),
    );
    let run = s.prune(&["--apply"]);
    assert!(
        !run.ok(),
        "apply exits non-zero on git failure: {}",
        run.all()
    );
    kept(
        "nothing deleted when a repo's worktrees are unknowable",
        &e_canary,
    );
}

#[test]
fn tmp_leftovers_need_our_naming_and_an_hour_of_age() {
    let s = Shop::new();
    let t_foreign = s.e("shop/important-data.tmp.99999999");
    mkdir(&t_foreign);
    old(&t_foreign);
    let t_young = s.e("shop/vendor-abababababab.tmp.99999997");
    mkdir(&t_young);
    s.prune(&["--apply"]);
    kept(
        "a *.tmp.* dir not named like ours is left alone",
        &t_foreign,
    );
    kept(
        "a dead-pid tmp younger than an hour is left alone",
        &t_young,
    );
}

#[test]
fn an_unreadable_checkout_aborts() {
    let s = Shop::new();
    let e_canary2 = s.e("shop/vendor-565656565656");
    mkdir(&e_canary2.join("vendor"));
    old(&e_canary2);
    chmod(&s.hub, 0o000);
    let run = s.prune(&["--apply"]);
    chmod(&s.hub, 0o755);
    assert!(
        !run.ok(),
        "apply exits non-zero on unreadable checkout: {}",
        run.all()
    );
    kept(
        "nothing deleted when a checkout cannot be scanned",
        &e_canary2,
    );
}

#[test]
fn an_untraversable_ddev_dir_aborts() {
    let s = Shop::new();
    let e_canary3 = s.e("shop/vendor-abcabcabcabc");
    mkdir(&e_canary3.join("vendor"));
    old(&e_canary3);
    chmod(&s.hub.join(".ddev"), 0o000);
    let run = s.prune(&["--apply"]);
    chmod(&s.hub.join(".ddev"), 0o755);
    assert!(
        !run.ok(),
        "apply exits non-zero on untraversable .ddev: {}",
        run.all()
    );
    kept(
        "nothing deleted when a compose file cannot be reached",
        &e_canary3,
    );
    kept(
        "  the mount-only entry in particular",
        &s.e_mount.join("node_modules/m"),
    );
}

fn locked_entry(s: &Shop, rel: &str, pid: &str) -> PathBuf {
    let entry = s.e(rel);
    let lock = PathBuf::from(format!("{}.lock", entry.display()));
    mkdir(&entry.join("vendor"));
    mkdir(&lock);
    old(&entry);
    write(&lock.join("pid"), &format!("{pid}\n"));
    entry
}

#[test]
fn the_per_entry_lock_shared_with_apply() {
    let s = Shop::new();
    let locks = s.fx.sh(&s.store, "find . -name '*.lock'");
    assert!(
        locks.out.is_empty(),
        "apply.sh releases its locks: {}",
        locks.out
    );
    let e_locked = locked_entry(
        &s,
        "shop/vendor-787878787878",
        &std::process::id().to_string(),
    );
    let e_stale = locked_entry(&s, "shop/vendor-909090909090", "99999996");
    let out = s.prune(&["--apply"]).all();
    kept(
        "an entry locked by a live apply.sh is skipped",
        &e_locked.join("vendor"),
    );
    has(
        "  and reported as locked",
        &out,
        &format!("keep\t{}\tlocked", e_locked.display()),
    );
    gone(
        "a lock whose holder died is broken and the entry pruned",
        &e_stale,
    );
    gone(
        "  its lock goes too",
        Path::new(&format!("{}.lock", e_stale.display())),
    );
    fs::remove_dir_all(format!("{}.lock", e_locked.display())).unwrap();
    s.prune(&["--apply"]);
    gone("the entry goes once the lock is released", &e_locked);
    let left = s.fx.sh(
        &s.store,
        "find . -name '*.tmp.*' -path '*vendor-787878787878*'",
    );
    assert!(
        left.out.is_empty(),
        "no rename leftover after a clean prune: {}",
        left.out
    );
}

#[test]
fn apply_never_touches_an_entry_it_could_not_lock() {
    let mut s = Shop::new();
    s.fx.apply(&s.repo);
    let lock = PathBuf::from(format!("{}.lock", s.e_primary.display()));
    mkdir(&lock);
    write(&lock.join("pid"), &format!("{}\n", std::process::id()));
    let before = link_of(&s.repo.join("vendor"));
    s.fx.set_env("WTO_LOCK_WAIT", "1");
    let run = s.fx.apply(&s.repo);
    s.fx.unset_env("WTO_LOCK_WAIT");
    fs::remove_dir_all(&lock).unwrap();
    assert!(
        !run.ok(),
        "apply.sh fails when the entry stays locked: {}",
        run.all()
    );
    assert_eq!(
        link_of(&s.repo.join("vendor")),
        before,
        "  and leaves the link as it was"
    );
}

#[test]
fn an_entry_touched_after_the_scan_survives_any_age_gate() {
    let s = Shop::new();
    let e_racy = s.e("shop/vendor-ededededeede");
    mkdir(&e_racy.join("vendor"));
    set_mtime(&e_racy, SystemTime::now() + Duration::from_secs(300));
    s.prune(&["--apply", "--min-age-hours", "0"]);
    kept(
        "a just-touched entry is not deleted at any age gate",
        &e_racy.join("vendor"),
    );
}

#[test]
fn a_cloned_checkout_does_not_pin_its_seed() {
    let s = Shop::new();
    let clone = s.fx.path("clone");
    mkdir(&clone.join(".ddev"));
    s.fx.git(&clone, &["init", "-q"]);
    write(
        &clone.join(".ddev/config.yaml"),
        "name: clone\ntype: laravel\n",
    );
    write(&clone.join(".ddev/worktree-optimizer.env"), SHOP_ENV);
    write(&clone.join("composer.lock"), "{\"c\":1}\n");
    append(
        &s.list(),
        &format!("clone:\n    approot: {}\n", clone.display()),
    );
    let e_clone = share(&s.fx, &clone, "clone");
    kept("apply.sh seeded the entry", &e_clone.join("vendor/pkg"));
    old(&e_clone);
    s.prune(&["--apply"]);
    gone(
        "an aged seed is reclaimed even while its checkout is registered",
        &e_clone,
    );
    assert!(
        clone.join("vendor/pkg").is_dir(),
        "the registered checkout keeps its own vendor"
    );
}

#[test]
fn redis_db_number_pairs_of_removed_worktrees() {
    let mut s = Shop::later();
    let reg = s.reg("wto-worktree-redis");
    let gone_wt = s.fx.path("gone");
    let wt = s.wt.display().to_string();
    write(
        &reg,
        &format!(
            "{wt}\t2\t3\t-\t-\t-\t.env.local\n{}\t4\t5\t\"redis\"\t\"0\"\t\"1\"\t.env.local\n",
            gone_wt.display()
        ),
    );
    let out = s.prune(&[]).all();
    has(
        "dry run reports the stale pair",
        &out,
        &format!(
            "redis\t{}\tdb 4 and 5 of ddev-shop-redis, worktree is gone",
            gone_wt.display()
        ),
    );
    lacks(
        "a live worktree's pair is never reported",
        &out,
        &format!("redis\t{wt}"),
    );
    assert_eq!(read(&reg).lines().count(), 2, "dry run frees nothing");
    let out = s.prune(&["--apply"]).all();
    has(
        "apply frees the stale pair",
        &out,
        &format!("redis\t{}\tfreed db 4 and 5", gone_wt.display()),
    );
    assert_eq!(col1(&reg), wt, "only the live worktree's pair is left");
    write(&reg, &format!("{wt}\t2\t3\t-\t-\t-\t.env.local\n"));
    prune_with(&mut s.fx, &["WTO_PRUNE_REDIS"], &["--apply"]);
    assert_eq!(
        read(&reg).lines().count(),
        1,
        "a run with nothing stale changes nothing"
    );
}

const GONE_PROJECT_OBJS: &str = "container ddev-shop-gone-web
container ddev-shop-gone-db
container ddev-shop-gone-two-web
volume shop-gone-mariadb
volume shop-gone_rabbitmq
volume ddev-shop-gone_redis
volume ddev-shop-gone-snapshots
volume shop-gone-two-mariadb
volume shop-crm-mariadb
volume shop-mariadb
image ddev/ddev-webserver:v1.25.4-shop-gone-built
image ddev/ddev-dbserver-mysql-8.0:v1.25.4-shop-gone-built
image ddev/ddev-webserver:v1.25.4-shop-gone-two-built
image ddev/ddev-webserver:v1.25.4-shop-built
";

const LOOK_ALIKES_LEFT: &str = "container ddev-shop-gone-two-web|image ddev/ddev-webserver:v1.25.4-shop-built|image ddev/ddev-webserver:v1.25.4-shop-gone-two-built|volume shop-crm-mariadb|volume shop-gone-two-mariadb|volume shop-mariadb|";

fn sorted_objs(s: &Shop) -> String {
    let mut lines: Vec<String> = read(&s.fx.path("docker-objs"))
        .lines()
        .map(String::from)
        .collect();
    lines.sort();
    piped(&lines)
}

fn check_project_dry_run(s: &Shop, pj: &Path, gone_wt: &str) {
    let out = s.prune(&[]).all();
    has(
        "dry run reports the gone worktree's docker data",
        &out,
        &format!("project\t{gone_wt}\t8 docker objects of shop-gone, worktree is gone"),
    );
    assert!(
        s.removed().is_empty(),
        "dry run removes nothing: {}",
        s.removed()
    );
    lacks(
        "a live worktree is never reported",
        &out,
        &format!("project\t{}", s.wt.display()),
    );
    let live = format!("shop-redis-live\t{}", s.wt.display());
    assert!(
        read(pj).lines().any(|l| l == live),
        "live worktrees get recorded by prune: {}",
        read(pj)
    );
}

#[test]
fn docker_data_of_removed_worktrees() {
    let mut s = Shop::later();
    let pj = s.reg("wto-worktree-projects");
    let gone_wt = s.fx.path("gone-wt").display().to_string();
    write(&pj, &format!("shop-gone\t{gone_wt}\n"));
    write(&s.fx.path("docker-objs"), GONE_PROJECT_OBJS);
    s.clear_removed();
    check_project_dry_run(&s, &pj, &gone_wt);
    let out = prune_with(&mut s.fx, &["WTO_PRUNE_VOLUMES"], &["--apply"]).all();
    has(
        "apply removes them",
        &out,
        &format!("project\t{gone_wt}\tremoved 8 docker objects of shop-gone"),
    );
    assert_eq!(
        sorted_objs(&s),
        LOOK_ALIKES_LEFT,
        "look-alike projects and the primary are left alone"
    );
    let first: Vec<String> = s
        .removed()
        .lines()
        .take(2)
        .map(|l| l.split(' ').next().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        first,
        vec!["container", "container"],
        "containers go before their volumes: {}",
        s.removed()
    );
    assert!(
        !read(&pj).lines().any(|l| l.starts_with("shop-gone\t")),
        "the record is forgotten: {}",
        read(&pj)
    );
    append(&pj, &format!("shop-gone\t{gone_wt}\n"));
    s.clear_removed();
    prune_with(&mut s.fx, &["WTO_PRUNE_PROJECTS"], &["--apply"]);
    assert!(
        read(&pj).lines().any(|l| l.starts_with("shop-gone\t")),
        "WTO_PRUNE_PROJECTS=0 turns it off"
    );
}

#[test]
fn rabbitmq_vhosts_of_removed_worktrees() {
    let mut s = Shop::later();
    let rq = s.reg("wto-worktree-rabbitmq");
    let gone_wt = s.fx.path("gone-wt").display().to_string();
    let wt = s.wt.display().to_string();
    write(
        &rq,
        &format!(
            "{gone_wt}\twto_gone\t.env.local\tMESSENGER_TRANSPORT_DSN\tx\n{wt}\twto_live\t.env.local\tMESSENGER_TRANSPORT_DSN\tx\n"
        ),
    );
    let out = s.prune(&["--apply"]).all();
    has(
        "a stopped broker keeps the line for a later run",
        &out,
        &format!("rabbitmq\t{gone_wt}\tvhost wto_gone kept, ddev-shop-rabbitmq is not running"),
    );
    s.fx.set_env("FAKE_RUNNING", "ddev-shop-rabbitmq");
    let out = s.prune(&[]).all();
    has(
        "dry run reports the gone worktree's vhost",
        &out,
        &format!("rabbitmq\t{gone_wt}\tvhost wto_gone of ddev-shop-rabbitmq, worktree is gone"),
    );
    let out = s.prune(&["--apply"]).all();
    has(
        "apply drops it",
        &out,
        &format!("rabbitmq\t{gone_wt}\tdropped vhost wto_gone"),
    );
    assert_eq!(col1(&rq), wt, "only the live worktree's vhost is left");
    let old_live = s.fx.path("old-redis-live").display().to_string();
    append(
        &rq,
        &format!("{old_live}\twto_redis_live\t.env.local\tMESSENGER_TRANSPORT_DSN\tx\n"),
    );
    s.clear_removed();
    s.prune(&["--apply"]);
    lacks(
        "a vhost a live worktree reuses is kept",
        &s.removed(),
        "delete_vhost",
    );
}

const INDICES: &str = "shop_product_1_v1\nshop_wt-gone_product_1_v1\nshop_wt-gone_search_order_1_v2\nshop_wt-gone-two_product_1_v1\nshop_wt-gonex_product_1_v1\nshop_wt-redis-live_product_1_v1\n";

const DELETED_INDICES: &str = "exec exec ddev-shop-elasticsearch curl -s -XDELETE http://localhost:9200/shop_wt-gone_product_1_v1|exec exec ddev-shop-elasticsearch curl -s -XDELETE http://localhost:9200/shop_wt-gone_search_order_1_v2";

fn search_shop() -> (Shop, PathBuf, String) {
    let mut s = Shop::later();
    let sr = s.reg("wto-worktree-search");
    let gone_wt = s.fx.path("gone-wt").display().to_string();
    write(
        &sr,
        &format!(
            "{gone_wt}\tshop_wt-gone\tddev-shop-elasticsearch\n{}\tshop_wt-redis-live\tddev-shop-elasticsearch\n",
            s.wt.display()
        ),
    );
    let indices = s.fx.path("indices");
    write(&indices, INDICES);
    s.fx.set_env("FAKE_INDICES", &indices.display().to_string());
    for key in SEARCH_OFF {
        s.fx.set_env(key, "0");
    }
    s.clear_removed();
    (s, sr, gone_wt)
}

fn xdeletes(s: &Shop) -> String {
    let mut lines: Vec<String> = s
        .removed()
        .lines()
        .filter(|l| l.contains("XDELETE"))
        .map(String::from)
        .collect();
    lines.sort();
    lines.join("|")
}

#[test]
fn search_indices_of_removed_worktrees_report_and_delete() {
    let (mut s, sr, gone_wt) = search_shop();
    let wt = s.wt.display().to_string();
    let out = s.prune(&["--apply"]).all();
    has(
        "search: a stopped search container keeps the record",
        &out,
        &format!(
            "keep\t{gone_wt}\tsearch indices shop_wt-gone_* kept, ddev-shop-elasticsearch is not running"
        ),
    );
    has(
        "search: and the record stays for a later run",
        &read(&sr),
        &gone_wt,
    );
    s.fx.set_env("FAKE_RUNNING", "ddev-shop-elasticsearch");
    let out = s.prune(&[]).all();
    has(
        "search: dry run reports the removed worktree's indices",
        &out,
        &format!(
            "search\t{gone_wt}\t2 indices shop_wt-gone_* in ddev-shop-elasticsearch, worktree is gone"
        ),
    );
    assert_eq!(xdeletes(&s), "", "search: dry run deletes nothing");
    lacks(
        "search: a live worktree is never reported",
        &out,
        &format!("search\t{wt}"),
    );
    let out = s.prune(&["--apply"]).all();
    has(
        "search: --apply deletes them",
        &out,
        &format!(
            "search\t{gone_wt}\tdeleted 2 indices shop_wt-gone_* from ddev-shop-elasticsearch"
        ),
    );
    assert_eq!(
        xdeletes(&s),
        DELETED_INDICES,
        "search: by name, only the recorded prefix's indices"
    );
    assert_eq!(
        col1(&sr),
        wt,
        "search: the record of the removed worktree is forgotten"
    );
}

#[test]
fn search_indices_guards() {
    let (mut s, sr, gone_wt) = search_shop();
    let wt = s.wt.display().to_string();
    write(
        &sr,
        &format!("{wt}\tshop_wt-redis-live\tddev-shop-elasticsearch\n"),
    );
    s.fx.set_env("FAKE_RUNNING", "ddev-shop-elasticsearch");
    let old_live = s.fx.path("old-redis-live").display().to_string();
    append(
        &sr,
        &format!("{old_live}\tshop_wt-redis-live\tddev-shop-elasticsearch\n"),
    );
    s.prune(&["--apply"]);
    assert_eq!(
        xdeletes(&s),
        "",
        "search: a prefix a live worktree reuses is kept"
    );
    assert_eq!(col1(&sr), wt, "search: and only the gone line is forgotten");
    append(&sr, &format!("{gone_wt}\tshop\tddev-shop-elasticsearch\n"));
    s.clear_removed();
    s.prune(&["--apply"]);
    assert_eq!(
        xdeletes(&s),
        "",
        "search: a prefix that is not <prefix>_wt-<slug> deletes nothing"
    );
    append(
        &sr,
        &format!("{gone_wt}\tshop_wt-gone\tddev-shop-elasticsearch\n"),
    );
    s.clear_removed();
    prune_with(&mut s.fx, &["WTO_PRUNE_SEARCH"], &["--apply"]);
    assert_eq!(xdeletes(&s), "", "search: WTO_PRUNE_SEARCH=0 turns it off");
}

fn project_lines(out: &str) -> Vec<String> {
    out.lines()
        .filter(|l| l.starts_with("project\t"))
        .map(String::from)
        .collect()
}

#[test]
fn project_prune_guards() {
    let s = Shop::later();
    let pj = s.reg("wto-worktree-projects");
    let other = s.fx.path("gone-other").display().to_string();
    write(&pj, &format!("shop-other\t{other}\n"));
    append(
        &s.list(),
        &format!(
            "shop-other:\n    approot: {}\n",
            s.fx.path("clone-b/wt").display()
        ),
    );
    let out = s.prune(&[]).all();
    assert_eq!(
        project_lines(&out),
        Vec::<String>::new(),
        "a name ddev has at another path (another clone) is never stale"
    );
    let elsewhere = s.fx.path("gone-elsewhere").display().to_string();
    write(&pj, &format!("shop-elsewhere\t{elsewhere}\n"));
    let out = s.prune(&[]).all();
    assert_eq!(
        project_lines(&out),
        vec![format!(
            "project\t{elsewhere}\t0 docker objects of shop-elsewhere, worktree is gone"
        )],
        "a name ddev does not list is stale"
    );
}

fn seed_shop() -> (Shop, PathBuf, String) {
    let mut s = Shop::later();
    let seedmeta = s.reg("wto-db-seed");
    write(&seedmeta, "built=1\n");
    let gone_repo = s.fx.path("gone-repo").display().to_string();
    write(
        &s.fx.path("docker-seeds"),
        &format!(
            "shop-wto-db-seed {}\ngone-wto-db-seed {gone_repo}\n",
            s.repo.display()
        ),
    );
    write(
        &s.fx.path("docker-objs"),
        "volume shop-wto-db-seed\nvolume gone-wto-db-seed\nvolume shop-mariadb\n",
    );
    s.clear_removed();
    s.fx.set_env("WTO_PRUNE_VOLUMES", "0");
    s.fx.set_env("WTO_PRUNE_PROJECTS", "0");
    (s, seedmeta, gone_repo)
}

fn check_seed_dry_run_and_gone_repo(s: &Shop, gone_repo: &str) {
    let repo = s.repo.display().to_string();
    let out = s.prune(&[]).all();
    has(
        "seed: dry run reports a seed the repo no longer uses",
        &out,
        &format!("seed\tshop-wto-db-seed\t{repo} no longer sets WTO_DB_CLONE_SCHEMA_ONLY"),
    );
    has(
        "seed: dry run reports a seed whose repo is gone",
        &out,
        &format!("seed\tgone-wto-db-seed\tits repo {gone_repo} is gone"),
    );
    assert!(
        s.removed().is_empty(),
        "seed: dry run removes nothing: {}",
        s.removed()
    );
    let cfg = s.repo.join(".ddev/worktree-optimizer.env");
    append(
        &cfg,
        "WTO_DB_MODE=clone\nWTO_DB_CLONE_SCHEMA_ONLY=\"report_*\"\n",
    );
    let out = s.prune(&["--apply"]).all();
    lacks(
        "seed: a repo that sets the list keeps its seed",
        &out,
        "seed\tshop-wto-db-seed",
    );
    has(
        "seed: --apply removes the gone repo's seed",
        &out,
        &format!("seed\tgone-wto-db-seed\tremoved, its repo {gone_repo} is gone"),
    );
    assert_eq!(
        s.removed().trim_end(),
        "volume gone-wto-db-seed",
        "seed: only that volume was removed"
    );
    write(&cfg, SHOP_ENV);
    s.clear_removed();
}

#[test]
fn db_seeds_of_repos_that_no_longer_use_them() {
    let (mut s, seedmeta, gone_repo) = seed_shop();
    check_seed_dry_run_and_gone_repo(&s, &gone_repo);
    let lock = PathBuf::from(format!("{}.lock", seedmeta.display()));
    mkdir(&lock);
    write(&lock.join("pid"), &format!("{}\n", std::process::id()));
    let out = s.prune(&["--apply"]).all();
    has(
        "seed: a seed being built or copied is kept",
        &out,
        "keep\tshop-wto-db-seed\tlocked",
    );
    fs::remove_dir_all(&lock).unwrap();
    prune_with(&mut s.fx, &["WTO_PRUNE_SEEDS"], &["--apply"]);
    assert!(
        s.removed().is_empty(),
        "seed: WTO_PRUNE_SEEDS=0 turns it off: {}",
        s.removed()
    );
    let out = s.prune(&["--apply"]).all();
    has(
        "seed: --apply removes a seed the repo no longer uses",
        &out,
        &format!(
            "seed\tshop-wto-db-seed\tremoved, {} no longer sets WTO_DB_CLONE_SCHEMA_ONLY",
            s.repo.display()
        ),
    );
    assert!(!seedmeta.is_file(), "seed: and its record");
    lacks(
        "seed: other volumes are not touched by the seed pass",
        &s.removed(),
        "shop-mariadb",
    );
}

const ORPHAN_VOLUMES: [&str; 7] = [
    "unlisted_project_mutagen",
    "unlisted_rabbitmq",
    "ddev-unlisted_elasticsearch",
    "ddev-unlisted_opensearch",
    "ddev-unlisted-snapshots",
    "unlisted-mysql",
    "listed-gone-mariadb",
];

const KEPT_VOLUMES: [&str; 15] = [
    "sibling-mariadb",
    "pinned-mariadb",
    "ddev-pinned-snapshots",
    "shop-mariadb",
    "shop_project_mutagen",
    "ddev-shop_redis",
    "listed-live-mariadb",
    "ddev-listed-live-snapshots",
    "in-use-mariadb",
    "relabelled-mariadb",
    "ddev-global-cache",
    "ddev-ssh-agent_socket_dir",
    "w-pim_postgres-data",
    "other_rabbitmqx",
    "other_rabbitmq",
];

const VOLUME_IMAGES: &str = "image ddev/ddev-webserver:v1.25.4-unlisted-built
image ddev/ddev-dbserver-mysql-8.0:v1.25.4-unlisted-built
image ddev/ddev-webserver:v1.25.4-listed-live-built
image ddev/ddev-webserver:v1.25.4-used-built
image ddev/ddev-webserver:v1.25.4-listed-gone-built
image postgres:16
";

const VOLUME_SIZES: &str = "unlisted_project_mutagen 2GB
unlisted_rabbitmq 100MB
ddev-unlisted_elasticsearch 512MB
ddev-unlisted_opensearch 0B
ddev-unlisted-snapshots 3GB
unlisted-mysql 1GB
listed-gone-mariadb 4GB
";

fn anon() -> String {
    "a".repeat(64)
}

fn anon_named() -> String {
    "b".repeat(64)
}

fn volume_shop() -> Shop {
    let mut s = Shop::later();
    let root = s.fx.root.clone();
    mkdir(&root.join("listed-live"));
    write(
        &root.join("sibling-dir/.ddev/config.yaml"),
        "name: sibling\ntype: laravel\n",
    );
    write(
        &s.list(),
        &format!(
            "shop:\n    approot: {}\nlisted-live:\n    approot: {}\nlisted-gone:\n    approot: {}\n",
            s.repo.display(),
            root.join("listed-live").display(),
            root.join("listed-gone").display()
        ),
    );
    let mut objs = String::new();
    for v in ORPHAN_VOLUMES.iter().chain(KEPT_VOLUMES.iter()) {
        let _ = writeln!(objs, "volume {v}");
    }
    let _ = write!(
        objs,
        "volume {}\nvolume {}\n{VOLUME_IMAGES}",
        anon(),
        anon_named()
    );
    write(&root.join("docker-objs"), &objs);
    write(
        &root.join("docker-labels"),
        &format!(
            "relabelled-mariadb - ddev-listed-live -\nother_rabbitmq - other -\n{} - - anon\n",
            anon()
        ),
    );
    write(
        &root.join("docker-sizes"),
        &format!("{VOLUME_SIZES}{} 1GB\nshop-mariadb 99GB\n", anon()),
    );
    s.fx.set_env("FAKE_INUSE", "in-use-mariadb");
    s.fx.set_env("WTO_PRUNE_KEEP_PROJECTS", "pinned");
    s.clear_removed();
    s
}

fn kept_volumes() -> Vec<String> {
    let mut all: Vec<String> = KEPT_VOLUMES.iter().map(|v| (*v).to_string()).collect();
    all.push(anon_named());
    all
}

fn check_volume_dry_run(s: &Shop) {
    let out = s.prune(&[]).all();
    let mut orphans: Vec<String> = ORPHAN_VOLUMES.iter().map(|v| (*v).to_string()).collect();
    orphans.push(anon());
    for v in &orphans {
        has(
            &format!("dry run lists {v}"),
            &out,
            &format!("volume\t{v}\t"),
        );
    }
    has(
        "a volume line has its size and project",
        &out,
        "volume\tunlisted_project_mutagen\t2.0G, project unlisted is not in ddev list",
    );
    has(
        "dry run totals the sizes",
        &out,
        "volume\ttotal\t8 orphaned, 11.6G reclaimable",
    );
    for v in kept_volumes() {
        lacks(
            &format!("{v} is never reported"),
            &out,
            &format!("volume\t{v}\t"),
        );
    }
    lacks("images need --images", &out, "image\t");
    assert!(
        s.removed().is_empty(),
        "dry run removes nothing: {}",
        s.removed()
    );
}

fn check_image_dry_run(s: &mut Shop) {
    let out = s.prune(&["--images"]).all();
    has(
        "--images lists a gone project's image",
        &out,
        "image\tddev/ddev-webserver:v1.25.4-unlisted-built\t100M, built for unlisted which is gone",
    );
    assert!(
        !out.contains("image\tddev/ddev-webserver:v1.25.4-listed-live-built")
            && !out.contains("postgres:16"),
        "live and foreign images are never listed:\n{out}"
    );
    s.fx.set_env("FAKE_IMG_USED", "ddev/ddev-webserver:v1.25.4-used-built");
    let out = s.prune(&["--images"]).all();
    lacks(
        "an image a container uses is kept",
        &out,
        "v1.25.4-used-built",
    );
    s.fx.unset_env("FAKE_IMG_USED");
}

fn left_volumes(s: &Shop) -> String {
    let mut left: Vec<String> = read(&s.fx.path("docker-objs"))
        .lines()
        .filter_map(|l| l.strip_prefix("volume ").map(String::from))
        .collect();
    left.sort();
    piped(&left)
}

fn check_volume_apply(s: &Shop) {
    let out = s.prune(&["--apply"]).all();
    has(
        "apply reports the space reclaimed",
        &out,
        "volume\ttotal\tremoved 8, reclaimed 11.6G",
    );
    let mut want = kept_volumes();
    want.sort();
    let want = piped(&want);
    assert_eq!(left_volumes(s), want, "apply removes only the orphans");
    assert!(
        read(&s.fx.path("docker-objs"))
            .lines()
            .any(|l| l.starts_with("image ")),
        "apply without --images keeps images"
    );
    let out = s.prune(&["--apply", "--images"]).all();
    has(
        "--apply --images removes the image",
        &out,
        "image\tddev/ddev-dbserver-mysql-8.0:v1.25.4-unlisted-built",
    );
    let images = piped(
        sorted_objs(s)
            .split('|')
            .filter(|l| l.starts_with("image ")),
    );
    assert_eq!(
        images, "image ddev/ddev-webserver:v1.25.4-listed-live-built|image postgres:16|",
        "only live images and foreign images are left"
    );
}

#[test]
fn orphaned_docker_volumes() {
    let mut s = volume_shop();
    check_volume_dry_run(&s);
    check_image_dry_run(&mut s);
    check_volume_apply(&s);
    let out = prune_with(&mut s.fx, &["WTO_PRUNE_VOLUMES"], &[]).all();
    lacks("WTO_PRUNE_VOLUMES=0 turns it off", &out, "volume\t");
    write(&s.list(), "");
    write(&s.fx.path("docker-objs"), "volume unlisted-mariadb\n");
    s.clear_removed();
    s.prune(&["--apply"]);
    assert!(
        s.removed().is_empty(),
        "an empty project list removes nothing: {}",
        s.removed()
    );
}

const THEME_ID: &str = "0123456789abcdef0123456789abcdef";
const CHANNEL_ID: &str = "fedcba9876543210fedcba9876543210";
const STALE_HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const YOUNG_HASH: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

struct Themes {
    fx: Fx,
    sw: PathBuf,
    swt: PathBuf,
    live: String,
}

fn theme_checkout(c: &Path, live: &str) {
    let theme = c.join("public/theme");
    for h in [live, STALE_HASH, YOUNG_HASH] {
        mkdir(&theme.join(h));
    }
    write(&theme.join(".gitkeep"), "");
    write(&theme.join(STALE_HASH).join("a.css"), "x\n");
    write(&theme.join(live).join("a.css"), "y\n");
    old(&theme.join(STALE_HASH));
    old(&theme.join(live));
}

fn themes() -> Themes {
    let mut fx = docker_fx();
    let sw = fx.repo("sw", "name: sw\ntype: shopware6\n");
    write(
        &sw.join(".ddev/worktree-optimizer.env"),
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=primary-ddev\n",
    );
    fx.commit_all(&sw, "init");
    let swt = fx.path("sw-wt");
    fx.git(
        &sw,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &swt.display().to_string(),
        ],
    );
    fx.set_env(
        "WTO_THEME_ROWS_CMD",
        &format!("printf '%s\\t%s\\t%s\\n' {THEME_ID} {CHANNEL_ID} seed1"),
    );
    let seeded = format!("{THEME_ID}{CHANNEL_ID}seed1");
    let live = format!("{:032x}", xxhash_rust::xxh3::xxh3_128(seeded.as_bytes()));
    for c in [&sw, &swt] {
        theme_checkout(c, &live);
    }
    write(
        &fx.path("project_list.yaml"),
        &format!("sw:\n    approot: {}\n", sw.display()),
    );
    for key in [
        "WTO_PRUNE_VOLUMES",
        "WTO_PRUNE_PROJECTS",
        "WTO_PRUNE_DOMAINS",
        "WTO_PRUNE_REDIS",
    ] {
        fx.set_env(key, "0");
    }
    Themes { fx, sw, swt, live }
}

#[test]
fn stale_compiled_theme_folders_are_listed_and_removed() {
    let t = themes();
    let theme = t.sw.join("public/theme");
    let wtheme = t.swt.join("public/theme");
    let out = prune(&t.fx, &[]).all();
    has(
        "dry run lists the stale folder in the primary",
        &out,
        &format!("theme\t{}", theme.join(STALE_HASH).display()),
    );
    has(
        "  and in a worktree",
        &out,
        &format!("theme\t{}", wtheme.join(STALE_HASH).display()),
    );
    lacks(
        "live folder is never listed",
        &out,
        &format!("theme\t{}", theme.join(&t.live).display()),
    );
    has(
        "a folder under the minimum age is kept",
        &out,
        &format!("keep\t{}", theme.join(YOUNG_HASH).display()),
    );
    kept("dry run removes nothing", &theme.join(STALE_HASH));
    prune(&t.fx, &["--apply"]);
    gone(
        "--apply removes the stale folder in the primary",
        &theme.join(STALE_HASH),
    );
    gone("  and in the worktree", &wtheme.join(STALE_HASH));
    kept(
        "--apply keeps the live folder",
        &theme.join(&t.live).join("a.css"),
    );
    kept("--apply keeps the young folder", &theme.join(YOUNG_HASH));
    kept("--apply keeps .gitkeep", &theme.join(".gitkeep"));
}

#[test]
fn stale_compiled_theme_folders_need_a_known_live_set() {
    let mut t = themes();
    let theme = t.sw.join("public/theme");
    prune(&t.fx, &["--apply"]);
    mkdir(&theme.join(STALE_HASH));
    old(&theme.join(STALE_HASH));
    t.fx.set_env("WTO_THEME_ROWS_CMD", "false");
    let out = prune(&t.fx, &["--apply"]).all();
    kept(
        "an unknown live set removes nothing",
        &theme.join(STALE_HASH),
    );
    assert!(
        out.contains(&format!("keep\t{}/\t", theme.display())) || out.contains("live set unknown"),
        "  and says why:\n{out}"
    );
    t.fx.set_env("WTO_THEME_ROWS_CMD", "printf ''");
    prune(&t.fx, &["--apply"]);
    kept(
        "a db without theme rows removes nothing",
        &theme.join(STALE_HASH),
    );
}
