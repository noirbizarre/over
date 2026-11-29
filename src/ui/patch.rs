//! Interactive presentation only; decisions do not themselves mutate an index.

use std::io::{IsTerminal as _, Write as _};

use anyhow::{Context as _, Result, ensure};

use crate::actions::git::patch::Unit;
use crate::stage::patch::Decision;
use crate::ui::prompt::Prompts;

pub(crate) fn select(unit: &Unit, dry_run: bool) -> Result<Decision> {
    let pause = super::progress::pause()?;
    ensure!(
        dry_run || std::io::stdin().is_terminal(),
        "over add --patch requires a terminal (use --dry-run to preview)"
    );
    let mut output = std::io::stderr().lock();
    writeln!(
        output,
        "\n{}: {}{}",
        super::style::path(unit.path.display()).for_stderr(),
        unit.description,
        if dry_run { " (candidate)" } else { "" }
    )?;
    output.write_all(&unit.patch)?;
    output.flush()?;
    drop(output);
    drop(pause);
    if dry_run {
        return Ok(Decision::Skip);
    }
    let prompts = Prompts::default();
    let choice = prompts
        .select()
        .with_prompt("Stage this change?")
        .with_help("Finish applies accepted choices; Cancel discards all")
        .inline()
        .item_with_shortcut(Decision::Accept, "Accept", 'a')
        .item_with_shortcut(Decision::Skip, "Skip", 's')
        .item_with_shortcut(Decision::Finish, "Finish", 'f')
        .item_with_shortcut(Decision::Cancel, "Cancel", 'c')
        .default(1)
        .interact_opt()
        .context("patch selection interrupted; no choices staged")?;
    Ok(choice.unwrap_or(Decision::Cancel))
}
