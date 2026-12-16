use crate::common::{Fx, read};

const FAKE_DOCKER: &str = r#"#!/usr/bin/env bash
echo "$*" >> "$(dirname "$0")/docker.log"
case "$*" in
  ps*) [ -f "$(dirname "$0")/containers" ] && cat "$(dirname "$0")/containers" ;;
  *Running*lt-myapp-feature-pg) echo true ;;
  *inspect*lt-myapp-feature-pg) echo x ;;
esac
exit 0
"#;

fn setup() -> (Fx, std::path::PathBuf, std::path::PathBuf) {
    let fx = Fx::new();
    fx.fake("docker", FAKE_DOCKER);
    let repo = fx.repo("myapp", "name: myapp\ntype: laravel\n");
    let wt = fx.worktree(&repo, "feature");
    (fx, repo, wt)
}

#[test]
fn down_stops_the_checkouts_containers_and_keeps_them() {
    let (fx, _repo, wt) = setup();
    std::fs::write(fx.path("bin/containers"), "lt-myapp-feature-pg\n").unwrap();
    let run = fx.lt(&wt, &["down"]);
    assert!(run.ok(), "down succeeds: {}", run.all());
    let log = read(&fx.path("bin/docker.log"));
    assert!(
        log.contains("stop lt-myapp-feature-pg"),
        "container stopped: {log}"
    );
    assert!(!log.contains("rm -f"), "nothing removed: {log}");
    assert!(
        log.contains(&format!("label=lazy-tree.worktree={}", wt.display())),
        "found by worktree label: {log}"
    );
}

#[test]
fn rm_refuses_the_primary_checkout() {
    let (fx, repo, _wt) = setup();
    let run = fx.lt(&repo, &["rm", "--worktree"]);
    assert!(!run.ok(), "rm on the primary fails");
    assert!(
        run.all().contains("primary checkout"),
        "says why: {}",
        run.all()
    );
    assert!(repo.is_dir(), "primary kept");
}

#[test]
fn rm_removes_containers_and_the_clean_worktree() {
    let (fx, repo, wt) = setup();
    std::fs::write(fx.path("bin/containers"), "lt-myapp-feature-pg\n").unwrap();
    let run = fx.lt(&repo, &["rm", "--worktree", &wt.display().to_string()]);
    assert!(run.ok(), "rm succeeds: {}", run.all());
    let log = read(&fx.path("bin/docker.log"));
    assert!(
        log.contains("rm -f -v lt-myapp-feature-pg"),
        "container and volumes removed: {log}"
    );
    assert!(!wt.exists(), "worktree removed");
    assert!(repo.is_dir(), "primary kept");
}

#[test]
fn rm_keeps_a_worktree_with_uncommitted_changes() {
    let (fx, _repo, wt) = setup();
    std::fs::write(fx.path("bin/containers"), "lt-myapp-feature-pg\n").unwrap();
    std::fs::write(wt.join("work.txt"), "unsaved\n").unwrap();
    let run = fx.lt(&wt, &["rm", "--worktree"]);
    assert!(!run.ok(), "rm refuses a dirty worktree");
    assert!(
        run.all().contains("work.txt"),
        "names the file: {}",
        run.all()
    );
    assert!(wt.join("work.txt").is_file(), "the change is still there");
    let log = std::fs::read_to_string(fx.path("bin/docker.log")).unwrap_or_default();
    assert!(
        !log.contains("rm -f"),
        "nothing removed before the refusal: {log}"
    );
}

#[test]
fn rm_removes_a_worktree_whose_only_extras_are_lazy_trees_own() {
    let (fx, repo, wt) = setup();
    std::fs::write(repo.join(".env"), "PRIMARY=1\n").unwrap();
    std::fs::write(wt.join(".env"), "DATABASE_URL=worktree\n").unwrap();
    std::fs::write(
        wt.join(".ddev/docker-compose.zz-worktree-ports.yaml"),
        "services: {}\n",
    )
    .unwrap();
    let run = fx.lt(&wt, &["rm", "--worktree"]);
    assert!(run.ok(), "rm succeeds: {}", run.all());
    assert!(!wt.exists(), "worktree removed");
    assert_eq!(
        read(&repo.join(".env")),
        "PRIMARY=1\n",
        "primary env untouched"
    );
}

#[test]
fn rm_keeps_a_worktree_with_changed_tracked_files() {
    let (fx, _repo, wt) = setup();
    std::fs::write(wt.join(".ddev/config.yaml"), "name: myapp\ntype: php\n").unwrap();
    let run = fx.lt(&wt, &["rm", "--worktree"]);
    assert!(!run.ok(), "rm refuses");
    assert!(
        run.all().contains(".ddev/config.yaml"),
        "names the change: {}",
        run.all()
    );
    assert!(wt.is_dir(), "worktree kept");
}
