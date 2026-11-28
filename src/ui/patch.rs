//! Interactive presentation only; decisions do not themselves mutate an index.

use std::io::{IsTerminal as _, Write as _};

use anyhow::{Context as _, Result, ensure};
use choisir::Select;

use crate::actions::git::patch::Unit;
use crate::stage::patch::Decision;
use crate::ui::style::DialogTheme;

pub(crate) fn select(unit: &Unit, dry_run: bool) -> Result<Decision> {
    let _pause = super::progress::pause()?;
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
    if dry_run {
        return Ok(Decision::Skip);
    }
    let choice = Select::new()
        .with_theme(&DialogTheme::default())
        .with_prompt("Stage this change?")
        .with_help("Finish applies accepted choices; Cancel discards all")
        .inline()
        .shortcuts(&[('a', 0), ('s', 1), ('f', 2), ('c', 3)])
        .items([
            (Decision::Accept, "Accept"),
            (Decision::Skip, "Skip"),
            (Decision::Finish, "Finish"),
            (Decision::Cancel, "Cancel"),
        ])
        .default(1)
        .interact_opt()
        .context("patch selection interrupted; no choices staged")?;
    Ok(choice.unwrap_or(Decision::Cancel))
}
