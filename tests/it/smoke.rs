use crate::common::Fx;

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
