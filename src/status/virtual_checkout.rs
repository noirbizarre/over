//! Status for [`MaterializationIntent::VirtualCheckout`](crate::desired::MaterializationIntent::VirtualCheckout)
//! entries (#141): computed entirely from blob hashes against the
//! overlay's own source repository — there's no real git index at the
//! target to reuse `status::git`'s `repo.statuses()`-based approach for.
//!
//! Three states are compared per managed file: `base` (the tree recorded
//! at the checkout's last-known `base_oid`), `local` (the target's current
//! on-disk content), and `source` (the host branch tip, which is
//! `HEAD` when no commit is waiting for `over sync`). This is a 3-way comparison, not a 2-way diff: a file that
//! changed in `local` *and* in `source` since `base`, to different
//! content, is a per-file [`super::Status::Conflict`] — never silently
//! resolved in either direction (AGENTS.md: never discard uncommitted
//! target changes implicitly, never overwrite a dirty/conflicting file).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use git2::Oid;

use crate::desired::{DesiredEntry, Provenance};
use crate::materialize::virtual_checkout::git::{self, FileChange, FileChangeKind};
use crate::materialize::virtual_checkout::state;

use super::Status;

/// Aggregate [`Status`] for a virtual checkout entry — see the module doc
/// for the 3-way comparison this reduces to a single value from.
pub(crate) fn inspect(entry: &DesiredEntry) -> Result<Status> {
    Ok(inspect_with_details(entry, false, &mut Snapshots::default(), None)?.status)
}

/// Like [`inspect`], but keeps the files behind the status, so that sync can name
/// the ones in conflict instead of reporting only that one exists.
pub(crate) fn inspect_details(entry: &DesiredEntry) -> Result<Inspection> {
    inspect_with_details(entry, false, &mut Snapshots::default(), None)
}

#[derive(Clone)]
pub(crate) struct Inspection {
    pub status: Status,
    pub(crate) reason: Option<super::Reason>,
    pub staged: Vec<FileChange>,
    pub unstaged: Vec<FileChange>,
    pub unmerged: Vec<PathBuf>,
}

#[derive(Default)]
pub(crate) struct Snapshots {
    indices: BTreeMap<PathBuf, git2::Index>,
    state: Option<state::VirtualCheckoutState>,
}

pub(crate) fn inspect_tracked_cached(
    entry: &DesiredEntry,
    snapshots: &mut Snapshots,
) -> Result<Inspection> {
    // Reporting reads only tracked paths, as `inspect` does; the two differ in
    // how they summarize local edits, not in which files they read.
    inspect_with_details(entry, true, snapshots, None)
}

pub(crate) fn inspect_tracked_scoped(
    entry: &DesiredEntry,
    snapshots: &mut Snapshots,
    paths: &crate::reporting::Paths,
) -> Result<Inspection> {
    inspect_with_details(entry, true, snapshots, Some(paths))
}

