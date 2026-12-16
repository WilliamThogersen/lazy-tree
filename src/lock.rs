use crate::fsx;
use crate::proc::Cmd;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

const STALE_WITHOUT_PID_SECS: u64 = 60;
const RETRY: Duration = Duration::from_millis(10);
const HOLDER_CHECK: Duration = Duration::from_secs(1);

#[derive(Debug, PartialEq, Eq)]
pub enum LockError {
    Held,
    Unavailable,
}

#[derive(Debug)]
pub struct EntryLock {
    dir: PathBuf,
    released: bool,
}

impl EntryLock {
    pub fn release(mut self) {
        self.unlock();
    }

    fn unlock(&mut self) {
        if !self.released {
            let _ = fs::remove_dir_all(&self.dir);
            self.released = true;
        }
    }
}

impl Drop for EntryLock {
    fn drop(&mut self) {
        self.unlock();
    }
}

pub fn lock_path(entry: &Path) -> PathBuf {
    PathBuf::from(format!("{}.lock", entry.display()))
}

pub fn pid_alive(pid: u32) -> bool {
    let out = Cmd::new("kill").arg("-0").arg(pid.to_string()).run();
    match out {
        Ok(o) if o.ok() => true,
        Ok(o) => !o.err_text().to_lowercase().contains("no such process"),
        Err(_) => true,
    }
}

fn holder_dead(dir: &Path) -> bool {
    let pid = fs::read_to_string(dir.join("pid"))
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok());
    match pid {
        Some(p) => !pid_alive(p),
        None => fsx::age_secs(dir) > STALE_WITHOUT_PID_SECS,
    }
}

pub fn lock_entry(entry: &Path, wait_secs: u64) -> Result<EntryLock, LockError> {
    let dir = lock_path(entry);
    let deadline = Instant::now() + Duration::from_secs(wait_secs);
    let mut check_holder = Instant::now();
    loop {
        match fs::create_dir(&dir) {
            Ok(()) => {
                let _ = fs::write(dir.join("pid"), format!("{}\n", std::process::id()));
                return Ok(EntryLock {
                    dir,
                    released: false,
                });
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err(LockError::Unavailable),
        }
        if fsx::exists_or_link(&dir) && !dir.is_dir() {
            return Err(LockError::Unavailable);
        }
        let now = Instant::now();
        if now >= check_holder {
            check_holder = now + HOLDER_CHECK;
            if dir.is_dir() && holder_dead(&dir) {
                let _ = fs::remove_dir_all(&dir);
                continue;
            }
        }
        if now >= deadline {
            return Err(LockError::Held);
        }
        sleep(RETRY);
    }
}

pub fn wait_from_env(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_lock_is_held_and_released_on_drop() {
        let base = std::env::temp_dir().join(format!("lt-lock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let entry = base.join("e");
        let first = lock_entry(&entry, 0).unwrap();
        assert_eq!(lock_entry(&entry, 0).unwrap_err(), LockError::Held);
        drop(first);
        assert!(lock_entry(&entry, 0).is_ok());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_waiter_gets_the_lock_soon_after_it_is_released() {
        let base = std::env::temp_dir().join(format!("lt-lock-wait-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let entry = base.join("e");
        let first = lock_entry(&entry, 0).unwrap();
        let waited = std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                let start = Instant::now();
                lock_entry(&entry, 10).unwrap().release();
                start.elapsed()
            });
            sleep(Duration::from_millis(200));
            first.release();
            waiter.join().unwrap()
        });
        assert!(waited < Duration::from_millis(900), "waited {waited:?}");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn missing_parent_is_unavailable() {
        let entry = Path::new("/nonexistent-lazy-tree/x/e");
        assert_eq!(lock_entry(entry, 0).unwrap_err(), LockError::Unavailable);
    }

    #[test]
    fn a_lock_that_cannot_be_created_fails_at_once_without_waiting() {
        let start = std::time::Instant::now();
        let entry = Path::new("/nonexistent-lazy-tree/no-such-project/vendor-abcdefabcdef");
        assert_eq!(
            lock_entry(entry, 5).unwrap_err(),
            LockError::Unavailable,
            "a lock that cannot be created fails with Unavailable"
        );
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "a lock that cannot be created fails at once, no waiting: {:?}",
            start.elapsed()
        );
    }
}
