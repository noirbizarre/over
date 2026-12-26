//! Stage virtual-checkout content without moving targets or touching the source index
//! (ADR-040). Only `over add --crypt` stages in the source index itself.

pub(crate) mod moves;
pub(crate) mod nested;
pub(crate) mod patch;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};

use crate::actions::git::diff::Scratch;
use crate::desired::{DesiredEntry, DesiredTree, Provenance};
use crate::exec::Ctx;
use crate::materialize::virtual_checkout::{git, snapshot, staging, state};
use crate::overlays::Overlay;

pub(crate) fn owns(entry: &DesiredEntry, path: &Path) -> bool {
    path.strip_prefix(&entry.target)
        .is_ok_and(|relative| match &entry.intent {
            crate::desired::MaterializationIntent::ScopedVirtualCheckout(scope) => {
                scope.owns_target_kind(relative, path.is_dir())
            }
            _ => true,
        })
}

fn projection_boundary(entry: &DesiredEntry, path: &Path) -> bool {
    let crate::desired::MaterializationIntent::ScopedVirtualCheckout(scope) = &entry.intent else {
        return false;
    };
    scope.projection.is_some()
        && path.strip_prefix(&entry.target).is_ok_and(|relative| {
            scope.owns_source_kind(relative, path.is_dir())
                && !scope
                    .target_excludes
                    .iter()
                    .any(|root| relative.starts_with(root))
        })
}

/// A directory holding `.git` is another repository's working tree (a clone or a
/// linked worktree). Its files belong to that repository's history, so `over add`
/// never walks into it; it is recorded with `over git mount` or `over git add`.
pub(super) fn is_nested_repository(item: &walkdir::DirEntry) -> bool {
    item.file_type().is_dir() && item.path().join(".git").symlink_metadata().is_ok()
}

/// Targets of the repositories this overlay declares (`git:` entries). The overlay's own
/// files are materialized inside them as a separate operation, so a file below one is
/// ownable even though the directory holds `.git`.
pub(super) fn declared_repository_targets(
    overlay: &Overlay,
    routing: &crate::overlays::mapping::ResolvedMappings,
) -> BTreeSet<PathBuf> {
    overlay
        .git
        .iter()
        .flat_map(|repositories| repositories.keys())
        .map(|key| {
            if key == crate::actions::git::config::ROOT_PATH {
                routing.target_for(Path::new(""))
            } else {
                routing.target_for(Path::new(key))
            }
        })
        .collect()
}

/// The source repository's own ignore rules (`.gitignore` files and `.git/info/exclude`),
/// applied to files `over add` finds by walking a directory.
///
/// The user's global ignore file is deliberately not applied: it hides personal files such
/// as a project's `mise.toml`, which are exactly what an overlay manages. The overlay's
/// own `.overignore` rules are a separate input.
pub(super) struct GitIgnore {
    workdir: Option<PathBuf>,
    exclude: Option<ignore::gitignore::Gitignore>,
    files: std::cell::RefCell<BTreeMap<PathBuf, ignore::gitignore::Gitignore>>,
}

impl GitIgnore {
    pub(super) fn open(root: &Path) -> Self {
        let repo = git2::Repository::open(root).ok();
        // The caller's own path form, not libgit2's resolved one: on macOS a temporary
        // directory under `/var` resolves to `/private/var`, and a path built from `root`
        // would then never sit below the working directory.
        let workdir = repo
            .as_ref()
            .and_then(|repo| repo.workdir().map(|_| root.to_path_buf()));
        // Rooted at the working directory, so paths below it are matched, not just `.git/info`.
        let exclude = repo
            .as_ref()
            .zip(workdir.as_ref())
            .and_then(|(repo, workdir)| {
                let mut builder = ignore::gitignore::GitignoreBuilder::new(workdir);
                builder.add(repo.path().join("info").join("exclude"));
                builder.build().ok()
            });
        Self {
            workdir,
            exclude,
            files: Default::default(),
        }
    }

