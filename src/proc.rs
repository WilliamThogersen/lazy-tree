use anyhow::{Context, Result, bail};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

pub const STDOUT_CAP: usize = 64 * 1024 * 1024;
pub const STDERR_TAIL: usize = 8 * 1024;
pub const SHORT: Duration = Duration::from_secs(60);
pub const CONTAINER_START: Duration = Duration::from_mins(10);
pub const LONG: Duration = Duration::from_hours(2);
pub const INTERACTIVE: Duration = Duration::from_hours(24);
const POLL: Duration = Duration::from_millis(20);
const FIRST_POLL: Duration = Duration::from_millis(1);
const READ_CHUNK: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub struct Cmd {
    program: OsString,
    args: Vec<OsString>,
    stdin: Option<Vec<u8>>,
    timeout: Duration,
    inherit: bool,
}

#[derive(Debug, Default)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == Some(0) && !self.timed_out
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim_end().to_string()
    }

    pub fn err_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_string()
    }
}

impl Cmd {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            stdin: None,
            timeout: SHORT,
            inherit: false,
        }
    }

    #[must_use]
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    #[must_use]
    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(bytes.into());
        self
    }

    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub fn inherit(mut self) -> Self {
        self.inherit = true;
        self
    }

    pub fn name(&self) -> String {
        self.program.to_string_lossy().into_owned()
    }

    fn command(&self) -> Command {
        let mut c = Command::new(&self.program);
        c.args(&self.args);
        c
    }

    pub fn run(&self) -> Result<Output> {
        let mut c = self.command();
        if self.inherit {
            c.stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit());
        } else {
            let input = if self.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            };
            c.stdin(input).stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        let mut child = c
            .spawn()
            .with_context(|| format!("cannot run {}", self.name()))?;
        let feeder = feed(&mut child, self.stdin.clone());
        let out = collect(&mut child, STDOUT_CAP, false);
        let err = collect(&mut child, STDERR_TAIL, true);
        let (status, timed_out) = wait(&mut child, self.timeout)?;
        if let Some(f) = feeder {
            let _ = f.join();
        }
        Ok(Output {
            code: status.and_then(|s| s.code()),
            stdout: join(out),
            stderr: join(err),
            timed_out,
        })
    }

    pub fn detach(&self) -> Result<()> {
        let mut c = self.command();
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        c.spawn()
            .map(|_| ())
            .with_context(|| format!("cannot run {}", self.name()))
    }

    pub fn ok(&self) -> bool {
        self.run().is_ok_and(|o| o.ok())
    }

    pub fn text(&self) -> Result<String> {
        let out = self.run()?;
        if out.timed_out {
            bail!(
                "{} timed out after {}s",
                self.name(),
                self.timeout.as_secs()
            );
        }
        if !out.ok() {
            bail!("{} failed: {}", self.name(), out.err_text());
        }
        Ok(out.text())
    }

    pub fn check(&self) -> Result<()> {
        self.text().map(|_| ())
    }
}

fn feed(child: &mut Child, input: Option<Vec<u8>>) -> Option<JoinHandle<()>> {
    let bytes = input?;
    let mut pipe = child.stdin.take()?;
    Some(thread::spawn(move || {
        let _ = pipe.write_all(&bytes);
    }))
}

fn collect(child: &mut Child, cap: usize, keep_tail: bool) -> Option<JoinHandle<Vec<u8>>> {
    let reader: Box<dyn Read + Send> = if keep_tail {
        Box::new(child.stderr.take()?)
    } else {
        Box::new(child.stdout.take()?)
    };
    Some(thread::spawn(move || read_capped(reader, cap, keep_tail)))
}

fn read_capped(mut reader: Box<dyn Read + Send>, cap: usize, keep_tail: bool) -> Vec<u8> {
    let mut kept: VecDeque<u8> = VecDeque::new();
    let mut chunk = vec![0u8; READ_CHUNK];
    while let Ok(n) = reader.read(&mut chunk) {
        let Some(read) = chunk.get(..n).filter(|r| !r.is_empty()) else {
            break;
        };
        if keep_tail {
            kept.extend(read);
            let excess = kept.len().saturating_sub(cap);
            kept.drain(..excess);
        } else if kept.len() < cap {
            let room = cap - kept.len();
            kept.extend(read.iter().take(room));
        }
    }
    kept.into_iter().collect()
}

fn join(handle: Option<JoinHandle<Vec<u8>>>) -> Vec<u8> {
    handle.and_then(|h| h.join().ok()).unwrap_or_default()
}

fn wait(child: &mut Child, timeout: Duration) -> Result<(Option<ExitStatus>, bool)> {
    let deadline = Instant::now() + timeout;
    let mut nap = FIRST_POLL;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return Ok((Some(status), false));
        }
        sleep(nap);
        nap = (nap * 2).min(POLL);
    }
    let _ = child.kill();
    let status = child.wait().ok();
    Ok((status, true))
}

pub fn pipe(from: &Cmd, to: &Cmd, timeout: Duration) -> Result<(Output, Output)> {
    let mut first = from.command();
    first
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut a = first
        .spawn()
        .with_context(|| format!("cannot run {}", from.name()))?;
    let link = a.stdout.take().context("no stdout to pipe")?;
    let mut second = to.command();
    second
        .stdin(Stdio::from(link))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut b = second
        .spawn()
        .with_context(|| format!("cannot run {}", to.name()))?;
    let a_err = collect(&mut a, STDERR_TAIL, true);
    let b_out = collect(&mut b, STDOUT_CAP, false);
    let b_err = collect(&mut b, STDERR_TAIL, true);
    let deadline = Instant::now() + timeout;
    let (b_status, b_timed) = wait(&mut b, timeout)?;
    let left = deadline.saturating_duration_since(Instant::now()).max(POLL);
    let (a_status, a_timed) = wait(&mut a, left)?;
    let first_out = Output {
        code: a_status.and_then(|s| s.code()),
        stdout: Vec::new(),
        stderr: join(a_err),
        timed_out: a_timed,
    };
    let second_out = Output {
        code: b_status.and_then(|s| s.code()),
        stdout: join(b_out),
        stderr: join(b_err),
        timed_out: b_timed,
    };
    Ok((first_out, second_out))
}

pub fn sh(script: &str) -> Cmd {
    Cmd::new("sh").arg("-c").arg(script)
}

pub fn on_path(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(program).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_stdout_and_code() {
        let out = sh("echo hi; exit 3").run().unwrap();
        assert_eq!(out.text(), "hi");
        assert_eq!(out.code, Some(3));
    }

    #[test]
    fn kills_at_timeout() {
        let out = sh("sleep 5")
            .timeout(Duration::from_millis(100))
            .run()
            .unwrap();
        assert!(out.timed_out);
    }

    #[test]
    fn keeps_only_stderr_tail() {
        let out = sh("head -c 20000 /dev/zero | tr '\\0' a >&2")
            .run()
            .unwrap();
        assert_eq!(out.stderr.len(), STDERR_TAIL);
    }

    #[test]
    fn feeds_stdin() {
        let out = Cmd::new("cat").stdin("abc").run().unwrap();
        assert_eq!(out.text(), "abc");
    }

    #[test]
    fn pipes_two_commands() {
        let (a, b) = pipe(&sh("printf 'x\\ny\\n'"), &Cmd::new("wc").arg("-l"), SHORT).unwrap();
        assert!(a.ok());
        assert_eq!(b.text().trim(), "2");
    }
}
