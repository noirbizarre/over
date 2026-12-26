use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use clap::Args;
use walkdir::WalkDir;

use crate::overlays::{self, Repository};
use crate::ui;
use crate::ui::{emojis, style};
use crate::utils::short_path;

use super::{
    CLI, discover_repo, get_overlay_config, main_repo_root, repo_relative_path, select_overlay,
};

#[derive(Args, Debug)]
pub struct Params {
    #[command(flatten)]
    target: crate::cli::common::TargetRoot,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    let git_repo = discover_repo()?;
    let repo_root = main_repo_root(&git_repo)?;
    let workdir = git_repo
        .workdir()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| repo_root.clone());
    let is_worktree = git_repo.is_worktree();
    let is_bare = git_repo.is_bare();

    let home = cli.resolve_home()?;
    let over_repo = Repository::new(home);

    let root = args.target.resolve()?;
    // The association when there is one, else inferred as `add` and `mount` do.
    let overlay = match get_overlay_config(&git_repo)? {
        Some(name) => over_repo.get(&name)?,
        None => {
            let (repo, git_path, root) = (
                over_repo.clone(),
                git_repo.path().to_path_buf(),
                root.clone(),
            );
            tokio::task::spawn_blocking(move || {
                select_overlay(
                    &repo,
                    &git2::Repository::open(git_path)?,
                    None,
                    &root,
                    super::Inspection {
                        sudo: false,
                        dry_run: true,
                    },
                )
            })
            .await?
            .context("no overlay configured; run `over git mount` first")?
        }
    };
    let policy = std::sync::Arc::new(crate::overlays::ignore::SourcePolicy::new(
        &over_repo.root,
        &overlay,
    )?);

    // Use the main repo root (not worktree) for overlay path computation
    let rel_path = repo_relative_path(&over_repo, &overlay, &root, &repo_root, Default::default())?;

    ui::info(format!(
        "{} {} {}",
        emojis::PACKAGE,
        style::heading("Repository:"),
        style::repository(short_path(&repo_root.to_string_lossy())),
    ));
    if is_worktree {
        ui::info(format!(
            "  {} {}",
            style::key("Worktree:"),
            style::path(short_path(&workdir.to_string_lossy())),
        ));
    } else if is_bare {
        ui::info(format!(
            "  {} {}",
            style::key("Mode:"),
            style::mode("worktree workspace (bare)"),
        ));
    }
    ui::info(format!(
        "  {} {} {}",
        style::key("Overlay:"),
        style::overlay(&overlay.name),
        style::path(format!("({})", short_path(&overlay.root.to_string_lossy()))),
    ));
    ui::info(format!(
        "  {} {}",
        style::key("Relative path:"),
        style::path(rel_path.display()),
    ));
    ui::info("");

    // ── Overlay-managed files in worktree ────────────────────────────────
    // Walk the repo working tree, find symlinks pointing into the overlay root.

    let overlay_root_canonical = if overlay.root.exists() {
        overlay.root.canonicalize()?
    } else {
        overlay.root.clone()
    };

    // `WalkDir` is synchronous disk I/O, hence `spawn_blocking` rather than
    // walking directly inside this `async fn`.
    let blocking_workdir = workdir.clone();
    let blocking_overlay_root = overlay_root_canonical.clone();
    let blocking_policy = policy.clone();
    let source = overlay.root.clone();
    let mut managed_files = tokio::task::spawn_blocking(move || {
        find_managed_files(
            &blocking_workdir,
            &blocking_overlay_root,
            &source,
            &blocking_policy,
        )
    })
    .await??;

    // ── Overlay files not applied here ───────────────────────────────────
    // Walk the overlay directory for the relative path, find files without
    // corresponding symlinks in the worktree.

    let overlay_subdir = overlay.root.join(&rel_path);
    let ctx = crate::exec::Context::builder()
        .read_only(true)
        .root(root)
        .repository(over_repo)
        .overlay(overlay.clone())
        .build();
    let ctx = ctx.resolve_data()?;
    let routing = overlay.resolve_mappings(&ctx)?;
    let desired = crate::desired::DesiredTree::build_own(&ctx, &overlay)?;
    let checkout_entries: Vec<_> = desired
        .entries()
        .iter()
        .filter(|entry| entry.intent.is_virtual_checkout())
        .cloned()
        .collect();
    let checkout_workdir = routing.target_for(&routing.logical_path_for(&workdir)?);
    let checkout_files = tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
        let mut files = Vec::new();
        for entry in &checkout_entries {
            let crate::desired::Provenance::Overlay { source, .. } = &entry.provenance else {
                continue;
            };
            // Tracked paths that exist in the checkout are the applied ones; listing
            // the checkout would also read every repository nested inside it.
            let (repo, managed) =
                crate::materialize::virtual_checkout::git::discover_source(source)?;
            let scope = entry.intent.checkout_scope();
            let head = crate::materialize::virtual_checkout::git::base_tree(&repo, None)?;
            for path in crate::materialize::virtual_checkout::git::scoped_entries(
                &repo, &head, &managed, &scope,
            )?
            .into_keys()
            {
                let applied = entry.target.join(path);
                if applied.symlink_metadata().is_ok()
                    && let Ok(relative) = applied.strip_prefix(&checkout_workdir)
                {
                    files.push(relative.display().to_string());
                }
            }
        }
        Ok(files)
    })
    .await??;
    managed_files.extend(checkout_files);
    managed_files.sort();
    managed_files.dedup();
    let unapplied_files = if overlay_subdir.exists() {
        let blocking_repo_root = routing.target_for(&rel_path);
        let blocking_overlay_root = overlay_root_canonical.clone();
        let source = overlay.root.clone();
        tokio::task::spawn_blocking(move || {
            find_unapplied_files_routed(
                &overlay_subdir,
                &blocking_repo_root,
                &blocking_overlay_root,
                Some((&routing, &source)),
                desired.entries(),
                &policy,
            )
        })
        .await??
    } else {
        Vec::new()
    };

    // ── Display results ──────────────────────────────────────────────────

    if managed_files.is_empty() && unapplied_files.is_empty() {
        ui::info(format!(
            "  {} {}",
            emojis::checkmark(),
            style::white("No overlay-managed files found"),
        ));
        return Ok(());
    }

    if !managed_files.is_empty() {
        ui::info(format!(
            "{} {} ({})",
            emojis::LINK,
            style::heading("Managed files"),
            managed_files.len(),
        ));
        for file in &managed_files {
            ui::info(format!("  {} {}", emojis::checkmark(), style::path(file)));
        }
    }

    if !unapplied_files.is_empty() {
        if !managed_files.is_empty() {
            ui::info("");
        }
        ui::info(format!(
            "{} {} ({})",
            emojis::PACKAGE,
            style::heading("Overlay files not applied"),
            unapplied_files.len(),
        ));
        for file in &unapplied_files {
            ui::info(format!("  {} {}", style::yellow("?"), style::path(file)));
        }
    }

    Ok(())
}

