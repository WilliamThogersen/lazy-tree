use crate::common::{Fx, read, write};

const CONFIG: &str = r#"enabled = true

[files]
copy = [".env.local"]

[domains]
hosts = { "shop.test" = "{{slug}}.shop.test", "api.shop.test" = "api-{{slug}}.shop.test" }
files = [".env.local", "config/tracked.yaml"]
"#;

#[test]
fn without_ddev_files_get_the_worktree_hosts_and_tracked_files_are_left_alone() {
    let fx = Fx::new();
    let repo = fx.path("plain");
    write(&repo.join(".lazy-tree.toml"), CONFIG);
    write(&repo.join(".gitignore"), ".env.local\n");
    write(
        &repo.join("config/tracked.yaml"),
        "url: https://shop.test\n",
    );
    fx.git(&repo, &["init", "-q"]);
    fx.commit_all(&repo, "init");
    write(
        &repo.join(".env.local"),
        "APP_URL=https://shop.test\nAPI=https://api.shop.test/v1\nCDN=https://cdn.shop.test\n",
    );
    let wt = fx.worktree(&repo, "wt/feature");
    let slug = fx.git(&wt, &["rev-parse", "--git-dir"]);
    let slug = slug.rsplit('/').next().unwrap().to_string();

    let run = fx.lt(&wt, &["up"]);
    assert!(run.ok(), "lazy-tree up succeeds: {}", run.all());
    assert_eq!(
        read(&wt.join(".env.local")),
        format!(
            "APP_URL=https://{slug}.shop.test\nAPI=https://api-{slug}.shop.test/v1\nCDN=https://cdn.shop.test\n"
        ),
        "the copied .env.local names the worktree's hosts, an unlisted host is kept"
    );
    assert_eq!(
        read(&wt.join("config/tracked.yaml")),
        "url: https://shop.test\n",
        "a tracked file is never rewritten"
    );
    assert!(
        run.all().contains("config/tracked.yaml is tracked by git"),
        "skipping a tracked file is explained: {}",
        run.all()
    );
    assert_eq!(
        read(&repo.join(".env.local")),
        "APP_URL=https://shop.test\nAPI=https://api.shop.test/v1\nCDN=https://cdn.shop.test\n",
        "the primary's own file is untouched"
    );

    let again = fx.lt(&wt, &["up"]);
    assert!(again.ok(), "a second run succeeds: {}", again.all());
    assert!(
        read(&wt.join(".env.local")).starts_with(&format!("APP_URL=https://{slug}.shop.test\n")),
        "a second run leaves the rewritten hosts as they are"
    );
}

#[test]
fn a_bad_domains_block_is_an_error() {
    let fx = Fx::new();
    let repo = fx.path("bad");
    write(
        &repo.join(".lazy-tree.toml"),
        "enabled = true\n\n[domains]\nfiles = [\"../outside\"]\n",
    );
    fx.git(&repo, &["init", "-q"]);
    fx.commit_all(&repo, "init");
    let wt = fx.worktree(&repo, "wt/feature");
    let run = fx.lt(&wt, &["up"]);
    assert!(!run.ok(), "a path outside the checkout is refused");
    assert!(
        run.all()
            .contains("[domains] files must be paths inside the checkout"),
        "{}",
        run.all()
    );
}
