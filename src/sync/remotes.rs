//! Remote URLs of overlay-declared repositories that differ from their declaration.
//!
//! The declaration and the repository can each be the one that is right: the overlay may have
//! been edited since the clone, or the remote may have been changed in the repository on purpose.
//! Synchronization therefore asks which side to keep, in the direction its options allow:
//! `pull` replaces the repository's URL with the declared one, and `push` records the
//! repository's URL in the overlay.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use super::{OverlayOutcome, SyncOptions, SyncOutcome, blocked};
use crate::actions::git::config::GitRepoConfig;
use crate::actions::git::layout;
use crate::actions::git::remote_urls::{self, Choice, Drift};
use crate::desired::{DesiredTree, Provenance};
use crate::overlays::Repository;
use crate::ui::rich::{Rich, command, rich};
use crate::utils::short_path;

/// One declared repository, as synchronization sees it.
struct Declared<'a> {
    overlay: &'a str,
    repo_key: &'a str,
    target: &'a Path,
    config: &'a GitRepoConfig,
}

/// Settle the drifted remote URLs of every repository the tree declares.
///
/// Repositories without drift produce no outcome: they are not what the user needs to hear about.
///
/// `seen` holds the repositories already settled by an earlier tree of the same run. Overlays
/// that share a dependency declare the same repository, and the later tree still carries the
/// URL declared before the user's answer, so asking again would compare against stale data.
pub(crate) fn sync_remote_urls(
    repository: &Repository,
    desired: &DesiredTree,
    opts: &SyncOptions,
    seen: &mut BTreeSet<PathBuf>,
) -> Result<Vec<OverlayOutcome>> {
    let interactive = layout::terminal_available(opts.no_prompt);
    let mut outcomes = Vec::new();
    for entry in desired.entries() {
        let Provenance::Git {
            overlay,
            repo_key,
            config,
        } = &entry.provenance
        else {
            continue;
        };
        if !seen.insert(entry.target.clone()) {
            continue;
        }
        outcomes.extend(reconcile(
            repository,
            &Declared {
                overlay,
                repo_key,
                target: &entry.target,
                config,
            },
            opts,
            interactive,
            &mut remote_urls::choose,
        )?);
    }
    Ok(outcomes)
}

/// The hint for a drift that nobody could decide on.
fn decide_hint() -> Rich {
    rich![
        "run ",
        command("over apply"),
        " to set the declared URL, or rerun ",
        command("over sync"),
        " in a terminal to choose"
    ]
}

