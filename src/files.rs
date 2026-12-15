use crate::apply::Ctx;
use crate::{ddev, deps, fsx, git, mutagen, out, shopware};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn clone_marker(root: &Path, rel: &str) -> Option<PathBuf> {
    git::absolute_git_dir(root).map(|g| g.join("wto-cloned").join(rel.replace('/', "_")))
}

fn stage_path(dst: &Path) -> PathBuf {
    let parent = dst.parent().unwrap_or(dst);
    parent.join(format!(".{}.wto-tmp", fsx::name_of(dst)))
}

fn stage_entries(src: &Path, stage: &Path, keep: Option<&BTreeSet<String>>) -> Option<usize> {
    let mut skipped = 0;
    let Some(keep) = keep else {
        let copied = fsx::cp_clone(&src.join("."), &stage.join(""));
        return copied.then_some(0);
    };
    fs::create_dir_all(stage).ok()?;
    for entry in fsx::entries(src) {
        let name = fsx::name_of(&entry);
        if !name.starts_with('.') && !keep.contains(&name) {
            skipped += 1;
            continue;
        }
        if !fsx::cp_clone(&entry, &stage.join(&name)) {
            return None;
        }
    }
    Some(skipped)
}

pub fn clone_dir(src: &Path, dst: &Path, keep: Option<&BTreeSet<String>>) -> Option<usize> {
    let stage = stage_path(dst);
    fs::create_dir_all(dst.parent()?).ok()?;
    let _ = fs::remove_dir_all(&stage);
    let Some(skipped) = stage_entries(src, &stage, keep) else {
        let _ = fs::remove_dir_all(&stage);
        return None;
    };
    if !fsx::exists_or_link(dst) {
        let moved = fs::rename(&stage, dst).is_ok();
        if !moved {
            let _ = fs::remove_dir_all(&stage);
        }
        return moved.then_some(skipped);
    }
    for entry in fsx::entries(&stage) {
        let target = dst.join(fsx::name_of(&entry));
        if fsx::exists_or_link(&target) {
            continue;
        }
        if fs::rename(&entry, &target).is_err() {
            let _ = fs::remove_dir_all(&stage);
            return None;
        }
    }
    let _ = fs::remove_dir_all(&stage);
    Some(skipped)
}

fn copy_files(ctx: &Ctx, primary: &Path) {
    for rel in ctx.settings.list("WTO_COPY_FROM_PRIMARY") {
        let dst = ctx.root.join(&rel);
        if fsx::exists_or_link(&dst) {
            continue;
        }
        let src = primary.join(&rel);
        if !src.is_file() {
            out::log(&format!("no {rel} in the primary checkout — skipped"));
            continue;
        }
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::copy(&src, &dst).is_ok() {
            out::log(&format!("copied {rel} from the primary checkout"));
        }
    }
}

fn live_keep(ctx: &Ctx, primary: &Path, rel: &str) -> Option<BTreeSet<String>> {
    if rel != "public/theme" || !ddev::is_shopware(&ctx.root) {
        return None;
    }
    let live = shopware::live_theme_dirs(primary, &ctx.settings);
    if live.is_none() {
        out::log(&format!("live theme folders unknown, cloning all of {rel}"));
    }
    live
}

fn clone_one(ctx: &Ctx, primary: &Path, rel: &str) {
    let links = ctx.settings.list("WTO_LINK_TO_PRIMARY");
    if links.iter().any(|l| l == rel) {
        out::log(&format!("{rel} is in WTO_LINK_TO_PRIMARY, not cloned"));
        return;
    }
    let target = ctx.root.join(rel);
    if fsx::is_symlink(&target) {
        return;
    }
    let marker = clone_marker(&ctx.root, rel);
    if !primary.join(rel).is_dir() {
        out::log(&format!("no {rel} in the primary checkout, skipped"));
        return;
    }
    if fsx::has_real_files(&target) {
        if !marker.as_ref().is_some_and(|m| m.is_file()) {
            out::log(&format!("{rel} holds real files, left alone, NOT cloned"));
        }
        return;
    }
    let keep = live_keep(ctx, primary, rel);
    match clone_dir(&primary.join(rel), &target, keep.as_ref()) {
        Some(skipped) => {
            if let Some(m) = &marker {
                let _ = m.parent().map(fs::create_dir_all);
                let _ = fs::write(m, "");
            }
            if keep.is_some() {
                out::log(&format!(
                    "cloned {rel} from the primary checkout, only the live theme folders ({skipped} stale skipped)"
                ));
            } else {
                out::log(&format!("cloned {rel} from the primary checkout"));
            }
        }
        None => out::log(&format!(
            "could not clone {rel} from the primary checkout, will retry next run"
        )),
    }
}

fn link_one(ctx: &Ctx, primary: &Path, rel: &str) {
    let target = ctx.root.join(rel);
    if fsx::is_symlink(&target) {
        return;
    }
    if !primary.join(rel).is_dir() {
        out::log(&format!("no {rel} in the primary checkout — skipped"));
        return;
    }
    if fsx::has_real_files(&target) {
        out::log(&format!("{rel} holds real files — left alone, NOT shared"));
        return;
    }
    if target.is_dir() {
        for tracked in git::ls_files(&ctx.root, rel) {
            if !git::skip_worktree(&ctx.root, &tracked, true) {
                out::log(&format!("could not set skip-worktree on {tracked}"));
            }
        }
    }
    let _ = fs::remove_dir_all(&target);
    if let Some(parent) = target.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fsx::symlink(&primary.join(rel), &target).is_ok() {
        out::log(&format!("linked {rel} -> the primary checkout"));
    }
}

fn mounts_from_primary(ctx: &Ctx) -> Vec<String> {
    match ctx.settings.opt("WTO_MOUNT_FROM_PRIMARY") {
        Some(v) => v.split_whitespace().map(String::from).collect(),
        None if ctx.settings.mode == crate::settings::DbMode::PrimaryDdev
            && ctx.project_type == "shopware6" =>
        {
            vec!["public/theme".into()]
        }
        None => Vec::new(),
    }
}

fn mount_from_primary(ctx: &Ctx, primary: &Path, mounts: &mut Vec<String>) {
    for rel in mounts_from_primary(ctx) {
        let src = primary.join(&rel);
        if !src.is_dir() {
            out::log(&format!("no {rel} in the primary checkout — not mounted"));
            continue;
        }
        let local = ctx.root.join(&rel);
        if fsx::is_symlink(&local) {
            fsx::remove_file(&local);
        }
        let _ = fs::create_dir_all(&local);
        mutagen::ensure_ignore(&ctx.root, &rel);
        mounts.push(deps::mount(&src, &rel));
    }
}

pub fn from_primary(ctx: &Ctx, mounts: &mut Vec<String>) {
    if !ctx.is_worktree {
        return;
    }
    let primary = ctx.primary.clone();
    if primary == ctx.root {
        return;
    }
    copy_files(ctx, &primary);
    for rel in ctx.settings.list("WTO_CLONE_FROM_PRIMARY") {
        clone_one(ctx, &primary, &rel);
    }
    for rel in ctx.settings.list("WTO_LINK_TO_PRIMARY") {
        link_one(ctx, &primary, &rel);
    }
    mount_from_primary(ctx, &primary, mounts);
}
