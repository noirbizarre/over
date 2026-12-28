use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use git2::BranchType;

use crate::cli::CLI;
use crate::cli::branch::{create_branch, current_overlay, ensure_new_branch};
use crate::desired::{DesiredEntry, DesiredTree};
use crate::exec::Context;
use crate::materialize::virtual_checkout::git::discover_source;
use crate::materialize::virtual_checkout::source::{Source, is_host_branch};
use crate::materialize::virtual_checkout::{host, staging, state};
use crate::overlays::{Overlay, Repository};
use crate::ui;
use crate::ui::style;

#[derive(Args, Debug)]
pub struct Params {
    #[arg(
        value_name = "BRANCH_OR_OVERLAY",
        help = "The branch to track, then the overlays to switch (defaults to the current one); with --create, overlays only"
    )]
    operands: Vec<String>,

    #[arg(
        short = 'c',
        long = "create",
        value_name = "BRANCH",
        help = "Create BRANCH from the branch the current overlay tracks, then switch to it"
    )]
    create: Option<String>,

    #[command(flatten)]
    target: crate::cli::common::TargetRoot,

    #[arg(long, help = "Skip dependency operations, retaining dependency data")]
    no_uses: bool,

    #[arg(long, help = "Never prompt to commit local changes")]
    no_prompt: bool,

    #[arg(
        long,
        help = "Use sudo to read protected targets while inferring the overlay"
    )]
    sudo: bool,
}

/// One overlay that passed every check and can be switched.
struct Selected {
    name: String,
    root: PathBuf,
    default_branch: Option<String>,
}

/// What the validation decided, before anything is written.
struct Plan {
    branch: String,
    /// The overlay whose tracked branch a new branch starts from.
    start: Option<(PathBuf, Option<String>)>,
    overlays: Vec<Selected>,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    tracing::debug!(?cli, ?args, "CLI args");
    let repo = Repository::new(cli.resolve_home()?);
    let root = args.target.resolve()?;
    let mut names = args.operands.clone();
    let (branch, create) = match &args.create {
        Some(branch) => (branch.clone(), true),
        None => {
            ensure!(
                !names.is_empty(),
                "name the branch to switch to: `over switch <branch> [overlay...]`"
            );
            (names.remove(0), false)
        }
    };
    let explicit = args.target.root.clone();
    let sudo = args.sudo;
    let (switched, failures) = tokio::task::spawn_blocking(move || {
        let plan = validate(
            &repo,
            &root,
            explicit.as_deref(),
            &names,
            branch,
            create,
            sudo,
        )?;
        apply(plan, create)
    })
    .await??;

    let synced = if switched.is_empty() {
        Ok(())
    } else {
        let sync = crate::cli::sync::Params::local(
            switched,
            args.target.clone(),
            args.no_uses,
            args.no_prompt,
            args.sudo,
        );
        crate::cli::sync::execute(cli, &sync).await
    };
    synced?;
    if failures > 0 {
        bail!("could not switch {failures} overlay(s)");
    }
    Ok(())
}

/// The overlay's virtual checkouts.
fn checkouts(
    repo: &Repository,
    root: &Path,
    explicit: Option<&Path>,
    overlay: &Overlay,
) -> Result<Vec<DesiredEntry>> {
    let root = super::common::overlay_root(explicit, overlay, root)?;
    let ctx = Context::builder()
        .root(root)
        .repository(repo.clone())
        .overlay(overlay.clone())
        .read_only(true)
        .build();
    let (ctx, _) = ctx.prepare(overlay)?;
    let tree = DesiredTree::build_own(&ctx, overlay)?;
    Ok(tree
        .entries()
        .iter()
        .filter(|entry| entry.intent.is_virtual_checkout())
        .cloned()
        .collect())
}

