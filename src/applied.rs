//! Cached list of the overlays applied to a target (ADR-034).
//!
//! `over doctor` and `over status` only need to inspect overlays that are applied,
//! used by an applied overlay, or expected to be applied. Deciding that by
//! inspecting every overlay is the slow part on a large collection, so `over apply`
//! and `over unapply` keep a list that the read-only commands consult.
//!
//! The list is derived data under `$XDG_CACHE_HOME/over`: deleting it, or finding
//! it unreadable, only means every overlay is checked the slow way. It is an
//! accelerator and never proof that an overlay is *not* applied: an overlay that is
//! not listed still gets [`probe`], so a deployment made by hand, by another
//! machine or by a command that does not update the list is still found.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::desired::{DesiredTree, MaterializationIntent};
use crate::exec::Context;
use crate::materialize::virtual_checkout::state::{self as vc_state, VirtualCheckoutState};
use crate::overlays::{Overlay, Repository, mapping};
use crate::xdg::XdgDirs;
use crate::xdg::state::{StateFile, VersionedState};

/// Every scope (one collection deployed to one target) the list knows about.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppliedState {
    #[serde(default)]
    pub scopes: Vec<Scope>,
}

impl VersionedState for AppliedState {
    const VERSION: u32 = 1;
}

/// The overlays of one collection that were applied to one target directory.
/// The same overlay can be applied to several targets, so the target is part of
/// the identity.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Scope {
    pub collection: PathBuf,
    pub target: PathBuf,
    #[serde(default)]
    pub overlays: BTreeMap<String, Recorded>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Recorded {
    /// One target path the overlay deployed, used to notice a removed deployment
    /// without inspecting the overlay. Absent when the overlay deploys nothing itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub witness: Option<PathBuf>,
    pub recorded_at: i64,
}

/// What a refresh changed, for `over doctor --refresh` to report.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Difference {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

/// The cache file, kept apart from `virtual_checkout.toml`: that one holds
/// irreplaceable checkout bases, this one can always be rebuilt.
pub fn state_file() -> Result<StateFile<AppliedState>> {
    Ok(StateFile::new(
        XdgDirs::new()?.cache_dir().join("applied_overlays.toml"),
    ))
}

/// Paths that may not exist yet (a fresh target) still need a stable identity.
fn physical_or_given(path: &Path) -> PathBuf {
    mapping::physical(path).unwrap_or_else(|_| path.to_path_buf())
}

impl AppliedState {
    fn scope(&self, collection: &Path, target: &Path) -> Option<&Scope> {
        self.scopes
            .iter()
            .find(|scope| scope.collection == collection && scope.target == target)
    }

    fn scope_mut(&mut self, collection: &Path, target: &Path) -> &mut Scope {
        // Reuse the scope for this collection and target, so a second apply to the
        // same place never lists it twice.
        if let Some(index) = self
            .scopes
            .iter()
            .position(|scope| scope.collection == collection && scope.target == target)
        {
            return &mut self.scopes[index];
        }
        self.scopes.push(Scope {
            collection: collection.to_path_buf(),
            target: target.to_path_buf(),
            overlays: BTreeMap::new(),
        });
        self.scopes.last_mut().expect("a scope was just pushed")
    }

    /// Scopes of collections that were deleted would otherwise stay forever,
    /// which matters for temporary collections.
    fn prune(&mut self) {
        // Only a definite "not found" shows deletion.
        self.scopes
            .retain(|scope| !matches!(scope.collection.try_exists(), Ok(false)));
    }
}

/// Names the list says are applied to `target`, minus those whose witness is gone.
/// Read-only: it creates no file, directory or lock. A missing or unreadable list
/// gives an empty set, which makes the caller check every overlay.
pub fn listed(repo: &Repository, target: &Path) -> BTreeSet<String> {
    let Ok(file) = state_file() else {
        return BTreeSet::new();
    };
    let Ok(state) = file.inspect_blocking() else {
        return BTreeSet::new();
    };
    listed_in(
        &state,
        &physical_or_given(&repo.root),
        &physical_or_given(target),
    )
}

