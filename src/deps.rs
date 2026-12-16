use crate::apply::Ctx;
use crate::lock::{self, LockError};
use crate::proc::Cmd;
use crate::{fsx, git, hashing, mutagen, out};
use anyhow::{Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

pub fn state_file(root: &Path, dir: &str) -> Option<PathBuf> {
    git::absolute_git_dir(root).map(|g| g.join("wto-deps").join(dir))
}

pub fn record_hash(root: &Path, dir: &str, hash: Option<&str>) {
    let Some(f) = state_file(root, dir) else {
        return;
    };
    let Some(hash) = hash.filter(|h| !h.is_empty()) else {
        fsx::remove_file(&f);
        return;
    };
    let ino = fsx::inode(&root.join(dir)).map_or_default(|i| i.to_string());
    if let Some(parent) = f.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&f, format!("{hash} {ino}\n"));
}

pub fn can_seed(root: &Path, dir: &str, hash: &str) -> bool {
    let Some(text) = state_file(root, dir).and_then(|f| fsx::read_opt(&f)) else {
        return true;
    };
    let mut parts = text.split_whitespace();
    let (Some(rec_hash), rec_ino) = (parts.next(), parts.next()) else {
        return true;
    };
    let ino = fsx::inode(&root.join(dir)).map(|i| i.to_string());
    if rec_ino != ino.as_deref() {
        return true;
    }
    rec_hash == hash
}

pub fn store_entry_of(target: &Path, dir: &str) -> Option<PathBuf> {
    let mut t = target.to_path_buf();
    if dir.contains('/') {
        let s = t.display().to_string();
        if let Some(stripped) = s.strip_suffix(&format!("/{dir}")) {
            t = PathBuf::from(format!("{stripped}/{}", fsx::name_of(Path::new(dir))));
        }
    }
    if hashing::entry_hash(&fsx::name_of(&t)).is_some() {
        return Some(t);
    }
    let parent = t.parent()?;
    hashing::entry_hash(&fsx::name_of(parent)).map(|_| parent.to_path_buf())
}

fn is_store_link(store_root: &Path, dir: &str, target: &Path) -> bool {
    if target.starts_with(store_root) && target != store_root {
        return true;
    }
    let base = fsx::name_of(Path::new(dir));
    store_entry_of(target, dir).is_some_and(|e| fsx::name_of(&e).starts_with(&format!("{base}-")))
}

pub fn mark_store_use(target: &Path, root: &Path) {
    let Some(entry) = store_entry_of(target, "").filter(|e| e.is_dir()) else {
        return;
    };
    let dir = if entry == target {
        entry
            .parent()
            .map(|p| p.join(".users").join(fsx::name_of(&entry)))
    } else {
        Some(entry.join(".users"))
    };
    let Some(dir) = dir else { return };
    let id = hashing::short(&root.display().to_string(), 16);
    if fs::create_dir_all(&dir).is_ok() {
        let _ = fs::write(dir.join(id), format!("{}\n", root.display()));
    }
    fsx::touch(&entry);
}

pub fn unshare(root: &Path, store_root: &Path, dir: &str, keep_ignore: bool) -> Result<()> {
    let path = root.join(dir);
    if !fsx::is_symlink(&path) {
        return Ok(());
    }
    let raw = fs::read_link(&path)?;
    let target = if raw.is_absolute() {
        raw
    } else {
        path.parent().unwrap_or(root).join(raw)
    };
    if !is_store_link(store_root, dir, &target) {
        return Ok(());
    }
    let stage = PathBuf::from(format!(
        "{}.wto-unshare.{}",
        path.display(),
        std::process::id()
    ));
    if target.is_dir() {
        if fsx::clone_tree(&target, &stage).is_err() {
            out::log(&format!(
                "could not materialise {dir} from {} — leaving the symlink",
                target.display()
            ));
            bail!("unshare failed");
        }
    } else {
        fs::create_dir(&stage)?;
    }
    fs::remove_file(&path)?;
    fs::rename(&stage, &path)?;
    let hash = store_entry_of(&target, dir).and_then(|e| hashing::entry_hash(&fsx::name_of(&e)));
    record_hash(root, dir, hash.as_deref());
    if !keep_ignore {
        mutagen::drop_ignore(root, dir);
    }
    out::log(&format!(
        "unshared {dir} — now a real directory in this checkout"
    ));
    Ok(())
}