    /// `source` is the path the file would have inside the source repository.
    pub(super) fn excludes(&self, source: &Path, is_directory: bool) -> bool {
        let Some(workdir) = &self.workdir else {
            return false;
        };
        let Ok(relative) = source.strip_prefix(workdir) else {
            return false;
        };
        let mut files = self.files.borrow_mut();
        // The deepest rule file that matches decides, as in Git.
        for ancestor in relative.parent().into_iter().flat_map(Path::ancestors) {
            let directory = workdir.join(ancestor);
            let matcher = files.entry(directory.clone()).or_insert_with(|| {
                ignore::gitignore::Gitignore::new(directory.join(".gitignore")).0
            });
            match matcher.matched_path_or_any_parents(source, is_directory) {
                ignore::Match::Ignore(_) => return true,
                ignore::Match::Whitelist(_) => return false,
                ignore::Match::None => {}
            }
        }
        self.exclude.as_ref().is_some_and(|exclude| {
            exclude
                .matched_path_or_any_parents(source, is_directory)
                .is_ignore()
        })
    }
}

/// Selections that checkout staging did not consume.
#[derive(Debug, Default)]
pub struct Ingestion {
    /// Ordinary selections: move into the overlay and link back.
    pub linked: Vec<PathBuf>,
    /// Selections inside a checkout that was never applied: copy into the
    /// overlay source and leave the original, which `over apply` adopts later.
    pub copied: Vec<PathBuf>,
}

/// A path inside an unapplied checkout's scope, whether or not it was acquired yet.
fn within_unapplied(entry: &DesiredEntry, path: &Path) -> bool {
    path.strip_prefix(&entry.target).is_ok_and(|relative| {
        let scope = entry.intent.checkout_scope();
        scope.owns_source_kind(relative, path.is_dir())
            && !scope
                .target_excludes
                .iter()
                .any(|root| relative.starts_with(root))
    })
}

/// Preflight all checkout/index changes before performing ingestion actions.
/// Returns the selections still requiring ordinary ingestion.
pub async fn add(ctx: &Ctx, overlay: &Overlay, selections: &[PathBuf]) -> Result<Ingestion> {
    let ctx = ctx.clone();
    let overlay = overlay.clone();
    let selections = selections.to_vec();
    tokio::task::spawn_blocking(move || add_blocking(&ctx, &overlay, &selections)).await?
}

pub(crate) fn add_blocking(
    ctx: &Ctx,
    overlay: &Overlay,
    selections: &[PathBuf],
) -> Result<Ingestion> {
    let has_checkouts = DesiredTree::build_own(ctx, overlay)?
        .entries()
        .iter()
        .any(|entry| entry.intent.is_virtual_checkout());
    let _ownership = if ctx.dry_run || !has_checkouts {
        None
    } else {
        Some(state::mutation_guard()?)
    };
    add_blocking_with(ctx, overlay, selections, false)
}

pub(crate) fn preflight_crypt(
    ctx: &Ctx,
    overlay: &Overlay,
    selections: &[PathBuf],
) -> Result<Vec<PathBuf>> {
    let ingestion = add_blocking_with(ctx, overlay, selections, true)?;
    // Crypt ingestion moves and links; that would put links inside a future checkout.
    ensure!(
        ingestion.copied.is_empty(),
        "no checkout at '{}'; run over apply first",
        ingestion.copied[0].display()
    );
    Ok(ingestion.linked)
}

