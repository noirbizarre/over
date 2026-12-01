use anyhow::{Context, Result};
use clap::Parser;

use super::CLI;
use crate::overlays::Repository;

#[derive(Parser, Debug)]
#[command(
    long_about = "Open the root descriptor, or an explicitly named overlay's own descriptor, in VISUAL or EDITOR from the repository root. If an existing overlay has no descriptor, save in the editor to create one in the preferred format. Host overlays and contextual selection never change the target. Configuration is not applied."
)]
pub struct Params {
    /// Overlay name/path to edit instead of the root descriptor
    overlay: Option<String>,
}

pub async fn execute(args: &CLI, params: &Params) -> Result<()> {
    let repository = Repository::new(args.resolve_home()?);
    let descriptor = match &params.overlay {
        Some(name) => repository.editable_overlay_descriptor(name)?,
        None => repository.root_descriptor()?.with_context(|| {
            format!(
                "no root descriptor (over.toml, over.yaml or over.yml) in {}",
                repository.root.display()
            )
        })?,
    };
    crate::editor::open(&descriptor, &repository.root).await
}