fn split_dep(entry: &str) -> (String, String) {
    let dir = entry.split(':').next().unwrap_or(entry).to_string();
    let lock = entry.rsplit(':').next().unwrap_or(entry).to_string();
    (dir, lock)
}

pub fn unshare_old_links(ctx: &Ctx) {
    let s = &ctx.settings;
    let mut names: Vec<String> = fsx::entries(&ctx.root)
        .iter()
        .filter(|p| fsx::is_symlink(p))
        .map(|p| fsx::name_of(p))
        .collect();
    names.extend(s.list("WTO_DEPS").iter().map(|d| split_dep(d).0));
    names.extend(s.list("WTO_MOUNT_DEPS_DIRS"));
    let shared: Vec<String> = if s.flag("WTO_SHARE_DEPS") {
        s.list("WTO_DEPS").iter().map(|d| split_dep(d).0).collect()
    } else {
        Vec::new()
    };
    for dir in names {
        if dir.is_empty() || !fsx::is_symlink(&ctx.root.join(&dir)) {
            continue;
        }
        let _ = unshare(&ctx.root, &s.store_root(), &dir, shared.contains(&dir));
    }
}

const NODE_MARKERS: [&str; 4] = [
    ".package-lock.json",
    ".modules.yaml",
    ".yarn-integrity",
    ".yarn-state.yml",
];

fn finished(tree: &Path, lock: &str) -> bool {
    let has = |marker: &&str| tree.join(marker).is_file();
    match fsx::name_of(Path::new(lock)).as_str() {
        "composer.lock" => has(&"autoload.php"),
        "package-lock.json" | "npm-shrinkwrap.json" | "pnpm-lock.yaml" | "yarn.lock" => {
            NODE_MARKERS.iter().any(has)
        }
        _ => fsx::has_entries(tree),
    }
}

fn find_source(ctx: &Ctx, dir: &str, lock: &str, hash: &str) -> Option<PathBuf> {
    git::all_checkouts(&ctx.root).into_iter().find_map(|c| {
        let p = c.join(dir);
        let ok = fsx::real_dir(&p)
            && hashing::lock_hash(&c, lock).as_deref() == Some(hash)
            && can_seed(&c, dir, hash)
            && fsx::entry_count_at_least(&p, 5)
            && finished(&p, lock);
        ok.then_some(p)
    })
}

