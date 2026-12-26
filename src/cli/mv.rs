use std::path::PathBuf;

use anyhow::{Result, anyhow};
use clap::Args;
use dirs::home_dir;

use crate::cli::CLI;
use crate::exec::Context;
use crate::overlays::Repository;
use crate::ui;
use crate::ui::style;

#[derive(Args, Debug)]
#[command(
    after_help = "Move tracked files of a virtual checkout and stage the rename for the next `over commit`, as `git mv` does for `git commit`.\nWith several sources, or with a directory as destination, each source is moved into that directory.\nOnly tracked files move: untracked files stay where they are. Commit the rename with `over commit`."
)]
pub struct Params {
    #[arg(
        required = true,
        num_args = 2..,
        value_name = "PATH",
        help = "Files or directories to move, followed by the destination"
    )]
    paths: Vec<PathBuf>,

    #[arg(
        short,
        long,
        help = "Select the overlay (otherwise infer from the files or choose interactively)"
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

    #[arg(short = 'n', long, help = "Show the moves without applying them")]
    dry_run: bool,

    #[arg(short, long, help = "Overwrite an existing destination")]
    force: bool,

    #[arg(
        long,
        help = "Use sudo to read protected targets, to infer the overlay and for --dry-run"
    )]
    sudo: bool,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    if cli.debug {
        tracing::debug!(?cli, ?args, "mv command");
    }

    let repository = Repository::new(cli.resolve_home()?);
    let ctx = Context::builder()
        .dry_run(args.dry_run)
        .privileged_inspection(args.sudo && args.dry_run)
        .debug(cli.debug)
        .verbose(cli.verbose)
        .force(args.force)
        .root(
            args.root
                .clone()
                .or_else(home_dir)
                .ok_or_else(|| anyhow!("could not determine home directory"))?,
        )
        .repository(repository)
        .build();

    let mut paths = args
        .paths
        .iter()
        .map(|path| {
            crate::overlays::mapping::absolute(&super::common::expand_tilde(
                &path.to_string_lossy(),
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    // `num_args = 2..` guarantees a destination after at least one source.
    let destination = paths.pop().expect("clap requires at least two paths");
    let sources = paths;

    // The overlay is inferred from the files being moved, which exist; the destination may not.
    let mut selection_ctx = ctx.clone();
    // Set on the selection copy only: `--sudo` concerns inference, not the later work.
    std::sync::Arc::make_mut(&mut selection_ctx).privileged_inspection = args.sudo;
    let selected = sources.clone();
    let explicit = args.overlay.clone();
    let (overlay, chosen) = tokio::task::spawn_blocking(move || {
        super::selection::select_with_choice(&selection_ctx, explicit.as_deref(), &selected)
    })
    .await??;
    let mut ctx = ctx;
    // Naming or picking an overlay also lets a directory destination acquire unowned files.
    std::sync::Arc::make_mut(&mut ctx).acquire_checkout_paths = chosen;
    let ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;

    let dry_run = args.dry_run;
    let renames = {
        let overlay = overlay.clone();
        tokio::task::spawn_blocking(move || {
            crate::stage::moves::run_blocking(&ctx, &overlay, &sources, &destination)
        })
        .await??
    };
    let verb = if dry_run { "Would move" } else { "Moved" };
    for rename in &renames {
        ui::info(format!(
            "{verb} {} to {}",
            style::path(rename.from.display()),
            style::path(rename.to.display())
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[test]
    fn a_move_needs_a_source_and_a_destination() {
        assert!(CLI::try_parse_from(["over", "mv", "only-one"]).is_err());
        assert!(CLI::try_parse_from(["over", "mv", "a", "b"]).is_ok());
        assert!(CLI::try_parse_from(["over", "mv", "a", "b", "dir"]).is_ok());
    }
}
