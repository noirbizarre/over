use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use clap::Args;
use walkdir::WalkDir;

use crate::overlays::Repository;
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

    #[arg(
        long,
        help = "Use sudo to read protected targets while inferring the overlay"
    )]
    sudo: bool,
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
            let sudo = args.sudo;
            tokio::task::spawn_blocking(move || {
                select_overlay(
                    &repo,
                    &git2::Repository::open(git_path)?,
                    None,
                    &root,
                    super::Inspection {
                        sudo,
                        dry_run: true,
                    },
                )
            })
            .await?
            .context("no overlay configured; run `over git mount` first")?
        }
    };
    let root = crate::cli::common::overlay_root(args.target.root.as_deref(), &overlay, &root)?;
    let policy = std::sync::Arc::new(crate::overlays::ignore::SourcePolicy::new(
        &over_repo.root,
        &overlay,
    )?);

    // Use the main repo root (not worktree) for overlay path computation
    let rel_path = repo_relative_path(
        &over_repo,
        &overlay,
        &root,
        &repo_root,
        super::Inspection {
            sudo: args.sudo,
            dry_run: true,
        },
    )?;

    ui::literal(format!(
        "{} {} {}",
        emojis::PACKAGE,
        style::heading("Repository:"),
        style::repository(short_path(&repo_root.to_string_lossy())),
    ))?;
    if is_worktree {
        ui::literal(format!(
            "  {} {}",
            style::key("Worktree:"),
            style::path(short_path(&workdir.to_string_lossy())),
        ))?;
    } else if is_bare {
        ui::literal(format!(
            "  {} {}",
            style::key("Mode:"),
            style::mode("worktree workspace (bare)"),
        ))?;
    }
    ui::literal(format!(
        "  {} {} {}",
        style::key("Overlay:"),
        style::overlay(&overlay.name),
        style::path(format!("({})", short_path(&overlay.root.to_string_lossy()))),
    ))?;
    ui::literal(format!(
        "  {} {}",
        style::key("Relative path:"),
        style::path(rel_path.display()),
    ))?;
    ui::literal("")?;

    // ── Overlay-managed files in worktree ────────────────────────────────
    // Walk the repo working tree, find symlinks pointing into the overlay root.

    // `WalkDir` is synchronous disk I/O, hence `spawn_blocking` rather than
    // walking directly inside this `async fn`.
    let blocking_workdir = workdir.clone();
    let blocking_policy = policy.clone();
    let source = overlay.root.clone();
    let mut managed_files = tokio::task::spawn_blocking(move || {
        find_managed_files(&blocking_workdir, &source, &blocking_policy)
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
    let desired = {
        let (ctx, overlay) = (ctx.clone(), overlay.clone());
        tokio::task::spawn_blocking(move || crate::desired::DesiredTree::build_own(&ctx, &overlay))
            .await??
    };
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
            let crate::desired::Provenance::Overlay {
                source,
                default_branch,
                ..
            } = &entry.provenance
            else {
                continue;
            };
            // Tracked paths that exist in the checkout are the applied ones; listing
            // the checkout would also read every repository nested inside it.
            let (repo, managed) = crate::materialize::virtual_checkout::git::discover_source(
                source,
                default_branch.as_deref(),
            )?;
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
        let source = overlay.root.clone();
        tokio::task::spawn_blocking(move || {
            find_unapplied_files_routed(
                &overlay_subdir,
                &blocking_repo_root,
                (&routing, &source),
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
        ui::literal(format!(
            "  {} {}",
            emojis::checkmark(),
            style::white("No overlay-managed files found"),
        ))?;
        return Ok(());
    }

    if !managed_files.is_empty() {
        ui::literal(format!(
            "{} {} ({})",
            emojis::LINK,
            style::heading("Managed files"),
            managed_files.len(),
        ))?;
        for file in &managed_files {
            ui::literal(format!("  {} {}", emojis::checkmark(), style::path(file)))?;
        }
    }

    if !unapplied_files.is_empty() {
        if !managed_files.is_empty() {
            ui::literal("")?;
        }
        ui::literal(format!(
            "{} {} ({})",
            emojis::PACKAGE,
            style::heading("Overlay files not applied"),
            unapplied_files.len(),
        ))?;
        for file in &unapplied_files {
            ui::literal(format!("  {} {}", style::yellow("?"), style::path(file)))?;
        }
    }

    Ok(())
}

/// Walk the repo working tree, find symlinks pointing into the overlay root.
///
/// A link is managed only when it names the overlay source exactly, as `status`, `apply`
/// and `unapply` require: reaching the same file another way is not ownership.
fn find_managed_files(
    workdir: &Path,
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
            if target
                .strip_prefix(source)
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
    (routing, source): (&crate::overlays::mapping::ResolvedMappings, &Path),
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
        if path.is_file() {
            // Check the main repo root (not worktree) since overlays are
            // symlinked into the main repo root.
            let Ok(logical) = path.strip_prefix(source) else {
                continue;
            };
            let check_path = routing.target_for(logical);
            if !check_path.starts_with(repo_root) {
                continue;
            }
            let is_linked = is_symlink_to(&check_path, path)?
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

/// Whether `worktree_path` is a link naming `overlay_file` exactly.
fn is_symlink_to(worktree_path: &Path, overlay_file: &Path) -> Result<bool> {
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
    Ok(target == overlay_file)
}
