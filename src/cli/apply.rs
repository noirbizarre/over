use anyhow::{Context as _, Result};
use clap::Args;

use crate::cli::CLI;
use crate::cli::prepare::{BaseRecovery, follow_renamed_overlays, recover_missing_bases};
use crate::exec::Context;
use crate::overlays::exclusions::Exclusions;
use crate::overlays::{Overlay, Repository};
use crate::ui;
use crate::ui::style;

#[derive(Args, Debug)]
pub struct Params {
    #[arg(
        value_name = "OVERLAY",
        help = "Names of overlays to compose (infer active context; host_overlay requires apply.default_to_host)"
    )]
    names: Vec<String>,

    #[arg(
        long,
        value_name = "NAME_OR_GLOB",
        help = "Skip overlay deployment by canonical name or glob (repeatable; quote 'workspace/*')"
    )]
    skip: Vec<String>,

    #[command(flatten)]
    target: crate::cli::common::TargetRoot,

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

fn named_overlay(ctx: &Context, name: &str) -> Result<Overlay> {
    ctx.repository.get(name).with_context(|| {
        format!(
            "could not select overlay {} from {}",
            style::overlay(name).for_stderr(),
            style::repository(ctx.repository.root.display()).for_stderr()
        )
    })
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

    let root = args.target.resolve()?;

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

    // `--sudo` concerns inference, and the `--dry-run` inspection configured above;
    // execution keeps its own elevation rules.
    let selection_ctx = Context {
        privileged_inspection: args.sudo,
        ..ctx.as_ref().clone()
    };
    let execution_ctx = ctx.clone();
    let names = args.names.clone();
    let exclusions = (!args.skip.is_empty())
        .then(|| Exclusions::new(&args.skip))
        .transpose()?;
    // Both selection paths only choose the overlays; everything after is shared.
    let (overlays, ctx) = if let Some(mut exclusions) = exclusions {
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
                            overlays.push(named_overlay(&execution_ctx, &name)?);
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
        let Some(prepared) = prepared else {
            ui::info("No overlays to apply after exclusions");
            return Ok(());
        };
        prepared
    } else {
        let overlays = tokio::task::spawn_blocking(move || -> Result<Vec<Overlay>> {
            if names.is_empty() {
                return Ok(vec![super::selection::apply(
                    &selection_ctx,
                    &execution_ctx,
                )?]);
            }
            names
                .iter()
                .map(|name| named_overlay(&execution_ctx, name))
                .collect()
        })
        .await??;
        let ctx = ctx.resolve_data_many(&overlays)?;
        (overlays, ctx)
    };

    // Not guarded by --debug: the diagnostic file records debug events regardless.
    let names = overlays
        .iter()
        .map(|overlay| style::overlay(&overlay.name).for_stderr().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    tracing::debug!(overlays = %names, "resolved overlays");

    if let Some(log) = diagnostic {
        log.event(&format!("apply execution overlays={}", overlays.len()))?;
    }

    // Read-only runs promise not to write Over state or the source repository, so
    // they leave the checkout records as they are.
    if !args.read_only {
        follow_renamed_overlays(ctx.repository.clone(), args.dry_run).await?;
        recover_missing_bases(
            BaseRecovery {
                revision: args.rebase_base.clone(),
                no_prompt: args.no_prompt,
                dry_run: args.dry_run,
            },
            ctx.repository.clone(),
            &overlays,
        )
        .await?;
    }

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