fn inspect_with_details(
    entry: &DesiredEntry,
    tracked_only: bool,
    snapshots: &mut Snapshots,
    selection: Option<&crate::reporting::Paths>,
) -> Result<Inspection> {
    if snapshots.state.is_none() {
        snapshots.state = Some(state::state_file()?.inspect_blocking()?);
    }
    if tracked_only {
        let snapshot = snapshots
            .state
            .as_ref()
            .expect("state snapshot initialized above");
        state::verify_live_target_snapshot(snapshot, entry)?;
        let actual = crate::plan::actual::inspect_with(&entry.target, &entry.access.fs)?;
        let status = match actual {
            crate::plan::actual::ActualState::Missing => Some(Status::Missing),
            crate::plan::actual::ActualState::Directory => None,
            _ => Some(Status::Conflict),
        };
        if let Some(status) = status {
            return Ok(Inspection {
                reason: (status == Status::Conflict).then_some(super::Reason::Text(
                    "Expected a checkout directory at the destination",
                )),
                status,
                staged: Vec::new(),
                unstaged: Vec::new(),
                unmerged: Vec::new(),
            });
        }
    }
    let Some(record) = snapshots
        .state
        .as_ref()
        .map(|snapshot| state::record_in_snapshot(snapshot, entry))
        .transpose()?
        .flatten()
    else {
        // A shared target directory can already exist before this overlay is
        // ever applied. Its existence alone does not establish a legacy layout.
        let missing = matches!(
            crate::plan::actual::inspect_with(&entry.target, &entry.access.fs)?,
            crate::plan::ActualState::Missing
        );
        return Ok(Inspection {
            status: if missing {
                Status::Missing
            } else {
                Status::Broken
            },
            reason: (!missing).then_some(super::Reason::MissingCheckoutSetup),
            staged: Vec::new(),
            unstaged: Vec::new(),
            unmerged: Vec::new(),
        });
    };

    if record.initializing {
        return Ok(Inspection {
            status: Status::Broken,
            reason: Some(super::Reason::Text(
                "virtual checkout initialization did not finish",
            )),
            staged: Vec::new(),
            unstaged: Vec::new(),
            unmerged: Vec::new(),
        });
    }
    let Provenance::Overlay { source, .. } = &entry.provenance else {
        unreachable!(
            "VirtualCheckout entries only ever carry Provenance::Overlay \
             (see desired::tree::{{collect_own_entries,walk_overlay_tree}})"
        );
    };

    state::verify_scoped(entry, &record, selection)?;
    if record.generated.is_some() || entry.intent.checkout_scope().rendered.is_some() {
        return crate::materialize::virtual_checkout::generated::inspection_scoped(
            entry,
            &record,
            tracked_only,
            selection,
        );
    }
    let scope = entry.intent.checkout_scope();
    let selected = |relative: &Path| {
        selection.is_none_or(|selection| {
            selection.matches(
                Some(&source.join(relative)),
                Some(&entry.target.join(relative)),
            )
        })
    };
    let (repo, managed_path) = git::discover_source(source)?;
    let key = repo.path().to_path_buf();
    if !snapshots.indices.contains_key(&key) {
        snapshots.indices.insert(key.clone(), repo.index()?);
    }
    let index_snapshot = &snapshots.indices[&key];
    let mut unmerged = std::collections::BTreeSet::new();
    for indexed in index_snapshot.iter() {
        // Conflict stages belong to one Git path, not three staged file snapshots.
        if indexed.flags & 0x3000 != 0
            && let Some(relative) = git::relative_index_path(&indexed.path, &managed_path)?
            && scope.owns_source(&relative)
            && scope.owns_target(&relative)
            && selected(&relative)
        {
            unmerged.insert(relative.to_path_buf());
        }
    }

    let base_tree = git::base_tree(&repo, Some(&record.base_oid))?;
    let mut base_entries =
        git::scoped_entries_with_index(&repo, &base_tree, &managed_path, &scope, index_snapshot)?;
    base_entries.retain(|path, _| selected(path));

    let head_tree = git::base_tree(&repo, None)?;
    let mut head_entries = if head_tree.id() == base_tree.id() {
        base_entries.clone()
    } else {
        git::scoped_entries_with_index(&repo, &head_tree, &managed_path, &scope, index_snapshot)?
    };
    head_entries.retain(|path, _| selected(path));

    let mut converged = false;
    let (local_changes, unstaged) = if tracked_only {
        let mut index = indexed_entries_from(index_snapshot, &managed_path, &scope, false)?;
        // Reserved paths select target files for inspection but supply no staged baseline.
        let mut owned = indexed_entries_from(index_snapshot, &managed_path, &scope, true)?;
        index.retain(|path, _| selected(path));
        owned.retain(|path, _| selected(path));
        // The union preserves staged additions and historical deletions without
        // traversing unrelated working trees nested beneath the checkout.
        let local = git::tracked_target_entries(
            &repo,
            &managed_path,
            &entry.target,
            &[&base_entries, &head_entries, &owned],
            None,
            &entry.access,
        )?;
        // Local edits are Git changes; only source updates still absent from the target need reconciliation.
        converged = head_entries.iter().all(|(path, value)| {
            base_entries.get(path) == Some(value) || local.get(path) == Some(value)
        }) && base_entries
            .keys()
            .all(|path| head_entries.contains_key(path) || !local.contains_key(path));
        // Source commits newer than the base are in the index but not in the target
        // yet; only entries the user staged differ from the base the target holds.
        let baseline = git::staged_baseline(&base_entries, &head_entries, &index, &local);
        (
            git::entry_changes(&base_entries, &local),
            git::entry_changes(&baseline, &local),
        )
    } else {
        let reserved = indexed_entries_from(index_snapshot, &managed_path, &scope, true)?;
        (
            git::diff_canonical_target(
                &repo,
                &managed_path,
                &entry.target,
                &base_entries,
                &reserved,
                &scope,
            )?,
            Vec::new(),
        )
    };

    // Include executable-bit drift, as the previous filtered-tree comparison did.
    let source_drifted = head_entries != base_entries;

    let staged = if tracked_only {
        let mut index = indexed_entries_from(index_snapshot, &managed_path, &scope, false)?;
        index.retain(|path, _| selected(path));
        git::entry_changes(&head_entries, &index)
    } else {
        git::staged_changes(&repo, &managed_path, &scope)?
    };
    // Computed once: both the status below and the reported file list need it. A
    // source that has not moved, or one the target already matches, cannot conflict.
    let divergent = if source_drifted && !converged {
        conflicting_paths(&base_entries, &head_entries, &local_changes)
    } else {
        Vec::new()
    };
    // Files a merge left for the user: the checkpoint moved past them, so they no
    // longer differ from the source in a way the comparison above could detect.
    let pending: Vec<PathBuf> = record
        .unresolved
        .iter()
        .filter(|path| scope.owns_source(path) && scope.owns_target(path) && selected(path))
        .cloned()
        .collect();
    let status = if !pending.is_empty() || (tracked_only && !unmerged.is_empty()) {
        Status::Conflict
    } else if tracked_only && (!source_drifted || converged) {
        Status::Applied
    } else if tracked_only && divergent.is_empty() {
        let base_commit = repo.find_commit(Oid::from_str(&record.base_oid)?)?;
        let head_commit = crate::materialize::virtual_checkout::host::tip(&repo)?;
        Status::Behind(git::commits_between(
            &repo,
            base_commit.id(),
            head_commit.id(),
        )?)
    } else if tracked_only {
        Status::Conflict
    } else {
        match (
            local_changes.is_empty() && staged.is_empty(),
            source_drifted,
        ) {
            (true, false) => Status::Applied,
            (false, false) => Status::Modified,
            (true, true) => {
                // `commits_between` needs commits, not trees, to walk history.
                let base_commit = repo.find_commit(Oid::from_str(&record.base_oid)?)?;
                let head_commit = crate::materialize::virtual_checkout::host::tip(&repo)?;
                Status::Behind(git::commits_between(
                    &repo,
                    base_commit.id(),
                    head_commit.id(),
                )?)
            }
            (false, true) => {
                if divergent.is_empty() {
                    let base_commit = repo.find_commit(Oid::from_str(&record.base_oid)?)?;
                    let head_commit = crate::materialize::virtual_checkout::host::tip(&repo)?;
                    Status::Diverged {
                        ahead: local_changes.len(),
                        behind: git::commits_between(&repo, base_commit.id(), head_commit.id())?,
                    }
                } else {
                    Status::Conflict
                }
            }
        }
    };
    // Files edited on both sides are reported as unmerged, as Git reports them, so
    // that the user can see which files to resolve and not only that one exists.
    unmerged.extend(divergent);
    unmerged.extend(pending);
    Ok(Inspection {
        reason: None,
        status,
        staged,
        unstaged,
        unmerged: unmerged.into_iter().collect(),
    })
}

