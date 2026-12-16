use crate::proc::{CONTAINER_START, Cmd, LONG, Output};
use anyhow::Result;
use std::thread::sleep;
use std::time::Duration;

pub fn cmd() -> Cmd {
    Cmd::new("docker")
}

pub fn available() -> bool {
    crate::proc::on_path("docker")
}

pub fn run(args: &[&str]) -> Result<Output> {
    cmd().args(args.iter().copied()).run()
}

pub fn ok(args: &[&str]) -> bool {
    cmd().args(args.iter().copied()).ok()
}

pub fn text(args: &[&str]) -> String {
    run(args)
        .ok()
        .filter(|o| !o.timed_out)
        .map_or_default(|o| o.text())
}

pub fn inspect(container: &str, format: &str) -> Option<String> {
    cmd()
        .args(["container", "inspect", "-f", format, container])
        .text()
        .ok()
}

pub fn exists(container: &str) -> bool {
    ok(&["container", "inspect", container])
}

pub fn running(container: &str) -> bool {
    inspect(container, "{{.State.Running}}").as_deref() == Some("true")
}

pub fn paused(container: &str) -> bool {
    inspect(container, "{{.State.Paused}}").as_deref() == Some("true")
}

pub fn start(container: &str) -> bool {
    cmd()
        .args(["start", container])
        .timeout(CONTAINER_START)
        .ok()
}

pub fn volume_exists(volume: &str) -> bool {
    ok(&["volume", "inspect", volume])
}

pub fn image_exists(image: &str) -> bool {
    ok(&["image", "inspect", image])
}

pub fn mysql(container: &str, db: &str, extra: &[&str], sql: &str) -> Result<Output> {
    cmd()
        .args(["exec", "-i", container, "mysql", "-uroot", "-proot", "-N"])
        .args(extra.iter().copied())
        .arg(db)
        .stdin(sql)
        .timeout(LONG)
        .run()
}

pub fn mysql_text(container: &str, db: &str, extra: &[&str], sql: &str) -> Option<String> {
    mysql(container, db, extra, sql)
        .ok()
        .filter(Output::ok)
        .map(|o| o.text())
}

pub fn wait_mysql(container: &str, secs: u64) -> bool {
    wait_until(secs, || {
        ok(&[
            "exec",
            container,
            "mysqladmin",
            "ping",
            "-uroot",
            "-proot",
            "--silent",
        ])
    })
}

const POLLS_PER_SECOND: u64 = 10;

pub fn wait_until(secs: u64, check: impl Fn() -> bool) -> bool {
    for _ in 0..secs.saturating_mul(POLLS_PER_SECOND) {
        if check() {
            return true;
        }
        sleep(Duration::from_millis(1000 / POLLS_PER_SECOND));
    }
    check()
}