/// Walk the repo working tree, find symlinks pointing into the overlay root.
fn find_managed_files(
    workdir: &Path,
    overlay_root_canonical: &Path,
    source: &Path,
    policy: &crate::overlays::ignore::SourcePolicy,
) -> Result<Vec<String>> {
    let mut managed_files = Vec::new();
    for entry in WalkDir::new(workdir)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| {
            // Skip .git directory
            e.file_name() != ".git"
        })
    {
        // A partial walk must not be reported as a complete, healthy status.
        let entry = entry.with_context(|| format!("inspect {}", workdir.display()))?;
        let path = entry.path();
        if entry.file_type().is_symlink() {
            let target =
                fs::read_link(path).with_context(|| format!("read link {}", path.display()))?;
            let target_canonical = if target.is_absolute() {
                canonicalize_or_missing(&target)?
            } else {
                target.clone()
            };
            if target_canonical.starts_with(overlay_root_canonical)
                && target_canonical
                    .strip_prefix(overlay_root_canonical)
                    .is_ok_and(|relative| policy.includes(&source.join(relative), path.is_dir()))
                && let Ok(rel) = path.strip_prefix(workdir)
            {
                managed_files.push(rel.display().to_string());
            }
        }
    }
    Ok(managed_files)
}

/// Walk the overlay directory for the relative path, find files without
/// corresponding symlinks in the worktree.
fn find_unapplied_files_routed(
    overlay_subdir: &Path,
    repo_root: &Path,
    overlay_root_canonical: &Path,
    routing: Option<(&crate::overlays::mapping::ResolvedMappings, &Path)>,
    entries: &[crate::desired::DesiredEntry],
    policy: &crate::overlays::ignore::SourcePolicy,
) -> Result<Vec<String>> {
    let mut unapplied_files = Vec::new();
    for entry in WalkDir::new(overlay_subdir)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| policy.includes(entry.path(), entry.file_type().is_dir()))
    {
        let entry = entry.with_context(|| format!("inspect {}", overlay_subdir.display()))?;
        let path = entry.path();
        if path.is_file()
            && !is_overlay_descriptor(path)
            && let Ok(rel) = path.strip_prefix(overlay_subdir)
        {
            // Check the main repo root (not worktree) since overlays are
            // symlinked into the main repo root.
            let check_path = if let Some((routing, source)) = routing {
                let Ok(logical) = path.strip_prefix(source) else {
                    continue;
                };
                let destination = routing.target_for(logical);
                if !destination.starts_with(repo_root) {
                    continue;
                }
                destination
            } else {
                repo_root.join(rel)
            };
            let is_linked = is_symlink_to(&check_path, path, overlay_root_canonical)?
                || entries.iter().any(|entry| {
                    entry.intent.is_virtual_checkout()
                        && crate::stage::owns(entry, &check_path)
                        && check_path.is_file()
                });
            if !is_linked && let Ok(relative) = check_path.strip_prefix(repo_root) {
                unapplied_files.push(relative.display().to_string());
            }
        }
    }
    Ok(unapplied_files)
}