/// Paths that changed both locally and in the source repository since
/// `base_oid`, to different content. Detection is per-file, but `over commit`
/// blocks the whole command when any selected checkout has conflicting paths,
/// preventing a partial commit across the selection. Empty whenever [`inspect`]
/// wouldn't report [`Status::Conflict`].
#[cfg(test)]
fn conflicts(entry: &DesiredEntry) -> Result<Vec<PathBuf>> {
    let Some(record) = state::record_for_entry(entry)? else {
        return Ok(Vec::new());
    };
    let Provenance::Overlay { source, .. } = &entry.provenance else {
        unreachable!(
            "VirtualCheckout entries only ever carry Provenance::Overlay \
             (see desired::tree::{{collect_own_entries,walk_overlay_tree}})"
        );
    };
    state::verify(entry, &record)?;
    let scope = entry.intent.checkout_scope();
    let (repo, managed_path) = git::discover_source(source)?;

    let base_tree = git::base_tree(&repo, Some(&record.base_oid))?;
    let base_entries = git::scoped_entries(&repo, &base_tree, &managed_path, &scope)?;
    let local_changes = git::diff_canonical_target(
        &repo,
        &managed_path,
        &entry.target,
        &base_entries,
        &Default::default(),
        &scope,
    )?;

    let head_tree = git::base_tree(&repo, None)?;
    let head_entries = git::scoped_entries(&repo, &head_tree, &managed_path, &scope)?;

    Ok(conflicting_paths(
        &base_entries,
        &head_entries,
        &local_changes,
    ))
}

