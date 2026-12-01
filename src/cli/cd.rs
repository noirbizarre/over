use std::io::{self, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use clap::Args;

use crate::cli::CLI;
use crate::overlays::{Repository, mapping};

#[derive(Args, Debug)]
pub struct Params {
    /// Resolve exactly this overlay instead of the repository root
    overlay: Option<String>,
}

fn resolve(root: PathBuf, overlay: Option<&str>) -> Result<String> {
    let repository = Repository::new(root);
    let root = repository.root.canonicalize().with_context(|| {
        format!(
            "repository directory is unavailable: {}",
            repository.root.display()
        )
    })?;
    let target = match overlay {
        Some(name) => repository.get(name)?.root,
        None => repository.root,
    };
    let target = target
        .canonicalize()
        .with_context(|| format!("directory is unavailable: {}", target.display()))?;
    ensure!(target.is_dir(), "not a directory: {}", target.display());
    // Check physical identity so a symlink cannot navigate outside the selected repository.
    ensure!(
        target.starts_with(&root),
        "overlay is outside the repository"
    );
    ensure!(
        !target.starts_with(root.join(".over")),
        ".over is reserved repository administration"
    );
    let target = mapping::absolute(&target)?;
    let target = target
        .to_str()
        .context("directory path is not valid UTF-8")?;
    // Shell command substitution is line-oriented and would silently corrupt these names.
    ensure!(
        !target.contains(['\n', '\r']),
        "directory path contains a newline"
    );
    Ok(target.to_owned())
}

pub async fn execute(cli: &CLI, params: &Params) -> Result<()> {
    let root = cli.resolve_home()?;
    let overlay = params.overlay.clone();
    let target = tokio::task::spawn_blocking(move || resolve(root, overlay.as_deref())).await??;
    // Navigation consumes a literal path, not the abbreviated paths used in human-facing reports.
    writeln!(io::stdout().lock(), "{target}")?;
    Ok(())
}
