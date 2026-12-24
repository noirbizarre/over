//! Overlay files that sit inside a Git repository the overlay does not declare.
//!
//! Applying them is never silently refused: the repository was cloned by the
//! user, not by the overlay, so the user decides once per repository whether
//! the overlay takes ownership of it, leaves its files alone or writes into it.

use std::path::Path;

use anyhow::{Context as _, Result};
use choisir::{ContextPosition, PromptLayout, SelectItem};

use crate::exec::Context;
use crate::ui;
use crate::ui::prompt::Prompts;
use crate::ui::style;
use crate::utils::short_path;

/// What `initialize` does with the files below one undeclared repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Leave the files out. The checkout stays incomplete and the next apply asks again.
    Skip,
    /// Write the files into the repository's working tree.
    Apply,
}

/// The answers offered to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Add,
    Skip,
    Apply,
}

impl Choice {
    const ALL: [Choice; 3] = [Choice::Add, Choice::Skip, Choice::Apply];

    fn item(self) -> SelectItem<Self> {
        let (label, shortcut) = match self {
            Self::Add => ("Add the repository to the overlay", 'a'),
            Self::Skip => ("Skip these files", 's'),
            Self::Apply => ("Apply these files anyway", 'y'),
        };
        SelectItem::new(self, label).shortcut(shortcut)
    }
}

/// Decide what happens to `files` overlay files below the repository at `directory`.
///
/// Without a way to ask (`--no-prompt`) or with `--force`, the files are skipped:
/// `--force` overwrites ordinary files but never writes into a protected checkout,
/// and a skipped file must not stop the other overlay files from being applied.
pub(super) fn resolve(
    ctx: &Context,
    overlay: &str,
    directory: &Path,
    files: usize,
) -> Result<Decision> {
    if ctx.no_prompt || ctx.force {
        ui::warn(format!(
            "{} skipped {files} file(s) inside the Git repository {} because the overlay does not declare it (run `over apply` interactively to choose)",
            crate::ui::emojis::warning(),
            style::path(short_path(&directory.to_string_lossy())).for_stderr(),
        ));
        return Ok(Decision::Skip);
    }
    match prompt(directory, files)? {
        Choice::Skip => Ok(Decision::Skip),
        Choice::Apply => Ok(Decision::Apply),
        Choice::Add => match declare(ctx, overlay, directory) {
            // Once declared, the repository is a path the overlay owns, so its files apply.
            Ok(()) => Ok(Decision::Apply),
            Err(error) => {
                // A repository that cannot be declared (for example it has no origin remote)
                // must not abort the whole apply; its files wait for the next run.
                ui::warn(format!(
                    "{} could not add {} to the overlay, skipping its files: {error:#}",
                    crate::ui::emojis::warning(),
                    style::path(short_path(&directory.to_string_lossy())).for_stderr(),
                ));
                Ok(Decision::Skip)
            }
        },
    }
}

fn prompt(directory: &Path, files: usize) -> Result<Choice> {
    let question = format!(
        "{} overlay file(s) belong inside the Git repository {}, which the overlay does not declare",
        files,
        style::path(short_path(&directory.to_string_lossy())),
    );
    Prompts::default()
        .select()
        .with_prompt(question)
        .layout(PromptLayout {
            keybindings_position: ContextPosition::Hidden,
            ..Default::default()
        })
        .default(0)
        .choices(Choice::ALL.into_iter().map(Choice::item))
        .interact()
        .map_err(|error| anyhow::anyhow!("prompt failed: {error}"))
}

/// Record the repository in the overlay descriptor, as `over add` does for repositories it finds.
fn declare(ctx: &Context, overlay: &str, directory: &Path) -> Result<()> {
    let overlay = ctx.repository.get(overlay)?;
    let git_repo = git2::Repository::open(directory)
        .with_context(|| format!("cannot open the Git repository '{}'", directory.display()))?;
    // The mount code succeeds without declaring anything when there is no URL to record,
    // and it still tags the repository with the overlay; a silent no-op here would apply
    // files into a repository the overlay still does not declare.
    anyhow::ensure!(
        git_repo
            .find_remote("origin")
            .is_ok_and(|remote| remote.url().is_ok()),
        "it has no origin remote whose URL could be recorded"
    );
    // `apply` runs this on a blocking thread of the runtime that drives the
    // plan, and the shared mount code is asynchronous.
    tokio::runtime::Handle::current().block_on(crate::cli::git::mount::mount_repository(
        &ctx.repository,
        &overlay,
        &git_repo,
        &ctx.root,
        false,
        false,
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn context(home: &Path, root: &Path) -> Context {
        Context::builder()
            .repository(crate::overlays::Repository::new(home.into()))
            .root(root.into())
            .build()
            .as_ref()
            .clone()
    }

    #[rstest::rstest]
    #[case::no_prompt(true, false)]
    #[case::force(false, true)]
    fn without_a_way_to_ask_the_files_are_skipped(#[case] no_prompt: bool, #[case] force: bool) {
        let ctx = Context {
            no_prompt,
            force,
            ..Default::default()
        };
        assert_eq!(
            resolve(&ctx, "ov", Path::new("/target/repo"), 2).unwrap(),
            Decision::Skip
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn declaring_a_repository_records_it_in_the_overlay_descriptor_from_a_blocking_thread() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let overlay = home.path().join("dotfiles");
        fs::create_dir_all(&overlay).unwrap();
        fs::write(overlay.join("over.toml"), "target = \"~\"\n").unwrap();
        let clone = root.path().join("clone");
        let repository = git2::Repository::init(&clone).unwrap();
        repository
            .remote("origin", "https://example.com/clone.git")
            .unwrap();
        let ctx = context(home.path(), root.path());
        // The apply plan runs this on a blocking thread, so the test does too.
        let directory = clone.clone();
        tokio::task::spawn_blocking(move || declare(&ctx, "dotfiles", &directory))
            .await
            .unwrap()
            .unwrap();
        let descriptor = fs::read_to_string(overlay.join("over.toml")).unwrap();
        assert!(
            descriptor.contains("https://example.com/clone.git"),
            "{descriptor}"
        );
        assert!(descriptor.contains("clone"), "{descriptor}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_repository_without_an_origin_cannot_be_declared() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let overlay = home.path().join("dotfiles");
        fs::create_dir_all(&overlay).unwrap();
        fs::write(overlay.join("over.toml"), "target = \"~\"\n").unwrap();
        let clone = root.path().join("clone");
        git2::Repository::init(&clone).unwrap();
        let ctx = context(home.path(), root.path());
        let directory = clone.clone();
        let result = tokio::task::spawn_blocking(move || declare(&ctx, "dotfiles", &directory))
            .await
            .unwrap();
        assert!(result.is_err());
        // A failed declaration must leave the descriptor as the user wrote it.
        assert_eq!(
            fs::read_to_string(overlay.join("over.toml")).unwrap(),
            "target = \"~\"\n"
        );
    }
}