/// Commit only needs known selected paths; reconciliation's untracked walk is unnecessary.
pub(crate) fn commit_conflicts(entry: &DesiredEntry, paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let Some(record) = state::record_for_entry(entry)? else {
        return Ok(Vec::new());
    };
    let Provenance::Overlay { source, .. } = &entry.provenance else {
        unreachable!(
            "only entries tracked in the overlay tree (Provenance::Overlay) reach this point"
        )
    };
    let (repo, managed) = git::discover_source(source)?;
    let scope = entry.intent.checkout_scope();
    let base = git::base_tree(&repo, Some(&record.base_oid))?;
    let head = git::base_tree(&repo, None)?;
    let mut base_entries = git::scoped_entries(&repo, &base, &managed, &scope)?;
    let mut head_entries = git::scoped_entries(&repo, &head, &managed, &scope)?;
    base_entries.retain(|path, _| crate::commit::selects(entry, path, paths));
    head_entries.retain(|path, _| crate::commit::selects(entry, path, paths));
    // A merge that left markers moved the checkpoint, so only the record still knows
    // these files were never resolved; committing them would record the markers.
    let mut conflicts: Vec<PathBuf> = record
        .unresolved
        .iter()
        .filter(|path| crate::commit::selects(entry, path, paths))
        .cloned()
        .collect();
    // When source has not moved, no target file can be a three-way conflict.
    if base_entries == head_entries {
        return Ok(conflicts);
    }
    state::verify(entry, &record)?;
    let target = git::tracked_target_entries(
        &repo,
        &managed,
        &entry.target,
        &[&base_entries, &head_entries],
        None,
        &entry.access,
    )?;
    conflicts.extend(conflicting_paths(
        &base_entries,
        &head_entries,
        &git::entry_changes(&base_entries, &target),
    ));
    conflicts.sort();
    conflicts.dedup();
    Ok(conflicts)
}

