use crate::apply::{self, Options};
use crate::settings::DbMode;
use crate::{fsx, out, shellscan};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const BLOCK: i32 = 2;

pub fn target(payload: &str) -> Option<PathBuf> {
    let json: serde_json::Value = serde_json::from_str(payload).ok()?;
    let cmd = json.get("tool_input")?.get("command")?.as_str()?;
    let cwd = json
        .get("cwd")
        .and_then(|c| c.as_str())
        .filter(|c| !c.is_empty())
        .map_or_else(
            || std::env::current_dir().unwrap_or_default(),
            PathBuf::from,
        );
    Some(match shellscan::ddev_target(cmd)? {
        shellscan::Target::Dir(r) if !r.is_empty() => fsx::abs(&r, &cwd),
        _ => cwd,
    })
}

pub fn session_dir(payload: &str) -> Option<PathBuf> {
    let json: serde_json::Value = serde_json::from_str(payload).ok()?;
    if json.get("reason").and_then(|r| r.as_str()) == Some("clear") {
        return None;
    }
    let cwd = PathBuf::from(json.get("cwd")?.as_str()?);
    let root = crate::git::toplevel(&cwd)?;
    let managed = root.join(".ddev").is_dir() || crate::settings::config_file(&root).is_some();
    (managed && crate::git::is_linked_worktree(&root)).then_some(root)
}

pub fn session_end() -> i32 {
    let mut payload = String::new();
    if std::io::stdin()
        .take(shellscan::INPUT_CAP as u64)
        .read_to_string(&mut payload)
        .is_err()
    {
        return 0;
    }
    if let Some(root) = session_dir(&payload)
        && let Err(e) = crate::teardown::down(&root)
    {
        out::warn(&format!("lazy-tree down {}: {e:#}", root.display()));
    }
    0
}

const IN_WORKTREE: &str = "This repo uses lazy-tree and this checkout is a linked worktree. Use lazy-tree on your own initiative, without waiting to be asked:
- Run `lazy-tree up` here before the first build, test or database use, and again after a lockfile or .lazy-tree.toml changes. It is quick and safe to repeat. With DDEV, run `ddev start` after it.
- Reach the database with `lazy-tree db cli`, `db import`, `db dump` and `db port`, not with `ddev mysql`, `ddev import-db` or a fixed port.
- `lazy-tree db reclone` gives this worktree a fresh database in seconds.
- Do not install dependencies or copy a database by hand before `lazy-tree up` has run.";

const IN_PRIMARY: &str = "This repo uses lazy-tree, and this is the primary checkout. When work calls for a separate branch, parallel agents, a risky migration or a throwaway database, use a worktree with lazy-tree on your own initiative, without waiting to be asked:
1. `git worktree add ../<repo>-<task> -b <branch>`
2. In the new worktree: `lazy-tree up`, and with DDEV then `ddev start`.
3. When the work is merged or dropped: `lazy-tree rm --worktree` in that worktree.
Each worktree gets its own hostnames, dependencies and database without a full copy. `lazy-tree status` lists them. Small edits in this checkout need no worktree.";

const NOT_SET_UP: &str = "This DDEV project is not set up for lazy-tree, which is installed here. If the work calls for several git worktrees or parallel agents, suggest `lazy-tree init` to the user first: it lets worktrees share dependencies and gives each its own cheap database.";

const ADDED_WORKTREE: &str = "This repo uses lazy-tree. After the worktree exists, run `lazy-tree up` inside it before building, testing or using its database; with DDEV, then `ddev start`. Do not install dependencies or import a database by hand first.";

fn opted_in(root: &Path) -> bool {
    crate::settings::load(root)
        .ok()
        .flatten()
        .is_some_and(|s| s.flag("WTO_ENABLED"))
}

pub fn advice(cwd: &Path) -> Option<String> {
    let root = crate::git::toplevel(cwd)?;
    if apply::foreign_marker(&root).is_some() {
        return None;
    }
    if !opted_in(&root) {
        let ddev = root.join(".ddev").join("config.yaml").is_file();
        return ddev.then(|| NOT_SET_UP.to_string());
    }
    if !crate::git::is_linked_worktree(&root) {
        return Some(IN_PRIMARY.to_string());
    }
    let mode = crate::settings::load(&root).ok().flatten().map(|s| s.mode);
    let shared = matches!(mode, Some(DbMode::Primary | DbMode::PrimaryDdev));
    let migrations = if shared {
        "\n- Every worktree shares one database here. Before a migration or any change to data, run `lazy-tree ddev apply --db-mode image .` if .lazy-tree.toml has an [image] section; otherwise ask the user."
    } else {
        ""
    };
    Some(format!("{IN_WORKTREE}{migrations}"))
}

fn say_context(event: &str, text: &str) {
    let json = serde_json::json!({
        "hookSpecificOutput": {"hookEventName": event, "additionalContext": text}
    });
    out::say(&json.to_string());
}

fn read_payload() -> Option<serde_json::Value> {
    let mut payload = String::new();
    std::io::stdin()
        .take(shellscan::INPUT_CAP as u64)
        .read_to_string(&mut payload)
        .ok()?;
    serde_json::from_str(&payload).ok()
}