/// Check the branch and every overlay, so that a mistake in one changes none.
fn validate(
    repo: &Repository,
    root: &Path,
    explicit: Option<&Path>,
    names: &[String],
    branch: String,
    create: bool,
    sudo: bool,
) -> Result<Plan> {
    let current = if names.is_empty() || create {
        // No host fallback: it would switch an overlay the user did not name.
        current_overlay(repo, root, false, sudo)?
    } else {
        None
    };
    let overlays = if names.is_empty() {
        vec![current.clone().context(
            "cannot infer the current overlay; name it: `over switch <branch> <overlay>`",
        )?]
    } else {
        let mut overlays = Vec::<Overlay>::new();
        for name in names {
            let overlay = repo.get(name)?;
            if overlays.iter().all(|seen| seen.name != overlay.name) {
                overlays.push(overlay);
            }
        }
        overlays
    };

    let sources = overlays
        .iter()
        .map(|overlay| discover_source(&overlay.root, overlay.branch.as_deref()))
        .collect::<Result<Vec<_>>>()?;

    let start = if create {
        ensure!(
            sources
                .iter()
                .all(|(source, _)| source.path() == sources[0].0.path()),
            "cannot create '{branch}' for overlays of different source repositories; switch them separately"
        );
        for (source, _) in &sources {
            ensure_new_branch(source, &branch)?;
        }
        let tracked: std::collections::BTreeSet<_> =
            sources.iter().map(|(source, _)| source.tracked()).collect();
        if tracked.len() > 1 {
            bail!(
                "cannot choose where to start '{branch}': the selected overlays track {}; create it with `over branch -c` from one of them, then run `over switch {branch}`",
                overlays
                    .iter()
                    .zip(&sources)
                    .map(|(overlay, (source, _))| format!(
                        "{} ({})",
                        source.tracked().unwrap_or("HEAD"),
                        overlay.name
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        // A current overlay of another source repository has no say about this one.
        let current = current.filter(|current| {
            discover_source(&current.root, current.branch.as_deref())
                .is_ok_and(|(source, _)| source.path() == sources[0].0.path())
        });
        Some(
            current
                .map(|overlay| (overlay.root, overlay.branch))
                .unwrap_or_else(|| (overlays[0].root.clone(), overlays[0].branch.clone())),
        )
    } else {
        ensure!(
            !is_host_branch(&branch),
            "'{branch}' is a host branch, which over commit records on; choose another branch"
        );
        None
    };

    for (overlay, (source, managed)) in overlays.iter().zip(&sources) {
        let name = &overlay.name;
        let entries = checkouts(repo, root, explicit, overlay)
            .with_context(|| format!("cannot switch overlay {name}"))?;
        ensure!(
            !entries.is_empty(),
            "overlay {name} is not checkout-materialized, so it cannot track a branch"
        );
        // The commit the overlay will read once it is switched.
        let commit = match &start {
            Some((start, default_branch)) => discover_source(start, default_branch.as_deref())?
                .0
                .upstream()?
                .id(),
            None => source
                .find_branch(&branch, BranchType::Local)
                .with_context(|| {
                    format!(
                        "branch '{branch}' does not exist in the source repository; create it with Git or `over switch -c {branch}`"
                    )
                })?
                .get()
                .peel_to_commit()?
                .id(),
        };
        if source.tracked() == Some(branch.as_str()) {
            continue;
        }
        let tree = source.find_commit(commit)?.tree()?;
        ensure!(
            managed.as_os_str().is_empty()
                || tree
                    .get_path(managed)
                    .is_ok_and(|entry| entry.kind() == Some(git2::ObjectType::Tree)),
            "overlay {name} has no directory '{}' on '{branch}'; syncing would remove its files",
            managed.display()
        );
        source
            .ensure_same_encryption_rules(&tree)
            .with_context(|| format!("cannot switch overlay {name} to '{branch}'"))?;
        let staged = staging::staged_paths(source)?;
        ensure!(
            !staged.iter().any(|path| path.starts_with(managed)),
            "overlay {name} has staged changes; commit them with over commit or unstage them with over restore --staged"
        );
        for entry in &entries {
            if let Some(record) = state::record_for_entry(entry)? {
                ensure!(
                    record.unresolved.is_empty(),
                    "overlay {name} has unresolved conflicts; settle them with over add or over restore"
                );
            }
        }
    }

    Ok(Plan {
        branch,
        start,
        overlays: overlays
            .into_iter()
            .map(|overlay| Selected {
                name: overlay.name,
                root: overlay.root,
                default_branch: overlay.branch,
            })
            .collect(),
    })
}

/// Bring the pending commits of the branch being left into it.
fn settle(source: &Source) -> Result<()> {
    // A branch deleted with Git has nowhere to bring them; they stay on its host branch.
    if source.upstream().is_err() {
        return Ok(());
    }
    host::rebase(source)?;
    host::integrate(source)
}

/// Record the new branch of each overlay, and say which ones to synchronize.
fn apply(plan: Plan, create: bool) -> Result<(Vec<String>, usize)> {
    let mut ready = Vec::new();
    let mut failures = 0;
    for overlay in plan.overlays {
        let settled = discover_source(&overlay.root, overlay.default_branch.as_deref()).and_then(
            |(source, _)| {
                // Fixed now, so that a later `git switch` cannot reassign the host branch.
                source.record_host_owner()?;
                if source.tracked() != Some(plan.branch.as_str()) {
                    settle(&source)?;
                }
                Ok(())
            },
        );
        match settled {
            Ok(()) => ready.push(overlay),
            Err(error) => {
                ui::warn(format!(
                    "Overlay {} was not switched: {error:#}",
                    overlay.name
                ));
                failures += 1;
            }
        }
    }
    if ready.is_empty() {
        bail!("no overlay was switched");
    }
    // After the pending commits were brought in, so the new branch holds them.
    if create && let Some((start, default_branch)) = &plan.start {
        create_branch(
            &discover_source(start, default_branch.as_deref())?.0,
            &plan.branch,
        )?;
    }

    let mut selections = Vec::new();
    for overlay in &ready {
        let (source, managed) = discover_source(&overlay.root, overlay.default_branch.as_deref())?;
        selections.push(state::BranchSelection {
            repository: source
                .workdir()
                .context("source has no working directory")?
                .to_path_buf(),
            path: managed,
            branch: plan.branch.clone(),
        });
    }
    {
        let _guard = state::mutation_guard()?;
        state::state_file()?.update_blocking(|state| {
            for selection in selections {
                state.branches.retain(|other| {
                    other.repository != selection.repository || other.path != selection.path
                });
                state.branches.push(selection);
            }
            Ok(())
        })?;
    }
    for overlay in &ready {
        ui::info(format!(
            "overlay {} now tracks {}",
            style::overlay(&overlay.name),
            style::repository(&plan.branch)
        ));
    }
    Ok((
        ready.into_iter().map(|overlay| overlay.name).collect(),
        failures,
    ))
}
