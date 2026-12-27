//! Choosing a new base for virtual checkouts whose recorded base commit no
//! longer exists in the source repository.
//!
//! A rebase, an amend, a squash merge or `git gc` can remove the commit a
//! checkout was last synchronized with. The record then points at nothing, and
//! every command that compares the checkout with its base fails. Only the user
//! can say which commit the checkout files correspond to, so this module never
//! guesses: it finds the affected records, resolves the revision the user chose
//! and rewrites `base_oid` — nothing else in the record changes.
//!
//! Shared by `over apply` and `over doctor --fix`. Read-only commands only
//! report the problem (see [`super::git::MissingBaseCommit`]).

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, ensure};
use git2::{BranchType, ErrorCode, Oid};

use crate::overlays::Repository as Collection;

use super::git::{discover_source, managed_subtree};
use super::state::{self, VirtualCheckoutRecord, VirtualCheckoutState};
use crate::xdg::state::StateFile;

/// A record whose base commit cannot be found in its source repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MissingBase {
    /// Key of the record in the state file, used to find it again when saving.
    pub key: String,
    pub target: PathBuf,
    pub overlay: String,
    pub managed_path: PathBuf,
    pub base_oid: String,
    /// Working directory of the source repository.
    pub repository: PathBuf,
}

/// What to do about each record found by [`rebase_missing`].
pub(crate) enum Mode<'a> {
    /// Use this revision for every affected record, without asking.
    Revision(&'a str),
    /// Ask for a revision for each affected record.
    Prompt,
    /// Change nothing. Used when no one can be asked (`--no-prompt`, no terminal).
    Report,
}

/// A record that now has a new base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rebased {
    pub missing: MissingBase,
    /// The revision as the user wrote or picked it.
    pub revision: String,
    pub new_base: Oid,
}

#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub rebased: Vec<Rebased>,
    /// Records left unchanged, because the mode was [`Mode::Report`] or the
    /// user declined.
    pub unresolved: Vec<MissingBase>,
}

/// The answer to one question: the revision, and whether to use it for the
/// remaining affected records too.
pub(crate) struct Answer {
    pub revision: String,
    pub for_all_remaining: bool,
}

/// Whether the state record describes a checkout of this overlay collection.
/// Global state can hold records of another collection with the same overlay
/// names, and rewriting those would corrupt an unrelated checkout.
fn belongs_to(collection: &Collection, record: &VirtualCheckoutRecord) -> Option<PathBuf> {
    match &record.source_repository {
        Some(source) => {
            let managed = crate::overlays::mapping::physical(&source.join(&record.managed_path));
            let root = crate::overlays::mapping::physical(&collection.root);
            match (managed, root) {
                (Ok(managed), Ok(root)) if managed.starts_with(&root) => Some(source.clone()),
                _ => None,
            }
        }
        // Records from older versions lack the repository identity. The overlay
        // itself, if it still resolves in this collection, tells where its source is.
        None => {
            let overlay = collection.get(&record.overlay).ok()?;
            let (repo, _) = discover_source(&overlay.root, overlay.branch.as_deref()).ok()?;
            repo.workdir().map(Path::to_path_buf)
        }
    }
}

/// Records of `overlays` (every overlay of the collection when `None`) whose
/// base commit is absent from the source repository, ordered by state key.
pub(crate) fn find_missing(
    state: &VirtualCheckoutState,
    collection: &Collection,
    overlays: Option<&[String]>,
) -> Result<Vec<MissingBase>> {
    let mut missing = Vec::new();
    for (key, record) in &state.checkouts {
        // An interrupted first apply has no base yet; it restarts from `HEAD`.
        if record.initializing || record.base_oid.is_empty() {
            continue;
        }
        if overlays.is_some_and(|names| !names.contains(&record.overlay)) {
            continue;
        }
        let Some(repository) = belongs_to(collection, record) else {
            continue;
        };
        // A repository that cannot be opened is reported by the commands that
        // need it; it is not a missing commit.
        let Ok(git) = git2::Repository::open(&repository) else {
            continue;
        };
        // A malformed oid is a different corruption that `base_tree` reports.
        let Ok(oid) = Oid::from_str(&record.base_oid) else {
            continue;
        };
        match git.find_commit(oid) {
            Err(error) if error.code() == ErrorCode::NotFound => missing.push(MissingBase {
                key: key.clone(),
                target: state::target_for_key(key)?,
                overlay: record.overlay.clone(),
                managed_path: record.managed_path.clone(),
                base_oid: record.base_oid.clone(),
                repository,
            }),
            _ => {}
        }
    }
    missing.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(missing)
}

