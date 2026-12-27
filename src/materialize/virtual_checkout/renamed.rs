//! Following an overlay that was renamed in its source repository.
//!
//! Renaming `overlay-x` to `overlay-y` moves its directory, so a checkout
//! record no longer matches anything: its overlay name and `managed_path` point
//! at a directory that is gone, and its `base_oid` holds the files under the old
//! path. Every command that compares or syncs the checkout then fails.
//!
//! This module finds such records and rewrites them to follow the rename. A
//! record is only rewritten when exactly one overlay of the same source
//! repository holds the old overlay's files at the new path; otherwise the
//! command stops and names the candidates, because guessing could attach a
//! checkout to the wrong overlay.
//!
//! The base commit is not edited. A new commit whose tree is the old base with
//! the overlay directory moved to its new path replaces it, so every reader of
//! `base_oid` keeps using one `managed_path` for both the base and `HEAD`. The
//! old base is its parent, so the history between the two stays correct, and a
//! reference under `refs/over/renamed/` keeps the new commit from being
//! collected by `git gc`.
//!
//! Shared by `over apply` and `over sync`. Read-only commands do not call it.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use git2::{Oid, Repository as Git};

use crate::overlays::Repository as Collection;

use super::git::{MissingBaseCommit, base_tree, discover_source, managed_subtree, tracked_entries};
use super::source::Source;
use super::state::{self, VirtualCheckoutRecord, VirtualCheckoutState};

/// Share of the old overlay's files that must exist at the same relative path in
/// the new directory. Below this, the directories are different overlays that
/// happen to share a few file names.
const MIN_SIMILARITY_PERCENT: usize = 50;

/// A checkout that follows an overlay to its new name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Renamed {
    pub target: PathBuf,
    pub from: String,
    pub to: String,
}

/// A planned rewrite of one record.
struct Plan {
    key: String,
    record: VirtualCheckoutRecord,
    repository: PathBuf,
    /// Directory of the renamed overlay, relative to the source repository root.
    managed_path: PathBuf,
    renamed: Renamed,
}

/// Records of `collection` whose overlay directory no longer exists.
fn orphans(
    state: &VirtualCheckoutState,
    collection: &Collection,
) -> Vec<(String, VirtualCheckoutRecord)> {
    let Ok(collection_root) = crate::overlays::mapping::physical(&collection.root) else {
        return Vec::new();
    };
    state
        .checkouts
        .iter()
        .filter(|(_, record)| {
            // An interrupted first apply restarts from `HEAD`; a generated checkout keeps
            // snapshots tied to its base commit, which this module does not relocate.
            !record.initializing
                && !record.base_oid.is_empty()
                && record.generated.is_none()
                // The whole repository cannot be renamed, only a directory inside it.
                && !record.managed_path.as_os_str().is_empty()
        })
        .filter(|(_, record)| {
            // Older records lack the repository identity needed to prove which
            // repository the overlay left.
            let Some(source) = &record.source_repository else {
                return false;
            };
            let old = source.join(&record.managed_path);
            // Another collection's overlays are not ours to rewrite, and an overlay
            // that still exists was not renamed.
            !old.exists()
                && crate::overlays::mapping::physical(&old)
                    .is_ok_and(|old| old.starts_with(&collection_root))
        })
        .map(|(key, record)| (key.clone(), record.clone()))
        .collect()
}

/// Percentage of the files of the old directory (in the base commit) that exist,
/// at the same relative path, in the new directory (in `HEAD`).
fn similarity(
    git: &crate::materialize::virtual_checkout::source::Source,
    record: &VirtualCheckoutRecord,
    new: &Path,
) -> Result<Option<usize>> {
    let base = match base_tree(git, Some(&record.base_oid)) {
        Ok(base) => base,
        // A missing base is repaired by `rebase`; the rename is followed on the next run.
        Err(error) if error.downcast_ref::<MissingBaseCommit>().is_some() => return Ok(None),
        Err(error) => return Err(error),
    };
    // Files that were already at the new path in the base were not moved there.
    if base.get_path(new).is_ok() {
        return Ok(None);
    }
    let Ok(old_subtree) = managed_subtree(git, &base, &record.managed_path) else {
        return Ok(None);
    };
    let head = base_tree(git, None)?;
    let Ok(new_subtree) = managed_subtree(git, &head, new) else {
        return Ok(None);
    };
    let old_files = tracked_entries(&old_subtree)?;
    // A directory with nothing but descriptors has nothing to recognize it by.
    if old_files.is_empty() {
        return Ok(None);
    }
    let new_files = tracked_entries(&new_subtree)?;
    let kept = old_files
        .keys()
        .filter(|path| new_files.contains_key(*path))
        .count();
    Ok(Some(kept * 100 / old_files.len()))
}