// Dangling links are valid status inputs; denied access is not evidence of absence.
fn canonicalize_or_missing(path: &Path) -> Result<std::path::PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(error) => Err(error).with_context(|| format!("resolve {}", path.display())),
    }
}

/// Check if a path is a symlink pointing to (or under) a file in the overlay.
fn is_symlink_to(
    worktree_path: &Path,
    overlay_file: &Path,
    overlay_root_canonical: &Path,
) -> Result<bool> {
    match fs::symlink_metadata(worktree_path) {
        Ok(metadata) if metadata.is_symlink() => {}
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(error).with_context(|| format!("inspect {}", worktree_path.display()));
        }
    }
    let target = fs::read_link(worktree_path)
        .with_context(|| format!("read link {}", worktree_path.display()))?;
    let target_resolved = if target.is_absolute() {
        canonicalize_or_missing(&target)?
    } else {
        target
    };
    if target_resolved == overlay_file || target_resolved == canonicalize_or_missing(overlay_file)?
    {
        return Ok(true);
    }
    Ok(
        match (
            target_resolved.strip_prefix(overlay_root_canonical),
            overlay_file.strip_prefix(overlay_root_canonical),
        ) {
            (Ok(target_rel), Ok(overlay_rel)) => target_rel == overlay_rel,
            _ => false,
        },
    )
}

