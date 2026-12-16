use crate::apply::{self, Options};
use crate::{fsx, out, shellscan};
use std::io::Read;
use std::path::PathBuf;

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

pub fn run() -> i32 {
    let mut payload = String::new();
    let read = std::io::stdin()
        .take(shellscan::INPUT_CAP as u64)
        .read_to_string(&mut payload);
    if read.is_err() || !payload.contains("ddev") {
        return 0;
    }
    let Some(dir) = target(&payload) else {
        return 0;
    };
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