fn listed_in(state: &AppliedState, collection: &Path, target: &Path) -> BTreeSet<String> {
    let Some(scope) = state.scope(collection, target) else {
        return BTreeSet::new();
    };
    scope
        .overlays
        .iter()
        .filter(|(_, recorded)| {
            recorded.witness.as_ref().is_none_or(|witness| {
                // Only a definite "not found" shows removal; any other failure keeps
                // the overlay listed so that it is inspected rather than hidden.
                !matches!(
                    fs::symlink_metadata(witness),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound
                )
            })
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// The first target path an overlay deploys by itself, ignoring plain directories
/// that overlays often share.
pub fn witness(tree: &DesiredTree, overlay: &str) -> Option<PathBuf> {
    tree.entries()
        .iter()
        .find(|entry| {
            // A checkout's target is often the shared directory, which exists whether
            // or not the overlay was applied, so it would never show a removal.
            !matches!(entry.intent, MaterializationIntent::Directory)
                && !entry.intent.is_virtual_checkout()
                && entry.provenance.overlay() == overlay
        })
        .map(|entry| entry.target.clone())
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Add overlays that an apply just deployed. Creates the list when it is absent:
/// a partial list is safe because unlisted overlays are still probed.
pub async fn record(
    repo: &Repository,
    target: &Path,
    overlays: Vec<(String, Option<PathBuf>)>,
) -> Result<()> {
    let collection = physical_or_given(&repo.root);
    let target = physical_or_given(target);
    state_file()?
        .update(move |state| {
            state.prune();
            let scope = state.scope_mut(&collection, &target);
            for (name, witness) in overlays {
                scope.overlays.insert(
                    name,
                    Recorded {
                        witness,
                        recorded_at: now(),
                    },
                );
            }
            Ok(())
        })
        .await
}

/// Remove an overlay that an unapply fully removed. Never creates the list.
pub async fn forget(repo: &Repository, target: &Path, overlay: &str) -> Result<()> {
    let file = state_file()?;
    // Nothing to forget, and a removal must not create a cache directory.
    if !file.path().exists() {
        return Ok(());
    }
    let collection = physical_or_given(&repo.root);
    let target = physical_or_given(target);
    let overlay = overlay.to_string();
    file.update(move |state| {
        state.prune();
        if let Some(scope) = state
            .scopes
            .iter_mut()
            .find(|scope| scope.collection == collection && scope.target == target)
        {
            scope.overlays.remove(&overlay);
        }
        Ok(())
    })
    .await
}

/// Replace the list for one scope with the overlays a full inspection found
/// applied, and say what differs from the list that was there.
pub async fn replace(
    repo: &Repository,
    target: &Path,
    overlays: Vec<(String, Option<PathBuf>)>,
) -> Result<Difference> {
    let collection = physical_or_given(&repo.root);
    let target = physical_or_given(target);
    let (sender, receiver) = std::sync::mpsc::channel();
    state_file()?
        .update(move |state| {
            state.prune();
            let scope = state.scope_mut(&collection, &target);
            let before: BTreeSet<_> = scope.overlays.keys().cloned().collect();
            let after: BTreeSet<_> = overlays.iter().map(|(name, _)| name.clone()).collect();
            scope.overlays = overlays
                .into_iter()
                .map(|(name, witness)| {
                    (
                        name,
                        Recorded {
                            witness,
                            recorded_at: now(),
                        },
                    )
                })
                .collect();
            // The closure cannot return a value, so hand the difference out through a channel.
            let _ = sender.send(Difference {
                added: after.difference(&before).cloned().collect(),
                removed: before.difference(&after).cloned().collect(),
            });
            Ok(())
        })
        .await?;
    Ok(receiver.recv().unwrap_or_default())
}

/// Whether `overlay` might be applied, judged without a health inspection: an
/// overlay that is listed or expected is always inspected, and any other overlay
/// is inspected only when the probe finds evidence of a deployment.
pub fn needs_inspection(
    repo: &Repository,
    root: &Path,
    overlay: &Overlay,
    listed: &BTreeSet<String>,
    expected: &BTreeSet<String>,
    checkouts: &Result<VirtualCheckoutState>,
) -> bool {
    listed.contains(&overlay.name)
        || expected.contains(&overlay.name)
        || probe(repo, root, overlay, checkouts)
}

/// Look for evidence of a deployment of the overlay's own entries, without
/// comparing content or opening Git. Every doubt answers `true`, so that the
/// overlay is inspected and any failure is reported rather than hidden.
///
/// Evidence is the same as `doctor`'s notion of "deployed": a checkout entry needs
/// a record (an existing destination may be a shared directory), and any other
/// non-directory entry needs its target to exist.
pub fn probe(
    repo: &Repository,
    root: &Path,
    overlay: &Overlay,
    checkouts: &Result<VirtualCheckoutState>,
) -> bool {
    let Ok(tree) = own_entries(repo, root, overlay) else {
        return true;
    };
    let own: Vec<_> = tree
        .entries()
        .iter()
        .filter(|entry| {
            !matches!(entry.intent, MaterializationIntent::Directory)
                && entry.provenance.overlay() == overlay.name
        })
        .collect();
    // An overlay with nothing of its own is judged by what it brings in.
    if own.is_empty() {
        return true;
    }
    let deployed = own.into_iter().any(|entry| {
        if entry.intent.is_virtual_checkout() {
            return match checkouts {
                Ok(state) => !matches!(vc_state::record_in_snapshot(state, entry), Ok(None)),
                Err(_) => true,
            };
        }
        match entry.access.fs.metadata(&entry.target, false) {
            Ok(_) => true,
            Err(error) => !crate::target_fs::is_not_found(&error),
        }
    });
    // A malformed exclude block is over's own corruption and does not heal on apply,
    // so doctor reports it whether or not the overlay is applied. Looked up last
    // because it opens the Git repositories the targets are in.
    deployed || has_malformed_exclude(&tree)
}

/// What the overlay deploys itself, without what it uses.
fn own_entries(repo: &Repository, root: &Path, overlay: &Overlay) -> Result<DesiredTree> {
    let ctx = Context::builder()
        .read_only(true)
        .root(root.to_path_buf())
        .repository(repo.clone())
        .overlay(overlay.clone())
        .no_uses(true)
        .build();
    let (ctx, _) = ctx.prepare(overlay)?;
    // The reporting build is what the health inspection judges, at a fraction of the
    // cost: the deployment build checks each checkout source with Git.
    DesiredTree::build_own_reporting(&ctx, overlay)
}

/// Whether `overlay` was applied to `root`, for `over sync` to decide what it may deploy.
///
/// The opposite bias of [`probe`]: there, a doubt means one more inspection. Here, "applied"
/// authorizes writing files, so it takes proof. A target that merely exists is none: the user's
/// own `~/.bashrc` does not make an overlay that contains one applied.
pub(crate) fn is_applied(
    repo: &Repository,
    root: &Path,
    overlay: &Overlay,
    checkouts: &VirtualCheckoutState,
) -> Result<bool> {
    if listed(repo, root).contains(&overlay.name) {
        return Ok(true);
    }
    // A descriptor that cannot be read is the user's problem to see, not proof of anything.
    let tree = own_entries(repo, root, overlay)?;
    let mut own = tree
        .entries()
        .iter()
        .filter(|entry| {
            !matches!(entry.intent, MaterializationIntent::Directory)
                && entry.provenance.overlay() == overlay.name
        })
        .peekable();
    if own.peek().is_none() {
        // Nothing on disk can show it: an overlay that only composes others is applied when
        // they all are. One that composes nothing has only its hooks left to apply.
        let used: Vec<_> = overlay.uses.iter().flatten().collect();
        if used.is_empty() {
            return Ok(overlay.hooks.is_empty());
        }
        for name in used {
            // What it composes in turn is not followed: a cycle would recurse forever.
            let direct = Overlay {
                uses: None,
                ..repo.get(name)?
            };
            if !is_applied(repo, root, &direct, checkouts)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    Ok(own.any(|entry| deployed_by_overlay(entry, checkouts).unwrap_or(false)))
}

/// Whether what is at the target can only come from this overlay.
fn deployed_by_overlay(
    entry: &crate::desired::DesiredEntry,
    checkouts: &VirtualCheckoutState,
) -> Result<bool> {
    use crate::plan::Operation;
    match &entry.intent {
        intent if intent.is_virtual_checkout() => {
            Ok(vc_state::record_in_snapshot(checkouts, entry)?.is_some())
        }
        MaterializationIntent::Checkout => {
            // The user can have cloned the same repository; only an apply records the overlay.
            let repo = git2::Repository::open(&entry.target)?;
            Ok(crate::actions::git::association::read(&repo)?.as_deref()
                == Some(entry.provenance.overlay()))
        }
        intent => Ok(matches!(
            crate::materialize::materializer(intent).classify(entry)?,
            Operation::Noop | Operation::Repair { .. }
        )),
    }
}

/// Whether Git's exclude file in any repository the overlay targets holds a block
/// that over wrote and cannot read back. Failing to look is treated as "yes".
fn has_malformed_exclude(tree: &DesiredTree) -> bool {
    crate::git_exclude::diagnose_protection(tree).map_or(true, |found| {
        found.iter().any(|diagnosis| diagnosis.malformed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope_with(name: &str, witness: Option<PathBuf>) -> AppliedState {
        AppliedState {
            scopes: vec![Scope {
                collection: PathBuf::from("/c"),
                target: PathBuf::from("/t"),
                overlays: BTreeMap::from([(
                    name.to_string(),
                    Recorded {
                        witness,
                        recorded_at: 0,
                    },
                )]),
            }],
        }
    }

    #[test]
    fn a_listed_overlay_without_a_witness_stays_listed() {
        let state = scope_with("a", None);
        assert_eq!(
            listed_in(&state, Path::new("/c"), Path::new("/t")),
            BTreeSet::from(["a".to_string()])
        );
    }

    #[test]
    fn a_listed_overlay_whose_witness_was_removed_is_no_longer_listed() {
        let temp = tempfile::tempdir().unwrap();
        let state = scope_with("a", Some(temp.path().join("gone")));
        assert!(listed_in(&state, Path::new("/c"), Path::new("/t")).is_empty());
    }

    #[test]
    fn a_dangling_symlink_witness_still_counts_as_present() {
        let temp = tempfile::tempdir().unwrap();
        let link = temp.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(temp.path().join("nowhere"), &link).unwrap();
        #[cfg(not(unix))]
        fs::write(&link, "").unwrap();
        let state = scope_with("a", Some(link));
        assert_eq!(listed_in(&state, Path::new("/c"), Path::new("/t")).len(), 1);
    }

    #[test]
    fn a_list_for_another_target_or_collection_says_nothing() {
        let state = scope_with("a", None);
        assert!(listed_in(&state, Path::new("/c"), Path::new("/other")).is_empty());
        assert!(listed_in(&state, Path::new("/other"), Path::new("/t")).is_empty());
    }

    #[test]
    fn pruning_drops_scopes_of_deleted_collections() {
        let temp = tempfile::tempdir().unwrap();
        let mut state = scope_with("a", None);
        state.scopes[0].collection = temp.path().join("deleted");
        state.prune();
        assert!(state.scopes.is_empty());
    }

    #[tokio::test]
    async fn the_state_round_trips_through_its_versioned_file() {
        let temp = tempfile::tempdir().unwrap();
        let file: StateFile<AppliedState> = StateFile::new(temp.path().join("applied.toml"));
        let state = scope_with("apps/git", Some(PathBuf::from("/t/.gitconfig")));
        let saved = state.clone();
        file.update(|stored| {
            *stored = saved;
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(file.inspect_blocking().unwrap(), state);
    }

    /// Point the cache at a fresh directory and return a repository inside it.
    ///
    /// # Safety
    /// `set_var` is only unsound while other threads touch the environment;
    /// `cargo nextest` runs each test in its own process (see `xdg::tests`).
    fn isolated(temp: &tempfile::TempDir) -> Repository {
        unsafe { std::env::set_var("XDG_CACHE_HOME", temp.path().join("cache")) };
        let collection = temp.path().join("collection");
        fs::create_dir_all(&collection).unwrap();
        Repository::new(collection)
    }

    #[tokio::test]
    async fn forgetting_an_overlay_never_creates_the_cache() {
        let temp = tempfile::tempdir().unwrap();
        let repo = isolated(&temp);
        forget(&repo, temp.path(), "a").await.unwrap();
        assert!(!temp.path().join("cache").exists());
    }

    #[tokio::test]
    async fn recording_overlays_makes_them_listed_for_that_collection_and_target_only() {
        let temp = tempfile::tempdir().unwrap();
        let repo = isolated(&temp);
        record(&repo, temp.path(), vec![("a".into(), None)])
            .await
            .unwrap();
        assert_eq!(
            listed(&repo, temp.path()),
            BTreeSet::from(["a".to_string()])
        );
        assert!(listed(&repo, &temp.path().join("elsewhere")).is_empty());
        forget(&repo, temp.path(), "a").await.unwrap();
        assert!(listed(&repo, temp.path()).is_empty());
    }

    #[tokio::test]
    async fn replacing_the_list_reports_what_was_added_and_removed() {
        let temp = tempfile::tempdir().unwrap();
        let repo = isolated(&temp);
        record(
            &repo,
            temp.path(),
            vec![("a".into(), None), ("b".into(), None)],
        )
        .await
        .unwrap();
        let difference = replace(
            &repo,
            temp.path(),
            vec![("b".into(), None), ("c".into(), None)],
        )
        .await
        .unwrap();
        assert_eq!(
            difference,
            Difference {
                added: vec!["c".into()],
                removed: vec!["a".into()],
            }
        );
    }

    #[tokio::test]
    async fn reading_the_list_creates_no_file_or_directory() {
        let temp = tempfile::tempdir().unwrap();
        let repo = isolated(&temp);
        assert!(listed(&repo, temp.path()).is_empty());
        assert!(!temp.path().join("cache").exists());
    }
}
