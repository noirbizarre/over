use std::path::PathBuf;

use anyhow::{Context as _, Result, anyhow};
use clap::Args;
use dirs::home_dir;

use crate::cli::CLI;
use crate::exec::Context;
use crate::overlays::exclusions::Exclusions;
use crate::overlays::{Overlay, Repository};
use crate::ui;
use crate::ui::{emojis, style};
#[derive(Args, Debug)]
pub struct Params {
    #[arg(
        help = "Names of overlays to compose (infer active context; host_overlay requires apply.default_to_host)"
    )]
    names: Vec<String>,

    #[arg(
        long,
        value_name = "NAME_OR_GLOB",
        help = "Skip overlay deployment by canonical name or glob (repeatable; quote 'workspace/*')"
    )]
    skip: Vec<String>,

    #[arg(
        short = 'r',
        long = "target",
        value_name = "TARGET",
        env = "OVER_TARGET",
        value_parser = crate::cli::common::path_argument,
        help = "Set the target directory (defaults to ~)"
    )]
    root: Option<PathBuf>,

    #[arg(long, short = 'n', help = "Run without applying changes")]
    dry_run: bool,

    #[arg(
        long,
        help = "Apply without source writes or persistent Over state (hooks and Git dependencies still run)"
    )]
    read_only: bool,

    #[arg(
        long,
        short,
        help = "Overwrite ordinary filesystem conflicts without prompting"
    )]
    force: bool,

    #[arg(
        long,
        help = "Discard owned real checkouts, including local files and Git history"
    )]
    discard_checkout: bool,

    #[arg(long, help = "Fail on conflict instead of prompting")]
    no_prompt: bool,

    #[arg(long, help = "Skip dependency operations, retaining dependency data")]
    no_uses: bool,

    #[arg(long, short, help = "Run root and overlay install lifecycle hooks")]
    install: bool,

    #[arg(
        long,
        value_name = "REV",
        conflicts_with = "read_only",
        help = "Use this branch, tag or commit as the new base of virtual checkouts whose base commit no longer exists"
    )]
    rebase_base: Option<String>,

    #[arg(
        long,
        help = "Use sudo to read protected targets, to infer the overlay and for --dry-run"
    )]
    sudo: bool,
}

/// Make virtual checkouts of an overlay that was renamed in its source repository
/// follow the new name, before planning would reject them.
///
/// Read-only runs promise not to write Over state or the source repository, so
/// they leave the records as they are.
async fn follow_renamed_overlays(args: &Params, repository: Repository) -> Result<()> {
    use crate::materialize::virtual_checkout::renamed;

    if args.read_only {
        return Ok(());
    }
    let dry_run = args.dry_run;
    let followed =
        tokio::task::spawn_blocking(move || renamed::follow_renames(&repository, dry_run))
            .await??;
    for item in &followed {
        ui::info(format!(
            "{} {}",
            emojis::checkmark(),
            renamed::describe(item, dry_run)
        ));
    }
    Ok(())
}

/// Give virtual checkouts whose recorded base commit was removed from the source
/// repository a new base, before planning fails on them.
///
/// Planning is synchronous and cannot ask questions, so this runs first. Without
/// a terminal (or with `--no-prompt`, `--read-only`) nothing is changed: planning
/// then stops with an error that explains how to recover.
async fn recover_missing_bases(
    args: &Params,
    repository: Repository,
    overlays: &[Overlay],
) -> Result<()> {
    use crate::materialize::virtual_checkout::rebase::{self, Mode};
    use std::io::IsTerminal;

    let names: Vec<String> = overlays
        .iter()
        .map(|overlay| overlay.name.clone())
        .collect();
    let (rebase_base, dry_run) = (args.rebase_base.clone(), args.dry_run);
    // Read-only runs promise not to write Over state, so they cannot repair a record.
    let can_prompt = !args.no_prompt
        && !args.read_only
        && !dry_run
        && std::io::stdin().is_terminal()
        && std::io::stderr().is_terminal();
    let skip = args.read_only;
    let outcome = tokio::task::spawn_blocking(move || {
        if skip {
            return Ok(rebase::Outcome::default());
        }
        let mode = match (&rebase_base, can_prompt) {
            (Some(revision), _) => Mode::Revision(revision),
            (None, true) => Mode::Prompt,
            (None, false) => Mode::Report,
        };
        rebase::rebase_missing(
            &repository,
            Some(&names),
            &mode,
            dry_run,
            &mut rebase::prompt_revision,
        )
    })
    .await??;
    for rebased in &outcome.rebased {
        ui::info(format!(
            "{} {}",
            emojis::checkmark(),
            rebase::describe_rebased(rebased, dry_run)
        ));
    }
    if !dry_run && !outcome.rebased.is_empty() {
        ui::info("Review the differences with `over diff` before committing or syncing");
    }
    if dry_run {
        for missing in &outcome.unresolved {
            ui::warn(format!(
                "{} base commit {} of overlay {} no longer exists; apply would ask for a new base (or use --rebase-base)",
                emojis::crossmark().for_stderr(),
                missing.base_oid,
                style::overlay(&missing.overlay).for_stderr(),
            ));
        }
    }
    Ok(())
}

