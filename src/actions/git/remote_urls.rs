//! Remote URLs that differ between an overlay's declaration and an existing repository.
//!
//! Cloning is the only moment the declared URL is used as is: afterwards the repository's own
//! configuration is authoritative for Git. A declaration edited later, or a repository whose
//! remote was changed by hand, therefore drifts silently. `over apply` and `over sync` detect
//! that drift here and let the user decide which side wins.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use choisir::{ContextPosition, DescriptionPosition, PromptLayout};
use git2::{Config, ErrorCode, Repository};

use super::config::GitRepoConfig;
use super::diagnostics::display_value;
use crate::exec::Context;
use crate::ui::{self, emojis, style};

/// One remote whose stored URL differs from the declared one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Drift {
    pub remote: String,
    pub declared: String,
    pub actual: String,
}

impl Drift {
    /// The Git configuration key holding the URL.
    pub fn key(&self) -> String {
        format!("remote.{}.url", self.remote)
    }

    fn declared_display(&self) -> String {
        display_value(&self.key(), &self.declared)
    }

    fn actual_display(&self) -> String {
        display_value(&self.key(), &self.actual)
    }

    /// Print the drift above a prompt: what differs, then each side on its own line.
    ///
    /// A prompt heading is one truncated line, so the details cannot be part of it. They go to
    /// stderr like the prompt itself, so every value is styled for it. Urls get the style of
    /// repositories, as in `over git mount`.
    fn show(&self, target: &Path) {
        ui::warn(format!(
            "{} of {} differs from the overlay\n  repository  {}\n  overlay     {}",
            style::key(self.key()).for_stderr(),
            style::path(target.display()).for_stderr(),
            style::repository(self.actual_display()).for_stderr(),
            style::repository(self.declared_display()).for_stderr(),
        ));
    }
}

/// What the user decided for one drifted URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    /// Write the declared URL into the repository.
    Overwrite,
    /// Write the repository's URL into the overlay declaration.
    Backport,
    /// Leave both sides as they are.
    Skip,
}

/// The URLs a declaration requires, by remote name.
///
/// Declared `remotes` win over the top-level `url` for the same name, as they do when the
/// settings are provisioned and when status compares them.
pub(crate) fn declared_urls(config: &GitRepoConfig) -> BTreeMap<String, String> {
    let mut urls = BTreeMap::new();
    if !config.url.is_empty() {
        urls.insert("origin".to_owned(), config.url.clone());
    }
    for (name, remote) in config.remotes.iter().flatten() {
        urls.insert(name.clone(), remote.url.clone());
    }
    urls
}

/// Open an existing repository declared at `target`, or `None` when there is none to inspect.
///
/// A broken deployment is already reported by the entry status, so it is not an error here.
fn open(target: &Path, config: &GitRepoConfig) -> Result<Option<Repository>> {
    let bare = config.worktree || config.worktrees.is_some();
    let path = if bare {
        target.join(".git")
    } else {
        target.to_path_buf()
    };
    if !path.try_exists()? {
        return Ok(None);
    }
    let opened = if bare {
        Repository::open_bare(&path)
    } else {
        Repository::open(&path)
    };
    Ok(opened.ok())
}

