use crate::common::{Fx, is_link, read, write};
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

const MUTAGEN: &str = "sync:\n  defaults:\n    mode: \"two-way-resolved\"\n    ignore:\n      paths:\n        - \"/.git\"\n        - \"/.idea\"\n";
const DEPS_ENV: &str = "WTO_ENABLED=1\nWTO_SHARE_DEPS=1\nWTO_DEPS=\"vendor:composer.lock node_modules:package-lock.json\"\nWTO_SHARED_DB=0\n";
const PLAIN_ENV: &str = "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\n";
const MYSQL_URL: &str = "DATABASE_URL=mysql://db:db@db:3306/db";

struct App {
    repo: PathBuf,
    wa: PathBuf,
    wb: PathBuf,
}

fn fixture() -> Fx {
    let fx = Fx::new();
    fx.fake("docker", "#!/bin/sh\nexit 1\n");
    fx
}

fn myapp(fx: &Fx) -> App {
    let repo = fx.repo("myapp", "name: myapp\ntype: laravel\n");
    write(&repo.join(".ddev/mutagen/mutagen.yml"), MUTAGEN);
    write(&repo.join("composer.lock"), "{\"a\":1}\n");
    write(&repo.join("package-lock.json"), "{\"b\":1}\n");
    fx.commit_all(&repo, "lockfiles");
    let wa = fx.worktree(&repo, "wt/a/feature");
    let wb = fx.worktree(&repo, "wt/b/feature");
    App { repo, wa, wb }
}

fn opt_in(repo: &Path, env: &str) {
    write(&repo.join(".ddev/worktree-optimizer.env"), env);
}

fn link(target: &str, at: &Path) {
    std::os::unix::fs::symlink(target, at).unwrap();
}

fn seed_primary(repo: &Path) {
    for p in ["pkg1", "pkg2", "pkg3", "pkg4", "pkg5", "bin"] {
        fs::create_dir_all(repo.join("vendor").join(p)).unwrap();
    }
    write(&repo.join("vendor/autoload.php"), "x\n");
    link("../pkg1/tool", &repo.join("vendor/bin/tool"));
    write(&repo.join("vendor/pkg1/tool"), "tool\n");
    for m in ["m1", "m2", "m3", "m4", "m5"] {
        fs::create_dir_all(repo.join("node_modules").join(m)).unwrap();
    }
    write(&repo.join("node_modules/.package-lock.json"), "{}\n");
}

fn applied(fx: &Fx, dir: &Path) {
    let run = fx.apply(dir);
    assert!(run.ok(), "apply {}: {}", dir.display(), run.all());
}

fn shared(fx: &Fx) -> App {
    let app = myapp(fx);
    opt_in(&app.repo, DEPS_ENV);
    seed_primary(&app.repo);
    for dir in [&app.repo, &app.wa, &app.wb] {
        applied(fx, dir);
    }
    app
}

fn lock_hash(file: &Path) -> String {
    let digest = Sha256::digest(fs::read(file).unwrap());
    let mut hex = String::new();
    for b in digest.iter().take(6) {
        write!(hex, "{b:02x}").unwrap();
    }
    hex
}

fn store_entry(fx: &Fx, dep: &str, lock: &Path) -> PathBuf {
    fx.path("store/myapp")
        .join(format!("{dep}-{}", lock_hash(lock)))
        .join(dep)
}

fn real_dir(p: &Path) -> bool {
    p.is_dir() && !is_link(p)
}

fn present(p: &Path) -> bool {
    p.exists() || is_link(p)
}

fn slug_of(wt: &Path) -> String {
    let gitdir = read(&wt.join(".git"));
    let base = Path::new(gitdir.trim().trim_start_matches("gitdir: "))
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_lowercase();
    let dashed: String = base
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    dashed.trim_matches('-').to_string()
}

fn project_of(fx: &Fx, repo: &Path, dir: &Path) -> String {
    let run = fx.lt(repo, &["status", "--json"]);
    assert!(run.ok(), "status --json: {}", run.all());
    let rows: serde_json::Value = serde_json::from_str(&run.out).unwrap();
    let want = dir.display().to_string();
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"].as_str() == Some(want.as_str()))
        .and_then(|r| r["project"].as_str())
        .unwrap()
        .to_string()
}

