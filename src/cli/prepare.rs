//! Repairs of checkout records that `over apply` and `over sync` run before building a plan.

use anyhow::Result;

use crate::materialize::virtual_checkout::{rebase, renamed};
use crate::overlays::{Overlay, Repository};
use crate::ui::{self, emojis, style};

/// Make virtual checkouts of an overlay that was renamed in its source repository
/// follow the new name, before planning would reject them. Returns the new names.
pub(super) async fn follow_renamed_overlays(
    repository: Repository,
    dry_run: bool,
) -> Result<Vec<String>> {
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
    Ok(followed.into_iter().map(|item| item.to).collect())
}

/// How to give a new base to checkouts whose recorded base commit was removed.
pub(super) struct BaseRecovery {
    /// The revision named on the command line.
    pub revision: Option<String>,
    pub no_prompt: bool,
    pub dry_run: bool,
}

/// Give virtual checkouts whose recorded base commit was removed from the source
/// repository a new base, before planning fails on them.
///
/// Planning is synchronous and cannot ask questions, so this runs first. Without
/// a terminal (or with `--no-prompt`) nothing is changed: planning then stops with
/// an error that explains how to recover.
pub(super) async fn recover_missing_bases(
    recovery: BaseRecovery,
    repository: Repository,
    overlays: &[Overlay],
) -> Result<()> {
    let names: Vec<String> = overlays
        .iter()
        .map(|overlay| overlay.name.clone())
        .collect();
    let BaseRecovery {
        revision,
        no_prompt,
        dry_run,
    } = recovery;
    let can_prompt = !dry_run && crate::actions::git::layout::terminal_available(no_prompt);
    let outcome = tokio::task::spawn_blocking(move || {
        let mode = match (&revision, can_prompt) {
            (Some(revision), _) => rebase::Mode::Revision(revision),
            (None, true) => rebase::Mode::Prompt,
            (None, false) => rebase::Mode::Report,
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
                emojis::warning().for_stderr(),
                missing.base_oid,
                style::overlay(&missing.overlay).for_stderr(),
            ));
        }
    }
    Ok(())
}
