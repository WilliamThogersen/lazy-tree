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

const REGISTRY_DOCKER: &str = r#"#!/bin/sh
echo "$*" >> "$HOME/calls"
has() { grep -qxF "$1" "$HOME/images" 2>/dev/null; }
for last; do :; done
case "$1 $2" in
  'image inspect') has "$last" && echo "sha256:$(echo "$last" | cksum | cut -d' ' -f1)" && exit 0 ;;
  'pull '*) echo "$last" >> "$HOME/images"; exit 0 ;;
  'rmi '*) grep -vxF "$2" "$HOME/images" > "$HOME/i"; mv "$HOME/i" "$HOME/images"; exit 0 ;;
  'commit '*) echo "$last" >> "$HOME/images"; exit 0 ;;
  'run --rm') case "$*" in *' ls /dump') echo app.t-schema.sql ;; esac; exit 0 ;;
  'exec '*) echo empty; exit 0 ;;
  'network '*|'run '*|'rm '*|'stop '*|'start '*) exit 0 ;;
esac
exit 1
"#;

fn image_repo(fx: &Fx, extra: &str) -> std::path::PathBuf {
    let repo = fx.repo("myapp", "name: myapp\ntype: laravel\n");
    write(
        &repo.join(".lazy-tree.toml"),
        &format!(
            "[db]\nmode = \"image\"\n\n[image]\nsource = \"reg/dump:1\"\nsource_dir = \"/dump\"\n{extra}"
        ),
    );
    fx.fake("docker", REGISTRY_DOCKER);
    repo
}

fn calls(fx: &Fx, needle: &str) -> usize {
    read(&fx.path("home/calls"))
        .lines()
        .filter(|l| l.contains(needle))
        .count()
}

#[test]
fn a_second_worktree_never_pulls_the_dump_again() {
    let fx = Fx::new();
    let repo = image_repo(&fx, "");
    for name in ["wt/one", "wt/two"] {
        let wt = fx.worktree(&repo, name);
        let r = fx.lt(&wt, &["up"]);
        assert!(r.ok(), "up in {name}: {}", r.all());
    }
    assert_eq!(
        calls(&fx, "pull -q reg/dump:1"),
        1,
        "the dump is pulled once"
    );
    assert_eq!(calls(&fx, "commit "), 1, "the seed is built once");
}

#[test]
fn a_reseed_replaces_the_waiting_spares() {
    let fx = Fx::new();
    let repo = image_repo(&fx, "spare = 2\n");
    let script = REGISTRY_DOCKER.replace(
        "\"sha256:$(echo",
        "\"sha256:$(case $last in (lazy-tree/*) grep -c ^commit \"$HOME/calls\" ;; esac)$(echo",
    );
    fx.fake("docker", &script);
    assert!(fx.lt(&repo, &["db", "reseed"]).ok(), "first seed");
    let before = calls(&fx, "rm -f -v lt-spare-");
    let r = fx.lt(&repo, &["db", "reseed"]);
    assert!(r.ok(), "second seed: {}", r.all());
    assert!(
        calls(&fx, "rm -f -v lt-spare-") > before,
        "spares on the old data are removed"
    );
    assert!(
        calls(&fx, "--name lt-spare-") >= 2,
        "as many new spares as the config asks for start on the new seed"
    );
}

fn context_of(fx: &Fx, cwd: &std::path::Path, event: &str) -> String {
    let payload = serde_json::json!({"hook_event_name": event, "cwd": cwd}).to_string();
    let r = fx.lt_stdin(cwd, &["hook", "--context"], &payload);
    assert_eq!(r.code, 0, "the context hook never fails: {}", r.all());
    if r.out.trim().is_empty() {
        return String::new();
    }
    let json: serde_json::Value = serde_json::from_str(&r.out).expect("hook prints JSON");
    let body = &json["hookSpecificOutput"];
    assert_eq!(body["hookEventName"], event);
    body["additionalContext"]
        .as_str()
        .expect("text")
        .to_string()
}