/// Overlay directories of `collection` that hold the files of `record`'s overlay.
fn candidates(
    collection: &Collection,
    record: &VirtualCheckoutRecord,
    repository: &Path,
) -> Result<Vec<(String, PathBuf)>> {
    let recorded = crate::overlays::mapping::physical(repository)?;
    let mut found = Vec::new();
    for directory in collection.overlay_dirs(false)? {
        let name = directory
            .strip_prefix(&collection.root)?
            .to_string_lossy()
            .into_owned();
        // A directory whose descriptor cannot be read is reported when it is selected.
        let Ok(overlay) = collection.get(&name) else {
            continue;
        };
        let default_branch = overlay.branch.as_deref();
        let Ok((git, managed)) = discover_source(&directory, default_branch) else {
            continue;
        };
        // An overlay of another repository cannot be where this one moved.
        let same_repository = git
            .workdir()
            .and_then(|workdir| crate::overlays::mapping::physical(workdir).ok())
            .is_some_and(|workdir| workdir == recorded);
        // Moving a directory into or out of itself is not a rename.
        if !same_repository
            || managed.as_os_str().is_empty()
            || managed.starts_with(&record.managed_path)
            || record.managed_path.starts_with(&managed)
        {
            continue;
        }
        // Compare on the branch the old overlay tracks, not the one the new directory would.
        let old = Source::new(Git::open(git.path())?, &record.managed_path, default_branch)?;
        // The old directory is expected to be gone, so its branch is not required to hold it.
        let old = Source::tracking(Git::open(git.path())?, old.tracked().map(str::to_owned));
        if similarity(&old, record, &managed)?.is_some_and(|share| share >= MIN_SIMILARITY_PERCENT)
        {
            found.push((name, managed));
        }
    }
    Ok(found)
}

