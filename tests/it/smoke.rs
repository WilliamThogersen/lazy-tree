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

#[test]
fn the_primarys_toml_wins_over_a_branchs_legacy_file() {
    let fx = Fx::new();
    let repo = fx.repo("myapp", "name: myapp\ntype: laravel\n");
    write(
        &repo.join(".ddev/worktree-optimizer.env"),
        "WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\n",
    );
    fx.commit_all(&repo, "legacy");
    let wt = fx.worktree(&repo, "wt/old-branch");
    write(&repo.join(".lazy-tree.toml"), "[db]\nmode = \"off\"\n");
    let status = fx.lt(&wt, &["status", "--json"]);
    assert!(
        status.ok() && !status.out.contains("primary-ddev"),
        "an old branch uses the primary's .lazy-tree.toml: {}",
        status.all()
    );
    write(
        &wt.join(".lazy-tree.toml"),
        "[db]\nmode = \"primary-ddev\"\n",
    );
    let status = fx.lt(&wt, &["status", "--json"]);
    assert!(
        status.out.contains("primary-ddev"),
        "a branch's own .lazy-tree.toml still wins: {}",
        status.all()
    );
}

#[test]
fn seed_files_missing_in_a_worktree_come_from_the_primary() {
    let fx = Fx::new();
    let repo = fx.repo("myapp", "name: myapp\ntype: laravel\n");
    let wt = fx.worktree(&repo, "wt/old-branch");
    write(&repo.join("db/skip-data.txt"), "orders\n");
    write(
        &repo.join(".lazy-tree.toml"),
        "[db]\nmode = \"image\"\n\n[image]\nsource = \"x\"\nskip_data_file = \"db/skip-data.txt\"\n",
    );
    fx.fake(
        "docker",
        "#!/bin/sh\ncase \"$1 $2\" in 'image inspect') echo sha256:1; exit 0 ;; 'network inspect') exit 0 ;; 'run -d') echo \"$*\" >> \"$HOME/runs\"; exit 0 ;; 'exec '*) exit 0 ;; esac\nexit 1\n",
    );
    let r = fx.lt(&wt, &["up"]);
    assert!(r.ok(), "up reads the primary's skip file: {}", r.all());
    assert!(
        read(&fx.path("home/runs")).contains("lt-myapp-old-branch-db"),
        "the worktree's database starts"
    );
}