fn count_quoted(file: &Path, entry: &str) -> usize {
    let quoted = format!("\"{entry}\"");
    read(file).lines().filter(|l| l.contains(&quoted)).count()
}

fn mutagen_yml(dir: &Path) -> PathBuf {
    dir.join(".ddev/mutagen/mutagen.yml")
}

#[test]
fn worktree_detection() {
    let fx = fixture();
    let app = myapp(&fx);
    assert_eq!(
        project_of(&fx, &app.repo, &app.repo),
        "myapp",
        "primary is not a linked worktree"
    );
    assert_eq!(
        project_of(&fx, &app.repo, &app.wa),
        format!("myapp-{}", slug_of(&app.wa)),
        "worktree a is linked"
    );
}

#[test]
fn colliding_leaf_names_get_distinct_slugs() {
    let fx = fixture();
    let app = myapp(&fx);
    let sa = project_of(&fx, &app.repo, &app.wa);
    let sb = project_of(&fx, &app.repo, &app.wb);
    assert_ne!(sa, sb, "slugs differ ({sa} vs {sb})");
}

fn hook_project(fx: &Fx, cwd: &Path, command: &str) -> String {
    let payload = serde_json::json!({"cwd": cwd, "tool_input": {"command": command}}).to_string();
    let run = fx.lt_stdin(cwd, &["hook"], &payload);
    assert_eq!(run.code, 0, "hook for {command:?}: {}", run.all());
    run.err
        .lines()
        .find_map(|l| l.strip_prefix("lazy-tree: applied: project="))
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_default()
        .to_string()
}

#[test]
fn target_directory_resolution_the_cwd_bug() {
    let mut fx = fixture();
    let app = myapp(&fx);
    opt_in(&app.repo, PLAIN_ENV);
    fx.set_env("WTO_QUIET", "0");
    let (wa, wb, repo) = (app.wa.display(), app.wb.display(), app.repo.as_path());
    let name_a = format!("myapp-{}", slug_of(&app.wa));
    let name_b = format!("myapp-{}", slug_of(&app.wb));
    let cases: [(&Path, String, &str, &str); 6] = [
        (
            &app.wa,
            "ddev start".into(),
            &name_a,
            "plain ddev start uses cwd",
        ),
        (
            repo,
            format!("cd {wa} && ddev start"),
            &name_a,
            "leading cd is followed",
        ),
        (
            repo,
            "cd wt/a/feature && ddev start".into(),
            &name_a,
            "relative cd is followed",
        ),
        (
            repo,
            format!("cd \"{wa}\" && ddev start"),
            &name_a,
            "quoted cd is followed",
        ),
        (
            repo,
            format!("cd {wa} && ddev -d {wb} start"),
            &name_b,
            "ddev -d beats cd",
        ),
        (
            repo,
            "ddev restart".into(),
            "myapp",
            "no cd falls back to cwd",
        ),
    ];
    for (cwd, command, want, check) in cases {
        assert_eq!(hook_project(&fx, cwd, &command), want, "{check}");
    }
    let then_real =
        format!("cat > /tmp/wto-test-notes.md <<'EOF'\nddev start\nEOF\ncd {wa} && ddev start");
    assert_eq!(
        hook_project(&fx, repo, &then_real),
        name_a,
        "a real command after an inert heredoc resolves the right dir"
    );
}

#[test]
fn name_isolation_without_opt_in() {
    let fx = fixture();
    let app = myapp(&fx);
    applied(&fx, &app.wa);
    let local = read(&app.wa.join(".ddev/config.local.yaml"));
    let name = local.lines().find_map(|l| l.strip_prefix("name: "));
    assert_eq!(
        name,
        Some(format!("myapp-{}", slug_of(&app.wa)).as_str()),
        "worktree a got a unique name"
    );
    let fqdns: Vec<&str> = local
        .lines()
        .filter(|l| l.starts_with("additional_fqdns"))
        .collect();
    assert_eq!(fqdns, ["additional_fqdns: []"], "additional_fqdns cleared");
    applied(&fx, &app.repo);
    assert!(
        !app.repo.join(".ddev/config.local.yaml").exists(),
        "primary untouched without opt-in"
    );
}