/// A one-line description of a commit, to show what a chosen revision means.
pub(crate) fn describe(commit: &git2::Commit<'_>) -> String {
    let id = commit.id().to_string();
    format!(
        "{} {}",
        &id[..id.len().min(7)],
        commit.summary().ok().flatten().unwrap_or("(no message)")
    )
}

/// The commit `revision` (a branch, a tag, `HEAD` or a commit hash) names, when
/// it can serve as the base of `missing`.
pub(crate) fn resolve_revision(missing: &MissingBase, revision: &str) -> Result<(Oid, String)> {
    let git = git2::Repository::open(&missing.repository).with_context(|| {
        format!(
            "failed to open the source repository {}",
            missing.repository.display()
        )
    })?;
    let commit = git
        .revparse_single(revision)
        .with_context(|| {
            format!(
                "'{revision}' is not a branch, tag or commit of {}",
                missing.repository.display()
            )
        })?
        // An annotated tag points at a tag object; the base must be the commit.
        .peel_to_commit()
        .with_context(|| format!("'{revision}' does not name a commit"))?;
    // A base without the managed path would make every file look added.
    managed_subtree(&git, &commit.tree()?, &missing.managed_path).with_context(|| {
        format!(
            "'{revision}' cannot be the base of overlay '{}'",
            missing.overlay
        )
    })?;
    Ok((commit.id(), describe(&commit)))
}

/// Resolve every affected record according to `mode` and save the new bases.
///
/// `ask` is only called in [`Mode::Prompt`], with the number of affected
/// records after this one, and returns `None` to leave the record unchanged.
/// With `dry_run`, revisions are chosen and validated but nothing is written.
pub(crate) fn rebase_missing(
    collection: &Collection,
    overlays: Option<&[String]>,
    mode: &Mode<'_>,
    dry_run: bool,
    ask: &mut dyn FnMut(&MissingBase, usize) -> Result<Option<Answer>>,
) -> Result<Outcome> {
    let file = state::state_file()?;
    let outcome = plan(&file.inspect_blocking()?, collection, overlays, mode, ask)?;
    if !dry_run && !outcome.rebased.is_empty() {
        // Held only for the write, never while the user answers a question, so a
        // prompt left open cannot block other `over` commands.
        let _guard = state::mutation_guard()?;
        save(&file, &outcome)?;
    }
    Ok(outcome)
}

/// Choose a new base for every record of `state` that needs one, without writing.
fn plan(
    state: &VirtualCheckoutState,
    collection: &Collection,
    overlays: Option<&[String]>,
    mode: &Mode<'_>,
    ask: &mut dyn FnMut(&MissingBase, usize) -> Result<Option<Answer>>,
) -> Result<Outcome> {
    let missing = find_missing(state, collection, overlays)?;
    let mut outcome = Outcome::default();
    let mut shared: Option<String> = None;

    for (index, record) in missing.iter().enumerate() {
        let remaining = missing.len() - index - 1;
        let chosen = match mode {
            Mode::Report => None,
            Mode::Revision(revision) => {
                // A revision given on the command line that does not fit is an
                // error, not something to skip silently: the user asked for it.
                let (oid, _) = resolve_revision(record, revision)?;
                Some(((*revision).to_owned(), oid))
            }
            Mode::Prompt => {
                // A previously shared answer may not exist in another repository.
                let reused = shared.as_deref().and_then(|revision| {
                    Some((revision, resolve_revision(record, revision).ok()?))
                });
                if let Some((revision, (oid, _))) = reused {
                    Some((revision.to_owned(), oid))
                } else {
                    match ask(record, remaining)? {
                        None => None,
                        Some(answer) => {
                            let (oid, _) = resolve_revision(record, &answer.revision)?;
                            if answer.for_all_remaining {
                                shared = Some(answer.revision.clone());
                            }
                            Some((answer.revision, oid))
                        }
                    }
                }
            }
        };
        match chosen {
            Some((revision, new_base)) => outcome.rebased.push(Rebased {
                missing: record.clone(),
                revision,
                new_base,
            }),
            None => outcome.unresolved.push(record.clone()),
        }
    }
    Ok(outcome)
}