/// Declared remotes that exist in the repository with another URL.
///
/// A remote that does not exist yet is not drift: provisioning creates it without asking,
/// because nothing is overwritten.
pub(crate) fn inspect(target: &Path, config: &GitRepoConfig) -> Result<Vec<Drift>> {
    let Some(repo) = open(target, config)? else {
        return Ok(Vec::new());
    };
    // Read the repository's own file, as status does, so an `insteadOf` rewrite cannot hide drift.
    let stored = Config::open(&repo.commondir().join("config"))
        .context("cannot read the repository configuration")?;
    let mut drifts = Vec::new();
    for (remote, declared) in declared_urls(config) {
        let key = format!("remote.{remote}.url");
        let mut values = Vec::new();
        match stored.multivar(&key, None) {
            Ok(mut entries) => {
                while let Some(entry) = entries.next() {
                    values.push(entry?.value().unwrap_or("").to_owned());
                }
            }
            Err(error) if error.code() == ErrorCode::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        // Git uses the last value, and status compares the same one.
        let Some(actual) = values.pop() else {
            continue;
        };
        if actual != declared {
            drifts.push(Drift {
                remote,
                declared,
                actual,
            });
        }
    }
    Ok(drifts)
}

/// Store the declared URL in the repository's configuration.
pub(crate) fn overwrite(target: &Path, config: &GitRepoConfig, drift: &Drift) -> Result<()> {
    let repo = open(target, config)?
        .with_context(|| format!("{} is no longer a Git repository", target.display()))?;
    crate::document_edit::git::write(
        &repo.commondir().join("config"),
        BTreeMap::from([(drift.key(), Some(drift.declared.clone().into()))]),
    )
    .with_context(|| format!("failed to set {} in {}", drift.key(), target.display()))
}

/// Ask whether `over apply` may replace the stored URL with the declared one.
pub(crate) fn confirm_overwrite(target: &Path, drift: &Drift) -> Result<bool> {
    drift.show(target);
    ui::prompt::Prompts::default()
        .confirm()
        .with_prompt("Replace the repository's URL with the overlay's?")
        // Declining keeps the repository as the user left it.
        .default(false)
        .interact()
        .context("remote URL confirmation failed")
}

/// Ask which side of the drift `over sync` should keep.
///
/// Each direction is offered only when the options of the command allow it.
pub(crate) fn choose(
    target: &Path,
    drift: &Drift,
    overwrite: bool,
    backport: bool,
) -> Result<Choice> {
    drift.show(target);
    let prompts = ui::prompt::Prompts::default();
    let mut select = prompts
        .select()
        .with_prompt("How should the two URLs be reconciled?")
        // Each choice is one line followed by its description, and the keyboard hints are left
        // out, as for the other prompts that settle a conflict.
        .layout(PromptLayout {
            keybindings_position: ContextPosition::Hidden,
            description_position: DescriptionPosition::Inline,
            ..Default::default()
        });
    let mut default = 0;
    if overwrite {
        select = select.item_with_description(
            Choice::Overwrite,
            "Overwrite",
            "Set the overlay's URL in the repository",
        );
        default += 1;
    }
    if backport {
        select = select.item_with_description(
            Choice::Backport,
            "Backport",
            "Record the repository's URL in the overlay",
        );
        default += 1;
    }
    // Skipping is the choice that cannot change anything, so it is the default, and Esc
    // (which makes `interact_opt` return `None`) means the same.
    Ok(select
        .item_with_description(Choice::Skip, "Skip", "Leave both as they are")
        .default(default)
        .interact_opt()
        .context("remote URL selection interrupted")?
        .unwrap_or(Choice::Skip))
}

/// Settle every drifted URL of the declared repositories for `over apply`.
///
/// This runs before the concurrent provisioning tasks: prompts cannot share them. It returns one
/// error for each repository that could not be updated.
pub(crate) fn resolve_all(
    ctx: &Context,
    declared: &[(PathBuf, GitRepoConfig)],
) -> Vec<super::ProvisionFailure> {
    // A preview changes nothing.
    if ctx.dry_run {
        return Vec::new();
    }
    let interactive = super::layout::can_prompt(ctx);
    let mut errors = Vec::new();
    for (target, config) in declared {
        if let Err(error) = resolve(ctx, target, config, interactive, &mut |target, drift| {
            confirm_overwrite(target, drift)
        }) {
            errors.push(super::ProvisionFailure {
                target: target.clone(),
                error,
            });
        }
    }
    errors
}

/// Settle the drifted URLs of one repository. `ask` is only called when a person can answer.
pub(crate) fn resolve(
    ctx: &Context,
    target: &Path,
    config: &GitRepoConfig,
    interactive: bool,
    ask: &mut dyn FnMut(&Path, &Drift) -> Result<bool>,
) -> Result<()> {
    for drift in inspect(target, config)? {
        // `--force` states the intent up front; piped input and `--no-prompt` never authorize it.
        let replace = if ctx.force {
            true
        } else if interactive {
            ask(target, &drift)?
        } else {
            ui::warn(format!(
                "{} {} keeps {} {} but the overlay declares {}; rerun in a terminal to replace it, or use --force",
                emojis::warning().for_stderr(),
                style::path(target.display()).for_stderr(),
                style::key(drift.key()).for_stderr(),
                style::repository(drift.actual_display()).for_stderr(),
                style::repository(drift.declared_display()).for_stderr(),
            ));
            false
        };
        if replace {
            overwrite(target, config, &drift)?;
            ui::info(format!(
                "{} Set {} in {}",
                emojis::checkmark(),
                style::key(drift.key()),
                style::path(target.display()),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::Context;
    use rstest::rstest;
    use tempfile::TempDir;

    const DECLARED: &str = "git@github.com:example/repo.git";
    const ACTUAL: &str = "https://github.com/example/repo.git";

    fn declaration(extra: &str) -> GitRepoConfig {
        toml::from_str(&format!("url = '{DECLARED}'\n{extra}")).unwrap()
    }

    fn repository(url: Option<&str>) -> TempDir {
        let directory = tempfile::tempdir().unwrap();
        let repo = Repository::init(directory.path()).unwrap();
        if let Some(url) = url {
            repo.remote("origin", url).unwrap();
        }
        directory
    }

    fn stored(directory: &TempDir, key: &str) -> Option<String> {
        Repository::open(directory.path())
            .unwrap()
            .config()
            .unwrap()
            .get_string(key)
            .ok()
    }

    #[test]
    fn a_remote_with_the_declared_url_is_not_drift() {
        let directory = repository(Some(DECLARED));
        assert!(
            inspect(directory.path(), &declaration(""))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_missing_remote_is_left_to_provisioning() {
        let directory = repository(None);
        assert!(
            inspect(directory.path(), &declaration(""))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_directory_that_is_not_a_repository_has_nothing_to_inspect() {
        let directory = tempfile::tempdir().unwrap();
        assert!(
            inspect(directory.path(), &declaration(""))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_different_origin_url_is_reported_with_both_values() {
        let directory = repository(Some(ACTUAL));
        assert_eq!(
            inspect(directory.path(), &declaration("")).unwrap(),
            vec![Drift {
                remote: "origin".into(),
                declared: DECLARED.into(),
                actual: ACTUAL.into(),
            }]
        );
    }

    #[test]
    fn a_declared_remote_wins_over_the_top_level_url_for_the_same_name() {
        let config = declaration("[remotes.origin]\nurl = 'https://example.com/other.git'\n");
        assert_eq!(
            declared_urls(&config)["origin"],
            "https://example.com/other.git"
        );
    }

    #[test]
    fn an_extra_remote_with_another_url_is_reported() {
        let directory = repository(Some(DECLARED));
        Repository::open(directory.path())
            .unwrap()
            .remote("upstream", ACTUAL)
            .unwrap();
        let config = declaration("[remotes.upstream]\nurl = 'git@github.com:other/repo.git'\n");
        let drifts = inspect(directory.path(), &config).unwrap();
        assert_eq!(drifts.len(), 1);
        assert_eq!(drifts[0].remote, "upstream");
    }

    #[test]
    fn overwriting_stores_the_declared_url_and_nothing_else() {
        let directory = repository(Some(ACTUAL));
        let config = declaration("");
        let drift = inspect(directory.path(), &config).unwrap().remove(0);
        overwrite(directory.path(), &config, &drift).unwrap();
        assert_eq!(stored(&directory, "remote.origin.url").unwrap(), DECLARED);
        assert_eq!(
            stored(&directory, "remote.origin.fetch").unwrap(),
            "+refs/heads/*:refs/remotes/origin/*"
        );
        assert!(inspect(directory.path(), &config).unwrap().is_empty());
    }

    #[rstest]
    #[case::accepted(true, true, DECLARED)]
    #[case::declined(true, false, ACTUAL)]
    fn an_interactive_run_replaces_the_url_only_when_the_user_accepts(
        #[case] interactive: bool,
        #[case] answer: bool,
        #[case] expected: &str,
    ) {
        let directory = repository(Some(ACTUAL));
        let mut asked = 0;
        resolve(
            &Context::builder().build(),
            directory.path(),
            &declaration(""),
            interactive,
            &mut |_, _| {
                asked += 1;
                Ok(answer)
            },
        )
        .unwrap();
        assert_eq!(asked, 1);
        assert_eq!(stored(&directory, "remote.origin.url").unwrap(), expected);
    }

    #[test]
    fn a_run_without_a_terminal_never_asks_and_keeps_the_url() {
        let directory = repository(Some(ACTUAL));
        resolve(
            &Context::builder().build(),
            directory.path(),
            &declaration(""),
            false,
            &mut |_, _| panic!("a person cannot answer"),
        )
        .unwrap();
        assert_eq!(stored(&directory, "remote.origin.url").unwrap(), ACTUAL);
    }

    #[test]
    fn force_replaces_the_url_without_asking() {
        let directory = repository(Some(ACTUAL));
        resolve(
            &Context::builder().force(true).build(),
            directory.path(),
            &declaration(""),
            false,
            &mut |_, _| panic!("--force must not ask"),
        )
        .unwrap();
        assert_eq!(stored(&directory, "remote.origin.url").unwrap(), DECLARED);
    }

    #[test]
    fn a_preview_leaves_the_url_alone() {
        let directory = repository(Some(ACTUAL));
        let errors = resolve_all(
            &Context::builder().dry_run(true).force(true).build(),
            &[(directory.path().to_path_buf(), declaration(""))],
        );
        assert!(errors.is_empty());
        assert_eq!(stored(&directory, "remote.origin.url").unwrap(), ACTUAL);
    }
}
