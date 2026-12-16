use crate::settings::{self, LEGACY_FILE, TOML_FILE};
use crate::{fsx, out, tomlmap};
use anyhow::{Result, bail};
use std::collections::BTreeMap;
use std::path::Path;

const LOCKS: [(&str, &str); 4] = [
    ("vendor", "composer.lock"),
    ("node_modules", "pnpm-lock.yaml"),
    ("node_modules", "yarn.lock"),
    ("node_modules", "package-lock.json"),
];

pub fn starter(root: &Path) -> String {
    let mut deps: Vec<String> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for (dir, lock) in LOCKS {
        if root.join(lock).is_file() && !seen.contains(&dir) {
            seen.push(dir);
            deps.push(format!("\"{dir}:{lock}\""));
        }
    }
    let shopware = crate::ddev::is_shopware(root);
    let mut out = format!(
        "[deps]\nshare = {}\ndirs = [{}]\n\n[files]\ncopy = [\".env.local\"]\n",
        !deps.is_empty(),
        deps.join(", ")
    );
    if shopware {
        out.push_str("link = [\"public/media\", \"public/thumbnail\"]\n\n[db]\nmode = \"primary-ddev\"\nenv_file = \".env.local\"\nenv_style = \"url\"\n");
    } else {
        out.push_str("\n[db]\nmode = \"off\"\n");
    }
    out
}

pub fn run(root: &Path, force: bool) -> Result<()> {
    let target = root.join(TOML_FILE);
    if target.exists() && !force {
        bail!(
            "{} already exists (use --force to overwrite)",
            target.display()
        );
    }
    let legacy = root.join(LEGACY_FILE);
    let text = if let Some(raw) = fsx::read_opt(&legacy) {
        let mut vars = BTreeMap::new();
        settings::apply_legacy(&raw, &mut vars);
        let converted = tomlmap::from_legacy(&vars)?;
        out::log(&format!(
            "converted {LEGACY_FILE} into {TOML_FILE}; the old file can be deleted once every branch has the new one"
        ));
        converted
    } else {
        starter(root)
    };
    std::fs::write(&target, &text)?;
    out::say_raw(&text);
    out::log(&format!("wrote {}", target.display()));
    crate::agents::write(root)
}