/// Write the new bases, changing nothing else in the records.
fn save(file: &StateFile<VirtualCheckoutState>, outcome: &Outcome) -> Result<()> {
    file.update_blocking(|state| {
        for rebased in &outcome.rebased {
            let record = state
                .checkouts
                .get_mut(&rebased.missing.key)
                .ok_or_else(|| anyhow!("checkout record disappeared while rebasing"))?;
            // Another run may already have repaired it since the snapshot.
            ensure!(
                record.base_oid == rebased.missing.base_oid,
                "checkout record for '{}' changed while choosing a base; rerun the command",
                rebased.missing.target.display()
            );
            record.base_oid = rebased.new_base.to_string();
        }
        Ok(())
    })
}

/// Revisions offered by the prompt: `HEAD`, then branches, then tags.
fn offered_revisions(repo: &git2::Repository) -> Vec<(String, String)> {
    let mut offered = Vec::new();
    if let Ok(head) = repo.head() {
        let label = match head.shorthand().ok() {
            Some(name) if head.is_branch() => format!("HEAD (branch {name})"),
            _ => "HEAD (detached)".to_owned(),
        };
        offered.push(("HEAD".to_owned(), label));
    }
    if let Ok(branches) = repo.branches(Some(BranchType::Local)) {
        let mut names: Vec<_> = branches
            .flatten()
            .filter_map(|(branch, _)| branch.name().ok().flatten().map(str::to_owned))
            .collect();
        names.sort();
        offered.extend(
            names
                .into_iter()
                .map(|name| (name.clone(), format!("branch {name}"))),
        );
    }
    if let Ok(tags) = repo.tag_names(None) {
        let mut names: Vec<_> = tags.iter().flatten().flatten().map(str::to_owned).collect();
        names.sort();
        offered.extend(
            names
                .into_iter()
                .map(|name| (name.clone(), format!("tag {name}"))),
        );
    }
    offered
}

/// Ask which revision should become the base of `missing`.
pub(crate) fn prompt_revision(missing: &MissingBase, remaining: usize) -> Result<Option<Answer>> {
    use crate::ui::prompt::Prompts;
    use choisir::SearchMode;

    let repo = git2::Repository::open(&missing.repository)
        .with_context(|| format!("failed to open {}", missing.repository.display()))?;
    let offered = offered_revisions(&repo);
    let short = &missing.base_oid[..missing.base_oid.len().min(7)];
    let question = format!(
        "Base commit {short} of overlay {} (checkout at {}) no longer exists. Choose a new base",
        missing.overlay,
        crate::utils::short_path(&missing.target.to_string_lossy()),
    );
    loop {
        let prompts = Prompts::default();
        let other = offered.len();
        let picked = prompts
            .select()
            .with_prompt(&question)
            .search(SearchMode::Typeahead)
            .report(false)
            .items(
                offered
                    .iter()
                    .map(|(_, label)| label.clone())
                    .chain(["a commit hash or another revision…".to_owned()])
                    .enumerate(),
            )
            .interact()
            .context("base selection cancelled or unavailable")?;
        let revision = if picked == other {
            Prompts::for_input_below("Revision (commit hash, branch, tag or expression)")
                .input::<String>()
                .interact_text()
                .context("revision entry cancelled or unavailable")?
                .trim()
                .to_owned()
        } else {
            offered[picked].0.clone()
        };
        let described = match resolve_revision(missing, &revision) {
            Ok((_, described)) => described,
            Err(error) => {
                // Offer the choice again rather than ending the whole apply.
                crate::ui::warn(format!("{error:#}"));
                continue;
            }
        };
        let confirmed = Prompts::default()
            .confirm()
            .with_prompt(format!(
                "Use {revision} ({described}) as the base? Run `over diff` afterwards to review the differences"
            ))
            .default(true)
            .interact()
            .context("base confirmation cancelled or unavailable")?;
        if !confirmed {
            continue;
        }
        let for_all_remaining = remaining > 0
            && Prompts::default()
                .confirm()
                .with_prompt(format!(
                    "Use {revision} for the {remaining} other checkout{} with a missing base?",
                    if remaining == 1 { "" } else { "s" }
                ))
                .default(false)
                .interact()
                .context("confirmation cancelled or unavailable")?;
        return Ok(Some(Answer {
            revision,
            for_all_remaining,
        }));
    }
}

