use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

pub struct Run {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Run {
    fn from(o: &Output) -> Self {
        Self {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).trim_end().to_string(),
            err: String::from_utf8_lossy(&o.stderr).trim_end().to_string(),
        }
    }

    pub fn ok(&self) -> bool {
        self.code == 0
    }

    pub fn all(&self) -> String {
        format!("{}\n{}", self.out, self.err)
    }
}

pub struct Fx {
    pub root: PathBuf,
    pub bin: PathBuf,
    env: Vec<(String, String)>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub fn exe() -> &'static str {
    env!("CARGO_BIN_EXE_lazy-tree")
}

impl Fx {
    pub fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!("lt-it-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let root = fs::canonicalize(&base).unwrap();
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(root.join("home")).unwrap();
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let env = vec![
            ("PATH".to_string(), path),
            ("HOME".to_string(), root.join("home").display().to_string()),
            (
                "WTO_STORE_ROOT".to_string(),
                root.join("store").display().to_string(),
            ),
            ("WTO_QUIET".to_string(), "1".to_string()),
            (
                "WTO_DDEV_PROJECT_LIST".to_string(),
                root.join("project_list.yaml").display().to_string(),
            ),
            ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
            ("GIT_CONFIG_KEY_0".to_string(), "core.hooksPath".to_string()),
            ("GIT_CONFIG_VALUE_0".to_string(), "/dev/null".to_string()),
            ("GIT_AUTHOR_NAME".to_string(), "t".to_string()),
            ("GIT_AUTHOR_EMAIL".to_string(), "t@t.dk".to_string()),
            ("GIT_COMMITTER_NAME".to_string(), "t".to_string()),
            ("GIT_COMMITTER_EMAIL".to_string(), "t@t.dk".to_string()),
            ("LC_ALL".to_string(), "C".to_string()),
        ];
        let fx = Self { root, bin, env };
        fx.fake(
            "ddev",
            "#!/bin/sh\ncase \"$1\" in list) echo '{\"raw\":[]}' ;; esac\nexit 0\n",
        );
        fx
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    pub fn set_env(&mut self, key: &str, value: &str) {
        self.env.retain(|(k, _)| k != key);
        self.env.push((key.to_string(), value.to_string()));
    }

    pub fn unset_env(&mut self, key: &str) {
        self.env.retain(|(k, _)| k != key);
    }

    pub fn fake(&self, name: &str, script: &str) {
        let file = self.bin.join(name);
        fs::write(&file, script).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    pub fn fake_from(&self, name: &str, fixture: &str) {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fakes")
            .join(fixture);
        self.fake(name, &fs::read_to_string(src).unwrap());
    }

    fn command(&self, program: &str, cwd: &Path) -> Command {
        let mut c = Command::new(program);
        c.current_dir(cwd).env_clear();
        for (k, v) in &self.env {
            c.env(k, v);
        }
        if let Ok(tmp) = std::env::var("TMPDIR") {
            c.env("TMPDIR", tmp);
        }
        c
    }

    pub fn sh(&self, cwd: &Path, script: &str) -> Run {
        let o = self
            .command("sh", cwd)
            .args(["-c", script])
            .output()
            .unwrap();
        Run::from(&o)
    }

    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        let o = self.command("git", dir).args(args).output().unwrap();
        assert!(
            o.status.success(),
            "git {args:?} in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim_end().to_string()
    }

    pub fn repo(&self, name: &str, ddev_yaml: &str) -> PathBuf {
        let repo = self.path(name);
        fs::create_dir_all(repo.join(".ddev")).unwrap();
        fs::write(repo.join(".ddev").join("config.yaml"), ddev_yaml).unwrap();
        self.git(&repo, &["init", "-q"]);
        self.commit_all(&repo, "init");
        repo
    }

    pub fn commit_all(&self, repo: &Path, message: &str) {
        self.git(repo, &["add", "-A"]);
        self.git(repo, &["commit", "-q", "--allow-empty", "-m", message]);
    }

    pub fn worktree(&self, repo: &Path, rel: &str) -> PathBuf {
        let wt = repo.join(rel);
        if let Some(dir) = wt.parent() {
            fs::create_dir_all(dir).unwrap();
        }
        self.git(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &wt.display().to_string(),
            ],
        );
        wt
    }

    pub fn lt(&self, cwd: &Path, args: &[&str]) -> Run {
        let o = self.command(exe(), cwd).args(args).output().unwrap();
        Run::from(&o)
    }

    pub fn lt_stdin(&self, cwd: &Path, args: &[&str], input: &str) -> Run {
        let mut child = self
            .command(exe(), cwd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(mut stdin) = child.stdin.take() {
            std::io::Write::write_all(&mut stdin, input.as_bytes()).unwrap();
        }
        Run::from(&child.wait_with_output().unwrap())
    }

    pub fn apply(&self, dir: &Path) -> Run {
        self.lt(dir, &["ddev", "apply", &dir.display().to_string()])
    }
}

pub fn is_link(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

pub fn mode(p: &Path) -> u32 {
    fs::metadata(p).map_or(0, |m| m.permissions().mode() & 0o7777)
}

pub fn write(path: &Path, text: &str) {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(path, text).unwrap();
}

pub fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}