/// Per-file changes between a virtual checkout's `base_oid` and the
/// target's current on-disk content, retained as a test helper for base-relative
/// comparisons. Command reports distinguish staged and unstaged changes instead;
/// `over add` stages selected snapshots. Reusable staged-only commit entry points
/// record those snapshots; the CLI can also select explicit paths' current contents
/// or interactively select current-content changes. Empty for a checkout with no
/// recorded association (mirrors [`inspect`]'s own `Missing`/`Broken` fallback).
#[cfg(test)]
pub(crate) fn file_changes(entry: &DesiredEntry) -> Result<Vec<FileChange>> {
    let Some(record) = state::record_for_entry(entry)? else {
        return Ok(Vec::new());
    };
    let Provenance::Overlay { source, .. } = &entry.provenance else {
        unreachable!(
            "VirtualCheckout entries only ever carry Provenance::Overlay \
             (see desired::tree::{{collect_own_entries,walk_overlay_tree}})"
        );
    };
    state::verify(entry, &record)?;
    let scope = entry.intent.checkout_scope();
    let (repo, managed_path) = git::discover_source(source)?;
    let base_tree = git::base_tree(&repo, Some(&record.base_oid))?;
    let base_entries = git::scoped_entries(&repo, &base_tree, &managed_path, &scope)?;
    git::diff_canonical_target(
        &repo,
        &managed_path,
        &entry.target,
        &base_entries,
        &Default::default(),
        &scope,
    )
}

pub(crate) fn staged_changes(entry: &DesiredEntry) -> Result<Vec<FileChange>> {
    let Provenance::Overlay { source, .. } = &entry.provenance else {
        unreachable!(
            "only entries tracked in the overlay tree (Provenance::Overlay) reach this point"
        )
    };
    let (repo, managed) = git::discover_source(source)?;
    git::staged_changes(&repo, &managed, &entry.intent.checkout_scope())
}

pub(crate) fn unstaged_changes(entry: &DesiredEntry) -> Result<Vec<FileChange>> {
    if let Some(record) = state::record_for_entry(entry)?
        && (record.generated.is_some() || entry.intent.checkout_scope().rendered.is_some())
    {
        return Ok(crate::materialize::virtual_checkout::generated::inspection(
            entry, &record, false,
        )?
        .unstaged);
    }
    let Provenance::Overlay { source, .. } = &entry.provenance else {
        unreachable!(
            "only entries tracked in the overlay tree (Provenance::Overlay) reach this point"
        )
    };
    let (repo, managed) = git::discover_source(source)?;
    let scope = entry.intent.checkout_scope();
    let index = indexed_entries(&repo, &managed, &scope, false)?;
    let head = git::scoped_entries(&repo, &git::base_tree(&repo, None)?, &managed, &scope)?;
    // Without a record there is no older base, so HEAD is the only reference.
    let base = match state::record_for_entry(entry)? {
        Some(record) => git::scoped_entries(
            &repo,
            &git::base_tree(&repo, Some(&record.base_oid))?,
            &managed,
            &scope,
        )?,
        None => head.clone(),
    };
    let reserved = indexed_entries(&repo, &managed, &scope, true)?;
    let local = git::tracked_target_entries(
        &repo,
        &managed,
        &entry.target,
        &[&base, &head, &index, &reserved],
        Some(&scope),
        &scope.access,
    )?;
    let baseline = git::staged_baseline(&base, &head, &index, &local);
    let mut changes = git::entry_changes(&baseline, &local);
    // `over`'s own metadata names are never content, even when a tree lists them.
    changes.retain(|change| !git::is_overlay_metadata(&change.path));
    Ok(changes)
}

fn indexed_entries(
    repo: &git2::Repository,
    managed: &std::path::Path,
    scope: &crate::desired::CheckoutScope,
    include_intent_to_add: bool,
) -> Result<BTreeMap<PathBuf, (Oid, i32)>> {
    indexed_entries_from(&repo.index()?, managed, scope, include_intent_to_add)
}

