use crate::prune::Opts;
use crate::{ddev, fsx, git, hashing, lock, out};
use anyhow::{Result, bail};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

fn row(kind: &str, path: &Path, detail: &str) {
    out::row(&[kind, &path.display().to_string(), detail]);
}

pub fn canon(raw: &Path, base: &Path) -> PathBuf {
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        base.join(raw)
    };
    let squeezed: PathBuf = joined.components().collect();
    let (Some(dir), Some(leaf)) = (squeezed.parent(), squeezed.file_name()) else {
        return squeezed;
    };
    match fs::canonicalize(dir) {
        Ok(real) if dir.is_dir() => real.join(leaf),
        _ => squeezed,
    }
}

fn checkouts(store: &Path) -> Result<BTreeSet<PathBuf>> {
    let roots = ddev::approots();
    if roots.is_empty() {
        bail!(
            "no approot entries in {} — refusing rather than treating every entry as unreferenced",
            ddev::project_list_path().display()
        );
    }
    let mut out = BTreeSet::new();
    for r in roots.iter().map(PathBuf::from) {
        if !r.is_dir() {
            continue;
        }
        out.insert(r.clone());
        if !fsx::exists_or_link(&r.join(".git")) {
            continue;
        }
        match git::worktree_list_checked(&r) {
            Ok(list) => out.extend(list),
            Err(_) => bail!(
                "git worktree list failed in {} — refusing rather than missing its worktrees",
                r.display()
            ),
        }
    }
    for project in fsx::entries(store) {
        for entry in fsx::entries(&project) {
            for user in fsx::entries(&entry.join(".users"))
                .into_iter()
                .chain(user_records_flat(&entry))
            {
                if let Some(first) =
                    fsx::read_opt(&user).and_then(|t| t.lines().next().map(PathBuf::from))
                {
                    out.insert(first);
                }
            }
        }
    }
    Ok(out)
}

fn user_records_flat(entry: &Path) -> Vec<PathBuf> {
    if fsx::name_of(entry) != ".users" {
        return Vec::new();
    }
    fsx::entries(entry)
        .into_iter()
        .flat_map(|d| fsx::entries(&d))
        .filter(|f| f.is_file())
        .collect()
}

fn compose_mounts(file: &Path) -> Vec<PathBuf> {
    fsx::read_opt(file).map_or_default(|t| {
        t.lines()
            .filter_map(|l| {
                let item = l.trim_start().strip_prefix('-')?.trim_start();
                let item = item.strip_prefix('"').unwrap_or(item);
                let (src, _) = item.split_once(':')?;
                (!src.is_empty() && !src.contains('"')).then(|| PathBuf::from(src))
            })
            .collect()
    })
}

fn refs_of(c: &Path) -> Result<Vec<PathBuf>> {
    let Ok(rd) = fs::read_dir(c) else {
        bail!(
            "cannot list {} — refusing rather than missing its references",
            c.display()
        )
    };
    let mut refs = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if fsx::is_symlink(&p)
            && let Ok(t) = fs::read_link(&p)
        {
            refs.push(canon(&t, c));
        }
    }
    let ddev_dir = c.join(".ddev");
    if ddev_dir.is_dir() && fs::read_dir(&ddev_dir).is_err() {
        bail!(
            "cannot enter {} — refusing rather than missing its mounts",
            ddev_dir.display()
        );
    }
    let compose = ddev_dir.join("docker-compose.deps.yaml");
    if compose.exists() {
        if fsx::read_opt(&compose).is_none() {
            bail!(
                "cannot read {} — refusing rather than missing its mounts",
                compose.display()
            );
        }
        refs.extend(compose_mounts(&compose).iter().map(|m| canon(m, c)));
    }
    Ok(refs)
}

fn references(store: &Path) -> Result<Vec<PathBuf>> {
    let mut refs = Vec::new();
    for c in checkouts(store)? {
        if c.is_dir() {
            refs.extend(refs_of(&c)?);
        }
    }
    refs.retain(|r| r.starts_with(store) && r != store);
    refs.sort();
    refs.dedup();
    Ok(refs)
}

struct Pass<'a> {
    store: &'a Path,
    refs: Vec<PathBuf>,
    o: Opts,
    scan_start: SystemTime,
    reclaim_kb: u64,
    count: u64,
    pruned: Vec<PathBuf>,
}