#[test]
fn checkouts_another_tool_manages_are_left_alone() {
    let mut fx = fixture();
    fx.set_env(
        "LAZY_TREE_FOREIGN_MARKERS",
        ".ddev/config.other.yaml:.ddev/config.other-worktree.local.yaml",
    );
    let app = myapp(&fx);
    let wx = fx.worktree(&app.repo, "wt/other");
    write(
        &wx.join(".ddev/config.other-worktree.local.yaml"),
        "override_config: true\nname: myapp-other\n",
    );
    write(
        &wx.join(".ddev/worktree-optimizer.env"),
        "WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\n",
    );
    write(&wx.join(".env.local"), &format!("{MYSQL_URL}\n"));
    fx.set_env("WTO_QUIET", "0");
    let run = fx.apply(&wx);
    assert_eq!(
        run.code, 0,
        "foreign worktree: apply.sh succeeds, so the ddev command runs"
    );
    assert!(
        !wx.join(".ddev/config.local.yaml").exists(),
        "foreign worktree: no config.local.yaml"
    );
    assert_eq!(
        read(&wx.join(".env.local")).trim_end(),
        MYSQL_URL,
        "foreign worktree: .env.local untouched"
    );
    assert!(
        run.all().contains("another tool"),
        "foreign worktree: says why"
    );
    write(
        &wx.join(".ddev/worktree-optimizer.env"),
        "WTO_ENABLED=1\nWTO_DB_MODE=clone\n",
    );
    let hub = fx.lt(
        &app.repo,
        &["db", "-C", &wx.display().to_string(), "reclone"],
    );
    assert_ne!(
        hub.code,
        0,
        "foreign worktree: hub-db refuses: {}",
        hub.all()
    );
    assert!(
        !hub.all().contains("fresh clone"),
        "foreign worktree: no fresh-clone claim: {}",
        hub.all()
    );
    assert!(
        hub.all().contains("another tool"),
        "foreign worktree: hub-db says why"
    );
}

#[test]
fn per_checkout_clones_of_the_dependency_store() {
    let fx = fixture();
    let app = shared(&fx);
    let store = store_entry(&fx, "vendor", &app.repo.join("composer.lock"));
    assert!(
        store.is_dir(),
        "store seeded from the primary (nested — real path holds a literal 'vendor')"
    );
    assert!(
        real_dir(&app.repo.join("vendor")),
        "primary vendor stays a real directory"
    );
    assert!(
        store.join("autoload.php").is_file(),
        "store holds the primary's content"
    );
    assert!(
        real_dir(&app.wa.join("vendor")),
        "worktree a got its own real vendor"
    );
    assert_eq!(
        read(&app.wa.join("vendor/autoload.php")),
        "x\n",
        "worktree a's clone has the content"
    );
    assert_eq!(
        read(&app.wa.join("vendor/bin/tool")),
        "tool\n",
        "a relative bin link survives the clone"
    );
}

#[test]
fn one_checkouts_install_cannot_change_anothers_tree() {
    let fx = fixture();
    let app = shared(&fx);
    let store = store_entry(&fx, "vendor", &app.repo.join("composer.lock"));
    fs::create_dir_all(app.wa.join("vendor/added-by-a")).unwrap();
    write(&app.wa.join("vendor/autoload.php"), "a\n");
    assert!(
        !present(&app.wb.join("vendor/added-by-a")),
        "b does not see a's new package"
    );
    assert!(
        !present(&store.join("added-by-a")),
        "the store does not see it either"
    );
    assert_eq!(
        read(&app.wb.join("vendor/autoload.php")),
        "x\n",
        "b's autoload.php untouched"
    );
    applied(&fx, &app.wa);
    assert_eq!(
        read(&app.wa.join("vendor/autoload.php")),
        "a\n",
        "re-apply keeps a's own edits (never re-clones over them)"
    );
}

