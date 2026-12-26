use std::path::PathBuf;

use anyhow::{Context as _, Result, ensure};
use clap::Args;

use crate::cli::CLI;
use crate::exec::{Context, Ctx};
use crate::overlays::{Overlay, Repository};
use crate::restore::{self, RestoreOptions};

#[derive(Args, Debug)]
#[command(
    after_help = "Discard selected changes permanently. By default, restore the worktree from the index.\nWith --staged, unstage the selected files; the default source is then the last commit:\nHEAD, or the host branch while it has commits that are not synced. With --source REV, default to worktree only;\nhistorical recovery remains unstaged unless --staged is requested.\nPaths are literal files, including deleted tracked files; directories and globs are not expanded.\nNaming only an overlay restores every owned tracked file of that overlay; prefix a path with ./ if it shares an overlay's name."
)]
pub struct Params {
    #[arg(
        value_name = "PATH",
        help = "Select an overlay name or file paths to restore (destructive; an overlay name alone restores all of its files)"
    )]
    files: Vec<PathBuf>,
    #[arg(
        short,
        long,
        help = "Select an overlay (otherwise infer from paths or choose interactively)"
    )]
    overlay: Option<String>,
    #[arg(
        short = 'r',
        long = "target",
        value_name = "TARGET",
        env = "OVER_TARGET",
        value_parser = crate::cli::common::path_argument,
        help = "Set the target directory (defaults to ~)"
    )]
    root: Option<PathBuf>,
    #[arg(
        long,
        value_name = "REV",
        help = "Restore from a Git revision instead of the default source"
    )]
    source: Option<String>,
    #[arg(
        long,
        help = "Restore what is staged (default source: the last commit)"
    )]
    staged: bool,
    #[arg(long, help = "Restore materialized working-tree files")]
    worktree: bool,
    #[arg(
        short = 'n',
        long,
        help = "Show destructive effects without applying changes"
    )]
    dry_run: bool,
    #[arg(long, help = "Approve discarding selected changes without prompting")]
    yes: bool,

    #[arg(
        long,
        help = "Use sudo to read protected targets, to infer the overlay and for --dry-run"
    )]
    sudo: bool,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    let repository = Repository::new(cli.resolve_home()?);
    let root = args
        .root
        .clone()
        .or_else(dirs::home_dir)
        .context("could not determine home directory")?;
    // Selection and validation only inspect; a privileged session must wait for approval.
    let build = |read_only: bool| {
        Context::builder()
            .repository(repository.clone())
            .root(root.clone())
            .debug(cli.debug)
            .verbose(cli.verbose)
            .dry_run(args.dry_run)
            .privileged_inspection(args.sudo && args.dry_run)
            .read_only(read_only)
            .build()
    };
    let mut inspect_ctx = build(true);
    // Restoring writes after this inspection, so a `--sudo` helper must accept those writes.
    std::sync::Arc::make_mut(&mut inspect_ctx).writes_follow = !args.dry_run;
    let (name, operands) = super::common::split_overlay_operand(
        &inspect_ctx,
        args.overlay.clone(),
        args.files.clone(),
    );
    // Discarding changes is never inferred from the working directory.
    ensure!(
        name.is_some() || !operands.is_empty(),
        "specify an overlay name or the files to restore"
    );
    let whole_overlay = operands.is_empty();
    let paths = operands
        .iter()
        .map(|path| {
            crate::overlays::mapping::absolute(&super::common::expand_tilde(
                &path.to_string_lossy(),
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let selection_paths = paths.clone();
    let explicit_root = args.root.clone();
    let mut selection_ctx = inspect_ctx.clone();
    // Set on the selection copy only: `--sudo` concerns inference, not the later work.
    std::sync::Arc::make_mut(&mut selection_ctx).privileged_inspection = args.sudo;
    let (inspect_ctx, overlay) = tokio::task::spawn_blocking(move || {
        select(
            selection_ctx,
            name.as_deref(),
            &selection_paths,
            explicit_root.as_deref(),
        )
    })
    .await??;
    let options = RestoreOptions {
        source: args.source.clone(),
        staged: args.staged,
        worktree: args.worktree,
        whole_overlay,
    };
    // Fail before asking whether to discard changes that could not be discarded anyway.
    let files = restore::check(&inspect_ctx, &overlay, &paths, &options).await?;
    if whole_overlay && files.is_empty() {
        crate::ui::info(format!(
            "Nothing to restore for overlay {}",
            crate::ui::style::overlay(&overlay.name)
        ));
        return Ok(());
    }
    if !args.dry_run {
        // The approval question is only meaningful if the user can see what it covers. This
        // holds for explicit paths too: a generated entry expands to files the user never
        // typed. The list goes to stderr, next to the prompt, so redirecting stdout cannot
        // separate the two.
        for file in &files {
            crate::ui::warn(format!(
                "Would restore {}",
                crate::ui::style::path(file.display()).for_stderr()
            ));
        }
    }
    if !args.dry_run {
        let subject = if whole_overlay {
            format!(
                "{} changed files of overlay {}",
                files.len(),
                crate::ui::style::overlay(&overlay.name).for_stderr()
            )
        } else {
            // The count covers resolved files, which can exceed the typed paths.
            format!(
                "{} files of overlay {}",
                files.len(),
                crate::ui::style::overlay(&overlay.name).for_stderr(),
            )
        };
        // The recorded root can differ from the home directory, so say where files are lost.
        let message = format!(
            "Restore {subject} under {} from {} to {} (selected changes may be lost and files deleted)?",
            crate::ui::style::path(overlay.resolve_target(&inspect_ctx)?.display()).for_stderr(),
            args.source.as_deref().unwrap_or(if args.staged {
                "the last commit"
            } else {
                "index (recorded snapshot for generated files)"
            }),
            match (args.staged, args.worktree) {
                (true, true) => "index and worktree",
                (true, false) => "index",
                _ => "worktree",
            },
        );
        let yes = args.yes;
        tokio::task::spawn_blocking(move || super::common::confirm_removal(&message, yes, false))
            .await??;
    }
    let (ctx, overlay) = {
        let ctx = build(false);
        let overlay = overlay.clone();
        let explicit_root = args.root.clone();
        tokio::task::spawn_blocking(move || {
            resolved(&ctx, &overlay, explicit_root.as_deref()).map(|ctx| (ctx, overlay))
        })
        .await??
    };
    restore::restore(&ctx, &overlay, &paths, &options).await
}

fn resolved(ctx: &Ctx, overlay: &Overlay, explicit: Option<&std::path::Path>) -> Result<Ctx> {
    let mut ctx = ctx.clone();
    let root = super::common::overlay_root(explicit, overlay, &ctx.root)?;
    std::sync::Arc::make_mut(&mut ctx).root = root;
    let ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;
    let target = overlay.resolve_target(&ctx)?;
    Ok(ctx.with_resolved_overlay(overlay.name.clone(), target.to_string_lossy().to_string()))
}

fn select(
    ctx: Ctx,
    name: Option<&str>,
    paths: &[PathBuf],
    explicit: Option<&std::path::Path>,
) -> Result<(Ctx, Overlay)> {
    let overlay = super::selection::select(&ctx, name, paths)?;
    Ok((resolved(&ctx, &overlay, explicit)?, overlay))
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[test]
    fn restore_accepts_an_overlay_name_or_paths_and_both_destinations() {
        // An empty command line parses; the command itself refuses to guess what to discard.
        assert!(CLI::try_parse_from(["over", "restore", "apps/topgrade"]).is_ok());
        assert!(CLI::try_parse_from(["over", "restore", "--staged", "--worktree", "file"]).is_ok());
        assert!(CLI::try_parse_from(["over", "restore", "--source", "HEAD~1", "deleted"]).is_ok());
    }
}
