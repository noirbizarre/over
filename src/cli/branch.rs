use std::path::Path;

use anyhow::{Context as _, Result, ensure};
use clap::Args;
use git2::BranchType;

use crate::cli::CLI;
use crate::exec::Context;
use crate::materialize::virtual_checkout::git::discover_source;
use crate::materialize::virtual_checkout::host;
use crate::materialize::virtual_checkout::source::{Source, is_host_branch};
use crate::overlays::{Overlay, Repository};
use crate::ui;
use crate::ui::style;

#[derive(Args, Debug)]
pub struct Params {
    #[arg(
        short = 'c',
        long = "create",
        value_name = "BRANCH",
        help = "Create BRANCH from the branch the current overlay tracks, without switching to it"
    )]
    create: Option<String>,

    #[command(flatten)]
    target: crate::cli::common::TargetRoot,

    #[arg(
        long,
        help = "Use sudo to read protected targets while inferring the overlay"
    )]
    sudo: bool,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    tracing::debug!(?cli, ?args, "CLI args");
    let repo = Repository::new(cli.resolve_home()?);
    let root = args.target.resolve()?;
    let create = args.create.clone();
    let sudo = args.sudo;
    tokio::task::spawn_blocking(move || {
        let current = current_overlay(&repo, &root, true, sudo)?;
        match create {
            Some(name) => {
                let overlay = current.context(
                    "cannot infer the current overlay; run this from an overlay or its checkout",
                )?;
                let (source, _) = discover_source(&overlay.root, overlay.branch.as_deref())?;
                ensure_new_branch(&source, &name)?;
                create_branch(&source, &name)
            }
            None => list(&repo, current.as_ref()),
        }
    })
    .await?
}

/// The overlay the working directory belongs to, if exactly one can be told.
/// `fallback` says whether the host overlay may stand in when the directory names none.
pub(super) fn current_overlay(
    repo: &Repository,
    root: &Path,
    fallback: bool,
    sudo: bool,
) -> Result<Option<Overlay>> {
    let ctx = Context::builder()
        .read_only(true)
        .privileged_inspection(sudo)
        .root(root.to_path_buf())
        .repository(repo.clone())
        .build();
    let host = if fallback && ctx.repository.sync_config()?.default_to_host {
        crate::selection::HostFallback::WhenAbsent
    } else {
        crate::selection::HostFallback::Never
    };
    match crate::selection::infer_with_host(&ctx, host) {
        Ok(overlay) => Ok(overlay),
        Err(error) if error.is::<crate::selection::AmbiguousSelection>() => Ok(None),
        Err(error) => Err(error),
    }
}

/// Refuse a name `over` could not create as a new source branch.
pub(super) fn ensure_new_branch(source: &Source, name: &str) -> Result<()> {
    ensure!(
        git2::Branch::name_is_valid(name)?,
        "'{name}' is not a valid branch name"
    );
    ensure!(
        !is_host_branch(name),
        "branches under host/ are reserved for over commit"
    );
    ensure!(
        source.find_branch(name, BranchType::Local).is_err(),
        "branch '{name}' already exists"
    );
    Ok(())
}

/// Create `name` at the tip of the branch `source` tracks.
pub(super) fn create_branch(source: &Source, name: &str) -> Result<()> {
    source
        .branch(name, &source.upstream()?, false)
        .with_context(|| format!("failed to create branch '{name}'"))?;
    ui::info(format!(
        "created branch {} from {}",
        style::repository(name),
        style::repository(source.tracked().unwrap_or("HEAD"))
    ));
    if host::position(source)? != host::Position::Integrated {
        ui::warn(format!(
            "'{name}' does not hold the commits waiting on '{}'; run over sync first to include them",
            host::branch(source)
        ));
    }
    Ok(())
}

/// Print the source branches, marking the one the current overlay tracks.
fn list(repo: &Repository, current: Option<&Overlay>) -> Result<()> {
    let source = match current {
        Some(overlay) => discover_source(&overlay.root, overlay.branch.as_deref())?.0,
        None => discover_source(&repo.root, repo.default_branch()?.as_deref())?.0,
    };
    let mut names = Vec::new();
    for branch in source.branches(Some(BranchType::Local))? {
        let (branch, _) = branch?;
        if let Some(name) = branch.name()?
            && !is_host_branch(name)
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    for name in names {
        let marker = if source.tracked() == Some(name.as_str()) {
            "*"
        } else {
            " "
        };
        ui::literal(format!("{marker} {name}"))?;
    }
    Ok(())
}