impl Pass<'_> {
    fn referenced(&self, e: &Path) -> bool {
        self.refs.iter().any(|r| r.starts_with(e))
    }

    fn remove(&self, p: &Path) -> Result<()> {
        let inside = p
            .strip_prefix(self.store)
            .is_ok_and(|rel| rel.components().count() >= 2);
        if !inside {
            bail!(
                "refusing to remove '{}' — not inside {}/<project>/",
                p.display(),
                self.store.display()
            );
        }
        let _ = fs::remove_dir_all(p);
        Ok(())
    }

    fn used_during_run(&self, e: &Path) -> bool {
        let m = fsx::mtime(e).unwrap_or(SystemTime::UNIX_EPOCH);
        m >= self.scan_start || fsx::age_secs(e) / 3600 < self.o.min_age_hours
    }

    fn entry(&mut self, e: &Path) -> Result<()> {
        if hashing::entry_hash(&fsx::name_of(e)).is_none() || self.referenced(e) {
            return Ok(());
        }
        let age_h = fsx::age_secs(e) / 3600;
        if age_h < self.o.min_age_hours {
            row(
                "keep",
                e,
                &format!("unreferenced, but {age_h}h old < {}h", self.o.min_age_hours),
            );
            return Ok(());
        }
        let kb = fsx::size_kb(e);
        let mut doomed = None;
        if self.o.apply {
            let Ok(held) = lock::lock_entry(e, 0) else {
                row("keep", e, "locked by a running apply");
                return Ok(());
            };
            if self.used_during_run(e) {
                row("keep", e, "used during this run");
                return Ok(());
            }
            let d = PathBuf::from(format!("{}.tmp.{}", e.display(), std::process::id()));
            if fs::rename(e, &d).is_err() {
                bail!("could not move {} aside", e.display());
            }
            held.release();
            doomed = Some(d);
        }
        row(
            "prune",
            e,
            &format!("{}, unreferenced, {}d old", fsx::human_kb(kb), age_h / 24),
        );
        self.reclaim_kb += kb;
        self.count += 1;
        self.pruned.push(e.to_path_buf());
        if let Some(d) = doomed {
            self.remove(&d)?;
            let flat = e.parent().map(|p| p.join(".users").join(fsx::name_of(e)));
            if let Some(f) = flat.filter(|f| f.is_dir()) {
                self.remove(&f)?;
            }
        }
        Ok(())
    }

    fn tmp_owner_ok(&self, t: &Path, name: &str, pid: &str) -> bool {
        let parent = t.parent().unwrap_or(t);
        if parent.parent() == Some(self.store) {
            let base = name
                .strip_suffix(&format!(".tmp.{pid}"))
                .unwrap_or_default();
            return hashing::entry_hash(base).is_some();
        }
        let pname = fsx::name_of(parent);
        let Some((dir, hash)) = pname.rsplit_once('-') else {
            return false;
        };
        hashing::is_hex12(hash)
            && name == format!("{dir}.tmp.{pid}")
            && !self.pruned.iter().any(|p| p == parent)
    }

    fn tmp(&mut self, t: &Path) -> Result<()> {
        let name = fsx::name_of(t);
        let Some((_, pid)) = name.rsplit_once(".tmp.") else {
            return Ok(());
        };
        if pid.is_empty()
            || !pid.chars().all(|c| c.is_ascii_digit())
            || !self.tmp_owner_ok(t, &name, pid)
        {
            return Ok(());
        }
        if pid.parse().is_ok_and(lock::pid_alive) {
            row("keep", t, &format!("pid {pid} still running"));
            return Ok(());
        }
        if fsx::age_secs(t) < 3600 {
            row("keep", t, &format!("pid {pid} gone, but under an hour old"));
            return Ok(());
        }
        let kb = fsx::size_kb(t);
        row(
            "tmp",
            t,
            &format!("{}, pid {pid} not running", fsx::human_kb(kb)),
        );
        self.reclaim_kb += kb;
        self.count += 1;
        if self.o.apply {
            self.remove(t)?;
        }
        Ok(())
    }
}

fn entries_at(store: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fsx::entries(store)
        .iter()
        .filter(|p| p.is_dir())
        .flat_map(|p| fsx::entries(p))
        .filter(|p| p.is_dir() && !fsx::is_symlink(p))
        .collect();
    out.sort();
    out
}

fn tmps_at(store: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in entries_at(store) {
        if fsx::name_of(&e).contains(".tmp.") {
            out.push(e);
            continue;
        }
        out.extend(
            fsx::entries(&e)
                .into_iter()
                .filter(|p| p.is_dir() && fsx::name_of(p).contains(".tmp.")),
        );
    }
    out
}

fn tidy(store: &Path) {
    for project in fsx::entries(store) {
        let users = project.join(".users");
        if users.is_dir() && !fsx::has_entries(&users) {
            let _ = fs::remove_dir(&users);
        }
        if project.is_dir() && !fsx::has_entries(&project) {
            let _ = fs::remove_dir(&project);
        }
    }
}

pub fn run(store: &Path, o: Opts) -> Result<()> {
    if !store.is_dir() {
        row("summary", store, "no store — nothing to prune");
        return Ok(());
    }
    if fsx::read_opt(&ddev::project_list_path()).is_none() {
        bail!(
            "cannot read ddev project list {} — without it every entry looks unreferenced, refusing",
            ddev::project_list_path().display()
        );
    }
    let store = fs::canonicalize(store)?;
    let scan_start = SystemTime::now();
    let refs = references(&store)?;
    let mut pass = Pass {
        store: &store,
        refs,
        o,
        scan_start,
        reclaim_kb: 0,
        count: 0,
        pruned: Vec::new(),
    };
    for e in entries_at(&store) {
        pass.entry(&e)?;
    }
    for t in tmps_at(&store) {
        pass.tmp(&t)?;
    }
    if o.apply {
        tidy(&store);
        row(
            "summary",
            &store,
            &format!("removed {}, {}", pass.count, fsx::human_kb(pass.reclaim_kb)),
        );
    } else {
        row(
            "summary",
            &store,
            &format!(
                "dry run: {} to remove, {} — pass --apply to delete",
                pass.count,
                fsx::human_kb(pass.reclaim_kb)
            ),
        );
    }
    Ok(())
}