/// Lines telling the user what was or would be changed.
pub(crate) fn describe_rebased(rebased: &Rebased, dry_run: bool) -> String {
    format!(
        "{} the base of overlay {} at {} ({} → {})",
        if dry_run { "would rebase" } else { "rebased" },
        crate::ui::style::overlay(&rebased.missing.overlay),
        crate::ui::style::path(crate::utils::short_path(
            &rebased.missing.target.to_string_lossy()
        )),
        &rebased.missing.base_oid[..rebased.missing.base_oid.len().min(7)],
        rebased.revision,
    )
}

#[cfg(test)]
mod tests {
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use git2::{Repository as Git, Signature};
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    use super::*;

    /// A commit that no repository contains.
    const GONE: &str = "1111111111111111111111111111111111111111";

    struct Fixture {
        temp: TempDir,
        git: Git,
        collection: Collection,
        /// The commit that has no overlay yet.
        bare: Oid,
        /// The commit that has the overlay's files.
        with_overlay: Oid,
    }

    fn commit(git: &Git, message: &str, parents: &[&git2::Commit<'_>]) -> Oid {
        let signature = Signature::now("Test", "test@example.com").unwrap();
        let mut index = git.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = git.find_tree(index.write_tree().unwrap()).unwrap();
        git.commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            parents,
        )
        .unwrap()
    }

    fn fixture() -> Fixture {
        let temp = TempDir::new().unwrap();
        let git = Git::init(temp.path()).unwrap();
        // A first commit without the overlay shows a base that cannot hold its files.
        temp.child("readme").write_str("hello").unwrap();
        let bare = commit(&git, "initial", &[]);
        temp.child("ov/over.toml")
            .write_str("target = '~'")
            .unwrap();
        temp.child("ov/file").write_str("content").unwrap();
        let parent = git.find_commit(bare).unwrap();
        let with_overlay = commit(&git, "add overlay", &[&parent]);
        drop(parent);
        let collection = Collection::new(temp.path().to_path_buf());
        Fixture {
            temp,
            git,
            collection,
            bare,
            with_overlay,
        }
    }

    fn record(fixture: &Fixture, base: &str) -> VirtualCheckoutRecord {
        VirtualCheckoutRecord {
            overlay: "ov".into(),
            managed_path: "ov".into(),
            base_oid: base.to_owned(),
            source_repository: Some(fixture.temp.path().to_path_buf()),
            ..Default::default()
        }
    }