fn add_blocking_with(
    ctx: &Ctx,
    overlay: &Overlay,
    selections: &[PathBuf],
    preserve_staged: bool,
) -> Result<Ingestion> {
    crate::secrets::validate_ingestion(ctx, overlay, selections)?;
    crate::desired::content::validate_ingestion(ctx, overlay, selections)?;
    let tree = DesiredTree::build_own(ctx, overlay)?;
    let recorded = state::state_file()?.inspect_blocking()?;
    let mut entries = Vec::new();
    // Checkouts that were never applied have no state to stage against.
    let mut unapplied = Vec::new();
    for entry in tree
        .entries()
        .iter()
        .filter(|entry| entry.intent.is_virtual_checkout())
    {
        if state::record_in_snapshot(&recorded, entry)?.is_some() {
            entries.push(entry.clone());
        } else {
            unapplied.push(entry.clone());
        }
    }
    let routing = overlay.resolve_mappings(ctx)?;
    let policy = crate::overlays::ignore::SourcePolicy::new(&ctx.repository.root, overlay)?;
    let mut nested = BTreeSet::new();
    let git_ignore = GitIgnore::open(&ctx.repository.root);
    let selections = selections
        .iter()
        .map(|path| {
            routing
                .logical_path_for(path)
                .map(|logical| routing.target_for(&logical))
        })
        .collect::<Result<Vec<_>>>()?;
    acquire_paths(ctx, overlay, &selections, &mut entries, &mut nested)?;
    let mut remaining = BTreeSet::new();
    for path in &selections {
        let logical = routing.logical_path_for(path)?;
        ensure!(
            policy.includes(&overlay.root.join(&logical), path.is_dir()),
            "'{}' is ignored or is control metadata",
            path.display()
        );
        if path.is_dir() && overlay.is_link_dir(&logical) {
            policy.validate_directory_link(path, &overlay.root.join(&logical))?;
        }
        if !path.is_dir() && entries.iter().any(|entry| projection_boundary(entry, path)) {
            // Shared-container operands are consumed here even when they have no owned leaves.
            ensure!(
                path.is_dir() || entries.iter().any(|entry| owns(entry, path)),
                "'{}' is not owned by this overlay's checkout; select its owner explicitly",
                path.display()
            );
            continue;
        }
        if !entries.iter().any(|entry| {
            owns(entry, path) || entry.target.starts_with(path) || projection_boundary(entry, path)
        }) {
            ensure!(
                path.symlink_metadata().is_ok(),
                "{} does not exist",
                path.display()
            );
            remaining.insert(path.clone());
        } else if path.is_dir() {
            for item in walkdir::WalkDir::new(path)
                .min_depth(1)
                .into_iter()
                .filter_entry(|item| {
                    if is_nested_repository(item) {
                        nested.insert(item.path().to_path_buf());
                        return false;
                    }
                    !item.path().starts_with(&overlay.root)
                        && routing.logical_path_for(item.path()).is_ok_and(|logical| {
                            let source = overlay.root.join(logical);
                            let is_directory = item.file_type().is_dir();
                            policy.includes(&source, is_directory)
                                && !git_ignore.excludes(&source, is_directory)
                        })
                })
            {
                let item = item?;
                if item.file_type().is_file()
                    && !entries.iter().any(|entry| {
                        owns(entry, item.path()) || projection_boundary(entry, item.path())
                    })
                    && routing
                        .logical_path_for(item.path())
                        .is_ok_and(|logical| policy.includes(&overlay.root.join(logical), false))
                {
                    remaining.insert(item.into_path());
                }
            }
        }
    }
    nested.extend(stage_entries(
        &entries,
        &selections,
        true,
        overlay,
        preserve_staged,
    )?);
    if !ctx.dry_run {
        // Reserve after preflight but before index publication; reset cannot transfer ownership.
        for entry in &entries {
            state::reserve(entry)?;
        }
        nested.extend(stage_entries(
            &entries,
            &selections,
            false,
            overlay,
            preserve_staged,
        )?);
        // Staging a file is how the user says its merge is done, as `git add` does.
        for entry in &entries {
            state::clear_unresolved(entry, &selections)?;
        }
    }
    let (copied, linked) = remaining
        .into_iter()
        .partition(|path| unapplied.iter().any(|entry| within_unapplied(entry, path)));
    Ok(Ingestion { linked, copied })
}

/// Admission is shared by full and patch staging; selection alone is not ownership.
pub(crate) fn reserve_inputs(ctx: &Ctx, overlay: &Overlay, selections: &[PathBuf]) -> Result<()> {
    let tree = DesiredTree::build_own(ctx, overlay)?;
    let mut entries: Vec<_> = tree
        .entries()
        .iter()
        .filter(|entry| entry.intent.is_virtual_checkout())
        .cloned()
        .collect();
    acquire_paths(ctx, overlay, selections, &mut entries, &mut BTreeSet::new())?;
    for entry in &entries {
        state::reserve(entry)?;
    }
    Ok(())
}