/// Decide, without writing, which records follow which overlay.
fn plan(state: &VirtualCheckoutState, collection: &Collection) -> Result<Vec<Plan>> {
    let mut plans = Vec::new();
    for (key, record) in orphans(state, collection) {
        let repository = record
            .source_repository
            .clone()
            .ok_or_else(|| anyhow!("a renamed checkout record lost its repository"))?;
        let mut found = candidates(collection, &record, &repository)?;
        match found.len() {
            // Removed rather than renamed: the existing commands report it.
            0 => {}
            1 => {
                let (name, managed_path) = found.remove(0);
                plans.push(Plan {
                    renamed: Renamed {
                        target: state::target_for_key(&key)?,
                        from: record.overlay.clone(),
                        to: name,
                    },
                    key,
                    record,
                    repository,
                    managed_path,
                });
            }
            _ => bail!(
                "overlay '{}' (checkout at '{}') no longer exists and several overlays hold its files: {}; \
                 unapply the old overlay or remove the copies, then rerun",
                record.overlay,
                state::target_for_key(&key)?.display(),
                found
                    .iter()
                    .map(|(name, _)| format!("'{name}'"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
    Ok(plans)
}

/// Commit the old base with the overlay directory moved to its new path.
fn relocate_base(git: &Git, plan: &Plan) -> Result<Oid> {
    let base = git
        .find_commit(Oid::from_str(&plan.record.base_oid)?)
        .context("failed to read the base commit of a renamed overlay")?;
    let tree = base.tree()?;
    let moved = tree.get_path(&plan.record.managed_path)?.id();
    let mut builder = git2::build::TreeUpdateBuilder::new();
    builder.remove(&plan.record.managed_path);
    builder.upsert(&plan.managed_path, moved, git2::FileMode::Tree);
    let relocated = git.find_tree(builder.create_updated(git, &tree)?)?;
    let signature = git2::Signature::now("Over", "over@localhost")?;
    let id = git.commit(
        None,
        &signature,
        &signature,
        &format!(
            "Relocate the base of renamed overlay {} to {}",
            plan.renamed.from, plan.renamed.to
        ),
        &relocated,
        &[&base],
    )?;
    // Unreferenced commits are removed by `git gc`, which would make the base missing.
    git.reference(
        &format!("refs/over/renamed/{id}"),
        id,
        true,
        "over renamed overlay base",
    )?;
    Ok(id)
}

/// Make every checkout of a renamed overlay of `collection` follow the new name.
///
/// With `dry_run` the renames are found and reported, and nothing is written.
pub(crate) fn follow_renames(collection: &Collection, dry_run: bool) -> Result<Vec<Renamed>> {
    let file = state::state_file()?;
    // Lock-free and cheap: most runs have no record whose overlay directory is gone.
    let plans = plan(&file.inspect_blocking()?, collection)?;
    if plans.is_empty() || dry_run {
        return Ok(plans.into_iter().map(|plan| plan.renamed).collect());
    }
    let mut relocated = Vec::new();
    for plan in &plans {
        let git = Git::open(&plan.repository).with_context(|| {
            format!(
                "failed to open the source repository {}",
                plan.repository.display()
            )
        })?;
        relocated.push(relocate_base(&git, plan)?);
    }
    let _guard = state::mutation_guard()?;
    file.update_blocking(|state| {
        for (plan, base) in plans.iter().zip(&relocated) {
            // Another run may have repaired or removed it since the snapshot.
            ensure!(
                state.checkouts.get(&plan.key) == Some(&plan.record),
                "checkout record for '{}' changed while following the rename of overlay '{}'; rerun the command",
                plan.renamed.target.display(),
                plan.renamed.from
            );
            let mut record = plan.record.clone();
            record.overlay = plan.renamed.to.clone();
            record.managed_path = plan.managed_path.clone();
            record.base_oid = base.to_string();
            // Projection keys contain the overlay and its path, so the key changes too.
            let key = state::association_key(&plan.renamed.target, &record)?;
            ensure!(
                key == plan.key || !state.checkouts.contains_key(&key),
                "overlay '{}' already has a checkout at '{}'; unapply one of them",
                plan.renamed.to,
                plan.renamed.target.display()
            );
            state.checkouts.remove(&plan.key);
            state.checkouts.insert(key, record);
            // The overlay keeps following the branch chosen under its old name.
            for selection in &mut state.branches {
                if selection.path == plan.record.managed_path
                    && selection.repository == plan.repository
                {
                    selection.path = plan.managed_path.clone();
                }
            }
        }
        Ok(())
    })?;
    Ok(plans.into_iter().map(|plan| plan.renamed).collect())
}

/// A line telling the user what was or would be changed.
pub(crate) fn describe(renamed: &Renamed, dry_run: bool) -> String {
    format!(
        "overlay {} was renamed to {}; the checkout at {} {} it",
        crate::ui::style::overlay(&renamed.from),
        crate::ui::style::overlay(&renamed.to),
        crate::ui::style::path(crate::utils::short_path(&renamed.target.to_string_lossy())),
        if dry_run {
            "would follow"
        } else {
            "now follows"
        },
    )
}

#[cfg(test)]
mod tests {
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use git2::Signature;
    use pretty_assertions::assert_eq;

    use super::*;

    struct Fixture {
        temp: TempDir,
        git: Git,
        collection: Collection,
        base: Oid,
    }

    fn commit(git: &Git, message: &str) -> Oid {
        let signature = Signature::now("Test", "test@example.com").unwrap();
        let mut index = git.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        // Removed files must leave the index too.
        index.update_all(["*"], None).unwrap();
        index.write().unwrap();
        let tree = git.find_tree(index.write_tree().unwrap()).unwrap();
        let parents: Vec<_> = git
            .head()
            .ok()
            .and_then(|head| head.peel_to_commit().ok())
            .into_iter()
            .collect();
        git.commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents.iter().collect::<Vec<_>>(),
        )
        .unwrap()
    }

    /// A repository with overlay `x` committed, and a record for its checkout.
    fn fixture() -> Fixture {
        let temp = TempDir::new().unwrap();
        let git = Git::init(temp.path()).unwrap();
        temp.child("x/over.toml").write_str("target = '~'").unwrap();
        temp.child("x/one").write_str("1").unwrap();
        temp.child("x/two").write_str("2").unwrap();
        let base = commit(&git, "add x");
        let collection = Collection::new(temp.path().to_path_buf());
        Fixture {
            temp,
            git,
            collection,
            base,
        }
    }

    fn state_of(fixture: &Fixture) -> VirtualCheckoutState {
        VirtualCheckoutState {
            branches: Vec::new(),
            checkouts: [(
                "/target".to_owned(),
                VirtualCheckoutRecord {
                    overlay: "x".into(),
                    managed_path: "x".into(),
                    base_oid: fixture.base.to_string(),
                    source_repository: Some(fixture.temp.path().to_path_buf()),
                    ..Default::default()
                },
            )]
            .into(),
        }
    }

    fn rename(fixture: &Fixture, from: &str, to: &str) {
        std::fs::rename(fixture.temp.path().join(from), fixture.temp.path().join(to)).unwrap();
        commit(&fixture.git, "rename");
    }

    #[test]
    fn an_overlay_that_still_exists_is_not_treated_as_renamed() {
        let fixture = fixture();

        let plans = plan(&state_of(&fixture), &fixture.collection).unwrap();

        assert!(plans.is_empty());
    }

    #[test]
    fn a_renamed_directory_with_the_same_files_is_followed() {
        let fixture = fixture();
        rename(&fixture, "x", "y");

        let plans = plan(&state_of(&fixture), &fixture.collection).unwrap();

        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].renamed.from, "x");
        assert_eq!(plans[0].renamed.to, "y");
        assert_eq!(plans[0].managed_path, PathBuf::from("y"));
    }

    #[test]
    fn a_rename_that_also_edits_a_file_is_still_followed() {
        let fixture = fixture();
        std::fs::write(fixture.temp.path().join("x/one"), "edited").unwrap();
        rename(&fixture, "x", "y");

        let plans = plan(&state_of(&fixture), &fixture.collection).unwrap();

        assert_eq!(plans.len(), 1);
    }

    #[test]
    fn a_new_overlay_with_different_files_is_not_taken_for_the_renamed_one() {
        let fixture = fixture();
        std::fs::remove_dir_all(fixture.temp.path().join("x")).unwrap();
        fixture
            .temp
            .child("y/over.toml")
            .write_str("target = '~'")
            .unwrap();
        fixture.temp.child("y/other").write_str("3").unwrap();
        commit(&fixture.git, "replace x with an unrelated overlay");

        let plans = plan(&state_of(&fixture), &fixture.collection).unwrap();

        assert!(plans.is_empty());
    }

    #[test]
    fn two_overlays_holding_the_old_files_stop_the_command_and_name_both() {
        let fixture = fixture();
        rename(&fixture, "x", "y");
        fixture
            .temp
            .child("z/over.toml")
            .write_str("target = '~'")
            .unwrap();
        fixture.temp.child("z/one").write_str("1").unwrap();
        fixture.temp.child("z/two").write_str("2").unwrap();
        commit(&fixture.git, "copy y to z");

        let error = plan(&state_of(&fixture), &fixture.collection)
            .err()
            .expect("a rename with two candidates is ambiguous");

        let message = error.to_string();
        assert!(
            message.contains("'y'") && message.contains("'z'"),
            "{message}"
        );
    }

    #[test]
    fn a_record_without_repository_identity_is_left_alone() {
        let fixture = fixture();
        rename(&fixture, "x", "y");
        let mut state = state_of(&fixture);
        state
            .checkouts
            .get_mut("/target")
            .unwrap()
            .source_repository = None;

        let plans = plan(&state, &fixture.collection).unwrap();

        assert!(plans.is_empty());
    }

    #[test]
    fn a_record_of_another_collection_is_left_alone() {
        let fixture = fixture();
        rename(&fixture, "x", "y");
        let other = TempDir::new().unwrap();
        let collection = Collection::new(other.path().to_path_buf());

        let plans = plan(&state_of(&fixture), &collection).unwrap();

        assert!(plans.is_empty());
    }

    #[test]
    fn the_relocated_base_holds_the_old_files_at_the_new_path_and_is_kept_by_a_reference() {
        let fixture = fixture();
        rename(&fixture, "x", "y");
        let plans = plan(&state_of(&fixture), &fixture.collection).unwrap();

        let relocated = relocate_base(&fixture.git, &plans[0]).unwrap();

        let commit = fixture.git.find_commit(relocated).unwrap();
        let tree = commit.tree().unwrap();
        assert!(tree.get_path(Path::new("y/one")).is_ok());
        assert!(tree.get_path(Path::new("x")).is_err());
        assert_eq!(commit.parent_id(0).unwrap(), fixture.base);
        assert!(
            fixture
                .git
                .find_reference(&format!("refs/over/renamed/{relocated}"))
                .is_ok()
        );
    }
}