pub async fn execute(
    cli: &CLI,
    args: &Params,
    diagnostic: Option<&ui::diagnostic::Diagnostic>,
) -> Result<()> {
    if let Some(log) = diagnostic {
        log.event(&format!(
            "apply preparation dry_run={} read_only={} no_uses={} install={}",
            args.dry_run, args.read_only, args.no_uses, args.install
        ))?;
    }
    // Not guarded by --debug: the diagnostic file records debug events regardless.
    tracing::debug!(
        dry_run = args.dry_run,
        read_only = args.read_only,
        "CLI args"
    );

    let home = cli.resolve_home()?;
    let repo = Repository::new(home);
    if args.read_only {
        crate::materialize::ephemeral::validate_source(&repo.root)?;
    }
    tracing::debug!(root = %style::repository(repo.root.display()).for_stderr(), "repository");

    let root = args
        .root
        .clone()
        .or_else(home_dir)
        .ok_or_else(|| anyhow!("could not determine home directory"))?;

    let ctx = Context::builder()
        .dry_run(args.dry_run)
        .privileged_inspection(args.sudo && args.dry_run)
        .source_read_only(args.read_only)
        .debug(cli.debug)
        .verbose(cli.verbose)
        .force(args.force)
        .discard_checkout(args.discard_checkout)
        .no_prompt(args.no_prompt)
        .no_uses(args.no_uses)
        .install(args.install)
        .root(root)
        .repository(repo)
        .build();

    // `--sudo` concerns inference alone; execution keeps its own elevation rules.
    let selection_ctx = Context {
        privileged_inspection: args.sudo,
        ..ctx.as_ref().clone()
    };
    let execution_ctx = ctx.clone();
    let names = args.names.clone();
    let exclusions = (!args.skip.is_empty())
        .then(|| Exclusions::new(&args.skip))
        .transpose()?;
    if let Some(mut exclusions) = exclusions {
        let prepared = tokio::task::spawn_blocking(move || {
            let result = (|| -> Result<_> {
                let overlays = if names.is_empty() {
                    super::selection::apply_with_exclusions(
                        &selection_ctx,
                        &execution_ctx,
                        &mut exclusions,
                    )?
                    .into_iter()
                    .collect::<Vec<_>>()
                } else {
                    let mut overlays = Vec::new();
                    for name in names {
                        let canonical = execution_ctx.repository.canonical_name(&name)?;
                        if !exclusions.excludes(&canonical) {
                            overlays.push(execution_ctx.repository.get(&name).with_context(
                                || {
                                    format!(
                                        "could not select overlay {}",
                                        style::overlay(&name).for_stderr()
                                    )
                                },
                            )?);
                        }
                    }
                    overlays
                };
                // Empty roots otherwise activate metadata's host fallback and repository hooks.
                if overlays.is_empty() {
                    return Ok(None);
                }
                let ctx = execution_ctx.resolve_data_many(&overlays)?;
                exclusions.validate(&ctx, &overlays)?;
                Ok(Some((overlays, ctx)))
            })();
            exclusions.report()?;
            result
        })
        .await??;
        if let Some((overlays, ctx)) = prepared {
            if let Some(log) = diagnostic {
                log.event(&format!("apply execution overlays={}", overlays.len()))?;
            }
            follow_renamed_overlays(args, ctx.repository.clone()).await?;
            recover_missing_bases(args, ctx.repository.clone(), &overlays).await?;
            return Overlay::apply_many(&overlays, &ctx).await;
        }
        ui::info("No overlays to apply after exclusions");
        return Ok(());
    }
    let overlays = tokio::task::spawn_blocking(move || -> Result<Vec<Overlay>> {
        if names.is_empty() {
            return Ok(vec![super::selection::apply(
                &selection_ctx,
                &execution_ctx,
            )?]);
        }
        names
            .iter()
            .map(|name| {
                execution_ctx.repository.get(name).with_context(|| {
                    format!(
                        "could not select overlay {} from {}",
                        style::overlay(name).for_stderr(),
                        style::repository(execution_ctx.repository.root.display()).for_stderr()
                    )
                })
            })
            .collect()
    })
    .await??;
    // Not guarded by --debug: the diagnostic file records debug events regardless.
    let names = overlays
        .iter()
        .map(|overlay| style::overlay(&overlay.name).for_stderr().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    tracing::debug!(overlays = %names, "resolved overlays");

    let ctx = ctx.resolve_data_many(&overlays)?;

    if let Some(log) = diagnostic {
        log.event(&format!("apply execution overlays={}", overlays.len()))?;
    }

    follow_renamed_overlays(args, ctx.repository.clone()).await?;
    recover_missing_bases(args, ctx.repository.clone(), &overlays).await?;

    // The final error display prints the whole chain, so the failure is added as context
    // rather than printed here, which would show every cause a second time.
    Overlay::apply_many(&overlays, &ctx)
        .await
        .with_context(|| {
            format!(
                "{} {}",
                style::heading("Failed to apply overlays").for_stderr(),
                overlays
                    .iter()
                    .map(|overlay| style::overlay(&overlay.name).for_stderr().to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        })?;

    Ok(())
}
