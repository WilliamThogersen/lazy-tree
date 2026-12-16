use crate::common::{Fx, read, write};

#[test]
fn harness_builds_a_repo_with_a_linked_worktree() {
    let fx = Fx::new();
    let repo = fx.repo("myapp", "name: myapp\ntype: laravel\n");
    let wt = fx.worktree(&repo, "wt/a/feature");
    assert!(
        wt.join(".git").is_file(),
        "a linked worktree has a .git file"
    );
    let run = fx.lt(&wt, &["--version"]);
    assert!(run.ok(), "{}", run.all());
    assert!(run.out.starts_with("lazy-tree "));
}

#[test]
fn init_writes_the_agent_guide_once() {
    let fx = Fx::new();
    let repo = fx.path("plain");
    std::fs::create_dir_all(&repo).expect("mkdir");
    fx.git(&repo, &["init", "-q"]);
    write(&repo.join("CLAUDE.md"), "# Plain\n");
    assert!(fx.lt(&repo, &["init"]).ok(), "init succeeds");
    let agents = read(&repo.join("AGENTS.md"));
    assert!(
        agents.contains("## Worktrees with lazy-tree"),
        "AGENTS.md has the guide"
    );
    assert!(agents.contains("lazy-tree up"), "guide names lazy-tree up");
    let claude = read(&repo.join("CLAUDE.md"));
    assert!(
        claude.starts_with("# Plain\n") && claude.contains("@AGENTS.md"),
        "CLAUDE.md imports AGENTS.md: {claude}"
    );
    assert!(
        fx.lt(&repo, &["agents", "--write"]).ok(),
        "agents --write succeeds"
    );
    assert_eq!(
        read(&repo.join("AGENTS.md")),
        agents,
        "second write changes nothing"
    );
    assert_eq!(read(&repo.join("CLAUDE.md")), claude, "import added once");
}