/// Settle one repository. `choose` is only called when a person can answer.
fn reconcile(
    repository: &Repository,
    declared: &Declared<'_>,
    opts: &SyncOptions,
    interactive: bool,
    choose: &mut dyn FnMut(&Path, &Drift, bool, bool) -> Result<Choice>,
) -> Result<Vec<OverlayOutcome>> {
    let target: PathBuf = declared.target.to_path_buf();
    let outcome = |outcome| OverlayOutcome {
        overlay: declared.overlay.to_owned(),
        outcome,
    };
    let drifts = match remote_urls::inspect(&target, declared.config) {
        Ok(drifts) => drifts,
        // Parser details can contain credentials, so only the fact is reported.
        Err(_) => {
            return Ok(vec![outcome(blocked(
                target,
                "cannot inspect the Git configuration",
                None,
            ))]);
        }
    };
    let mut outcomes = Vec::new();
    // Recorded together afterwards, so a repository's declaration is rewritten once.
    let mut backports = BTreeMap::new();
    for drift in drifts {
        if opts.dry_run {
            outcomes.push(outcome(SyncOutcome::Preview {
                path: target.clone(),
                action: format!(
                    "reconcile {} of {} with the overlay",
                    drift.key(),
                    short_path(&target.to_string_lossy())
                ),
            }));
            continue;
        }
        if !interactive {
            outcomes.push(outcome(blocked(
                target.clone(),
                format!("{} differs from the overlay", drift.key()),
                Some(decide_hint()),
            )));
            continue;
        }
        match choose(&target, &drift, opts.pull, opts.push)? {
            Choice::Overwrite => {
                remote_urls::overwrite(&target, declared.config, &drift)?;
                outcomes.push(outcome(SyncOutcome::RemoteOverwritten {
                    path: target.clone(),
                    remote: drift.remote,
                }));
            }
            Choice::Backport => {
                backports.insert(drift.remote, drift.actual);
            }
            Choice::Skip => outcomes.push(outcome(blocked(
                target.clone(),
                format!("{} differs from the overlay (skipped)", drift.key()),
                Some(decide_hint()),
            ))),
        }
    }
    if !backports.is_empty() {
        let overlay = repository.get(declared.overlay)?;
        crate::git_config::backport_remote_urls(&overlay, declared.repo_key, &backports)
            .and_then(|changes| changes.publish())
            .with_context(|| {
                format!(
                    "failed to record the remote URLs of {} in overlay {}",
                    target.display(),
                    declared.overlay
                )
            })?;
        outcomes.extend(backports.into_keys().map(|remote| {
            outcome(SyncOutcome::RemoteBackported {
                path: target.clone(),
                remote,
            })
        }));
    }
    Ok(outcomes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use std::fs;
    use tempfile::TempDir;

    const DECLARED: &str = "git@github.com:example/repo.git";
    const ACTUAL: &str = "https://github.com/example/repo.git";

    struct Fixture {
        _directory: TempDir,
        home: PathBuf,
        target: PathBuf,
        config: GitRepoConfig,
    }

    impl Fixture {
        fn new(descriptor: &str) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let home = directory.path().join("over");
            fs::create_dir_all(home.join("ov")).unwrap();
            fs::write(home.join("ov/over.toml"), descriptor).unwrap();
            let target = directory.path().join("checkout");
            git2::Repository::init(&target)
                .unwrap()
                .remote("origin", ACTUAL)
                .unwrap();
            Self {
                _directory: directory,
                home,
                target,
                config: toml::from_str(&format!("url = '{DECLARED}'")).unwrap(),
            }
        }

        fn run(
            &self,
            opts: SyncOptions,
            interactive: bool,
            choice: Option<Choice>,
        ) -> Vec<SyncOutcome> {
            reconcile(
                &Repository::new(self.home.clone()),
                &Declared {
                    overlay: "ov",
                    repo_key: ".",
                    target: &self.target,
                    config: &self.config,
                },
                &opts,
                interactive,
                &mut |_, _, _, _| choice.ok_or_else(|| anyhow::anyhow!("nobody can answer")),
            )
            .unwrap()
            .into_iter()
            .map(|item| item.outcome)
            .collect()
        }

        fn stored(&self) -> String {
            git2::Repository::open(&self.target)
                .unwrap()
                .config()
                .unwrap()
                .get_string("remote.origin.url")
                .unwrap()
        }

        fn declaration(&self) -> String {
            fs::read_to_string(self.home.join("ov/over.toml")).unwrap()
        }
    }

    fn descriptor() -> String {
        format!("target = '~'\ngit = '{DECLARED}'\n")
    }

    #[test]
    fn overwriting_sets_the_declared_url_and_leaves_the_overlay_alone() {
        let fixture = Fixture::new(&descriptor());
        let outcomes = fixture.run(SyncOptions::default(), true, Some(Choice::Overwrite));
        assert!(matches!(
            outcomes.as_slice(),
            [SyncOutcome::RemoteOverwritten { remote, .. }] if remote == "origin"
        ));
        assert_eq!(fixture.stored(), DECLARED);
        assert_eq!(fixture.declaration(), descriptor());
    }

    #[test]
    fn backporting_records_the_repository_url_and_leaves_the_repository_alone() {
        let fixture = Fixture::new(&descriptor());
        let outcomes = fixture.run(SyncOptions::default(), true, Some(Choice::Backport));
        assert!(matches!(
            outcomes.as_slice(),
            [SyncOutcome::RemoteBackported { remote, .. }] if remote == "origin"
        ));
        assert_eq!(fixture.stored(), ACTUAL);
        assert_eq!(
            fixture.declaration(),
            format!("target = '~'\ngit = '{ACTUAL}'\n")
        );
    }

    #[test]
    fn skipping_changes_nothing_and_asks_for_attention() {
        let fixture = Fixture::new(&descriptor());
        let outcomes = fixture.run(SyncOptions::default(), true, Some(Choice::Skip));
        assert!(outcomes.iter().all(SyncOutcome::needs_attention));
        assert_eq!(outcomes.len(), 1);
        assert_eq!(fixture.stored(), ACTUAL);
        assert_eq!(fixture.declaration(), descriptor());
    }

    #[test]
    fn a_run_without_a_terminal_never_asks_and_changes_nothing() {
        let fixture = Fixture::new(&descriptor());
        let outcomes = fixture.run(SyncOptions::default(), false, None);
        assert!(matches!(
            outcomes.as_slice(),
            [SyncOutcome::Blocked { issue, .. }] if issue == "remote.origin.url differs from the overlay"
        ));
        assert_eq!(fixture.stored(), ACTUAL);
        assert_eq!(fixture.declaration(), descriptor());
    }

    #[test]
    fn a_preview_changes_nothing_and_does_not_ask() {
        let fixture = Fixture::new(&descriptor());
        let opts = SyncOptions {
            dry_run: true,
            ..SyncOptions::default()
        };
        let outcomes = fixture.run(opts, true, None);
        assert!(matches!(outcomes.as_slice(), [SyncOutcome::Preview { .. }]));
        assert_eq!(fixture.stored(), ACTUAL);
        assert_eq!(fixture.declaration(), descriptor());
    }

    #[test]
    fn a_repository_that_matches_its_declaration_produces_no_outcome() {
        let fixture = Fixture::new(&descriptor());
        git2::Repository::open(&fixture.target)
            .unwrap()
            .remote_set_url("origin", DECLARED)
            .unwrap();
        assert!(fixture.run(SyncOptions::default(), true, None).is_empty());
    }

    #[rstest]
    #[case::pull_only(true, false)]
    #[case::push_only(false, true)]
    fn the_options_of_the_command_limit_the_directions_that_are_offered(
        #[case] pull: bool,
        #[case] push: bool,
    ) {
        let fixture = Fixture::new(&descriptor());
        let opts = SyncOptions {
            pull,
            push,
            ..SyncOptions::default()
        };
        let mut offered = None;
        reconcile(
            &Repository::new(fixture.home.clone()),
            &Declared {
                overlay: "ov",
                repo_key: ".",
                target: &fixture.target,
                config: &fixture.config,
            },
            &opts,
            true,
            &mut |_, _, overwrite, backport| {
                offered = Some((overwrite, backport));
                Ok(Choice::Skip)
            },
        )
        .unwrap();
        assert_eq!(offered, Some((pull, push)));
    }
}
