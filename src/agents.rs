use crate::{git, out};
use anyhow::{Context, Result, bail};
use std::path::Path;

pub const GUIDE: &str = include_str!("../docs/agents.md");
const AGENTS_FILE: &str = "AGENTS.md";
const CLAUDE_FILE: &str = "CLAUDE.md";
const IMPORT: &str = "@AGENTS.md";
const MAX_BYTES: u64 = 1024 * 1024;

fn heading() -> &'static str {
    GUIDE.lines().next().unwrap_or_default()
}

pub fn upsert(text: &str) -> String {
    let head = heading();
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = lines.iter().position(|l| l.trim_end() == head) else {
        let body = text.trim_end();
        return if body.is_empty() {
            GUIDE.to_string()
        } else {
            format!("{body}\n\n{GUIDE}")
        };
    };
    let end = lines
        .iter()
        .skip(start + 1)
        .position(|l| l.starts_with("## ") || l.starts_with("# "))
        .map_or(lines.len(), |i| start + 1 + i);
    let mut out: Vec<String> = lines
        .get(..start)
        .unwrap_or_default()
        .iter()
        .map(|l| (*l).to_string())
        .collect();
    out.extend(GUIDE.trim_end().lines().map(str::to_string));
    let rest = lines.get(end..).unwrap_or_default();
    if !rest.is_empty() {
        out.push(String::new());
        out.extend(rest.iter().map(|l| (*l).to_string()));
    }
    format!("{}\n", out.join("\n"))
}

fn read_small(path: &Path) -> Result<String> {
    if !path.exists() {
        return Ok(String::new());
    }
    let len = std::fs::metadata(path)?.len();
    if len > MAX_BYTES {
        bail!("{} is larger than 1 MB, left alone", path.display());
    }
    std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

fn write_if_changed(path: &Path, before: &str, after: &str) -> Result<bool> {
    if before == after {
        return Ok(false);
    }
    std::fs::write(path, after).with_context(|| format!("writing {}", path.display()))?;
    Ok(true)
}

pub fn write(root: &Path) -> Result<()> {
    let agents = root.join(AGENTS_FILE);
    let before = read_small(&agents)?;
    if write_if_changed(&agents, &before, &upsert(&before))? {
        out::log(&format!(
            "wrote the lazy-tree section of {}",
            agents.display()
        ));
    }
    let claude = root.join(CLAUDE_FILE);
    let text = read_small(&claude)?;
    if text.contains(IMPORT) || text.contains(heading()) {
        return Ok(());
    }
    let after = if text.trim().is_empty() {
        format!("{IMPORT}\n")
    } else {
        format!("{}\n\n{IMPORT}\n", text.trim_end())
    };
    write_if_changed(&claude, &text, &after)?;
    out::log(&format!("{} now imports {AGENTS_FILE}", claude.display()));
    Ok(())
}

pub fn run(dir: &Path, write_files: bool) -> Result<()> {
    if !write_files {
        out::say_raw(GUIDE);
        return Ok(());
    }
    let root = git::toplevel(dir)
        .with_context(|| format!("not inside a git checkout: {}", dir.display()))?;
    write(&root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_to_an_existing_file() {
        let got = upsert("# Project\n\nBuild with make.\n");
        assert!(got.starts_with("# Project\n\nBuild with make.\n\n## Worktrees with lazy-tree\n"));
    }

    #[test]
    fn replaces_only_its_own_section() {
        let old = "# P\n\n## Worktrees with lazy-tree\n\nold text\n\n## Testing\n\nrun tests\n";
        let got = upsert(old);
        assert!(!got.contains("old text"));
        assert!(got.contains("lazy-tree up"));
        assert!(got.ends_with("## Testing\n\nrun tests\n"));
        assert_eq!(upsert(&got), got);
    }

    #[test]
    fn empty_file_gets_the_guide() {
        assert_eq!(upsert(""), GUIDE);
    }
}