/// Check if a path is an overlay descriptor file (e.g., `over.yml`, `over.yaml`, `over.toml`).
fn is_overlay_descriptor(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    stem == overlays::BASENAME && overlays::EXTENSIONS.contains(&ext)
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use rstest::rstest;
    use std::path::PathBuf;

    #[allow(unused_imports)]
    use symlink::symlink_file;

    // ── is_overlay_descriptor ────────────────────────────────────────────

    #[rstest]
    #[case("over.yml", true)]
    #[case("over.yaml", true)]
    #[case("over.toml", true)]
    fn known_overlay_descriptor_extensions_are_detected(
        #[case] name: &str,
        #[case] expected: bool,
    ) {
        assert_eq!(is_overlay_descriptor(Path::new(name)), expected);
    }

    #[rstest]
    #[case("over.json")]
    #[case("over.txt")]
    #[case("config.yml")]
    #[case("overlay.yaml")]
    #[case("over")]
    #[case(".yml")]
    fn non_descriptor_names_are_not_flagged_as_overlay_descriptors(#[case] name: &str) {
        assert!(!is_overlay_descriptor(Path::new(name)));
    }

    #[test]
    fn overlay_descriptor_detection_ignores_leading_path_components() {
        assert!(is_overlay_descriptor(Path::new("some/deep/path/over.yml")));
        assert!(!is_overlay_descriptor(Path::new(
            "some/deep/path/readme.md"
        )));
    }

    // ── is_symlink_to ────────────────────────────────────────────────────

    #[test]
    fn regular_file_is_never_considered_a_symlink_to_overlay() {
        let td = TempDir::new().unwrap();
        td.child("regular.txt").write_str("hello").unwrap();

        assert!(
            !is_symlink_to(
                &td.path().join("regular.txt"),
                &PathBuf::from("/some/overlay/file"),
                &PathBuf::from("/some/overlay"),
            )
            .unwrap()
        );
    }

    #[test]
    fn missing_path_is_not_treated_as_a_symlink_to_overlay() {
        let td = TempDir::new().unwrap();

        assert!(
            !is_symlink_to(
                &td.path().join("does_not_exist"),
                &PathBuf::from("/some/overlay/file"),
                &PathBuf::from("/some/overlay"),
            )
            .unwrap()
        );
    }

    #[test]
    fn symlink_pointing_directly_at_overlay_file_is_recognized() {
        let td = TempDir::new().unwrap();
        let overlay_dir = td.child("overlay");
        overlay_dir.create_dir_all().unwrap();
        let overlay_file = overlay_dir.child("config.txt");
        overlay_file.write_str("content").unwrap();

        let worktree_dir = td.child("worktree");
        worktree_dir.create_dir_all().unwrap();
        let link_path = worktree_dir.path().join("config.txt");

        symlink::symlink_file(overlay_file.path(), &link_path).unwrap();

        let overlay_root_canonical = overlay_dir.path().canonicalize().unwrap();
        assert!(
            is_symlink_to(
                &link_path,
                &overlay_file.path().canonicalize().unwrap(),
                &overlay_root_canonical,
            )
            .unwrap()
        );
    }

    #[test]
    fn symlink_pointing_outside_overlay_is_not_recognized() {
        let td = TempDir::new().unwrap();
        let overlay_dir = td.child("overlay");
        overlay_dir.create_dir_all().unwrap();
        let overlay_file = overlay_dir.child("config.txt");
        overlay_file.write_str("content").unwrap();

        let other_dir = td.child("other");
        other_dir.create_dir_all().unwrap();
        let other_file = other_dir.child("config.txt");
        other_file.write_str("other content").unwrap();

        let worktree_dir = td.child("worktree");
        worktree_dir.create_dir_all().unwrap();
        let link_path = worktree_dir.path().join("config.txt");

        // Symlink to a file NOT in the overlay
        symlink::symlink_file(other_file.path(), &link_path).unwrap();

        let overlay_root_canonical = overlay_dir.path().canonicalize().unwrap();
        assert!(
            !is_symlink_to(
                &link_path,
                &overlay_file.path().canonicalize().unwrap(),
                &overlay_root_canonical,
            )
            .unwrap()
        );
    }

    #[test]
    fn symlink_matching_by_relative_path_under_overlay_root_is_recognized() {
        let td = TempDir::new().unwrap();
        let overlay_dir = td.child("overlay");
        overlay_dir.create_dir_all().unwrap();
        let sub = overlay_dir.child("sub");
        sub.create_dir_all().unwrap();
        let overlay_file = sub.child("dotfile");
        overlay_file.write_str("data").unwrap();

        let worktree_dir = td.child("repo");
        worktree_dir.create_dir_all().unwrap();
        let link_path = worktree_dir.path().join("dotfile");

        symlink::symlink_file(overlay_file.path(), &link_path).unwrap();

        let overlay_root_canonical = overlay_dir.path().canonicalize().unwrap();
        // overlay_file is under overlay_root, so relative path matching should work
        assert!(
            is_symlink_to(
                &link_path,
                &overlay_file.path().canonicalize().unwrap(),
                &overlay_root_canonical,
            )
            .unwrap()
        );
    }
}
