use anyhow::{Result, anyhow};
use clap::Args;
use dirs::home_dir;

use crate::cli::common::resolve_inputs_with_missing;
use crate::exec::Context;
use crate::git_exclude;
use crate::overlays::Repository;
use crate::ui;
use crate::ui::{emojis, style};
use crate::utils::short_path;

use super::{
    CLI, discover_repo, get_overlay_config, main_repo_root, repo_relative_path, set_overlay_config,
};

#[derive(Args, Debug)]
pub struct Params {
    #[clap(required = true, help = "Files, directories, or glob patterns to add")]
    files: Vec<String>,

    #[clap(
        short,
        long,
        help = "Select the target overlay (otherwise infer from file context or choose interactively)"
    )]
    overlay: Option<String>,

    #[clap(long, short = 'n', help = "Run without applying changes")]
    dry_run: bool,

    #[clap(long, short, help = "Overwrite without prompting")]
    force: bool,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    let git_repo = discover_repo()?;
    let repo_root = main_repo_root(&git_repo)?;
    let workdir = git_repo
        .workdir()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| repo_root.clone());

    if cli.debug {
        tracing::debug!(repo = %repo_root.display(), "repository");
        if git_repo.is_worktree() {
            tracing::debug!(worktree = %workdir.display(), "worktree");
        } else if git_repo.is_bare() {
            tracing::debug!("worktree workspace (bare repo)");
        }
    }

    let home = cli.resolve_home()?;
    let over_repo = Repository::new(home);

    let resolved = resolve_inputs_with_missing(&args.files, true)?;
    let root = home_dir().ok_or_else(|| anyhow!("could not determine home directory"))?;
    let selection_ctx = Context::builder()
        .dry_run(args.dry_run)
        .repository(over_repo.clone())
        .root(root.clone())
        .build();
    let paths = resolved.clone();
    let explicit = args.overlay.clone();
    let overlay = tokio::task::spawn_blocking(move || {
        crate::cli::selection::select(&selection_ctx, explicit.as_deref(), &paths, false)
    })
    .await??;

    if cli.debug {
        tracing::debug!(?overlay, "resolved overlay");
    }

    // Validate that the repo root is under the overlay target.
    // Use main repo root (not worktree) for the overlay path computation.
    let _rel_path = repo_relative_path(&over_repo, &overlay, &root, &repo_root)?;

    ui::info(format!(
        "{} {} {} {} {}",
        emojis::PACKAGE,
        style::white("Adding files from"),
        style::path(short_path(&workdir.to_string_lossy())),
        style::white("to overlay"),
        style::overlay(&overlay.name),
    ))
    .ok();

    // Build execution context with the overlay's target as root
    let ctx = Context::builder()
        .acquire_checkout_paths(args.overlay.is_some())
        .dry_run(args.dry_run)
        .debug(cli.debug)
        .verbose(cli.verbose)
        .force(args.force)
        .root(root.clone())
        .repository(over_repo)
        .overlay(overlay.clone())
        .build();

    let ctx = ctx.resolve_data()?;

    crate::cli::add::ingest(&overlay, &ctx, &resolved)
        .await
        .inspect_err(|e| {
            ui::warn(format!(
                "{} {} {}: {}",
                emojis::crossmark().for_stderr(),
                style::heading("Failed to add to overlay"),
                style::overlay(&overlay.name),
                e,
            ))
            .ok();
        })?;

    // Exclude the newly added files from this repo's `git status`, via the
    // same per-overlay `.git/info/exclude` block `over apply` maintains
    // (#146) — so a path is never managed by two different exclude
    // conventions.
    if !resolved.is_empty() && !args.dry_run {
        // A directory selection can contain unmanaged ignored children.
        let desired = crate::desired::DesiredTree::build_own(&ctx, &overlay)?;
        let report = git_exclude::reconcile_desired(&desired)?;

        if cli.verbose && !report.updated.is_empty() {
            let updated: Vec<String> = report
                .updated
                .iter()
                .map(|p| style::path(p.display()).to_string())
                .collect();
            ui::info(format!(
                "{} {} {}",
                emojis::checkmark(),
                style::key("Updated git exclude:"),
                updated.join(", "),
            ))
            .ok();
        }
    }

    // A failed ingestion or preview must not associate the host repository.
    if !args.dry_run && args.overlay.is_none() && get_overlay_config(&git_repo)?.is_none() {
        set_overlay_config(&git_repo, &overlay.name)?;
    }

    // Compute relative paths within the overlay for display
    let added_display: Vec<String> = resolved
        .iter()
        .filter_map(|abs_path| {
            abs_path
                .strip_prefix(&workdir)
                .ok()
                .map(|rel| style::path(rel.display()).to_string())
        })
        .collect();

    ui::info(format!(
        "{} {} {} {} {} ({})",
        emojis::SPARKLE,
        style::white_b("Added"),
        added_display.len(),
        style::white_b("file(s) to overlay"),
        style::overlay(&overlay.name),
        added_display.join(", "),
    ))
    .ok();

    Ok(())
}
