//! Present generated configuration snapshots with the host repository's Git settings.

use std::fs;
use std::process::Command;

use anyhow::{Context as _, Result, ensure};
use git2::Repository;

use crate::ui;

pub(crate) fn present(repo: &Repository, inputs: (String, String), difftool: bool) -> Result<()> {
    if inputs.0 == inputs.1 {
        return Ok(());
    }
    let directory = tempfile::tempdir().context("failed to create config diff inputs")?;
    let overlay = directory.path().join("overlay");
    let local = directory.path().join("local");
    fs::write(&overlay, inputs.0).context("failed to write overlay config diff input")?;
    fs::write(&local, inputs.1).context("failed to write local config diff input")?;
    let _pause = ui::progress::pause()?;
    let mut command = Command::new("git");
    command.current_dir(repo.workdir().unwrap_or_else(|| repo.path()));
    // Parent Git processes may export routing for a different repository or index.
    for variable in crate::utils::GIT_ROUTING_VARIABLES {
        command.env_remove(variable);
    }
    command.arg(if difftool { "difftool" } else { "diff" });
    if !difftool {
        command.arg("--ext-diff");
        if let Some(color) = ui::style::color_option() {
            command.arg(if color { "--color" } else { "--no-color" });
        }
    }
    let status = command
        .args(["--no-index", "--"])
        .arg(&overlay)
        .arg(&local)
        .status()
        .context("failed to run Git config diff presentation")?;
    // No-index implies --exit-code for both diff and difftool; tool failures reported
    // by Git have a distinct error status, including trusted difftool failures.
    ensure!(
        status.success() || status.code() == Some(1),
        "Git config diff presentation failed ({status})"
    );
    Ok(())
}
