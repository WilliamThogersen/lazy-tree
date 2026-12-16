use crate::proc::{Cmd, LONG};
use anyhow::{Context, Result, bail};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

pub const READ_CAP: u64 = 16 * 1024 * 1024;
const WALK_CAP: usize = 5_000_000;

pub fn read_capped(path: &Path) -> Result<String> {
    let file = fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut text = String::new();
    file.take(READ_CAP)
        .read_to_string(&mut text)
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(text)
}

pub fn read_opt(path: &Path) -> Option<String> {
    read_capped(path).ok()
}

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

pub fn expand_home(raw: &str) -> PathBuf {
    if raw == "~" {
        return home();
    }
    match raw.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(raw),
    }
}

pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

pub fn abs(raw: &str, base: &Path) -> PathBuf {
    let p = expand_home(raw);
    let joined = if p.is_absolute() { p } else { base.join(p) };
    let joined = normalize(&joined);
    let (Some(dir), Some(leaf)) = (joined.parent(), joined.file_name()) else {
        return joined;
    };
    match fs::canonicalize(dir) {
        Ok(real) if real.is_dir() => real.join(leaf),
        _ => joined,
    }
}

pub fn is_symlink(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
}

pub fn exists_or_link(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

pub fn real_dir(path: &Path) -> bool {
    path.is_dir() && !is_symlink(path)
}

pub fn entries(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir).map_or_default(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
}

pub fn name_of(path: &Path) -> String {
    path.file_name()
        .map_or_default(|n| n.to_string_lossy().into_owned())
}

pub fn has_entries(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut rd| rd.next().is_some())
}

pub fn entry_count_at_least(dir: &Path, n: usize) -> bool {
    fs::read_dir(dir).is_ok_and(|rd| rd.take(n).count() >= n)
}

pub fn has_real_files(dir: &Path) -> bool {
    dir.is_dir()
        && entries(dir)
            .iter()
            .any(|e| !matches!(name_of(e).as_str(), ".gitkeep" | ".gitignore"))
}

pub fn mtime(path: &Path) -> Option<SystemTime> {
    path.symlink_metadata().ok()?.modified().ok()
}

pub fn age_secs(path: &Path) -> u64 {
    mtime(path)
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map_or(0, |d| d.as_secs())
}

pub fn touch(path: &Path) {
    let _ = fs::File::options()
        .append(true)
        .open(path)
        .and_then(|f| f.set_modified(SystemTime::now()));
    let _ = filetime_dir(path);
}

fn filetime_dir(path: &Path) -> Result<()> {
    if path.is_dir() {
        Cmd::new("touch").arg(path).check()?;
    }
    Ok(())
}

#[cfg(unix)]
pub fn inode(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    path.symlink_metadata().ok().map(|m| m.ino())
}

#[cfg(not(unix))]
pub fn inode(_path: &Path) -> Option<u64> {
    None
}

pub fn size_kb(path: &Path) -> u64 {
    let mut total: u64 = 0;
    let mut todo = vec![path.to_path_buf()];
    let mut seen = 0usize;
    while let Some(p) = todo.pop() {
        seen += 1;
        if seen > WALK_CAP {
            break;
        }
        let Ok(meta) = p.symlink_metadata() else {
            continue;
        };
        total = total.saturating_add(meta.len());
        if meta.is_dir() {
            todo.extend(entries(&p));
        }
    }
    total / 1024
}

pub fn human_kb(kb: u64) -> String {
    let k = f64::from(u32::try_from(kb.min(u64::from(u32::MAX))).unwrap_or(u32::MAX));
    if kb >= 1_048_576 {
        format!("{:.1}G", k / 1_048_576.0)
    } else if kb >= 1024 {
        format!("{:.0}M", k / 1024.0)
    } else {
        format!("{kb}K")
    }
}

fn clone_attempts() -> [&'static [&'static str]; 3] {
    [&["-Rc"], &["-R", "--reflink=auto"], &["-R"]]
}

