//! Interactive presentation only; decisions do not themselves mutate an index.

use std::io::{IsTerminal as _, Write as _};

use anyhow::{Context as _, Result, ensure};
use choisir::{ContextPosition, PromptLayout, Select};

use crate::actions::git::patch::{Kind, Unit};
use crate::stage::patch::Decision;
use crate::ui::prompt::Prompts;

pub(crate) fn select(unit: &Unit, dry_run: bool) -> Result<Decision> {
    let pause = super::progress::pause()?;
    ensure!(
        dry_run || std::io::stdin().is_terminal(),
        "over add --patch requires a terminal (use --dry-run to preview)"
    );
    // Like `git add -p`: the diff is Git's own output, on standard output, unpaged.
    let mut output = std::io::stdout().lock();
    output.write_all(&unit.header)?;
    output.write_all(&unit.display)?;
    output.flush()?;
    drop(output);
    drop(pause);
    if dry_run {
        return Ok(Decision::Skip);
    }
    let prompts = Prompts::default();
    let choice = stage_prompt(&prompts, question(unit))
        .interact_opt()
        .context("patch selection interrupted; no choices staged")?;
    Ok(choice.unwrap_or(Decision::Cancel))
}

fn question(unit: &Unit) -> String {
    let change = match unit.kind {
        Kind::Hunk => "this hunk",
        Kind::Mode => "mode change",
        Kind::Addition => "addition",
        Kind::Deletion => "deletion",
        Kind::Binary => "binary change",
    };
    let (number, count) = unit.position;
    format!("({number}/{count}) Stage {change}?")
}

fn stage_prompt(prompts: &Prompts, question: String) -> Select<'_, Decision> {
    prompts
        .select()
        .with_prompt(question)
        .with_help("Finish applies accepted choices; Cancel discards all")
        .layout(PromptLayout {
            keybindings_position: ContextPosition::Hidden,
            ..Default::default()
        })
        .item_with_shortcut(Decision::Accept, "Accept", 'a')
        .item_with_shortcut(Decision::Skip, "Skip", 's')
        .item_with_shortcut(Decision::Finish, "Finish", 'f')
        .item_with_shortcut(Decision::Cancel, "Cancel", 'c')
        .default(1)
}

#[cfg(test)]
mod tests {
    use choisir::testing::{Key, ScriptSession};

    use super::*;

    #[test]
    fn each_choice_has_its_own_line_and_no_keyboard_footer_follows() {
        let prompts = Prompts::default();
        let mut session = ScriptSession::new([Key::Enter]);
        stage_prompt(&prompts, "Stage this hunk?".to_owned())
            .interact_with_session(&mut session)
            .unwrap();
        let rows: Vec<_> = session.transcript()[0].frames()[0]
            .plain_rows()
            .into_iter()
            .filter(|row| !row.trim().is_empty())
            .collect();
        assert_eq!(rows.len(), 5, "{rows:?}");
        for (row, label) in rows[1..].iter().zip(["ccept", "kip", "inish", "ancel"]) {
            assert!(row.contains(label), "{rows:?}");
        }
        session.assert_finished().unwrap();
    }
}
