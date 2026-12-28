//! Persisted association for virtual checkouts (#141): operational metadata
//! under `$XDG_STATE_HOME/over`, not a backup of target content.
//!
//! Safety checks combine this association with source git objects and target
//! content (`super::git`, `crate::status::virtual_checkout`). Losing it leaves
//! target files intact but loses their recorded base and ownership scope.
//! Reapplying can initialize an existing directory against the current last commit,
//! resolving collisions, but cannot reconstruct its previous base. Restore
//! matching state from backup when recovering that historical association.
//!
//! A base commit removed from the source repository is the one case where only
//! `base_oid` is lost: [`super::rebase`] lets the user choose a new one.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::xdg::XdgDirs;
use crate::xdg::state::{StateFile, VersionedState};

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VirtualCheckoutState {
    /// Legacy target keys coexist with source-unit keys for shared destinations.
    pub checkouts: HashMap<String, VirtualCheckoutRecord>,
    /// Source branches chosen with `over switch`. They belong to this machine only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<BranchSelection>,
}

/// The source branch one overlay follows.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BranchSelection {
    /// Working directory of the source repository.
    pub repository: PathBuf,
    /// Overlay directory, relative to `repository`.
    pub path: PathBuf,
    pub branch: String,
}

impl VersionedState for VirtualCheckoutState {
    const VERSION: u32 = 5;

