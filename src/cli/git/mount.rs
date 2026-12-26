use anyhow::Result;
use clap::Args;

use crate::cli::CLI;
use crate::mount::mount_repository;
use crate::overlays::Repository;

use super::{discover_repo, main_repo_root, select_overlay};

#[derive(Args, Debug)]
pub struct Params {
    #[arg(
        short,
        long,
        help = "Select the target overlay (otherwise infer from repository context)"
    )]
    overlay: Option<String>,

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

    let selection_repo = over_repo.clone();
    let git_path = git_repo.path().to_path_buf();
    let explicit = args.overlay.clone();
    let sudo = args.sudo;
    let root = args.target.resolve()?;
    let selection_root = root.clone();
    let overlay = tokio::task::spawn_blocking(move || {
        select_overlay(
            &selection_repo,
            &git2::Repository::open(git_path)?,
            explicit.as_deref(),
            &selection_root,
            super::Inspection {
                sudo,
                dry_run: false,
            },
        )
    })
    .await??;

    if cli.debug {
        tracing::debug!(?overlay, "resolved overlay");
    }
    let root = crate::cli::common::overlay_root(args.target.root.as_deref(), &overlay, &root)?;

    // Without a terminal nothing can be asked, so the pre-selected properties are exported.
    let interactive = crate::actions::git::layout::terminal_available(false);
    mount_repository(&over_repo, &overlay, &git_repo, &root, interactive, sudo).await
}