fn migrate_flat(entry: &Path, store: &Path, dir: &str, hash: &str) -> Result<()> {
    let has_content = fsx::entries(entry)
        .iter()
        .any(|e| fsx::name_of(e) != ".users");
    if !fsx::real_dir(entry) || fsx::exists_or_link(store) || !has_content {
        return Ok(());
    }
    let tmp = PathBuf::from(format!("{}.tmp.{}", entry.display(), std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::rename(entry, &tmp)?;
    fs::create_dir_all(entry)?;
    fs::rename(&tmp, store)?;
    out::log(&format!(
        "migrated store layout: {dir}-{hash} now nests {dir}/ (was flat)"
    ));
    Ok(())
}

fn seed_entry(ctx: &Ctx, d: &DepSpec, entry: &Path, store: &Path) -> Result<()> {
    if finished(store, &d.lock) {
        return Ok(());
    }
    let local = ctx.root.join(&d.dir);
    let own = local.is_dir() && can_seed(&ctx.root, &d.dir, &d.hash) && finished(&local, &d.lock);
    let src = if own {
        Some(local.clone())
    } else {
        find_source(ctx, &d.dir, &d.lock, &d.hash)
    };
    let Some(src) = src else { return Ok(()) };
    fs::create_dir_all(entry)?;
    let _ = fs::remove_dir_all(store);
    let _ = fs::remove_dir_all(spare_path(entry));
    if fsx::clone_tree(&src, store).is_err() {
        bail!("could not seed {} from {}", store.display(), src.display());
    }
    out::log(&format!(
        "seeded store {}-{} from {}",
        d.dir,
        d.hash,
        src.display()
    ));
    if src == local {
        record_hash(&ctx.root, &d.dir, Some(&d.hash));
    }
    Ok(())
}

fn spare_path(entry: &Path) -> PathBuf {
    entry.join(".spare")
}

pub fn fill_spare(entry: &Path, dir: &str) -> Result<()> {
    let spare = spare_path(entry);
    if fsx::exists_or_link(&spare) {
        return Ok(());
    }
    fsx::clone_tree(&entry.join(dir), &spare)
}

fn keep_spare(ctx: &Ctx, d: &DepSpec, entry: &Path, store: &Path) {
    let spare = spare_path(entry);
    if !ctx.settings.flag("WTO_DEPS_SPARE") {
        if spare.is_dir() {
            let _ = fs::remove_dir_all(&spare);
        }
        return;
    }
    if spare.is_dir() || !finished(store, &d.lock) {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = Cmd::new(exe)
            .arg("fill-spare")
            .arg(entry)
            .arg(&d.dir)
            .detach();
    }
}

fn clone_into_checkout(ctx: &Ctx, d: &DepSpec, entry: &Path, store: &Path) -> Result<()> {
    let local = ctx.root.join(&d.dir);
    if fsx::exists_or_link(&local) {
        return Ok(());
    }
    if fsx::has_entries(store) {
        if fs::rename(spare_path(entry), &local).is_ok() {
            out::log(&format!("{}: took over the ready copy", d.dir));
        } else if fsx::clone_tree(store, &local).is_err() {
            bail!("could not clone {} from {}", d.dir, store.display());
        }
        out::log(&format!("cloned {} from store {}-{}", d.dir, d.dir, d.hash));
    } else {
        fs::create_dir_all(&local)?;
        out::log(&format!(
            "nothing to clone {} from yet — the package manager's install fills it",
            d.dir
        ));
    }
    record_hash(&ctx.root, &d.dir, Some(&d.hash));
    Ok(())
}

struct DepSpec {
    dir: String,
    lock: String,
    hash: String,
}

fn take_lock(entry: &Path, dir: &str, hash: &str) -> Result<lock::EntryLock> {
    let wait = lock::wait_from_env("WTO_LOCK_WAIT", 120);
    match lock::lock_entry(entry, wait) {
        Ok(l) => Ok(l),
        Err(LockError::Unavailable) => {
            let parent = entry.parent().unwrap_or(entry);
            bail!(
                "cannot create the lock for store {dir}-{hash} in {}",
                parent.display()
            )
        }
        Err(LockError::Held) => {
            bail!("store {dir}-{hash} is still locked by another apply or prune — retry")
        }
    }
}

fn one_dep(ctx: &Ctx, raw: &str, mounts: &mut Vec<String>) -> Result<()> {
    let (dir, lock) = split_dep(raw);
    let local = ctx.root.join(&dir);
    let Some(hash) = hashing::lock_hash(&ctx.root, &lock) else {
        if local.is_dir() {
            out::log(&format!(
                "no {lock} here — keeping this checkout's own {dir}"
            ));
            mutagen::ensure_ignore(&ctx.root, &dir);
            mounts.push(mount(&local, &dir));
        } else {
            out::log(&format!("skip {dir} — no {lock}"));
        }
        return Ok(());
    };
    let entry = ctx
        .settings
        .store_root()
        .join(&ctx.base_name)
        .join(format!("{dir}-{hash}"));
    let store = entry.join(&dir);
    if let Some(parent) = entry.parent() {
        fs::create_dir_all(parent)?;
    }
    let held = take_lock(&entry, &dir, &hash)?;
    migrate_flat(&entry, &store, &dir, &hash)?;
    let spec = DepSpec {
        dir: dir.clone(),
        lock,
        hash,
    };
    seed_entry(ctx, &spec, &entry, &store)?;
    if store.is_dir() {
        mark_store_use(&store, &ctx.root);
    }
    if finished(&store, &spec.lock) {
        held.release();
        if clone_into_checkout(ctx, &spec, &entry, &store).is_err() {
            let _held = take_lock(&entry, &dir, &spec.hash)?;
            clone_into_checkout(ctx, &spec, &entry, &store)?;
        }
    } else {
        clone_into_checkout(ctx, &spec, &entry, &store)?;
        held.release();
    }
    keep_spare(ctx, &spec, &entry, &store);
    mutagen::ensure_ignore(&ctx.root, &dir);
    mounts.push(mount(&local, &dir));
    Ok(())
}

pub fn mount(host: &Path, rel: &str) -> String {
    format!("{}:/var/www/html/{rel}", host.display())
}

pub fn shared(ctx: &Ctx, mounts: &mut Vec<String>) -> Result<()> {
    if !ctx.settings.flag("WTO_SHARE_DEPS") {
        return Ok(());
    }
    for raw in ctx.settings.list("WTO_DEPS") {
        one_dep(ctx, &raw, mounts)?;
    }
    Ok(())
}

pub fn mount_only(ctx: &Ctx, mounts: &mut Vec<String>) -> Result<()> {
    let s = &ctx.settings;
    if !s.flag("WTO_MOUNT_DEPS") || s.flag("WTO_SHARE_DEPS") {
        return Ok(());
    }
    let mut dirs = s.list("WTO_MOUNT_DEPS_DIRS");
    if dirs.is_empty() {
        dirs = vec!["vendor".into(), "node_modules".into()];
    }
    for dir in dirs {
        let local = ctx.root.join(&dir);
        if fsx::is_symlink(&local) {
            out::log(&format!(
                "skip mounting {dir} - it is a symlink, not a real directory"
            ));
            continue;
        }
        fs::create_dir_all(&local)?;
        mutagen::ensure_ignore(&ctx.root, &dir);
        mounts.push(mount(&local, &dir));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_of_nested_and_flat() {
        let nested = Path::new("/s/p/vendor-0123456789ab/vendor");
        assert_eq!(
            store_entry_of(nested, "vendor"),
            Some(PathBuf::from("/s/p/vendor-0123456789ab"))
        );
        let flat = Path::new("/s/p/vendor-0123456789ab");
        assert_eq!(store_entry_of(flat, "vendor"), Some(flat.to_path_buf()));
        let multi = Path::new("/s/p/vendor-0123456789ab/app/vendor");
        assert_eq!(
            store_entry_of(multi, "app/vendor"),
            Some(PathBuf::from("/s/p/vendor-0123456789ab"))
        );
        assert_eq!(store_entry_of(Path::new("/x/y"), "y"), None);
    }

    #[test]
    fn dep_spec_splits_on_first_and_last_colon() {
        assert_eq!(
            split_dep("vendor:composer.lock"),
            ("vendor".into(), "composer.lock".into())
        );
    }

    #[test]
    fn nested_store_links_under_any_store_root() {
        let store_root = Path::new("/t/store");
        assert!(
            is_store_link(
                store_root,
                "app/vendor",
                Path::new("/t/oldstore/myapp/app/vendor-0123456789ab/app/vendor")
            ),
            "a nested dir linked under another store root is a store link"
        );
        assert!(
            !is_store_link(
                store_root,
                "app/vendor",
                Path::new("/t/not-a-store/app/vendor")
            ),
            "a nested foreign link is left alone"
        );
    }

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let o = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.email=t@t.dk", "-c", "user.name=t"])
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    fn two_worktrees() -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("lt-deps-records-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("repo")).unwrap();
        let base = fs::canonicalize(&base).unwrap();
        let repo = base.join("repo");
        git_in(&repo, &["init", "-q"]);
        git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let (wa, wb) = (base.join("a"), base.join("b"));
        for wt in [&wa, &wb] {
            let path = wt.display().to_string();
            git_in(&repo, &["worktree", "add", "-q", "--detach", &path]);
        }
        (base, wa, wb)
    }

    #[test]
    fn dependency_hash_records() {
        let (base, wa, wb) = two_worktrees();
        fs::create_dir_all(wa.join("vendor")).unwrap();
        fs::create_dir_all(wb.join("vendor")).unwrap();
        record_hash(&wa, "vendor", Some(""));
        record_hash(&wb, "vendor", Some(""));
        let (a, b) = ("aaaaaaaaaaaa", "bbbbbbbbbbbb");
        assert!(
            can_seed(&wa, "vendor", a),
            "no record: trusted (pre-1.3 dir)"
        );
        record_hash(&wa, "vendor", Some(a));
        assert!(can_seed(&wa, "vendor", a), "matching record may seed");
        assert!(
            !can_seed(&wa, "vendor", b),
            "a stale tree may not seed a new hash"
        );
        assert!(can_seed(&wb, "vendor", b), "records are per worktree");
        assert!(
            !git_in(&wa, &["status", "--porcelain"]).contains("wto-deps"),
            "the record never shows in git status"
        );
        fs::rename(wa.join("vendor"), wa.join("vendor.old")).unwrap();
        fs::create_dir(wa.join("vendor")).unwrap();
        assert!(
            can_seed(&wa, "vendor", b),
            "a recreated dir voids its record"
        );
        fs::remove_dir_all(&base).unwrap();
    }
}
