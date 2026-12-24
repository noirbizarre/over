use anyhow::{Context as _, Result};
use clap::Args;

use crate::cli::CLI;
use crate::exec::Context;
use crate::overlays::Repository;
use crate::ui::json::{JsonErrorContext, print_json_with_context};

#[derive(Args, Debug)]
pub struct Params {
    #[arg(
        help = "Select an overlay (infer active context, then host_overlay); emit local data, dependency overlays, and resolved host values"
    )]
    name: Option<String>,

    #[arg(
        long,
        help = "Use sudo to read protected targets while inferring the overlay"
    )]
    sudo: bool,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    tracing::debug!(?cli, ?args, "CLI args");

    let repo = Repository::new(cli.resolve_home()?);
    let ctx = Context::builder()
        .repository(repo.clone())
        .root(
            std::env::var_os("OVER_TARGET")
                .map(std::path::PathBuf::from)
                .or_else(dirs::home_dir)
                .context("could not determine home directory")?,
        )
        .no_prompt(true)
        .read_only(true)
        .privileged_inspection(args.sudo)
        .build();
    let explicit = args.name.clone();
    let selection_ctx = ctx.clone();
    let selected = tokio::task::spawn_blocking(move || {
        crate::selection::select(
            &selection_ctx,
            explicit.as_deref(),
            &[],
            crate::selection::HostFallback::WhenAbsent,
        )
    })
    .await??;
    let data = ctx.prepare_rendering(&selected)?.data_context()?;

    print_json_with_context(
        &data,
        JsonErrorContext {
            serialize: "failed to serialize overlay data as JSON",
            write: "failed to write overlay data to stdout",
            flush: "failed to flush overlay data",
        },
    )
}