fn indexed_entries_from(
    index: &git2::Index,
    managed: &std::path::Path,
    scope: &crate::desired::CheckoutScope,
    include_intent_to_add: bool,
) -> Result<BTreeMap<PathBuf, (Oid, i32)>> {
    let mut blobs = BTreeMap::new();
    for indexed in index.iter() {
        if !include_intent_to_add && indexed.flags & 0x3000 != 0 {
            continue;
        }
        // Match diff's unstaged-new-file view instead of treating the placeholder as staged.
        if !include_intent_to_add
            && git2::IndexEntryExtendedFlag::from_bits_truncate(indexed.flags_extended)
                .is_intent_to_add()
        {
            continue;
        }
        if let Some(relative) = git::relative_index_path(&indexed.path, managed)?
            && scope.owns_source(&relative)
            && scope.owns_target(&relative)
            && !git::is_overlay_metadata(&relative)
            && git::is_supported_mode(indexed.mode)
        {
            blobs.insert(relative.to_path_buf(), (indexed.id, indexed.mode as i32));
        }
    }
    Ok(blobs)
}

/// Paths that changed both locally (since `base`) and in the source
/// repository (`base` -> `head`), to genuinely different content or executable modes — the
/// only case that's unsafe to reconcile automatically in either
/// direction. A path where the local edit happens to already match
/// exactly what the source moved to (both sides independently converged)
/// is *not* a conflict — there's nothing to lose by treating it as
/// already reconciled, and refusing to commit it would leave the
/// checkout permanently stuck with no way to clear the flag short of
/// re-adopting from scratch.
fn conflicting_paths(
    base_entries: &BTreeMap<PathBuf, (Oid, i32)>,
    head_entries: &BTreeMap<PathBuf, (Oid, i32)>,
    local_changes: &[FileChange],
) -> Vec<PathBuf> {
    local_changes
        .iter()
        .filter(|change| match change.kind {
            // Complete entries distinguish converged edits from equal blobs with different modes.
            FileChangeKind::Modified | FileChangeKind::Added | FileChangeKind::Deleted => {
                // A source deletion is a change too; treating a missing HEAD
                // blob as "no conflict" would lose a simultaneous local edit.
                git::entries_conflict(
                    base_entries.get(&change.path).copied(),
                    head_entries.get(&change.path).copied(),
                    change.local_oid.zip(change.local_mode),
                )
            }
        })
        .map(|change| change.path.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desired::MaterializationIntent;
    use crate::materialize::virtual_checkout::state::VirtualCheckoutRecord;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use git2::Signature;
    use std::fs;

    /// Points `$XDG_STATE_HOME` at a fresh, writable temp dir for the
    /// duration of the returned guard's lifetime — `inspect` reads (and
    /// `materialize_and_record` below writes) `VirtualCheckoutState` via
    /// the real, non-injectable `XdgDirs::new()`, so every test here must
    /// isolate this or it silently pollutes the real
    /// `$XDG_STATE_HOME/over/virtual_checkout.toml`.
    ///
    /// # Safety
    /// `env::set_var` is only unsound when other threads read/write the
    /// process environment concurrently; `cargo nextest` runs each test in
    /// its own process, matching `xdg::tests`' own `set_env` justification.
    fn isolate_xdg_state() -> TempDir {
        let tmp = TempDir::new().unwrap();
        unsafe {
            std::env::set_var("XDG_STATE_HOME", tmp.path());
        }
        tmp
    }

    fn init_committed_repo(path: &std::path::Path) -> git2::Repository {
        let repo = git2::Repository::init(path).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "test@test.com").unwrap();
        drop(cfg);
        let sig = Signature::now("Test", "test@test.com").unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        {
            let tree = repo.find_tree(tree_id).unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
                .unwrap();
        }
        repo
    }

    fn commit_all(repo: &git2::Repository, message: &str) {
        let sig = Signature::now("Test", "test@test.com").unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let parent = repo.head().unwrap().peel_to_commit().unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &[&parent])
            .unwrap();
    }

    fn entry(target: PathBuf, source: PathBuf) -> DesiredEntry {
        DesiredEntry {
            access: Default::default(),
            target,
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source,
            },
            intent: MaterializationIntent::VirtualCheckout,
            permissions: None,
        }
    }

    async fn materialize_and_record(source_root: &std::path::Path, target: &std::path::Path) {
        let repo = git2::Repository::open(source_root).unwrap();
        fs::create_dir_all(target).unwrap();
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        crate::materialize::virtual_checkout::git::checkout_subtree(&repo, &head_tree, target)
            .unwrap();
        let base_oid = repo
            .head()
            .unwrap()
            .peel_to_commit()
            .unwrap()
            .id()
            .to_string();
        state::persist(
            target,
            VirtualCheckoutRecord {
                overlay: "ov".to_string(),
                managed_path: PathBuf::new(),
                base_oid,
                created_at: 0,
                last_commit_at: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }

    #[test]
    fn missing_target_with_no_record_is_missing() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        let e = entry(td.path().join("nope"), td.path().to_path_buf());
        assert_eq!(inspect(&e).unwrap(), Status::Missing);
    }

    #[tokio::test]
    async fn clean_checkout_is_applied() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        assert_eq!(inspect(&e).unwrap(), Status::Applied);
        assert!(file_changes(&e).unwrap().is_empty());
    }

    #[tokio::test]
    async fn locally_modified_file_is_modified() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        fs::write(target.path().join("a.txt"), "changed").unwrap();

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        assert_eq!(inspect(&e).unwrap(), Status::Modified);
        let changes = file_changes(&e).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, FileChangeKind::Modified);
    }

    #[tokio::test]
    async fn source_only_drift_is_behind() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        fs::write(td.path().join("a.txt"), "advanced").unwrap();
        commit_all(&repo, "advance");

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        assert_eq!(inspect(&e).unwrap(), Status::Behind(1));
    }

    #[tokio::test]
    async fn non_overlapping_local_and_source_changes_are_diverged() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        td.child("b.txt").write_str("b").unwrap();
        let repo = init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        // Local change to a.txt; source-side change to a *different* file.
        fs::write(target.path().join("a.txt"), "local-change").unwrap();
        fs::write(td.path().join("b.txt"), "source-change").unwrap();
        commit_all(&repo, "advance b only");

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        assert!(matches!(inspect(&e).unwrap(), Status::Diverged { .. }));
    }

    #[tokio::test]
    async fn same_file_changed_differently_on_both_sides_is_conflict() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        fs::write(target.path().join("a.txt"), "local-change").unwrap();
        fs::write(td.path().join("a.txt"), "source-change").unwrap();
        commit_all(&repo, "advance a differently");

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        assert_eq!(inspect(&e).unwrap(), Status::Conflict);
    }

    #[tokio::test]
    async fn a_conflict_names_only_the_files_edited_on_both_sides() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        td.child("b.txt").write_str("b").unwrap();
        let repo = init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        fs::write(target.path().join("a.txt"), "local-change").unwrap();
        fs::write(target.path().join("b.txt"), "only local").unwrap();
        fs::write(td.path().join("a.txt"), "source-change").unwrap();
        commit_all(&repo, "advance a differently");

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        // Both inspections must agree, as `over status` and `over sync` use different ones.
        let tracked = inspect_tracked_cached(&e, &mut Snapshots::default()).unwrap();
        assert_eq!(tracked.status, Status::Conflict);
        assert_eq!(tracked.unmerged, vec![PathBuf::from("a.txt")]);
        let full = inspect_details(&e).unwrap();
        assert_eq!(full.status, Status::Conflict);
        assert_eq!(full.unmerged, vec![PathBuf::from("a.txt")]);
    }

    #[tokio::test]
    async fn local_edit_converging_on_the_same_content_as_source_is_not_a_conflict() {
        let _xdg = isolate_xdg_state();
        // Both sides independently changed a.txt to the exact same new
        // content — nothing would actually be lost by treating this as
        // reconciled, unlike a genuine conflict.
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        fs::write(target.path().join("a.txt"), "converged\n").unwrap();
        fs::write(td.path().join("a.txt"), "converged\n").unwrap();
        commit_all(&repo, "advance to the same content");

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        assert!(conflicts(&e).unwrap().is_empty());
        assert!(matches!(inspect(&e).unwrap(), Status::Diverged { .. }));
    }

    #[tokio::test]
    async fn an_untracked_local_file_is_not_a_change() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        // A file the source repository does not track is not the overlay's content
        // until `over add` admits it, so it must not be read or reported.
        fs::write(target.path().join("new.txt"), "new").unwrap();

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        assert_eq!(inspect(&e).unwrap(), Status::Applied);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_nested_repository_inside_the_target_is_never_read() {
        use std::os::unix::fs::PermissionsExt;

        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        // A clone (with an environment that would trip Git's line-ending warnings) lives
        // inside the checkout. Reading any of its files would fail on the unreadable one.
        let clone = target.path().join("clone");
        fs::create_dir_all(clone.join(".git")).unwrap();
        fs::create_dir_all(clone.join(".venv/bin")).unwrap();
        let unreadable = clone.join(".venv/bin/activate.bat");
        fs::write(&unreadable, "@echo off\r\n").unwrap();
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        let full = inspect(&e);
        let tracked = inspect_tracked_cached(&e, &mut Snapshots::default());
        // Restore access first so the temporary directory can always be removed.
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(full.unwrap(), Status::Applied);
        assert_eq!(tracked.unwrap().status, Status::Applied);
    }

    #[tokio::test]
    async fn an_intent_to_add_local_file_is_modified_not_conflict() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        // Intent-to-add is an explicit admission of the path without staged content.
        fs::write(td.path().join("new.txt"), "new").unwrap();
        let output = std::process::Command::new("git")
            .current_dir(td.path())
            .args(["add", "--intent-to-add", "new.txt"])
            .output()
            .unwrap();
        assert!(output.status.success());
        fs::write(target.path().join("new.txt"), "new").unwrap();

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        assert_eq!(inspect(&e).unwrap(), Status::Modified);
    }

    #[tokio::test]
    async fn source_commits_the_target_has_not_received_are_not_unstaged_changes() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        // One source commit modifies a tracked file and another adds a file; the
        // target holds neither yet, so neither is a local edit or a local deletion.
        fs::write(td.path().join("a.txt"), "advanced").unwrap();
        fs::write(td.path().join("added.txt"), "added").unwrap();
        commit_all(&repo, "advance the source");

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        assert!(unstaged_changes(&e).unwrap().is_empty());
        assert!(matches!(inspect(&e).unwrap(), Status::Behind(_)));
        let mut snapshots = Snapshots::default();
        let inspection = inspect_tracked_cached(&e, &mut snapshots).unwrap();
        assert!(inspection.unstaged.is_empty());
        assert!(matches!(inspection.status, Status::Behind(_)));
    }

    #[tokio::test]
    async fn a_staged_deletion_is_not_an_unstaged_change() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        td.child("b.txt").write_str("b").unwrap();
        let repo = init_committed_repo(td.path());
        let target = TempDir::new().unwrap();
        materialize_and_record(td.path(), target.path()).await;

        // Stage the removal of b.txt in the source index; the target still holds it.
        let mut index = repo.index().unwrap();
        index.remove_path(std::path::Path::new("b.txt")).unwrap();
        index.write().unwrap();
        fs::remove_file(target.path().join("b.txt")).unwrap();

        let e = entry(target.path().to_path_buf(), td.path().to_path_buf());
        assert!(unstaged_changes(&e).unwrap().is_empty());
        assert_eq!(staged_changes(&e).unwrap().len(), 1);
    }
}