pub fn context() -> i32 {
    let Some(json) = read_payload() else {
        return 0;
    };
    let field = |k: &str| json.get(k).and_then(|v| v.as_str());
    let (Some(event), Some(cwd)) = (field("hook_event_name"), field("cwd")) else {
        return 0;
    };
    if let Some(text) = advice(Path::new(cwd)) {
        say_context(event, &text);
    }
    0
}

fn adds_worktree(payload: &str) -> Option<PathBuf> {
    let json: serde_json::Value = serde_json::from_str(payload).ok()?;
    let cmd = json.get("tool_input")?.get("command")?.as_str()?;
    let words: Vec<&str> = cmd.split_whitespace().collect();
    let adds = words.windows(2).any(|w| w == ["worktree", "add"]);
    let cwd = PathBuf::from(json.get("cwd")?.as_str()?);
    (adds && opted_in(&crate::git::toplevel(&cwd)?)).then_some(cwd)
}

pub fn run() -> i32 {
    let mut payload = String::new();
    let read = std::io::stdin()
        .take(shellscan::INPUT_CAP as u64)
        .read_to_string(&mut payload);
    if read.is_err() {
        return 0;
    }
    let adds = payload.contains("worktree") && adds_worktree(&payload).is_some();
    let ddev = payload.contains("ddev").then(|| target(&payload)).flatten();
    let Some(dir) = ddev else {
        if adds {
            say_context("PreToolUse", ADDED_WORKTREE);
        }
        return 0;
    };
    if !dir.is_dir() {
        let advice = if adds {
            "Run `git worktree add` as its own command first, then `lazy-tree up` and `ddev start` in the new worktree."
        } else {
            "Run ddev again as its own command with the folder written out: `cd /full/path && ddev start`."
        };
        out::warn(&format!(
            "cannot find {}, so ddev was not started. {advice}",
            dir.display()
        ));
        return BLOCK;
    }
    match apply::run(&dir, &Options::default()) {
        Ok(()) => 0,
        Err(e) => {
            out::warn(&format!(
                "refusing to run `ddev` in {}\n{e:#}",
                dir.display()
            ));
            BLOCK
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_end_ignores_clear_and_unmanaged_dirs() {
        let tmp = std::env::temp_dir().canonicalize().unwrap();
        let clear = serde_json::json!({"cwd": tmp, "reason": "clear"}).to_string();
        assert_eq!(session_dir(&clear), None);
        let plain = serde_json::json!({"cwd": tmp, "reason": "logout"}).to_string();
        assert_eq!(session_dir(&plain), None);
        assert_eq!(session_dir("not json"), None);
    }

    #[test]
    fn resolves_relative_cd_against_payload_cwd() {
        let tmp = std::env::temp_dir().canonicalize().unwrap();
        let payload =
            serde_json::json!({"cwd": tmp, "tool_input": {"command": "cd sub && ddev start"}})
                .to_string();
        assert_eq!(target(&payload), Some(tmp.join("sub")));
    }

    #[test]
    fn ignores_text_that_only_mentions_ddev() {
        let payload =
            serde_json::json!({"cwd": "/", "tool_input": {"command": "echo 'ddev start'"}})
                .to_string();
        assert_eq!(target(&payload), None);
    }

    fn targets(command: &str) -> bool {
        let payload =
            serde_json::json!({"cwd": "/x/myapp", "tool_input": {"command": command}}).to_string();
        target(&payload).is_some()
    }

    #[test]
    fn command_gating_real_invocation_vs_text_that_only_mentions_one() {
        assert!(targets("ddev start"), "ddev start matches");
        assert!(
            targets("cd /tmp && ddev restart"),
            "trailing ddev restart matches"
        );
        assert!(
            targets("ddev -d /x/myapp/wt/b/feature start"),
            "ddev -d PATH start matches"
        );
        assert!(
            !targets("ddev describe"),
            "unrelated ddev subcommand does not match"
        );
        assert!(
            !targets("git commit -m \"improve ddev -d parsing\""),
            "commit message mentioning ddev -d does not match"
        );
        assert!(
            !targets("echo \"ddev --directory /tmp start\""),
            "echo mentioning ddev --directory does not match"
        );
    }

    #[test]
    fn prose_inside_a_heredoc_and_quoted_text_is_inert() {
        let notes = "cat > /tmp/wto-test-notes.md <<'EOF'\nThe hook fires before a `cd <path> && ddev start` command actually runs.\nSee also `ddev start`, `ddev restart`, `ddev config`.\nEOF\necho wrote it";
        assert!(!targets(notes), "heredoc body mentioning ddev/cd is inert");
        let then_real = "cat > /tmp/wto-test-notes.md <<'EOF'\nddev start\nEOF\ncd /x/myapp/wt/a/feature && ddev start";
        assert!(
            targets(then_real),
            "a real command after an inert heredoc still matches"
        );
        assert!(
            !targets("echo 'run ddev start now'"),
            "single-quoted mention does not match"
        );
        assert!(
            !targets("echo \"run ddev start now\""),
            "double-quoted mention does not match"
        );
        assert!(
            !targets("echo \"before && ddev start after\""),
            "&& inside a quoted argument is not a separator"
        );
    }
}