    fn state_of(
        records: impl IntoIterator<Item = (&'static str, VirtualCheckoutRecord)>,
    ) -> VirtualCheckoutState {
        VirtualCheckoutState {
            branches: Vec::new(),
            checkouts: records
                .into_iter()
                .map(|(key, record)| (key.to_owned(), record))
                .collect(),
        }
    }

    fn never(_: &MissingBase, _: usize) -> Result<Option<Answer>> {
        panic!("the user must not be asked in this mode");
    }

    #[test]
    fn only_records_whose_base_commit_is_absent_are_found() {
        let fixture = fixture();
        let healthy = fixture.with_overlay.to_string();
        let mut initializing = record(&fixture, GONE);
        initializing.initializing = true;
        let mut other_collection = record(&fixture, GONE);
        other_collection.source_repository = Some(TempDir::new().unwrap().path().to_path_buf());
        let state = state_of([
            ("/healthy", record(&fixture, &healthy)),
            ("/gone", record(&fixture, GONE)),
            ("/initializing", initializing),
            ("/other", other_collection),
            ("/empty", record(&fixture, "")),
        ]);

        let found = find_missing(&state, &fixture.collection, None).unwrap();

        assert_eq!(
            found.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(),
            ["/gone"]
        );
        assert_eq!(found[0].base_oid, GONE);
        assert_eq!(found[0].target, PathBuf::from("/gone"));
    }

    #[test]
    fn records_of_unselected_overlays_are_left_alone() {
        let fixture = fixture();
        let state = state_of([("/gone", record(&fixture, GONE))]);

        let found =
            find_missing(&state, &fixture.collection, Some(&["another".to_owned()])).unwrap();

        assert!(found.is_empty());
    }

    #[test]
    fn a_record_without_repository_identity_is_found_through_its_overlay() {
        let fixture = fixture();
        let mut legacy = record(&fixture, GONE);
        legacy.source_repository = None;
        let state = state_of([("/legacy", legacy)]);

        let found = find_missing(&state, &fixture.collection, None).unwrap();

        assert_eq!(found.len(), 1);
        assert_eq!(
            crate::overlays::mapping::physical(&found[0].repository).unwrap(),
            crate::overlays::mapping::physical(fixture.temp.path()).unwrap()
        );
    }

    #[rstest]
    #[case::branch("feature")]
    #[case::annotated_tag("v1")]
    #[case::commit_hash("COMMIT")]
    #[case::head("HEAD")]
    fn a_branch_a_tag_a_commit_or_head_can_become_the_base(#[case] revision: &str) {
        let fixture = fixture();
        let target = fixture.git.find_commit(fixture.with_overlay).unwrap();
        fixture.git.branch("feature", &target, false).unwrap();
        let signature = Signature::now("Test", "test@example.com").unwrap();
        fixture
            .git
            .tag("v1", target.as_object(), &signature, "release", false)
            .unwrap();
        let revision = if revision == "COMMIT" {
            fixture.with_overlay.to_string()
        } else {
            revision.to_owned()
        };
        let state = state_of([("/gone", record(&fixture, GONE))]);

        let outcome = plan(
            &state,
            &fixture.collection,
            None,
            &Mode::Revision(&revision),
            &mut never,
        )
        .unwrap();

        assert_eq!(outcome.rebased.len(), 1);
        assert_eq!(outcome.rebased[0].new_base, fixture.with_overlay);
        assert!(outcome.unresolved.is_empty());
    }

    #[test]
    fn an_unknown_revision_is_an_error_and_not_a_silent_skip() {
        let fixture = fixture();
        let state = state_of([("/gone", record(&fixture, GONE))]);

        let error = plan(
            &state,
            &fixture.collection,
            None,
            &Mode::Revision("no-such-branch"),
            &mut never,
        )
        .unwrap_err();

        assert!(format!("{error:#}").contains("no-such-branch"), "{error:#}");
    }

    #[test]
    fn a_revision_without_the_overlay_cannot_be_the_base() {
        let fixture = fixture();
        let state = state_of([("/gone", record(&fixture, GONE))]);

        let error = plan(
            &state,
            &fixture.collection,
            None,
            &Mode::Revision(&fixture.bare.to_string()),
            &mut never,
        )
        .unwrap_err();

        assert!(
            format!("{error:#}").contains("cannot be the base of overlay 'ov'"),
            "{error:#}"
        );
    }

    #[test]
    fn report_mode_leaves_every_record_unresolved() {
        let fixture = fixture();
        let state = state_of([("/gone", record(&fixture, GONE))]);

        let outcome = plan(&state, &fixture.collection, None, &Mode::Report, &mut never).unwrap();

        assert!(outcome.rebased.is_empty());
        assert_eq!(outcome.unresolved.len(), 1);
    }

    #[test]
    fn declining_the_question_leaves_the_record_unresolved() {
        let fixture = fixture();
        let state = state_of([("/gone", record(&fixture, GONE))]);

        let outcome = plan(
            &state,
            &fixture.collection,
            None,
            &Mode::Prompt,
            &mut |_, _| Ok(None),
        )
        .unwrap();

        assert!(outcome.rebased.is_empty());
        assert_eq!(outcome.unresolved.len(), 1);
    }

    #[test]
    fn an_answer_for_all_remaining_records_is_asked_only_once() {
        let fixture = fixture();
        let state = state_of([
            ("/a", record(&fixture, GONE)),
            ("/b", record(&fixture, GONE)),
            ("/c", record(&fixture, GONE)),
        ]);
        let mut questions = Vec::new();

        let outcome = plan(
            &state,
            &fixture.collection,
            None,
            &Mode::Prompt,
            &mut |missing, remaining| {
                questions.push((missing.key.clone(), remaining));
                Ok(Some(Answer {
                    revision: "HEAD".into(),
                    for_all_remaining: true,
                }))
            },
        )
        .unwrap();

        assert_eq!(questions, [("/a".to_owned(), 2)]);
        assert_eq!(outcome.rebased.len(), 3);
    }

    #[test]
    fn each_record_is_asked_about_unless_the_answer_is_shared() {
        let fixture = fixture();
        let state = state_of([
            ("/a", record(&fixture, GONE)),
            ("/b", record(&fixture, GONE)),
        ]);
        let mut questions = 0;

        plan(
            &state,
            &fixture.collection,
            None,
            &Mode::Prompt,
            &mut |_, _| {
                questions += 1;
                Ok(Some(Answer {
                    revision: "HEAD".into(),
                    for_all_remaining: false,
                }))
            },
        )
        .unwrap();

        assert_eq!(questions, 2);
    }

    #[test]
    fn saving_changes_the_base_and_nothing_else() {
        let fixture = fixture();
        let mut original = record(&fixture, GONE);
        original.created_at = 42;
        original.last_commit_at = Some(7);
        let state = state_of([("/gone", original.clone())]);
        let file = StateFile::new(fixture.temp.path().join("state/virtual_checkout.toml"));
        file.update_blocking(|stored| {
            *stored = state.clone();
            Ok(())
        })
        .unwrap();
        let outcome = plan(
            &state,
            &fixture.collection,
            None,
            &Mode::Revision("HEAD"),
            &mut never,
        )
        .unwrap();

        save(&file, &outcome).unwrap();

        let saved = file.inspect_blocking().unwrap();
        let mut expected = original;
        expected.base_oid = fixture.with_overlay.to_string();
        assert_eq!(saved.checkouts["/gone"], expected);
        // The repaired record is no longer reported.
        assert!(
            find_missing(&saved, &fixture.collection, None)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn saving_refuses_a_record_that_changed_since_it_was_read() {
        let fixture = fixture();
        let state = state_of([("/gone", record(&fixture, GONE))]);
        let outcome = plan(
            &state,
            &fixture.collection,
            None,
            &Mode::Revision("HEAD"),
            &mut never,
        )
        .unwrap();
        let file = StateFile::new(fixture.temp.path().join("state/virtual_checkout.toml"));
        let concurrently = fixture.with_overlay.to_string();
        file.update_blocking(|stored| {
            *stored = state_of([("/gone", record(&fixture, &concurrently))]);
            Ok(())
        })
        .unwrap();

        let error = save(&file, &outcome).unwrap_err();

        assert!(error.to_string().contains("changed while choosing a base"));
        assert_eq!(
            file.inspect_blocking().unwrap().checkouts["/gone"].base_oid,
            concurrently
        );
    }
}