/// Traversal permission and concrete leaf ownership differ in shared directories.
pub(crate) fn acquire_paths(
    ctx: &Ctx,
    overlay: &Overlay,
    selections: &[PathBuf],
    entries: &mut [DesiredEntry],
    nested: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    let routing = overlay.resolve_mappings(ctx)?;
    let policy = crate::overlays::ignore::SourcePolicy::new(&ctx.repository.root, overlay)?;
    let git_ignore = GitIgnore::open(&ctx.repository.root);
    let declared = declared_repository_targets(overlay, &routing);
    for selection in selections {
        let recursive = selection.is_dir();
        let candidates = if recursive {
            let mut paths = Vec::new();
            for item in walkdir::WalkDir::new(selection)
                .min_depth(1)
                .into_iter()
                .filter_entry(|item| {
                    if is_nested_repository(item) {
                        nested.insert(item.path().to_path_buf());
                        return false;
                    }
                    !item.file_type().is_symlink()
                        && !item.path().starts_with(&overlay.root)
                        && routing.logical_path_for(item.path()).is_ok_and(|logical| {
                            let source = overlay.root.join(logical);
                            let is_directory = item.file_type().is_dir();
                            policy.includes(&source, is_directory)
                                && !git_ignore.excludes(&source, is_directory)
                        })
                })
            {
                let item = item?;
                if item.file_type().is_file() {
                    paths.push(item.into_path());
                }
            }
            paths
        } else {
            vec![selection.clone()]
        };
        for path in candidates {
            if entries.iter().any(|entry| owns(entry, &path)) {
                continue;
            }
            let Some(entry) = entries
                .iter_mut()
                .filter(|entry| {
                    path.starts_with(&entry.target)
                        && entry.intent.checkout_scope().projection.is_some()
                })
                .max_by_key(|entry| entry.target.components().count())
            else {
                continue;
            };
            let relative = path.strip_prefix(&entry.target)?.to_path_buf();
            let mut scope = entry.intent.checkout_scope();
            if !scope.owns_source(&relative)
                || scope
                    .target_excludes
                    .iter()
                    .any(|root| relative.starts_with(root))
            {
                continue;
            }
            let mut claim = entry.clone();
            let mut claim_scope = scope.clone();
            claim_scope.projection = Some(Box::new(BTreeSet::from([relative.clone()])));
            claim.intent =
                crate::desired::MaterializationIntent::ScopedVirtualCheckout(claim_scope);
            if let Err(error) =
                state::validate_claims(&state::state_file()?.inspect_blocking()?, &claim)
            {
                if recursive {
                    continue;
                }
                return Err(error);
            }
            // Naming a file shows the intent to add it, however the overlay was found. A
            // directory sweeps up whatever lies below it, so that needs a named or picked one.
            if recursive && !ctx.acquire_checkout_paths {
                continue;
            }
            let mut inside_repository = false;
            for ancestor in path
                .ancestors()
                .skip(1)
                .take_while(|parent| *parent != entry.target)
            {
                if !declared.contains(ancestor)
                    && (ancestor.join(".git").try_exists()? || ancestor.join(".git").is_symlink())
                {
                    // A directory selection skips another repository's files; naming
                    // one of them explicitly is a mistake worth reporting.
                    ensure!(
                        recursive,
                        "cannot acquire '{}' inside Git repository '{}', which the overlay does not declare; mount it with `over git mount`, or run `over add` in a terminal to be asked",
                        path.display(),
                        ancestor.display()
                    );
                    nested.insert(ancestor.to_path_buf());
                    inside_repository = true;
                    break;
                }
            }
            if inside_repository {
                continue;
            }
            scope
                .projection
                .as_mut()
                .expect("projection checked above")
                .insert(relative);
            entry.intent = crate::desired::MaterializationIntent::ScopedVirtualCheckout(scope);
        }
    }
    Ok(())
}

fn stage_entries(
    entries: &[DesiredEntry],
    selections: &[PathBuf],
    dry_run: bool,
    overlay: &Overlay,
    preserve_staged: bool,
) -> Result<BTreeSet<PathBuf>> {
    stage_entries_with(
        entries,
        selections,
        dry_run,
        overlay,
        preserve_staged,
        &state::record_for_entry,
        &snapshot::canonical_source_entry,
    )
}