#[test]
fn a_symlinked_checkout_old_layout_converts_to_its_own_clone() {
    let fx = fixture();
    let app = shared(&fx);
    let nm = app.wb.join("node_modules");
    fs::remove_dir_all(&nm).unwrap();
    let nstore = store_entry(&fx, "node_modules", &app.repo.join("package-lock.json"));
    link(&nstore.display().to_string(), &nm);
    applied(&fx, &app.wb);
    assert!(real_dir(&nm), "symlink replaced by a real dir");
    assert!(nm.join("m1").is_dir(), "converted dir kept the content");
    assert!(
        read(&mutagen_yml(&app.wb)).contains("\"/node_modules\""),
        "converted dir is still Mutagen-ignored"
    );
}

fn tree_listing(fx: &Fx, wt: &Path) -> String {
    let run = fx.sh(wt, "find node_modules vendor | LC_ALL=C sort | cksum");
    assert!(run.ok(), "listing {}: {}", wt.display(), run.all());
    run.out
}

#[test]
fn no_checkout_keeps_a_store_symlink_whatever_its_spelling() {
    let fx = fixture();
    let app = shared(&fx);
    let nh = lock_hash(&app.repo.join("package-lock.json"));
    let ch = lock_hash(&app.repo.join("composer.lock"));
    let oldroot = fx.path(&format!("oldstore/myapp/node_modules-{nh}/node_modules"));
    for m in ["m1", "m2", "m3", "m4", "m5"] {
        fs::create_dir_all(oldroot.join(m)).unwrap();
    }
    write(&oldroot.join("m1/index.js"), "keep\n");
    fs::remove_dir_all(app.wb.join("node_modules")).unwrap();
    fs::remove_dir_all(app.wb.join("vendor")).unwrap();
    link(&oldroot.display().to_string(), &app.wb.join("node_modules"));
    let relative = format!("../../../../store/myapp/vendor-{ch}/vendor");
    link(&relative, &app.wb.join("vendor"));
    let sibling_before = tree_listing(&fx, &app.wa);
    applied(&fx, &app.wb);
    assert!(
        real_dir(&app.wb.join("node_modules")),
        "a link into another store root becomes a real dir"
    );
    assert!(
        real_dir(&app.wb.join("vendor")),
        "a relative store link becomes a real dir"
    );
    fs::remove_file(app.wb.join("node_modules/m1/index.js")).unwrap();
    assert_eq!(
        read(&oldroot.join("m1/index.js")),
        "keep\n",
        "deleting a file in one checkout leaves the old store entry intact"
    );
    assert_eq!(
        tree_listing(&fx, &app.wa),
        sibling_before,
        "a sibling's tree is unchanged"
    );
}

#[test]
fn pruned_store_reseeds_from_a_sibling_checkout() {
    let fx = fixture();
    let app = shared(&fx);
    let nstore = store_entry(&fx, "node_modules", &app.repo.join("package-lock.json"));
    fs::remove_dir_all(nstore.parent().unwrap()).unwrap();
    let wc = fx.worktree(&app.repo, "wt/c");
    applied(&fx, &wc);
    assert!(
        wc.join("node_modules/m1").is_dir(),
        "fresh worktree got node_modules from a sibling"
    );
    assert!(
        nstore.join("m1").is_dir(),
        "the store entry was reseeded too"
    );
}

#[test]
fn a_half_filled_store_is_replaced_by_a_finished_tree() {
    let fx = fixture();
    let app = shared(&fx);
    let store = store_entry(&fx, "vendor", &app.repo.join("composer.lock"));
    fs::remove_file(store.join("autoload.php")).unwrap();
    fs::remove_dir_all(store.join("pkg3")).unwrap();
    let wc = fx.worktree(&app.repo, "wt/c");
    applied(&fx, &wc);
    assert!(
        wc.join("vendor/pkg3").is_dir() && store.join("pkg3").is_dir(),
        "the new worktree and the store get the finished tree"
    );
}