#[test]
fn agents_are_told_to_use_lazy_tree_without_being_asked() {
    let fx = Fx::new();
    let repo = fx.repo("myapp", "name: myapp\ntype: laravel\n");
    assert!(
        context_of(&fx, &repo, "SessionStart").contains("lazy-tree init"),
        "a DDEV repo without a config gets a suggestion"
    );
    write(&repo.join(".lazy-tree.toml"), "[db]\nmode = \"off\"\n");
    fx.commit_all(&repo, "config");
    let wt = fx.worktree(&repo, "wt/task");
    assert!(
        context_of(&fx, &repo, "SessionStart").contains("git worktree add"),
        "the primary learns how to start a worktree"
    );
    for event in ["SessionStart", "SubagentStart"] {
        assert!(
            context_of(&fx, &wt, event).contains("Run `lazy-tree up` here"),
            "{event} in a worktree says to run lazy-tree up"
        );
    }
    write(
        &wt.join(".lazy-tree.toml"),
        "[db]\nmode = \"primary-ddev\"\n",
    );
    assert!(
        context_of(&fx, &wt, "SessionStart").contains("--db-mode image"),
        "a shared database comes with a warning about migrations"
    );
    write(&wt.join(".lazy-tree-ignore"), "");
    assert_eq!(
        context_of(&fx, &wt, "SessionStart"),
        "",
        "a checkout of another tool is left alone"
    );
    let plain = fx.path("plain");
    std::fs::create_dir_all(&plain).expect("mkdir");
    assert_eq!(
        context_of(&fx, &plain, "SessionStart"),
        "",
        "no repo, no text"
    );
}

#[test]
fn adding_a_worktree_reminds_the_agent_of_lazy_tree_up() {
    let fx = Fx::new();
    let repo = fx.repo("myapp", "name: myapp\ntype: laravel\n");
    write(&repo.join(".lazy-tree.toml"), "[db]\nmode = \"off\"\n");
    let run = |command: &str| {
        let payload =
            serde_json::json!({"cwd": repo, "tool_input": {"command": command}}).to_string();
        fx.lt_stdin(&repo, &["hook"], &payload)
    };
    let r = run("git worktree add ../x -b x");
    assert!(
        r.code == 0 && r.out.contains("additionalContext") && r.out.contains("lazy-tree up"),
        "a reminder, and no permission decision: {}",
        r.all()
    );
    assert!(!r.out.contains("permissionDecision"));
    assert_eq!(
        run("git worktree list").out,
        "",
        "other commands are silent"
    );
    let r = run("git worktree add ../y -b y && cd ../y && ddev start");
    assert!(
        r.code == 2 && r.err.contains("as its own command first"),
        "a chained start is stopped with the way to do it: {}",
        r.all()
    );
}

const RACY_RENAME_DOCKER: &str = r#"#!/bin/sh
case "$1 $2" in
  'image inspect') echo sha256:1; exit 0 ;;
  'rename '*)
    [ -e "$HOME/spares/$2" ] || exit 1
    sleep 0.2
    rm -f "$HOME/spares/$2"
    echo "$2" >> "$HOME/claimed"
    exit 0 ;;
  'network '*|'run '*|'exec '*) exit 0 ;;
esac
exit 1
"#;

#[test]
fn two_worktrees_never_take_the_same_spare() {
    let mut fx = Fx::new();
    fx.unset_env("WTO_QUIET");
    let repo = image_repo(&fx, "spare = true\n");
    fx.fake("docker", RACY_RENAME_DOCKER);
    let name = fx.lt(&repo, &["db", "sizes"]).err;
    let tag = name
        .split_whitespace()
        .find(|w| w.starts_with("lazy-tree/myapp-seed:"))
        .expect("the seed tag")
        .trim_end_matches(':');
    let spare = format!("lt-spare-{}", tag.replace(['/', ':'], "-"));
    write(&fx.path("home/spares").join(&spare), "");
    let trees = [fx.worktree(&repo, "wt/one"), fx.worktree(&repo, "wt/two")];
    std::thread::scope(|scope| {
        for wt in &trees {
            scope.spawn(|| assert!(fx.lt(wt, &["up"]).ok(), "up in {}", wt.display()));
        }
    });
    assert_eq!(read(&fx.path("home/claimed")).lines().count(), 1);
}

#[test]
fn a_worktree_drops_router_config_copied_from_the_primary() {
    let fx = Fx::new();
    let repo = fx.repo("myapp", "name: myapp\ntype: laravel\n");
    write(&repo.join(".lazy-tree.toml"), "[db]\nmode = \"off\"\n");
    let wt = fx.worktree(&repo, "wt/task");
    let routes = wt.join(".ddev/traefik/config");
    write(&routes.join("myapp.yaml"), "#ddev-generated\nhttp:\n");
    write(&routes.join("myapp-task.yaml"), "#ddev-generated\nhttp:\n");
    write(&routes.join("custom.yaml"), "http:\n");
    write(
        &repo.join(".ddev/traefik/config/old.yaml"),
        "#ddev-generated\n",
    );
    assert!(fx.apply(&wt).ok() && fx.apply(&repo).ok());
    assert!(!routes.join("myapp.yaml").exists(), "the copy is gone");
    assert!(
        routes.join("myapp-task.yaml").exists() && routes.join("custom.yaml").exists(),
        "its own routes and hand-written ones stay"
    );
    assert!(
        repo.join(".ddev/traefik/config/old.yaml").exists(),
        "the primary is never touched"
    );
}
