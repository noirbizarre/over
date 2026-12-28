use anyhow::Result;
use clap::Args;

use crate::cli::common::{TargetRoot, resolve_inputs_with_missing};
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
    #[arg(required = true, help = "Files, directories, or glob patterns to add")]
    files: Vec<String>,

    #[arg(
        short,
        long,
        help = "Select the target overlay (otherwise infer from file context or choose interactively)"
    )]
    overlay: Option<String>,

    #[command(flatten)]
    target: TargetRoot,

    #[arg(long, short = 'n', help = "Run without applying changes")]
    dry_run: bool,

    #[arg(
        long,
        short,
        help = "Replace different overlay content, and keep a symlink's destination without asking"
    )]
    force: bool,

    #[arg(
        long,
        help = "Use sudo to read protected targets, to infer the overlay and for --dry-run"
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
    let root = args.target.resolve()?;
    let selection_ctx = Context::builder()
        .dry_run(args.dry_run)
        .privileged_inspection(args.sudo)
        .repository(over_repo.clone())
        .root(root.clone())
        .build();
    let paths = resolved.clone();
    let explicit = args.overlay.clone();
    let (overlay, chosen) = tokio::task::spawn_blocking(move || {
        crate::cli::selection::select_with_choice(&selection_ctx, explicit.as_deref(), &paths)
    })
    .await??;

    if cli.debug {
        tracing::debug!(?overlay, "resolved overlay");
    }

    // Selection may run under the default root; the work runs where the overlay was applied.
    let root = crate::cli::common::overlay_root(args.target.root.as_deref(), &overlay, &root)?;

    // Validate that the repo root is under the overlay target.
    // Use main repo root (not worktree) for the overlay path computation.
    let _rel_path = repo_relative_path(
        &over_repo,
        &overlay,
        &root,
        &repo_root,
        super::Inspection {
            sudo: args.sudo,
            dry_run: args.dry_run,
        },
    )?;

    ui::info(format!(
        "{} {} {} {} {}",
        emojis::PACKAGE,
        style::white("Adding files from"),
        style::path(short_path(&workdir.to_string_lossy())),
        style::white("to overlay"),
        style::overlay(&overlay.name),
    ));

    // Build execution context with the overlay's target as root
    let ctx = Context::builder()
        // Naming or picking an overlay also lets added directories acquire their unowned files.
        .acquire_checkout_paths(chosen)
        .dry_run(args.dry_run)
        .privileged_inspection(args.sudo && args.dry_run)
        .debug(cli.debug)
        .verbose(cli.verbose)
        .force(args.force)
        .root(root.clone())
        .repository(over_repo)
        .overlay(overlay.clone())
        .build();

    let ctx = ctx.resolve_data()?;

    // The same path as `over add`, so nested repositories are asked about, or reported.
    let added = crate::cli::add::add_from_terminal(&ctx, &overlay, resolved, args.dry_run).await?;
    let (overlay, ctx, resolved) = (added.overlay, added.ctx, added.selections);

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
            ));
        }
    }

    // A failed ingestion or preview must not associate the host repository.
    if !args.dry_run && args.overlay.is_none() && get_overlay_config(&git_repo)?.is_none() {
        set_overlay_config(&git_repo, &overlay.name)?;
    }

    // Relative to the worktree where possible; a file added from outside it still counts.
    let added_display: Vec<String> = resolved
        .iter()
        .map(|path| match path.strip_prefix(&workdir) {
            Ok(relative) => style::path(relative.display()).to_string(),
            Err(_) => style::path(short_path(&path.to_string_lossy())).to_string(),
        })
        .collect();

    ui::info(format!(
        "{} {} {} {} {} ({})",
        emojis::SPARKLE,
        style::white_b(if args.dry_run { "Would add" } else { "Added" }),
        added_display.len(),
        style::white_b("file(s) to overlay"),
        style::overlay(&overlay.name),
        added_display.join(", "),
    ));

    Ok(())
}
