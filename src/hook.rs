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
}