    fn migrate(version: u32, raw: toml::Value) -> Result<Self> {
        anyhow::ensure!(
            (1..=4).contains(&version),
            "cannot migrate virtual checkout state from version {version}"
        );
        // Legacy records owned their complete subtree. Never infer new holes
        // from today's config: that could hide edits in a deployed old layout.
        raw.try_into().map_err(Into::into)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct VirtualCheckoutRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated: Option<super::generated::GeneratedState>,
    /// An interrupted first apply reserves its leaves but must still initialize on retry.
    #[serde(default)]
    pub initializing: bool,
    pub overlay: String,
    /// Path of the managed subtree relative to the source repository's
    /// working directory root (empty for a whole-repository virtual
    /// checkout).
    pub managed_path: PathBuf,
    /// Source comparison base at initialization or the most recent commit/sync.
    /// Skipped or absorbed initial collisions may already differ from this base.
    pub base_oid: String,
    pub created_at: i64,
    pub last_commit_at: Option<i64>,
    #[serde(default)]
    pub scope: crate::desired::CheckoutScope,
    #[serde(default)]
    pub source_repository: Option<PathBuf>,
    /// Target root (`~` or `--target`) the checkout was applied under. Later commands rebuild the
    /// overlay's entries from it, so a checkout applied elsewhere than `~` needs no repeated flag.
    /// Absent in records written before it was kept; those fall back to the home directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,
    /// Files that `over sync --merge` or `--mergetool` left with unresolved edits from both
    /// sides. The checkpoint has already moved to the source revision, so only this
    /// record keeps them reported (and out of commits) until the user stages or restores
    /// them, as Git does with unmerged paths. Relative to the checkout.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub unresolved: std::collections::BTreeSet<PathBuf>,
}

/// Forget that `paths` (absolute target files, or directories containing them) were
/// unresolved: the user staged or restored them. Does nothing for a checkout without a record.
pub(crate) fn clear_unresolved(
    entry: &crate::desired::DesiredEntry,
    selections: &[PathBuf],
) -> Result<()> {
    let Some(record) = record_for_entry(entry)? else {
        return Ok(());
    };
    let cleared: Vec<_> = record
        .unresolved
        .iter()
        .filter(|relative| {
            let file = entry.target.join(relative);
            selections
                .iter()
                .any(|selection| file.starts_with(selection))
        })
        .cloned()
        .collect();
    if cleared.is_empty() {
        return Ok(());
    }
    let mut record = record;
    for relative in &cleared {
        record.unresolved.remove(relative);
    }
    super::generated::persist(entry, &record)
}

/// Remember the target root a checkout was applied under, once its record exists.
pub(crate) fn stamp_root(entry: &crate::desired::DesiredEntry, root: &Path) -> Result<()> {
    let Some(mut record) = record_for_entry(entry)? else {
        return Ok(());
    };
    if record.root.as_deref() == Some(root) {
        return Ok(());
    }
    record.root = Some(root.to_path_buf());
    super::generated::persist(entry, &record)
}

/// The target root an overlay's checkouts were applied under, if they agree on one.
pub(crate) fn recorded_root(
    state: &VirtualCheckoutState,
    overlay: &crate::overlays::Overlay,
) -> Result<Option<PathBuf>> {
    // Another collection can hold an overlay of the same name; its root must not be borrowed,
    // as `restore` and `unapply` would then discard files under it.
    let workdir = |path: &std::path::Path| path.canonicalize().ok();
    let source = git2::Repository::discover(&overlay.root)
        .ok()
        .and_then(|repo| repo.workdir().and_then(workdir));
    let overlay = &overlay.name;
    let mut roots: Vec<&PathBuf> = state
        .checkouts
        .values()
        .filter(|record| record.overlay == *overlay)
        .filter(|record| {
            record.source_repository.as_deref().is_none_or(|recorded| {
                // Two paths that fail to resolve are not the same collection.
                workdir(recorded).is_some_and(|recorded| Some(recorded) == source)
            })
        })
        .filter_map(|record| record.root.as_ref())
        .collect();
    roots.sort();
    roots.dedup();
    match roots.as_slice() {
        [] => Ok(None),
        [root] => Ok(Some((*root).clone())),
        // Guessing would commit against entries from the wrong target.
        _ => anyhow::bail!(
            "overlay {overlay} is applied under several target roots ({}); unapply the ones you no longer use",
            roots
                .iter()
                .map(|root| root.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The root to rebuild one overlay under: an explicit `--target`, else the root its checkouts
/// were applied with, else `fallback`. Without the recorded one, a checkout applied under a
/// custom target would be looked for under the home directory.
pub(crate) fn overlay_root(
    explicit: Option<&std::path::Path>,
    overlay: &crate::overlays::Overlay,
    fallback: &std::path::Path,
) -> Result<PathBuf> {
    if explicit.is_some() {
        return Ok(fallback.to_path_buf());
    }
    let state = state_file()?.inspect_blocking()?;
    let recorded = recorded_root(&state, overlay)?;
    Ok(recorded.unwrap_or_else(|| fallback.to_path_buf()))
}

/// A changed configuration cannot silently reinterpret a deployed checkout.
pub(crate) fn verify(
    entry: &crate::desired::DesiredEntry,
    record: &VirtualCheckoutRecord,
) -> Result<()> {
    verify_scoped(entry, record, None)
}

pub(crate) fn verify_scoped(
    entry: &crate::desired::DesiredEntry,
    record: &VirtualCheckoutRecord,
    paths: Option<&crate::reporting::Paths>,
) -> Result<()> {
    let crate::desired::Provenance::Overlay {
        overlay,
        source,
        default_branch,
    } = &entry.provenance
    else {
        anyhow::bail!("virtual checkout has no overlay source");
    };
    let (repo, managed_path) = super::git::discover_source(source, default_branch.as_deref())?;
    anyhow::ensure!(
        &record.overlay == overlay
            && record.managed_path == managed_path
            && record.scope == entry.intent.checkout_scope()
            && record
                .source_repository
                .as_ref()
                .is_none_or(|root| Some(root.as_path()) == repo.workdir()),
        "checkout association at '{}' differs from its source or mapping scope; unapply with the old configuration before changing mappings",
        entry.target.display()
    );
    super::safety::validate_entry_with_record_scoped(entry, Some(record), paths)?;
    Ok(())
}

/// Look up the source unit as well as the desired target: moving a mapping
/// otherwise looks like a fresh checkout and strands the old editable files.
pub(crate) fn verify_live_target(entry: &crate::desired::DesiredEntry) -> Result<()> {
    verify_live_target_in(&state_file()?, entry)
}

pub(crate) fn verify_live_target_in(
    state_file: &StateFile<VirtualCheckoutState>,
    entry: &crate::desired::DesiredEntry,
) -> Result<()> {
    let state = state_file.inspect_blocking()?;
    verify_live_target_snapshot(&state, entry)
}

pub(crate) fn verify_live_target_snapshot(
    state: &VirtualCheckoutState,
    entry: &crate::desired::DesiredEntry,
) -> Result<()> {
    let crate::desired::Provenance::Overlay {
        overlay,
        source,
        default_branch,
    } = &entry.provenance
    else {
        anyhow::bail!("virtual checkout has no overlay source");
    };
    let desired_key = key_with(&entry.target, &entry.access.fs)?;
    for (key, record) in &state.checkouts {
        let target = target_for_key(key)?;
        if key_with(&target, &entry.access.fs)? == desired_key || &record.overlay != overlay {
            continue;
        }
        match entry.access.fs.metadata(&target, false) {
            Ok(_) => {}
            Err(error) if crate::target_fs::is_not_found(&error) => continue,
            Err(error) => return Err(error),
        }
        let (repo, managed_path) = super::git::discover_source(source, default_branch.as_deref())?;
        // Old records lack repository identity; preserve their existing
        // overlay/path association rather than silently redeploying them.
        let same_repository = match (&record.source_repository, repo.workdir()) {
            (Some(recorded), Some(current)) => {
                crate::overlays::mapping::physical(recorded)?
                    == crate::overlays::mapping::physical(current)?
            }
            (None, _) => true,
            _ => false,
        };
        anyhow::ensure!(
            record.managed_path != managed_path || !same_repository,
            "checkout association at '{}' has a different target '{}'; unapply with the old configuration before changing mappings",
            target.display(),
            entry.target.display()
        );
    }
    Ok(())
}

/// The real, default state file location under `$XDG_STATE_HOME/over`.
/// Kept separate from the `_in`-suffixed functions below so tests can point
/// at an isolated `StateFile` instead.
pub(crate) fn state_file() -> Result<StateFile<VirtualCheckoutState>> {
    Ok(StateFile::new(
        XdgDirs::new()?.state_dir().join("virtual_checkout.toml"),
    ))
}

/// The state map's key for `target` — canonicalized (resolves symlinks/
/// `.`/`..`) so that two
/// `over` invocations naming the *same* directory via different relative
/// paths (or a different current directory) always map to the same
/// record. Without this, e.g. two different overlays both applied with a
/// relative `--target .` from different working directories would collide
/// on the literal string `"."`, silently reading/overwriting each
/// other's association — observed directly, not just theoretical.
///
/// Missing destinations retain the canonical spelling of their existing ancestor,
/// including Windows verbatim prefixes used by legacy records. Fall back to an
/// absolute path if ancestors cannot be resolved; operational guards report the error.
pub(crate) fn key_for(target: &Path) -> String {
    // Recorded keys are compared with every entry's key, so a read-only run asks
    // for the same few paths over and over.
    let key = crate::memo::cached("state-key", target, || Ok(key_for_uncached(target)));
    match key {
        Ok(key) => (*key).clone(),
        // The computation cannot fail; compute again rather than invent a key.
        Err(_) => key_for_uncached(target),
    }
}

fn key_for_uncached(target: &Path) -> String {
    // Reservations precede directory creation; resolve existing ancestors too so
    // initialization and final publication cannot acquire different alias keys.
    let resolved = canonical_target(target).unwrap_or_else(|_| {
        if target.is_absolute() {
            target.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(target))
                .unwrap_or_else(|_| target.to_path_buf())
        }
    });
    resolved.to_string_lossy().to_string()
}

fn canonical_target(target: &Path) -> Result<PathBuf> {
    let resolved = crate::overlays::mapping::physical(target)?;
    for ancestor in resolved.ancestors() {
        match ancestor.canonicalize() {
            Ok(canonical) => {
                let suffix = resolved.strip_prefix(ancestor)?;
                // Keep std's Windows canonical prefix, and avoid adding a trailing
                // separator to existing destinations when the suffix is empty.
                return Ok(if suffix.as_os_str().is_empty() {
                    canonical
                } else {
                    canonical.join(suffix)
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::bail!("target '{}' has no canonical ancestor", target.display())
}

/// Legacy keys remain paths; projection keys encode a tuple without delimiter ambiguity.
pub(crate) fn target_for_key(key: &str) -> Result<PathBuf> {
    if let Some(encoded) = key.strip_prefix("projection:") {
        let (target, _, _, _): (PathBuf, Option<PathBuf>, String, PathBuf) =
            serde_json::from_str(encoded)?;
        Ok(target)
    } else {
        Ok(PathBuf::from(key))
    }
}

pub(crate) fn association_key(target: &Path, record: &VirtualCheckoutRecord) -> Result<String> {
    let target = key_with(target, &record.scope.access.fs)?;
    if record.scope.projection.is_none() {
        return Ok(target);
    }
    Ok(format!(
        "projection:{}",
        serde_json::to_string(&(
            target,
            &record.source_repository,
            &record.overlay,
            &record.managed_path,
        ))?
    ))
}

fn unique_record(
    state: &VirtualCheckoutState,
    target: &Path,
) -> Result<Option<VirtualCheckoutRecord>> {
    // Target-only queries are boundary guards, not permission to mutate an owner.
    for (key, record) in &state.checkouts {
        if key_for(&target_for_key(key)?) == key_for(target) {
            return Ok(Some(record.clone()));
        }
    }
    Ok(None)
}

pub(crate) fn record_in_snapshot(
    state: &VirtualCheckoutState,
    entry: &crate::desired::DesiredEntry,
) -> Result<Option<VirtualCheckoutRecord>> {
    let crate::desired::Provenance::Overlay {
        overlay,
        source,
        default_branch,
    } = &entry.provenance
    else {
        return Ok(None);
    };
    // Opening the source repository is the same answer for every entry of an overlay.
    let source_identity = crate::memo::cached("source-identity", source, || {
        Ok(
            super::git::discover_source(source, default_branch.as_deref())
                .ok()
                .map(|(repo, managed)| (repo.workdir().map(Path::to_path_buf), managed)),
        )
    })?;
    let source_identity = source_identity.as_ref().as_ref();
    // The entry's own key does not depend on the record being compared, and
    // resolving it walks every ancestor; compute it on the first record only
    // (an empty state never needed it, so it cannot start failing).
    let mut entry_key = None;
    for (key, record) in &state.checkouts {
        let recorded = key_with(&target_for_key(key)?, &entry.access.fs)?;
        if entry_key.is_none() {
            entry_key = Some(key_with(&entry.target, &entry.access.fs)?);
        }
        if Some(&recorded) != entry_key.as_ref() {
            continue;
        }
        if record.scope.projection.is_none() {
            // Return legacy ownership even for a different source so verification rejects it.
            let mut record = record.clone();
            record.scope.access = Box::new(entry.access.clone());
            return Ok(Some(record));
        }
        if &record.overlay == overlay
            && source_identity.is_some_and(|(root, managed)| {
                root == &record.source_repository && managed == &record.managed_path
            })
        {
            let mut record = record.clone();
            record.scope.access = Box::new(entry.access.clone());
            return Ok(Some(record));
        }
    }
    Ok(None)
}

pub(crate) fn record_for_entry(
    entry: &crate::desired::DesiredEntry,
) -> Result<Option<VirtualCheckoutRecord>> {
    let file = state_file()?;
    // A read-only run parses the state file once, not once per entry.
    let state = crate::memo::cached("checkout-state", file.path(), || file.inspect_blocking())?;
    record_in_snapshot(&state, entry)
}

fn key_with(target: &Path, fs: &crate::target_fs::TargetFs) -> Result<String> {
    if !fs.is_privileged() {
        return Ok(key_for(target));
    }
    Ok(fs.location(target)?.to_string_lossy().into_owned())
}

/// Lock order is ownership mutation, source index, then short state publication locks.
/// Read-only commands never create this sentinel or acquire publication locks.
pub(crate) fn mutation_guard() -> Result<fs::File> {
    let directory = XdgDirs::new()?.state_dir().to_path_buf();
    fs::create_dir_all(&directory)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("virtual_checkout.mutation.lock"))?;
    file.lock()?;
    Ok(file)
}

pub(crate) fn validate_claims(
    state: &VirtualCheckoutState,
    entry: &crate::desired::DesiredEntry,
) -> Result<()> {
    super::safety::validate_entry_with_record(entry, record_in_snapshot(state, entry)?.as_ref())?;
    let own_key = record_in_snapshot(state, entry)?
        .map(|record| association_key(&entry.target, &record))
        .transpose()?;
    for (key, record) in &state.checkouts {
        let target = target_for_key(key)?;
        let source = record
            .source_repository
            .as_ref()
            .map(|root| root.join(&record.managed_path));
        if own_key.as_ref() == Some(key) {
            continue;
        }
        let Some(source) = source else {
            // Legacy records without source identity still reserve their entire namespace.
            if entry.target.starts_with(&target) || target.starts_with(&entry.target) {
                anyhow::bail!(
                    "target '{}' overlaps legacy checkout '{}' owned by {}; unapply its old layout first",
                    entry.target.display(),
                    target.display(),
                    record.overlay
                );
            }
            continue;
        };
        let mut other = crate::desired::DesiredEntry {
            access: entry.access.clone(),
            target,
            provenance: crate::desired::Provenance::Overlay {
                overlay: record.overlay.clone(),
                default_branch: None,
                source,
            },
            intent: crate::desired::MaterializationIntent::ScopedVirtualCheckout(
                record.scope.clone(),
            ),
            permissions: None,
        };
        // Published claims already describe this owner's destination authority.
        // Rescanning its source without runtime ignore policy would reclaim
        // excluded leaves (or reject them as collisions with its projection).
        // Resolve aliases at the concrete deployment roots as well as lexical paths.
        let mut candidate = entry.clone();
        candidate.target = crate::overlays::mapping::location(&candidate.target)?;
        other.target = crate::overlays::mapping::location(&other.target)?;
        if let Some((path, reason)) = crate::desired::ownership::conflict(&candidate, &other)? {
            anyhow::bail!(
                "conflicting target ownership at '{}': selected checkout conflicts with {} ({reason})",
                path.display(),
                record.overlay
            );
        }
    }
    Ok(())
}

pub(crate) fn reserve(entry: &crate::desired::DesiredEntry) -> Result<()> {
    state_file()?.update_blocking(|state| {
        validate_claims(state, entry)?;
        let mut record = record_in_snapshot(state, entry)?
            .ok_or_else(|| anyhow::anyhow!("run over apply before acquiring checkout files"))?;
        verify(entry, &record)?;
        if let (Some(paths), Some(admitted)) = (
            &mut record.scope.projection,
            entry.intent.checkout_scope().projection,
        ) {
            paths.extend(*admitted);
        }
        state
            .checkouts
            .insert(association_key(&entry.target, &record)?, record);
        Ok(())
    })
}

pub(crate) fn reserve_initial(target: &Path, mut record: VirtualCheckoutRecord) -> Result<()> {
    let source = record
        .source_repository
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("projected checkout lacks source identity"))?
        .join(&record.managed_path);
    let entry = crate::desired::DesiredEntry {
        access: Default::default(),
        target: target.to_path_buf(),
        provenance: crate::desired::Provenance::Overlay {
            overlay: record.overlay.clone(),
            default_branch: None,
            source,
        },
        intent: crate::desired::MaterializationIntent::ScopedVirtualCheckout(record.scope.clone()),
        permissions: None,
    };
    record.initializing = true;
    state_file()?.update_blocking(|state| {
        validate_claims(state, &entry)?;
        state
            .checkouts
            .insert(association_key(target, &record)?, record);
        Ok(())
    })
}

pub(crate) fn cancel_initial(target: &Path, record: &VirtualCheckoutRecord) -> Result<()> {
    let key = association_key(target, record)?;
    state_file()?.update_blocking(|state| {
        if state
            .checkouts
            .get(&key)
            .is_some_and(|record| record.initializing)
        {
            state.checkouts.remove(&key);
        }
        Ok(())
    })
}

/// Build positive claims without reading any destination content or publishing Git objects.
pub(crate) fn resolve_projection(
    entry: &mut crate::desired::DesiredEntry,
    walk_source: bool,
) -> Result<()> {
    if !entry.intent.is_virtual_checkout() {
        return Ok(());
    }
    let existing = record_for_entry(entry)?;
    resolve_projection_with_record(entry, walk_source, existing)
}

fn resolve_projection_with_record(
    entry: &mut crate::desired::DesiredEntry,
    walk_source: bool,
    existing: Option<VirtualCheckoutRecord>,
) -> Result<()> {
    let crate::desired::Provenance::Overlay {
        source,
        default_branch,
        ..
    } = &entry.provenance
    else {
        return Ok(());
    };
    if !entry.intent.is_virtual_checkout() {
        return Ok(());
    }
    let mut scope = entry.intent.checkout_scope();
    if existing
        .as_ref()
        .is_some_and(|record| record.scope.projection.is_none())
    {
        return Ok(());
    }
    let mut paths = existing
        .as_ref()
        .and_then(|record| record.scope.projection.clone())
        .unwrap_or_default();
    if let Some(generated) = existing
        .as_ref()
        .and_then(|record| record.generated.as_ref())
    {
        // Snapshot leaves use destination names; source/index names would reintroduce template suffixes.
        paths.extend(generated.sources.keys().cloned());
        if let Some(rendered) = &scope.rendered {
            paths.extend(rendered.keys().cloned());
        }
        scope.projection = Some(paths);
        entry.intent = crate::desired::MaterializationIntent::ScopedVirtualCheckout(scope);
        return Ok(());
    }
    if walk_source && source.is_dir() {
        for candidate in walkdir::WalkDir::new(source)
            .min_depth(1)
            .into_iter()
            .filter_entry(|item| {
                let relative = item.path().strip_prefix(source).unwrap_or(Path::new(""));
                scope.owns_source_kind(relative, item.file_type().is_dir())
            })
        {
            let candidate = candidate?;
            let relative = candidate.path().strip_prefix(source)?;
            if candidate.file_type().is_file() && !super::git::is_overlay_metadata(relative) {
                paths.insert(relative.to_path_buf());
            }
        }
    }
    if let Ok((repo, managed)) = super::git::discover_source(source, default_branch.as_deref()) {
        for oid in [
            None,
            existing.as_ref().map(|record| record.base_oid.as_str()),
        ] {
            if let Ok(tree) = super::git::base_tree(&repo, oid) {
                paths.extend(
                    super::git::scoped_entries(&repo, &tree, &managed, &scope)?.into_keys(),
                );
            }
        }
        for (indexed, _) in super::git::index_entries(&repo)?.iter() {
            if let Some(relative) = super::git::relative_index_path(indexed, &managed)?
                && scope.owns_source(&relative)
                && !super::git::is_overlay_metadata(&relative)
            {
                paths.insert(relative);
            }
        }
    }
    scope.projection = Some(paths);
    entry.intent = crate::desired::MaterializationIntent::ScopedVirtualCheckout(scope);
    Ok(())
}

/// Synchronous read, for use from [`crate::materialize::Materializer::classify`]
/// (which is deliberately sync across every backend). It reads a small local
/// file, which is acceptable there.
pub(crate) fn record_for_blocking(target: &Path) -> Result<Option<VirtualCheckoutRecord>> {
    record_for_blocking_in(&state_file()?, target)
}

pub(crate) fn record_for_blocking_in(
    state_file: &StateFile<VirtualCheckoutState>,
    target: &Path,
) -> Result<Option<VirtualCheckoutRecord>> {
    let state = state_file.inspect_blocking()?;
    unique_record(&state, target)
}

#[cfg(test)]
pub(crate) async fn record_for(target: &Path) -> Result<Option<VirtualCheckoutRecord>> {
    record_for_in(&state_file()?, target).await
}

#[cfg(test)]
pub(crate) async fn record_for_in(
    state_file: &StateFile<VirtualCheckoutState>,
    target: &Path,
) -> Result<Option<VirtualCheckoutRecord>> {
    let state = state_file.inspect().await?;
    unique_record(&state, target)
}

pub(crate) async fn persist(target: &Path, record: VirtualCheckoutRecord) -> Result<()> {
    persist_in(&state_file()?, target, record).await
}

pub(crate) async fn persist_in(
    state_file: &StateFile<VirtualCheckoutState>,
    target: &Path,
    record: VirtualCheckoutRecord,
) -> Result<()> {
    let key = association_key(target, &record)?;
    let target = target.to_path_buf();
    state_file
        .update(move |state| publish(state, &key, target, record))
        .await
}

pub(super) fn persist_initial_blocking(target: &Path, record: VirtualCheckoutRecord) -> Result<()> {
    let key = association_key(target, &record)?;
    let target = target.to_path_buf();
    state_file()?.update_blocking(move |state| publish(state, &key, target, record))
}

fn publish(
    s: &mut VirtualCheckoutState,
    key: &str,
    target: PathBuf,
    mut record: VirtualCheckoutRecord,
) -> Result<()> {
    if let Some(paths) = &mut record.scope.projection {
        if let Some(previous) = s
            .checkouts
            .get(key)
            .and_then(|old| old.scope.projection.as_ref())
        {
            // Checkpoint publication must not erase an explicit acquisition after reset.
            paths.extend(previous.iter().cloned());
        }
        let root = record.source_repository.as_ref().ok_or_else(|| {
            anyhow::anyhow!("projected checkout lacks source repository identity")
        })?;
        let entry = crate::desired::DesiredEntry {
            access: Default::default(),
            target,
            provenance: crate::desired::Provenance::Overlay {
                overlay: record.overlay.clone(),
                default_branch: None,
                source: root.join(&record.managed_path),
            },
            intent: crate::desired::MaterializationIntent::ScopedVirtualCheckout(
                record.scope.clone(),
            ),
            permissions: None,
        };
        validate_claims(s, &entry)?;
    }
    s.checkouts.insert(key.into(), record);
    Ok(())
}

/// Use the pre-removal key: a replacement symlink resolves to a different unit.
pub(crate) async fn remove_key(key: String) -> Result<()> {
    remove_key_in(&state_file()?, key).await
}

#[cfg(test)]
pub(crate) async fn remove_in(
    state_file: &StateFile<VirtualCheckoutState>,
    target: &Path,
) -> Result<()> {
    let key = key_for(target);
    remove_key_in(state_file, key).await
}

async fn remove_key_in(state_file: &StateFile<VirtualCheckoutState>, key: String) -> Result<()> {
    state_file
        .update(move |s| {
            s.checkouts.remove(&key);
            Ok(())
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creating_a_reserved_destination_preserves_its_canonical_key() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("missing").join("target");
        let reserved = key_for(&target);
        fs::create_dir_all(&target).unwrap();
        assert_eq!(reserved, key_for(&target));
        assert_eq!(reserved, target.canonicalize().unwrap().to_string_lossy());
    }

    #[tokio::test]
    async fn live_source_associations_distinguish_repositories_and_ignore_removed_targets() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let other_source = temp.path().join("other-source");
        git2::Repository::init(&source).unwrap();
        git2::Repository::init(&other_source).unwrap();
        let old_target = temp.path().join("old-target");
        fs::create_dir(&old_target).unwrap();
        let state_file = StateFile::new(temp.path().join("state.toml"));
        let entry = crate::desired::DesiredEntry {
            access: Default::default(),
            target: temp.path().join("new-target"),
            provenance: crate::desired::Provenance::Overlay {
                overlay: "ov".to_string(),
                default_branch: None,
                source: source.clone(),
            },
            intent: crate::desired::MaterializationIntent::VirtualCheckout,
            permissions: None,
        };
        let mut association = record("", "deadbeef");
        association.source_repository = Some(other_source);
        persist_in(&state_file, &old_target, association.clone())
            .await
            .unwrap();
        assert!(verify_live_target_in(&state_file, &entry).is_ok());

        association.source_repository = Some(source);
        persist_in(&state_file, &old_target, association)
            .await
            .unwrap();
        assert!(verify_live_target_in(&state_file, &entry).is_err());
        fs::remove_dir(&old_target).unwrap();
        assert!(verify_live_target_in(&state_file, &entry).is_ok());
        assert!(!entry.target.exists());
    }

    #[rstest::rstest]
    #[case(1)]
    #[case(2)]
    fn legacy_records_migrate_without_inventing_mapping_ownership(#[case] version: u32) {
        let raw: toml::Value = toml::from_str("[checkouts.'/target']\noverlay='ov'\nmanaged_path='ov'\nbase_oid='0123456789'\ncreated_at=0\n").unwrap();
        let migrated = VirtualCheckoutState::migrate(version, raw).unwrap();
        assert_eq!(
            migrated.checkouts["/target"].scope,
            crate::desired::CheckoutScope::default()
        );
        assert!(migrated.checkouts["/target"].source_repository.is_none());
        assert!(migrated.checkouts["/target"].scope.projection.is_none());
    }

    fn record(managed_path: &str, oid: &str) -> VirtualCheckoutRecord {
        VirtualCheckoutRecord {
            overlay: "ov".to_string(),
            managed_path: PathBuf::from(managed_path),
            base_oid: oid.to_string(),
            created_at: 0,
            last_commit_at: None,
            ..Default::default()
        }
    }

    #[test]
    fn a_deleted_collection_does_not_lend_its_target_root() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("ov")).unwrap();
        let overlay = crate::overlays::Repository::new(tmp.path().to_path_buf())
            .get("ov")
            .unwrap();
        let mut state = VirtualCheckoutState::default();
        state.checkouts.insert(
            "/target".into(),
            VirtualCheckoutRecord {
                source_repository: Some(tmp.path().join("deleted")),
                root: Some(tmp.path().join("borrowed")),
                ..record("ov", "deadbeef")
            },
        );
        assert_eq!(recorded_root(&state, &overlay).unwrap(), None);
    }

    #[tokio::test]
    async fn record_round_trips_through_persist() {
        let tmp = tempfile::tempdir().unwrap();
        let state_file: StateFile<VirtualCheckoutState> =
            StateFile::new(tmp.path().join("virtual_checkout.toml"));

        let target = PathBuf::from("/home/user/dotfiles-checkout");
        assert!(record_for_in(&state_file, &target).await.unwrap().is_none());

        persist_in(&state_file, &target, record(".", "deadbeef"))
            .await
            .unwrap();
        let loaded = record_for_in(&state_file, &target).await.unwrap().unwrap();
        assert_eq!(loaded.base_oid, "deadbeef");
        assert_eq!(
            record_for_blocking_in(&state_file, &target)
                .unwrap()
                .unwrap()
                .base_oid,
            "deadbeef"
        );

        remove_in(&state_file, &target).await.unwrap();
        assert!(record_for_in(&state_file, &target).await.unwrap().is_none());
    }

    #[test]
    fn key_for_resolves_relative_paths_against_the_current_directory() {
        // Two different real directories that happen to share the exact
        // same relative path string ("target") must never collide —
        // this is the scenario `over` hit directly: the same relative
        // `--target` value used from two different working directories.
        let tmp_a = tempfile::tempdir().unwrap();
        let tmp_b = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp_a.path().join("target")).unwrap();
        fs::create_dir_all(tmp_b.path().join("target")).unwrap();

        let original_cwd = std::env::current_dir().unwrap();

        std::env::set_current_dir(tmp_a.path()).unwrap();
        let key_a = key_for(Path::new("target"));

        std::env::set_current_dir(tmp_b.path()).unwrap();
        let key_b = key_for(Path::new("target"));

        std::env::set_current_dir(original_cwd).unwrap();

        assert_ne!(key_a, key_b);
        assert_eq!(
            key_a,
            tmp_a
                .path()
                .canonicalize()
                .unwrap()
                .join("target")
                .to_string_lossy()
        );
        assert_eq!(
            key_b,
            tmp_b
                .path()
                .canonicalize()
                .unwrap()
                .join("target")
                .to_string_lossy()
        );
    }
}