#[cfg(target_os = "macos")]
fn clone_whole(src: &Path, dst: &Path) -> Result<()> {
    use rustix::fs::{CloneFlags, fclonefileat};
    fs::create_dir(dst)?;
    let into = fs::File::open(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let (kind, name) = (entry.file_type()?, entry.file_name());
        if kind.is_symlink() {
            symlink(&fs::read_link(entry.path())?, &dst.join(&name))?;
        } else if kind.is_dir() || kind.is_file() {
            let from = fs::File::open(entry.path())?;
            fclonefileat(&from, &into, &name, CloneFlags::empty())?;
        } else {
            bail!("{} is not a file or directory", entry.path().display());
        }
    }
    fs::set_permissions(dst, fs::metadata(src)?.permissions())?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn clone_whole(_src: &Path, _dst: &Path) -> Result<()> {
    bail!("whole directories are only cloned on macOS")
}

pub fn clone_tree(src: &Path, dst: &Path) -> Result<()> {
    if !src.is_dir() {
        bail!("{} is not a directory", src.display());
    }
    if exists_or_link(dst) {
        bail!("{} already exists", dst.display());
    }
    let tmp = PathBuf::from(format!("{}.tmp.{}", dst.display(), std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    if clone_whole(src, &tmp).is_ok() {
        return fs::rename(&tmp, dst).with_context(|| format!("cannot move {}", tmp.display()));
    }
    let _ = fs::remove_dir_all(&tmp);
    for flags in clone_attempts() {
        let ok = Cmd::new("cp")
            .args(flags.iter().copied())
            .arg(src)
            .arg(&tmp)
            .timeout(LONG)
            .ok();
        if ok {
            fs::rename(&tmp, dst).with_context(|| format!("cannot move {}", tmp.display()))?;
            return Ok(());
        }
        let _ = fs::remove_dir_all(&tmp);
    }
    bail!("cannot copy {} to {}", src.display(), dst.display())
}

pub fn cp_clone(src: &Path, dst: &Path) -> bool {
    let first: &[&str] = if cfg!(target_os = "macos") {
        &["-c", "-R"]
    } else {
        &["-R", "--reflink=auto"]
    };
    if Cmd::new("cp")
        .args(first.iter().copied())
        .arg(src)
        .arg(dst)
        .timeout(LONG)
        .ok()
    {
        return true;
    }
    let _ = fs::remove_dir_all(dst);
    let _ = fs::remove_file(dst);
    Cmd::new("cp")
        .arg("-R")
        .arg(src)
        .arg(dst)
        .timeout(LONG)
        .ok()
}

pub fn probe_clone(dir: &Path) -> Result<bool> {
    let probe = dir.join(format!(".lazy-tree-probe.{}", std::process::id()));
    let _ = fs::remove_dir_all(&probe);
    fs::create_dir_all(probe.join("src"))?;
    fs::write(probe.join("src").join("blob"), vec![7u8; 1 << 16])?;
    let flags: &[&str] = if cfg!(target_os = "macos") {
        &["-c", "-R"]
    } else {
        &["-R", "--reflink=always"]
    };
    let ok = Cmd::new("cp")
        .args(flags.iter().copied())
        .arg(probe.join("src"))
        .arg(probe.join("dst"))
        .ok();
    fs::remove_dir_all(&probe)?;
    Ok(ok)
}

pub fn has_ext(name: &str, exts: &[&str]) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, e)| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

pub fn remove_file(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg(unix)]
pub fn symlink(src: &Path, dst: &Path) -> Result<()> {
    std::os::unix::fs::symlink(src, dst)
        .with_context(|| format!("cannot link {} to {}", dst.display(), src.display()))
}

#[cfg(not(unix))]
pub fn symlink(_src: &Path, _dst: &Path) -> Result<()> {
    bail!("links need a unix host; on Windows run lazy-tree inside WSL2")
}

pub fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim_end).filter(|l| !l.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn whole_directories_clone_without_cp() {
        let ct = clone_tree_fixture("whole");
        let (src, dst) = (ct.join("src"), ct.join("dst"));
        fs::write(src.join("top.txt"), "top\n").unwrap();
        clone_whole(&src, &dst).unwrap();
        assert_eq!(fs::read_to_string(dst.join("top.txt")).unwrap(), "top\n");
        assert_eq!(
            fs::read_to_string(dst.join(".bin/cli")).unwrap(),
            "cli\n",
            "nested files and relative links come along"
        );
        fs::write(dst.join("pkg/bin/cli.js"), "mine\n").unwrap();
        assert_eq!(
            fs::read_to_string(src.join("pkg/bin/cli.js")).unwrap(),
            "cli\n",
            "writing the clone leaves the source alone"
        );
        fs::remove_dir_all(&ct).unwrap();
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human_kb(512), "512K");
        assert_eq!(human_kb(2048), "2M");
        assert_eq!(human_kb(3 * 1_048_576), "3.0G");
    }

    #[test]
    fn normalizes_parent_components() {
        assert_eq!(
            normalize(Path::new("/a/b/../c/./d")),
            PathBuf::from("/a/c/d")
        );
    }

    #[test]
    fn clone_tree_refuses_existing() {
        let dir = std::env::temp_dir().join(format!("lt-fsx-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/f"), "x").unwrap();
        clone_tree(&dir.join("src"), &dir.join("dst")).unwrap();
        assert!(dir.join("dst/f").exists());
        assert!(clone_tree(&dir.join("src"), &dir.join("dst")).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    fn clone_tree_fixture(name: &str) -> PathBuf {
        let ct = std::env::temp_dir().join(format!("lt-fsx-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ct);
        fs::create_dir_all(ct.join("src/pkg/bin")).unwrap();
        fs::create_dir_all(ct.join("src/.bin")).unwrap();
        fs::write(ct.join("src/pkg/bin/cli.js"), "cli\n").unwrap();
        symlink(Path::new("../pkg/bin/cli.js"), &ct.join("src/.bin/cli")).unwrap();
        ct
    }

    #[test]
    fn wto_clone_tree() {
        let ct = clone_tree_fixture("clone-tree");
        let (src, dst) = (ct.join("src"), ct.join("dst"));
        let text = |p: &Path| fs::read_to_string(p).unwrap_or_default();
        assert!(clone_tree(&src, &dst).is_ok(), "clone succeeds");
        assert_eq!(text(&dst.join("pkg/bin/cli.js")), "cli\n", "content cloned");
        assert_eq!(
            fs::read_link(dst.join(".bin/cli")).unwrap(),
            PathBuf::from("../pkg/bin/cli.js"),
            "relative symlink kept relative"
        );
        assert_eq!(
            text(&dst.join(".bin/cli")),
            "cli\n",
            "relative symlink resolves in the clone"
        );
        fs::write(dst.join("pkg/bin/cli.js"), "mine\n").unwrap();
        assert_eq!(
            text(&src.join("pkg/bin/cli.js")),
            "cli\n",
            "writing the clone leaves the source alone"
        );
        assert!(
            clone_tree(&src, &dst).is_err(),
            "refuses an existing destination"
        );
        assert_eq!(
            text(&dst.join("pkg/bin/cli.js")),
            "mine\n",
            "existing destination untouched"
        );
        let dst2 = ct.join("dst2");
        assert!(
            clone_tree(&ct.join("nope"), &dst2).is_err(),
            "missing source fails"
        );
        let leftovers = entries(&ct)
            .iter()
            .any(|e| name_of(e).starts_with("dst2.tmp."));
        assert!(
            !exists_or_link(&dst2) && !leftovers,
            "failed clone leaves nothing"
        );
        fs::remove_dir_all(&ct).unwrap();
    }
}