/// Returns the nested repositories left out of staging, so callers can tell the user.
fn stage_entries_with(
    entries: &[DesiredEntry],
    selections: &[PathBuf],
    dry_run: bool,
    overlay: &Overlay,
    preserve_staged: bool,
    record_for: &impl Fn(&DesiredEntry) -> Result<Option<state::VirtualCheckoutRecord>>,
    source_entry: &impl Fn(&git2::Repository, &Path) -> Result<Option<(git2::Oid, i32)>>,
) -> Result<BTreeSet<PathBuf>> {
    // One in-memory index per repository prevents sibling units from overwriting
    // each other's changes; write only after every selected unit passes preflight.
    let mut repositories: BTreeMap<PathBuf, (git2::Repository, git2::Index)> = BTreeMap::new();
    let mut originals = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut nested_repositories = BTreeSet::new();
    for entry in entries {
        if !selections
            .iter()
            .any(|path| owns(entry, path) || entry.target.starts_with(path))
        {
            continue;
        }
        let record = record_for(entry)?.with_context(|| {
            format!(
                "no checkout at '{}'; run over apply first",
                entry.target.display()
            )
        })?;
        ensure!(
            !record.initializing,
            "checkout initialization was interrupted; rerun over apply before staging"
        );
        let Provenance::Overlay { source, .. } = &entry.provenance else {
            unreachable!(
                "only entries tracked in the overlay tree (Provenance::Overlay) reach this point"
            )
        };
        let (repo, managed) = git::discover_source(source)?;
        let key = repo.path().to_path_buf();
        if !repositories.contains_key(&key) {
            if !dry_run {
                staging::begin(&repo)?;
            }
            originals.insert(
                key.clone(),
                crate::actions::git::index::read_index(&staging::path(&repo))?,
            );
            sources.insert(
                key.clone(),
                crate::actions::git::index::read_index(&repo.path().join("index"))?,
            );
            let index = repo.index()?;
            ensure!(
                !index.has_conflicts(),
                "source index has unresolved conflicts"
            );
            repositories.insert(key.clone(), (repo, index));
        }
        let (repo, index) = repositories
            .get_mut(&key)
            .expect("repository inserted above");
        let scope = entry.intent.checkout_scope();
        let head = git::base_tree(repo, None)?;
        let tracked = checkout_entries(entry, &record, repo, &managed)?;
        // Run filters in a private ODB even for previews; canonicalization must
        // not publish target blobs to the source just to validate a dry run.
        let scratch = Scratch::new(repo)?;
        let mut candidates: BTreeSet<_> = tracked.keys().cloned().collect();
        // Untracked files are discovered only below the paths the user named, so a
        // large unrelated tree (or a nested repository) is never read.
        let git_ignore =
            GitIgnore::open(repo.workdir().context("source has no working directory")?);
        let workdir = repo.workdir().context("source has no working directory")?;
        let ignored = |relative: &Path, is_directory: bool| -> Result<bool> {
            Ok(git_ignore.excludes(&workdir.join(managed.join(relative)), is_directory))
        };
        for selection in selections {
            let start = if let Ok(relative) = selection.strip_prefix(&entry.target) {
                relative
            } else if entry.target.starts_with(selection) {
                Path::new("")
            } else {
                continue;
            };
            let found = git::untracked_files_below(&entry.target, &scope, start, &ignored)?;
            candidates.extend(found.files);
            nested_repositories.extend(
                found
                    .nested_repositories
                    .into_iter()
                    .map(|relative| entry.target.join(relative)),
            );
        }
        for indexed in index.iter() {
            let path = PathBuf::from(std::str::from_utf8(&indexed.path)?);
            if let Ok(relative) = path.strip_prefix(&managed)
                && scope.owns_source(relative)
                && scope.owns_target(relative)
                && git::is_supported_mode(indexed.mode)
            {
                candidates.insert(relative.to_path_buf());
            }
        }
        for selection in selections.iter().filter(|selection| owns(entry, selection)) {
            ensure!(
                selection.exists()
                    || candidates
                        .iter()
                        .any(|relative| entry.target.join(relative).starts_with(selection)),
                "{} does not match any tracked checkout path",
                selection.display()
            );
        }
        for relative in candidates {
            let target = entry.target.join(&relative);
            if !selections
                .iter()
                .any(|selection| target.starts_with(selection))
            {
                continue;
            }
            // Metadata and excluded files must never leak into the source index.
            if !scope.owns_source(&relative)
                || !scope.owns_target(&relative)
                || git::is_overlay_metadata(&relative)
            {
                continue;
            }
            let logical = source.strip_prefix(&overlay.root)?.join(&relative);
            if overlay.is_excluded(&logical) {
                continue;
            }
            let source_path = managed.join(&relative);
            git::ensure_supported_path(&head, index, &source_path)?;
            let worktree = repo
                .workdir()
                .context("source has no working directory")?
                .join(&source_path);
            let head_entry = tracked.get(&relative).copied();
            let worktree_entry = source_entry(repo, &source_path)?;
            let indexed_entry = index
                .get_path(&source_path, 0)
                .map(|item| (item.id, item.mode as i32));
            ensure!(
                !preserve_staged || git::entries_match(indexed_entry, head_entry),
                "source file '{}' has staged edits; resolve them before staging the checkout",
                worktree.display()
            );
            ensure!(
                git::entries_match(worktree_entry, head_entry)
                    || git::entries_match(worktree_entry, indexed_entry),
                "source file '{}' has unstaged edits",
                worktree.display()
            );
            ensure!(
                !target.is_dir(),
                "cannot stage non-regular checkout file '{}'",
                target.display()
            );
            // Leaf metadata alone follows ancestor links and can import external
            // secrets. Share patch staging's root-and-ancestor checked read.
            match snapshot::target_content(&entry.target, &relative, &entry.access)? {
                Some((bytes, mode)) => {
                    let (oid, mode) = snapshot::canonical_entry(
                        repo,
                        &scratch,
                        &source_path,
                        &bytes,
                        mode,
                        &[indexed_entry, head_entry],
                    )?;
                    let blob = scratch.repo.find_blob(oid)?;
                    let index_entry = git2::IndexEntry {
                        ctime: git2::IndexTime::new(0, 0),
                        mtime: git2::IndexTime::new(0, 0),
                        dev: 0,
                        ino: 0,
                        uid: 0,
                        gid: 0,
                        mode: mode as u32,
                        file_size: blob.size().try_into().context("file too large to stage")?,
                        id: oid,
                        flags: 0,
                        flags_extended: 0,
                        path: git::encode_index_path(&source_path)?,
                    };
                    if !dry_run {
                        // The snapshot is already clean-filtered. Filtering it
                        // again can corrupt non-idempotent filters' output.
                        repo.blob(blob.content())?;
                        index.add(&index_entry)?;
                    }
                }
                None => {
                    if indexed_entry.is_some() && !dry_run {
                        index.remove_path(&source_path)?;
                    }
                }
            }
        }
    }
    for (key, (repo, _)) in &repositories {
        // Preview filters can invoke arbitrary Git commands; don't accept their
        // concurrent changes as the next publication's starting snapshot.
        ensure!(
            crate::actions::git::index::read_index(&staging::path(repo))? == originals[key]
                && crate::actions::git::index::read_index(&repo.path().join("index"))?
                    == sources[key],
            "source index changed during staging; retry"
        );
    }
    if !dry_run {
        let mut prepared = Vec::new();
        for (key, (repo, index)) in &repositories {
            prepared.push(prepare_index(repo, index, &originals[key])?);
        }
        for (path, mut lock, bytes) in prepared {
            lock.publish(&path, &bytes)?;
        }
        for (repo, _) in repositories.values() {
            staging::record(repo)?;
        }
    }
    Ok(nested_repositories)
}