#[test]
fn a_new_worktree_takes_over_the_ready_copy() {
    let fx = fixture();
    let app = shared(&fx);
    let toml = format!("{DEPS_ENV}\nWTO_DEPS_SPARE=1\n");
    write(&app.repo.join(".ddev/worktree-optimizer.env"), &toml);
    applied(&fx, &app.repo);
    let store = store_entry(&fx, "vendor", &app.repo.join("composer.lock"));
    let spare = store.parent().unwrap().join(".spare");
    wait_for(&spare);
    write(&spare.join("from-spare"), "");
    let wc = fx.worktree(&app.repo, "wt/c");
    applied(&fx, &wc);
    assert!(
        wc.join("vendor/from-spare").is_file() && wc.join("vendor/pkg1").is_dir(),
        "the worktree got the ready copy"
    );
    wait_for(&spare);
    assert!(
        !spare.join("from-spare").exists(),
        "a new copy is made from the store"
    );
}

fn wait_for(path: &Path) {
    for _ in 0..200 {
        if path.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("{} never appeared", path.display());
}

#[test]
fn mutagen_ignores_a_shared_dir_but_only_in_this_checkout() {
    let fx = fixture();
    let app = shared(&fx);
    let yml = mutagen_yml(&app.wa);
    assert!(
        read(&yml).contains("\"/vendor\""),
        "vendor added to the worktree's own mutagen.yml"
    );
    assert!(
        read(&yml).contains("\"/node_modules\""),
        "node_modules added too"
    );
    let rel = ".ddev/mutagen/mutagen.yml";
    assert_eq!(
        fx.git(&app.wa, &["status", "--porcelain", "--", rel]),
        "",
        "the edit never shows in git status (skip-worktree)"
    );
    assert!(
        !fx.git(&app.wa, &["show", &format!("HEAD:{rel}")])
            .contains("\"/vendor\""),
        "the change never reaches the committed blob"
    );
    applied(&fx, &app.wa);
    assert_eq!(
        count_quoted(&yml, "/vendor"),
        1,
        "idempotent — no duplicate ignore entry"
    );
}

#[test]
fn bind_mounts_are_rendered() {
    let fx = fixture();
    let app = shared(&fx);
    let compose = read(&app.wa.join(".ddev/docker-compose.deps.yaml"));
    let mount = format!("\"{}/vendor:/var/www/html/vendor\"", app.wa.display());
    assert!(
        compose.contains(&mount),
        "vendor bind mount is the checkout's own dir: {compose}"
    );
    assert!(
        !compose.contains(&fx.path("store").display().to_string()),
        "no store path is ever mounted"
    );
    assert!(
        read(&app.wa.join(".ddev/config.local.yaml")).contains("upload_dirs: []"),
        "upload_dirs cleared when deps are shared"
    );
}

#[test]
fn a_changed_lockfile_never_caches_the_old_tree_under_the_new_hash() {
    let fx = fixture();
    let app = shared(&fx);
    let store = store_entry(&fx, "vendor", &app.repo.join("composer.lock"));
    write(&app.wb.join("composer.lock"), "{\"a\":2}\n");
    applied(&fx, &app.wb);
    let ch2 = lock_hash(&app.wb.join("composer.lock"));
    let new_entry = store_entry(&fx, "vendor", &app.wb.join("composer.lock"));
    let seeded = fs::read_dir(&new_entry).map_or(0, Iterator::count);
    assert_eq!(seeded, 0, "stale tree not seeded under vendor-{ch2}");
    assert_eq!(
        read(&app.wb.join("vendor/autoload.php")),
        "x\n",
        "b keeps its own tree to install over"
    );
    assert_eq!(
        read(&store.join("autoload.php")),
        "x\n",
        "the old entry is untouched"
    );
    fs::remove_dir_all(app.wb.join("vendor")).unwrap();
    applied(&fx, &app.wb);
    fs::create_dir_all(app.wb.join("vendor/new-pkg")).unwrap();
    applied(&fx, &app.wb);
    assert!(
        !new_entry.join("new-pkg").exists(),
        "an install that has not finished is never shared"
    );
    write(&app.wb.join("vendor/autoload.php"), "new\n");
    applied(&fx, &app.wb);
    assert!(
        new_entry.join("new-pkg").is_dir(),
        "a tree made for vendor-{ch2} seeds it"
    );
}

#[test]
fn no_lockfile_keeps_the_checkouts_own_dir_mounted() {
    let fx = fixture();
    let app = shared(&fx);
    fs::remove_file(app.wb.join("composer.lock")).unwrap();
    applied(&fx, &app.wb);
    let mount = format!("\"{}/vendor:/var/www/html/vendor\"", app.wb.display());
    assert!(
        read(&app.wb.join(".ddev/docker-compose.deps.yaml")).contains(&mount),
        "own vendor still mounted without a lockfile"
    );
}

#[test]
fn legacy_flat_store_migrates_in_place_no_reinstall() {
    let fx = fixture();
    let repo = fx.repo("legacyapp", "name: legacyapp\ntype: laravel\n");
    write(&repo.join("composer.lock"), "{\"a\":1}\n");
    fx.commit_all(&repo, "lockfile");
    opt_in(
        &repo,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=1\nWTO_DEPS=\"vendor:composer.lock\"\nWTO_SHARED_DB=0\n",
    );
    let lch = lock_hash(&repo.join("composer.lock"));
    let legacy_store = fx.path(&format!("store/legacyapp/vendor-{lch}"));
    fs::create_dir_all(legacy_store.join("pkg1")).unwrap();
    write(&legacy_store.join("autoload.php"), "marker\n");
    applied(&fx, &repo);
    let new_store = legacy_store.join("vendor");
    assert!(
        new_store.is_dir(),
        "legacy flat store migrated to nested layout"
    );
    assert!(
        new_store.join("autoload.php").is_file(),
        "migrated content preserved (no reinstall)"
    );
    assert!(
        new_store.join("pkg1").is_dir(),
        "migrated package dir preserved"
    );
    assert!(
        real_dir(&repo.join("vendor")),
        "primary vendor is its own clone of the migrated store"
    );
}

fn bootstrap(fx: &Fx) -> App {
    let app = shared(fx);
    opt_in(
        &app.repo,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_COPY_FROM_PRIMARY=\".env.local\"\nWTO_LINK_TO_PRIMARY=\"public/media\"\nWTO_DB_MODE=off\n",
    );
    write(&app.repo.join(".env.local"), "SECRET=from-primary\n");
    write(&app.repo.join("public/media/photo.jpg"), "a real upload\n");
    write(&app.wa.join("public/media/.gitkeep"), "");
    applied(fx, &app.wa);
    app
}

#[test]
fn opt_out_after_cloning() {
    let fx = fixture();
    let app = bootstrap(&fx);
    assert!(
        real_dir(&app.wa.join("vendor")),
        "opt-out leaves the real vendor in place"
    );
    assert!(
        !read(&mutagen_yml(&app.wa)).contains("\"/vendor\""),
        "opt-out drops the plugin's /vendor ignore"
    );
    assert!(
        !app.wa.join(".ddev/docker-compose.deps.yaml").is_file(),
        "opt-out removes the deps compose file"
    );
}

#[test]
fn copy_from_primary_and_link_to_primary_worktree_bootstrap() {
    let fx = fixture();
    let app = bootstrap(&fx);
    let media = app.wa.join("public/media");
    assert_eq!(
        read(&app.wa.join(".env.local")),
        "SECRET=from-primary\n",
        "gitignored .env.local copied into the worktree"
    );
    assert!(is_link(&media), "public/media became a symlink");
    assert_eq!(
        fs::read_link(&media).unwrap(),
        app.repo.join("public/media"),
        "it points at the primary"
    );
    assert!(
        media.join("photo.jpg").is_file(),
        "the primary's uploads are visible"
    );
    write(&app.wa.join(".env.local"), "SECRET=mine\n");
    applied(&fx, &app.wa);
    assert_eq!(
        read(&app.wa.join(".env.local")),
        "SECRET=mine\n",
        "an existing .env.local is left alone"
    );
    write(&app.wb.join("public/media/own-upload.jpg"), "x\n");
    applied(&fx, &app.wb);
    assert!(
        !is_link(&app.wb.join("public/media")),
        "a media dir holding real files is not clobbered"
    );
}

#[test]
fn clone_from_primary_build_output() {
    let fx = fixture();
    let app = myapp(&fx);
    opt_in(
        &app.repo,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_CLONE_FROM_PRIMARY=\"public/theme public/bundles public/nope\"\nWTO_DB_MODE=off\n",
    );
    write(&app.repo.join("public/theme/abc/all.css"), "css\n");
    write(&app.repo.join("public/bundles/app.js"), "js\n");
    write(&app.wb.join("public/theme/own.css"), "mine\n");
    write(&app.wb.join("public/bundles/.gitkeep"), "");
    applied(&fx, &app.wa);
    applied(&fx, &app.wb);
    let theme = app.wa.join("public/theme");
    assert_eq!(
        read(&theme.join("abc/all.css")),
        "css\n",
        "missing dir is cloned"
    );
    assert!(!is_link(&theme), "clone is a real dir, not a symlink");
    write(&theme.join("abc/all.css"), "changed\n");
    assert_eq!(
        read(&app.repo.join("public/theme/abc/all.css")),
        "css\n",
        "editing the clone leaves the primary alone"
    );
    assert_eq!(
        read(&app.wb.join("public/bundles/app.js")),
        "js\n",
        "placeholder-only dir is filled"
    );
    assert!(
        app.wb.join("public/bundles/.gitkeep").is_file(),
        "placeholder is kept"
    );
    assert_eq!(
        read(&app.wb.join("public/theme/own.css")),
        "mine\n",
        "a dir with real files is left alone"
    );
    assert!(
        !present(&app.wb.join("public/theme/abc")),
        "real-files dir is not merged into"
    );
    assert!(
        !present(&app.wa.join("public/nope")),
        "a dir missing in the primary is skipped"
    );
}

fn link_list_fixture(fx: &Fx) -> (PathBuf, PathBuf) {
    let app = myapp(fx);
    opt_in(
        &app.repo,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\nWTO_CLONE_FROM_PRIMARY=\"public/theme public/fonts public/css\"\nWTO_LINK_TO_PRIMARY=\"public/css\"\n",
    );
    write(&app.repo.join("public/fonts/a.woff"), "font\n");
    write(&app.repo.join("public/css/x.css"), "css\n");
    fs::create_dir_all(app.repo.join("public/theme/abc")).unwrap();
    write(&app.repo.join("public/fonts/.gitkeep"), "");
    fx.git(&app.repo, &["add", "-f", "public/fonts/.gitkeep"]);
    fx.git(&app.repo, &["commit", "-qm", "track fonts placeholder"]);
    let wc = fx.worktree(&app.repo, "wt/c/feature");
    (app.repo, wc)
}

fn failed_clone_is_retried(fx: &Fx, repo: &Path, wc: &Path) {
    let locked = repo.join("public/theme/abc/locked.css");
    write(&locked, "");
    fx.sh(repo, &format!("chmod 000 '{}'", locked.display()));
    applied(fx, wc);
    assert!(
        !present(&wc.join("public/theme")),
        "failed clone leaves no half-filled dir"
    );
    let staging = fs::read_dir(wc.join("public"))
        .unwrap()
        .any(|e| e.unwrap().file_name().to_string_lossy().contains("wto-tmp"));
    assert!(!staging, "failed clone cleans its staging dir");
    fx.sh(repo, &format!("chmod 644 '{}'", locked.display()));
    applied(fx, wc);
    assert!(
        wc.join("public/theme/abc/locked.css").is_file(),
        "failed clone is retried on the next run"
    );
    fs::remove_file(&locked).unwrap();
}

#[test]
fn clone_from_primary_link_list_retry_placeholders() {
    let mut fx = fixture();
    let (repo, wc) = link_list_fixture(&fx);
    if fx.sh(&repo, "id -u").out != "0" {
        failed_clone_is_retried(&fx, &repo, &wc);
    }
    applied(&fx, &wc);
    assert_eq!(
        read(&wc.join("public/fonts/a.woff")),
        "font\n",
        "listed dir is cloned"
    );
    assert!(
        is_link(&wc.join("public/css")),
        "a dir in WTO_LINK_TO_PRIMARY is not cloned"
    );
    assert_eq!(
        fs::read_link(wc.join("public/css")).unwrap(),
        repo.join("public/css"),
        "the link step still shares it"
    );
    let tracked: Vec<String> = fx
        .git(&wc, &["status", "--porcelain", "--", "public/fonts"])
        .lines()
        .filter(|l| !l.starts_with("??"))
        .map(String::from)
        .collect();
    assert!(
        tracked.is_empty(),
        "committed placeholder is untouched: {tracked:?}"
    );
    fx.set_env("WTO_QUIET", "0");
    let run = fx.apply(&wc);
    let warn: Vec<&str> = run
        .err
        .lines()
        .filter(|l| l.contains("holds real files"))
        .collect();
    assert!(
        warn.is_empty(),
        "no 'holds real files' warning on an already cloned dir: {warn:?}"
    );
}

const THEME_ID: &str = "0123456789abcdef0123456789abcdef";
const CHANNEL_ID: &str = "fedcba9876543210fedcba9876543210";
const STALE_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const STALE_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn shopware_repo(fx: &Fx) -> (PathBuf, String) {
    let swr = fx.repo("swrepo", "name: swapp\ntype: shopware6\n");
    opt_in(
        &swr,
        "WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\nWTO_CLONE_FROM_PRIMARY=\"public/theme\"\n",
    );
    write(&swr.join("public/theme/.gitkeep"), "");
    write(
        &swr.join(".gitignore"),
        "public/theme/*\n!public/theme/.gitkeep\n",
    );
    fx.git(&swr, &["add", "-f", "-A"]);
    fx.git(&swr, &["commit", "-qm", "init"]);
    let seed = format!("{THEME_ID}{CHANNEL_ID}seed1");
    let live = format!("{:032x}", xxhash_rust::xxh3::xxh3_128(seed.as_bytes()));
    write(&swr.join(format!("public/theme/{live}/css/all.css")), "a\n");
    fs::create_dir_all(swr.join("public/theme").join(STALE_A)).unwrap();
    fs::create_dir_all(swr.join("public/theme").join(STALE_B)).unwrap();
    (swr, live)
}

#[test]
fn shopware_only_the_live_theme_folders_are_cloned() {
    let mut fx = fixture();
    let (swr, live) = shopware_repo(&fx);
    let wt = fx.worktree(&swr, "wt/live");
    fx.set_env("WTO_QUIET", "0");
    let rows = format!("printf '%s\\t%s\\t%s\\n' {THEME_ID} {CHANNEL_ID} seed1");
    fx.set_env("WTO_THEME_ROWS_CMD", &rows);
    let log = fx.apply(&wt).err;
    assert!(
        wt.join(format!("public/theme/{live}/css/all.css"))
            .is_file(),
        "the live theme folder is cloned"
    );
    assert!(
        !present(&wt.join("public/theme").join(STALE_A)),
        "stale folders are not cloned"
    );
    assert!(
        log.contains("only the live theme folders (2 stale skipped)"),
        "the skip count is logged: {log}"
    );
    assert_eq!(
        fx.git(&wt, &["status", "--porcelain"]),
        "",
        "worktree git status stays clean"
    );
    let down = fx.worktree(&swr, "wt/down");
    fx.set_env("WTO_THEME_ROWS_CMD", "false");
    let log = fx.apply(&down).err;
    assert!(
        down.join("public/theme").join(STALE_A).is_dir(),
        "unknown live set falls back to cloning everything"
    );
    assert!(
        log.contains("live theme folders unknown"),
        "the fallback is logged: {log}"
    );
}

#[test]
fn foreign_markers_need_listing_or_an_ignore_file() {
    let mut fx = fixture();
    let app = myapp(&fx);
    let wt = fx.worktree(&app.repo, "wt/plain");
    write(
        &wt.join(".ddev/config.other-worktree.local.yaml"),
        "override_config: true\n",
    );
    fx.set_env("WTO_QUIET", "0");
    let run = fx.apply(&wt);
    assert_eq!(run.code, 0, "unlisted marker: apply succeeds");
    assert!(
        !run.all().contains("another tool"),
        "unlisted marker: lazy-tree still manages the checkout: {}",
        run.all()
    );
    write(&wt.join(".lazy-tree-ignore"), "");
    let ignored = fx.apply(&wt);
    assert!(
        ignored.all().contains(".lazy-tree-ignore exists"),
        "ignore file: checkout left alone: {}",
        ignored.all()
    );
}