/// An index serialized while its lock is held, ready to be published.
pub(crate) type PreparedIndex = (PathBuf, crate::actions::git::index::IndexLock, Vec<u8>);

/// Lock a staging index and serialize `index` for publication, after checking that no other
/// process changed it since `original` was read. Locking every index before publishing any
/// keeps a multi-repository staging from half-applying when one of them changed.
pub(crate) fn prepare_index(
    repo: &git2::Repository,
    index: &git2::Index,
    original: &Option<Vec<u8>>,
) -> Result<PreparedIndex> {
    staging::ensure_current(repo)?;
    let path = staging::path(repo);
    let lock = crate::actions::git::index::IndexLock::acquire(&path)?;
    ensure!(
        &crate::actions::git::index::read_index(&path)? == original,
        "source index changed during staging; retry"
    );
    // Serialize privately while every source index remains locked.
    let temporary = tempfile::tempdir_in(repo.path())?;
    let temporary_path = temporary.path().join("index");
    let mut output = git2::Index::open(&temporary_path)?;
    for entry in index.iter() {
        output.add(&entry)?;
    }
    output.write()?;
    Ok((path, lock, fs::read(temporary_path)?))
}

fn checkout_entries(
    entry: &DesiredEntry,
    record: &state::VirtualCheckoutRecord,
    repo: &git2::Repository,
    managed: &Path,
) -> Result<BTreeMap<PathBuf, (git2::Oid, i32)>> {
    state::verify(entry, record)?;
    let scope = entry.intent.checkout_scope();
    // Compare filtered entries without creating synthetic source objects during
    // preflight, including cancelled sessions and dry runs.
    let head = git::scoped_entries(repo, &git::base_tree(repo, None)?, managed, &scope)?;
    let base = git::scoped_entries(
        repo,
        &git::base_tree(repo, Some(&record.base_oid))?,
        managed,
        &scope,
    )?;
    ensure!(
        head == base,
        "checkout '{}' is behind its source; sync before staging",
        entry.target.display()
    );
    Ok(head)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    use crate::exec::Context;
    use crate::overlays::Repository;

    /// Unapplied checkouts must be tested against an empty state directory.
    ///
    /// # Safety
    /// `cargo nextest` runs each test in its own process, so changing the
    /// environment cannot race another thread.
    fn isolate_xdg_state() -> TempDir {
        let tmp = TempDir::new().unwrap();
        unsafe {
            std::env::set_var("XDG_STATE_HOME", tmp.path());
        }
        tmp
    }

    /// A checkout overlay that was never applied, plus a file in its target.
    fn unapplied() -> (TempDir, Repository, std::path::PathBuf) {
        let tmp = TempDir::new().unwrap();
        let overlay = tmp.path().join("dotfiles");
        fs::create_dir_all(&overlay).unwrap();
        fs::write(
            overlay.join("over.toml"),
            "target = \"~\"\nmode = \"checkout\"",
        )
        .unwrap();
        fs::write(overlay.join("existing.txt"), "tracked\n").unwrap();
        let git = git2::Repository::init(&overlay).unwrap();
        let signature = git2::Signature::now("Test", "test@test.com").unwrap();
        let mut index = git.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = git.find_tree(index.write_tree().unwrap()).unwrap();
        git.commit(Some("HEAD"), &signature, &signature, "initial", &tree, &[])
            .unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        root.child("new.txt").write_str("added\n").unwrap();
        let root = root.path().to_path_buf();
        let repository = Repository::new(tmp.path().to_path_buf());
        (tmp, repository, root)
    }

    fn context(repository: Repository, root: &std::path::Path, dry_run: bool) -> crate::exec::Ctx {
        Context::builder()
            .root(root.to_path_buf())
            .repository(repository)
            .dry_run(dry_run)
            .no_prompt(true)
            .build()
    }

    #[tokio::test]
    async fn adding_to_an_unapplied_checkout_copies_the_file_and_leaves_the_original() {
        let _xdg = isolate_xdg_state();
        let (tmp, repository, root) = unapplied();
        let overlay = repository.get("dotfiles").unwrap();
        let ctx = context(repository, &root, false);
        overlay
            .add_files(&ctx, &[root.join("new.txt")])
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(tmp.path().join("dotfiles/new.txt")).unwrap(),
            "added\n"
        );
        // A link inside the future checkout would be adopted as content by `over apply`.
        let original = root.join("new.txt");
        assert!(!original.is_symlink());
        assert_eq!(fs::read_to_string(original).unwrap(), "added\n");
    }

    #[tokio::test]
    async fn a_file_copied_into_an_unapplied_checkout_is_staged_but_not_committed() {
        let _xdg = isolate_xdg_state();
        let (tmp, repository, root) = unapplied();
        let overlay = repository.get("dotfiles").unwrap();
        let ctx = context(repository, &root, false);
        overlay
            .add_files(&ctx, &[root.join("new.txt")])
            .await
            .unwrap();
        let git = git2::Repository::open(tmp.path().join("dotfiles")).unwrap();
        let status = git.status_file(std::path::Path::new("new.txt")).unwrap();
        assert!(status.contains(git2::Status::INDEX_NEW));
        let head = git.head().unwrap().peel_to_tree().unwrap();
        assert!(head.get_path(std::path::Path::new("new.txt")).is_err());
    }

    #[tokio::test]
    async fn a_dry_run_add_to_an_unapplied_checkout_changes_nothing() {
        let _xdg = isolate_xdg_state();
        let (tmp, repository, root) = unapplied();
        let overlay = repository.get("dotfiles").unwrap();
        let ctx = context(repository, &root, true);
        overlay
            .add_files(&ctx, &[root.join("new.txt")])
            .await
            .unwrap();
        assert!(!tmp.path().join("dotfiles/new.txt").exists());
    }

    #[tokio::test]
    async fn adding_different_content_over_an_overlay_file_requires_force() {
        let _xdg = isolate_xdg_state();
        let (tmp, repository, root) = unapplied();
        fs::write(tmp.path().join("dotfiles/new.txt"), "other\n").unwrap();
        let overlay = repository.get("dotfiles").unwrap();
        let ctx = context(repository, &root, false);
        let error = overlay
            .add_files(&ctx, &[root.join("new.txt")])
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("--force"));
        assert_eq!(
            fs::read_to_string(tmp.path().join("dotfiles/new.txt")).unwrap(),
            "other\n"
        );
    }

    #[test]
    fn crypt_ingestion_into_an_unapplied_checkout_asks_to_apply_first() {
        let _xdg = isolate_xdg_state();
        let (_tmp, repository, root) = unapplied();
        let overlay = repository.get("dotfiles").unwrap();
        let ctx = context(repository, &root, true);
        let error = super::preflight_crypt(&ctx, &overlay, &[root.join("new.txt")]).unwrap_err();
        assert!(error.to_string().contains("run over apply first"));
    }
}

#[cfg(test)]
mod git_ignore_tests {
    use std::fs;

    use super::*;

    fn repository() -> (tempfile::TempDir, GitIgnore) {
        let temp = tempfile::tempdir().unwrap();
        git2::Repository::init(temp.path()).unwrap();
        fs::write(temp.path().join(".gitignore"), "*.log\n/build/\n").unwrap();
        fs::create_dir_all(temp.path().join("sub")).unwrap();
        // A deeper rule file overrides a shallower one, as in Git.
        fs::write(temp.path().join("sub/.gitignore"), "!keep.log\n").unwrap();
        fs::write(temp.path().join(".git/info/exclude"), "personal-notes\n").unwrap();
        let ignore = GitIgnore::open(temp.path());
        (temp, ignore)
    }

    #[test]
    fn a_repository_gitignore_excludes_matching_files_and_directories() {
        let (temp, ignore) = repository();
        assert!(ignore.excludes(&temp.path().join("debug.log"), false));
        assert!(ignore.excludes(&temp.path().join("build"), true));
        assert!(ignore.excludes(&temp.path().join("build/output.bin"), false));
        assert!(!ignore.excludes(&temp.path().join("main.rs"), false));
    }

    #[test]
    fn the_deepest_rule_file_decides_whether_a_file_is_excluded() {
        let (temp, ignore) = repository();
        assert!(!ignore.excludes(&temp.path().join("sub/keep.log"), false));
        assert!(ignore.excludes(&temp.path().join("sub/other.log"), false));
    }

    #[test]
    fn the_repository_info_exclude_file_applies() {
        let (temp, ignore) = repository();
        assert!(ignore.excludes(&temp.path().join("personal-notes"), false));
    }

    #[cfg(unix)]
    #[test]
    fn a_repository_reached_through_a_symlink_still_matches_its_own_paths() {
        // macOS temporary directories live under `/var`, a symlink to `/private/var`.
        let (temp, _) = repository();
        let alias = tempfile::tempdir().unwrap();
        let link = alias.path().join("alias");
        std::os::unix::fs::symlink(temp.path(), &link).unwrap();
        let ignore = GitIgnore::open(&link);
        assert!(ignore.excludes(&link.join("debug.log"), false));
        assert!(ignore.excludes(&link.join("personal-notes"), false));
        assert!(!ignore.excludes(&link.join("main.rs"), false));
    }

    #[test]
    fn a_path_outside_the_repository_is_never_excluded() {
        let (_temp, ignore) = repository();
        assert!(!ignore.excludes(Path::new("/somewhere/else/debug.log"), false));
    }
}
