//! Git plumbing for virtual checkout materialization (#141).
//!
//! Deliberately separate from source-repository remote synchronization:
//! a virtual checkout's "source" is the
//! overlay's own repository, already on disk — reconciling it with the
//! materialized target never involves network I/O, only local git objects.
//! See ADR-022 for the full design.
//!
//! No `.git` is ever created at the target: files are checked out directly
//! from the source repository's own tree objects via
//! [`git2::build::CheckoutBuilder::target_dir`], and — since there's no
//! real git index at the target to diff against — content comparison is
//! done by hashing on-disk files as git blobs and comparing `Oid`s against
//! the source tree's recorded ones.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow};
use git2::{
    IndexEntryExtendedFlag, ObjectType, Oid, Repository, Tree, TreeWalkMode, TreeWalkResult,
};

use crate::desired::CheckoutScope;

/// Discover the git repository backing `source` (an overlay's root, or one
/// of its subdirectories when a subtree-level `checkout` rule applies),
/// and `source`'s path relative to that repository's working directory —
/// the "managed path" a virtual checkout is rooted at.
///
/// Uses [`Repository::discover`] (walks up from `source`) rather than
/// assuming `Repository::root` (the `over` overlay collection root) is
/// itself a git repository, or that it's the same directory as the git
/// worktree root — an overlay may live in a subdirectory of a larger
/// repository.
pub(crate) fn discover_source(source: &Path) -> Result<(Repository, PathBuf)> {
    let anchor = source
        .ancestors()
        .find(|path| path.exists())
        .unwrap_or(source);
    let repo = Repository::discover(anchor).with_context(|| {
        format!(
            "'{}' is not inside a git repository — virtual checkout materialization requires \
             the overlay to live inside one",
            source.display()
        )
    })?;
    let workdir = repo.workdir().ok_or_else(|| {
        anyhow!(
            "source repository at '{}' has no working directory (bare repositories can't back \
             a virtual checkout)",
            repo.path().display()
        )
    })?;

    // Overlays of one repository share these ancestors, so a read-only run resolves each once.
    let canonicalize = |path: &Path| -> std::io::Result<PathBuf> {
        crate::memo::cached("canonical", path, || {
            path.canonicalize().map_err(anyhow::Error::from)
        })
        .map(|resolved| (*resolved).clone())
        .map_err(|error| match error.downcast::<std::io::Error>() {
            Ok(error) => error,
            Err(error) => std::io::Error::other(error),
        })
    };
    let canonical_source = canonicalize(anchor)
        .map(|root| root.join(source.strip_prefix(anchor).unwrap_or(Path::new(""))))
        .with_context(|| format!("failed to canonicalize '{}'", source.display()))?;
    let canonical_workdir = canonicalize(workdir)
        .with_context(|| format!("failed to canonicalize '{}'", workdir.display()))?;
    let managed_path = canonical_source
        .strip_prefix(&canonical_workdir)
        .map(Path::to_path_buf)
        .unwrap_or_default();

    // Every checkout command reads the index, and must see what Over staged.
    super::staging::attach(&repo)?;
    Ok((repo, managed_path))
}

/// Filter both historical and current source trees through identical ownership
/// boundaries, so a sibling mapping cannot appear as drift in this checkout.
pub(crate) fn scoped_subtree<'repo>(
    repo: &'repo Repository,
    tree: &Tree<'repo>,
    managed_path: &Path,
    scope: &CheckoutScope,
) -> Result<Tree<'repo>> {
    build_content_tree(repo, &scoped_entries(repo, tree, managed_path, scope)?)
}

/// Raw index paths with their modes.
pub(crate) type IndexEntries = Vec<(Vec<u8>, u32)>;

/// Staged entries of a source repository, as raw index paths and modes.
///
/// Reading the index parses and checks the whole file, and every overlay of a
/// repository asks for it again. A read-only run keeps one copy per repository, so
/// callers that only need paths and modes should use this instead of `repo.index()`.
/// Outside such a run it reads the index each time, as before.
pub(crate) fn index_entries(repo: &Repository) -> Result<std::sync::Arc<IndexEntries>> {
    crate::memo::cached("index-entries", repo.path(), || {
        Ok(repo
            .index()?
            .iter()
            .map(|entry| (entry.path, entry.mode))
            .collect())
    })
}

/// Inspect ownership without persisting synthetic tree objects in the source repo.
pub(crate) fn scoped_entries(
    repo: &Repository,
    tree: &Tree<'_>,
    managed_path: &Path,
    scope: &CheckoutScope,
) -> Result<BTreeMap<PathBuf, (Oid, i32)>> {
    let entries = index_entries(repo)?;
    scoped_entries_from(
        repo,
        tree,
        managed_path,
        scope,
        entries.iter().map(|(path, _)| path.as_slice()),
    )
}

/// Reporting reuses a worktree's index snapshot across all checkout units.
pub(crate) fn scoped_entries_with_index(
    repo: &Repository,
    tree: &Tree<'_>,
    managed_path: &Path,
    scope: &CheckoutScope,
    index: &git2::Index,
) -> Result<BTreeMap<PathBuf, (Oid, i32)>> {
    scoped_entries_from(
        repo,
        tree,
        managed_path,
        scope,
        index
            .iter()
            .map(|entry| entry.path)
            .collect::<Vec<_>>()
            .iter()
            .map(Vec::as_slice),
    )
}

fn scoped_entries_from<'a>(
    repo: &Repository,
    tree: &Tree<'_>,
    managed_path: &Path,
    scope: &CheckoutScope,
    indexed_paths: impl Iterator<Item = &'a [u8]>,
) -> Result<BTreeMap<PathBuf, (Oid, i32)>> {
    for indexed in indexed_paths {
        if let Some(relative) = relative_index_path(indexed, managed_path)?
            && scope.owns_source(&relative)
        {
            anyhow::ensure!(
                !crate::secrets::is_encrypted(&relative),
                "Age-encrypted files require ordinary file-level materialization; virtual checkouts are unsupported"
            );
        }
    }
    if !managed_path.as_os_str().is_empty() && tree.get_path(managed_path).is_err() {
        return Ok(BTreeMap::new());
    }
    let subtree = managed_subtree(repo, tree, managed_path)?;
    let mut entries = tracked_entries(&subtree)?;
    entries.retain(|path, _| scope.owns_source(path));
    if let Some(inventory) = &scope.rendered {
        let root = repo
            .workdir()
            .context("checkout source has no worktree")?
            .join(managed_path);
        // Source/index workflows may still operate on ordinary siblings, never generated leaves.
        let generated: std::collections::BTreeSet<_> = inventory
            .values()
            .filter(|file| file.generated)
            .map(|file| file.source.clone())
            .collect();
        entries.retain(|path, _| !generated.contains(&root.join(path)));
    }
    for path in entries.keys() {
        anyhow::ensure!(
            !crate::secrets::is_encrypted(path),
            "Age-encrypted files require ordinary file-level materialization; virtual checkouts are unsupported"
        );
        anyhow::ensure!(
            scope.owns_target(path),
            "source path '{}' collides with an independently mapped destination",
            path.display()
        );
    }
    Ok(entries)
}

/// Encode a filesystem path for a raw Git index entry.
pub(crate) fn encode_index_path(path: &Path) -> Result<Vec<u8>> {
    let path = path.to_str().context("source path is not UTF-8")?;
    // Backslashes are filename bytes on Unix, but native separators on Windows.
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    Ok(path.as_bytes().to_vec())
}

/// Reject invalid names only after narrowing to the selected Git namespace.
pub(crate) fn relative_index_path(bytes: &[u8], managed: &Path) -> Result<Option<PathBuf>> {
    let prefix = managed
        .to_str()
        .context("checkout source path is not UTF-8")?;
    #[cfg(windows)]
    let prefix = prefix.replace('\\', "/");
    let relative = if prefix.is_empty() {
        Some(bytes)
    } else {
        bytes
            .strip_prefix(prefix.as_bytes())
            .and_then(|tail| tail.strip_prefix(b"/"))
    };
    relative
        .map(|bytes| Ok(PathBuf::from(std::str::from_utf8(bytes)?)))
        .transpose()
}

/// The base commit recorded for a virtual checkout is gone from its source
/// repository (rebase, amend, squash merge, `git gc`). A dedicated type lets
/// callers that may repair the record (`apply`, `doctor --fix`) tell this case
/// apart from every other Git failure, instead of matching on message text.
#[derive(Debug)]
pub(crate) struct MissingBaseCommit {
    pub oid: String,
    pub repository: PathBuf,
    source: git2::Error,
}

impl std::fmt::Display for MissingBaseCommit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let repository = self.repository.display();
        // The message is the only guidance a read-only command can give, so it
        // names both the recovery of the commit and the ways to pick a new base.
        write!(
            f,
            "base commit '{oid}' no longer exists in the source repository {repository}\n  \
             A rebase, an amend, a squash merge or `git gc` usually removes it.\n  \
             To recover it, search `git -C {repository} reflog --all` or \
             `git -C {repository} fsck --lost-found`.\n  \
             To choose a new base instead, run `over apply` in a terminal, \
             `over apply --rebase-base <REV>`, or `over doctor --fix`.",
            oid = self.oid,
        )
    }
}

impl std::error::Error for MissingBaseCommit {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// The tree to materialize/compare against: the commit at `base_oid` if
/// one is already recorded (an existing virtual checkout), else the
/// source repository's current `HEAD` (first-time materialization).
pub(crate) fn base_tree<'repo>(
    repo: &'repo Repository,
    base_oid: Option<&str>,
) -> Result<Tree<'repo>> {
    match base_oid {
        Some(raw) => {
            let oid = Oid::from_str(raw)
                .with_context(|| format!("invalid stored virtual checkout base oid '{raw}'"))?;
            let commit = match repo.find_commit(oid) {
                Ok(commit) => commit,
                // Only a missing object is recoverable by choosing another base;
                // any other failure (corruption, permissions) must stay visible.
                Err(source) if source.code() == git2::ErrorCode::NotFound => {
                    return Err(MissingBaseCommit {
                        oid: raw.to_owned(),
                        repository: repo.workdir().unwrap_or_else(|| repo.path()).to_path_buf(),
                        source,
                    }
                    .into());
                }
                Err(source) => {
                    return Err(anyhow::Error::new(source)
                        .context(format!("failed to read base commit '{raw}'")));
                }
            };
            commit.tree().map_err(Into::into)
        }
        None => repo
            .head()
            .context("source repository has no HEAD yet (no commits)")?
            .peel_to_tree()
            .map_err(Into::into),
    }
}

/// The subtree at `managed_path` within `tree` — `tree` itself when
/// `managed_path` is empty (a whole-overlay virtual checkout rooted at the
/// repository's own root).
pub(crate) fn managed_subtree<'repo>(
    repo: &'repo Repository,
    tree: &Tree<'repo>,
    managed_path: &Path,
) -> Result<Tree<'repo>> {
    if managed_path.as_os_str().is_empty() {
        return tree
            .as_object()
            .clone()
            .into_tree()
            .map_err(|_| anyhow!("unreachable: a Tree object always reduces to a Tree"));
    }
    let entry = tree.get_path(managed_path).with_context(|| {
        format!(
            "managed path '{}' not found in the source tree",
            managed_path.display()
        )
    })?;
    let obj = entry
        .to_object(repo)
        .with_context(|| format!("failed to resolve '{}'", managed_path.display()))?;
    obj.into_tree().map_err(|_| {
        anyhow!(
            "managed path '{}' is not a directory in the source tree",
            managed_path.display()
        )
    })
}

/// Write the already-filtered managed tree into `target` without creating
/// `.git` or updating the source index. Callers preflight target ownership;
/// unrelated paths are never removed as a side effect of initialization.
#[cfg(test)]
pub(crate) fn checkout_subtree(repo: &Repository, tree: &Tree, target: &Path) -> Result<()> {
    fs::create_dir_all(target)
        .with_context(|| format!("failed to create '{}'", target.display()))?;
    // libgit2 checkout_tree updates the source index even with target_dir.
    // Writing blobs ourselves preserves real staging and independent target holes.
    let empty = build_content_tree(repo, &BTreeMap::new())?;
    apply_tree_diff(repo, target, &empty, tree)
}

/// Raw content of the blob `oid` — used by `over diff` to build a content
/// diff between a virtual checkout's recorded base content and the
/// target's current on-disk content for a modified path.
pub(crate) fn read_blob(repo: &Repository, oid: Oid) -> Result<Vec<u8>> {
    Ok(repo
        .find_blob(oid)
        .with_context(|| format!("failed to read blob {oid}"))?
        .content()
        .to_vec())
}

/// Update `target` in place to reflect `to_tree` instead of `from_tree`,
/// writing/removing only the paths that actually differ between the two —
/// used by `over sync`'s fast-forward (never called unless the caller
/// already confirmed there's nothing local to lose for those exact
/// paths). Deliberately bypasses [`checkout_subtree`]/`git2::checkout_tree`
/// here: that API's own "does this file already look up to date"
/// comparison against an *existing* target file is unreliable for a
/// `target_dir`-redirected checkout (observed directly: a file already
/// present at `target` with different content was sometimes left
/// untouched even under `force()`/`remove_untracked()`). Reading blobs and
/// writing them with plain `std::fs` sidesteps that comparison entirely —
/// there is nothing to "look already up to date" against.
#[cfg(test)]
pub(crate) fn apply_tree_diff(
    repo: &Repository,
    target: &Path,
    from_tree: &Tree,
    to_tree: &Tree,
) -> Result<()> {
    let from_entries = tracked_entries(from_tree)?;
    let to_entries = tracked_entries(to_tree)?;
    preflight_tree_changes(
        repo,
        target,
        Path::new(""),
        &from_entries,
        &from_entries,
        &to_entries,
        &crate::target_fs::Access::default(),
    )?
    .apply(target)
}

/// The complete removal/write order is computed before any mutation. In
/// particular, a late directory obstruction cannot follow an earlier file write.
pub(crate) struct TreeChanges {
    protection: super::safety::SourceProtection,
    access: crate::target_fs::Access,
    removed: Vec<PathBuf>,
    directories: Vec<PathBuf>,
    writes: Vec<(PathBuf, zeroize::Zeroizing<Vec<u8>>, i32)>,
}

pub(crate) fn preflight_tree_changes(
    repo: &Repository,
    target: &Path,
    managed: &Path,
    owned: &BTreeMap<PathBuf, (Oid, i32)>,
    from: &BTreeMap<PathBuf, (Oid, i32)>,
    to: &BTreeMap<PathBuf, (Oid, i32)>,
    access: &crate::target_fs::Access,
) -> Result<TreeChanges> {
    let protection = super::safety::SourceProtection::new(repo)?;
    protection.validate_paths(target, from.keys().chain(to.keys()), access)?;
    let removed: Vec<_> = from
        .keys()
        .filter(|path| !to.contains_key(*path))
        .cloned()
        .collect();
    let mut directories = std::collections::BTreeSet::new();
    let mut writes = Vec::new();
    for path in from.keys().chain(to.keys()) {
        if from.get(path) == to.get(path) {
            continue;
        }
        let mut current = target.to_path_buf();
        for component in std::iter::once(None).chain(path.components().map(Some)) {
            if let Some(component) = component {
                current.push(component);
            }
            let metadata = match access
                .child(current.strip_prefix(target)?, false)
                .fs
                .metadata(&current, false)
            {
                Ok(metadata) => metadata,
                Err(error) if crate::target_fs::is_not_found(&error) => break,
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("failed to inspect '{}'", current.display()));
                }
            };
            anyhow::ensure!(
                !metadata.is_symlink(),
                "refusing changed symlink '{}'",
                current.display()
            );
            if metadata.is_file() {
                anyhow::ensure!(
                    !metadata.permissions().readonly(),
                    "file '{}' is read-only",
                    current.display()
                );
                if current != target.join(path) {
                    let ancestor = current.strip_prefix(target)?;
                    // ENOTDIR is acceptable only for an old leaf this plan owns
                    // and removes; unrelated files remain hard obstructions.
                    anyhow::ensure!(
                        removed.iter().any(|path| path == ancestor),
                        "unowned file obstruction '{}'",
                        current.display()
                    );
                    let expected = from.get(ancestor).copied();
                    let local = super::snapshot::canonical_target_entry(
                        repo,
                        target,
                        ancestor,
                        &managed.join(ancestor),
                        &[expected],
                        access,
                    )?;
                    anyhow::ensure!(
                        entries_match(local, expected),
                        "modified file obstruction '{}'",
                        current.display()
                    );
                }
                break;
            }
            anyhow::ensure!(
                metadata.is_dir(),
                "unsupported obstruction '{}'",
                current.display()
            );
            if current == target.join(path) {
                anyhow::ensure!(
                    !removed.contains(path),
                    "directory replaced old leaf '{}'",
                    current.display()
                );
            }
            if current == target.join(path) && to.contains_key(path) {
                anyhow::ensure!(
                    owned.keys().any(|owned| owned.starts_with(path)),
                    "unowned directory obstruction '{}'",
                    current.display()
                );
                directories.insert(path.clone());
                // Raw inventory deliberately includes ignored files, empty
                // foreign directories, symlinks, and independently owned holes.
                for (path, metadata) in walk_target(
                    &current,
                    &CheckoutScope {
                        access: Box::new(access.child(current.strip_prefix(target)?, true)),
                        ..Default::default()
                    },
                    true,
                )? {
                    let relative = path.strip_prefix(target)?;
                    if metadata.is_dir() {
                        anyhow::ensure!(
                            owned.keys().any(|path| path.starts_with(relative)),
                            "unowned directory obstruction '{}'",
                            path.display()
                        );
                        directories.insert(relative.to_path_buf());
                    } else {
                        anyhow::ensure!(
                            metadata.is_file() && removed.iter().any(|path| path == relative),
                            "unowned obstruction '{}'",
                            path.display()
                        );
                    }
                }
            }
        }
    }
    for path in &removed {
        let expected = from.get(path).copied();
        let local = super::snapshot::canonical_target_entry(
            repo,
            target,
            path,
            &managed.join(path),
            &[expected],
            access,
        )?;
        anyhow::ensure!(
            local.is_none() || entries_match(local, expected),
            "modified removal '{}'",
            target.join(path).display()
        );
    }
    for (path, (oid, mode)) in to {
        if from.get(path) != Some(&(*oid, *mode)) {
            // Resolve every blob before removing old leaves; corrupt/missing Git
            // objects must never leave a half-applied shape transition.
            writes.push((
                path.clone(),
                crate::crypt::policy::materialized_blob(repo, &managed.join(path), *oid)?,
                *mode,
            ));
        }
    }
    let mut directories: Vec<_> = directories.into_iter().collect();
    directories.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    Ok(TreeChanges {
        protection,
        access: access.clone(),
        removed,
        directories,
        writes,
    })
}

impl TreeChanges {
    pub(crate) fn apply(self, target: &Path) -> Result<()> {
        // Recheck the complete prepared operation before the first removal,
        // including aliases that may have changed since preflight.
        self.protection.validate_paths(
            target,
            self.removed
                .iter()
                .chain(self.directories.iter())
                .chain(self.writes.iter().map(|(path, _, _)| path)),
            &self.access,
        )?;
        for path in self.removed {
            let on_disk = target.join(&path);
            crate::materialize::disposal::validate_relative_ancestors_with(
                target,
                &on_disk,
                &self.access,
            )?;
            match self.access.child(&path, false).fs.remove_file(&on_disk) {
                Ok(()) => {}
                Err(error) if crate::target_fs::is_not_found(&error) => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("failed to remove '{}'", on_disk.display()));
                }
            }
        }
        for path in self.directories {
            // Never recursively delete: a raced-in foreign entry must stop us.
            let directory = target.join(&path);
            crate::materialize::disposal::validate_relative_ancestors_with(
                target,
                &directory,
                &self.access,
            )?;
            self.access.child(&path, true).fs.remove_dir(&directory)?;
        }
        for (path, content, mode) in self.writes {
            let on_disk = target.join(&path);
            crate::materialize::disposal::validate_relative_ancestors_with(
                target,
                &on_disk,
                &self.access,
            )?;
            anyhow::ensure!(
                !on_disk.is_symlink(),
                "refusing to write through symlink '{}'",
                on_disk.display()
            );
            let access = self.access.child(&path, false);
            if let Some(parent) = on_disk.parent() {
                access
                    .fs
                    .create_dir_all(parent)
                    .with_context(|| format!("failed to create '{}'", parent.display()))?;
            }
            let permissions = match access.fs.metadata(&on_disk, false) {
                Ok(metadata) => Some(metadata.permissions()),
                Err(error) if crate::target_fs::is_not_found(&error) => None,
                Err(error) => return Err(error),
            };
            #[cfg(unix)]
            let file_mode = {
                use std::os::unix::fs::PermissionsExt;
                permissions.as_ref().map(|permissions| {
                    crate::overlays::FileMode::from_bits(
                        executable_permissions(permissions.clone(), mode).mode(),
                    )
                })
            };
            #[cfg(not(unix))]
            let file_mode = {
                let _ = (&permissions, mode);
                None
            };
            access
                .fs
                .write(&on_disk, &content, file_mode)
                .with_context(|| format!("failed to write '{}'", on_disk.display()))?;
            #[cfg(unix)]
            if permissions.is_none() && mode & 0o111 != 0 {
                use std::os::unix::fs::PermissionsExt;
                // New access bits come from the creating process's umask, not a guessed 0644.
                let current = access.fs.metadata(&on_disk, false)?.permissions();
                let desired = executable_permissions(current.clone(), mode);
                if current.mode() != desired.mode() {
                    access.fs.set_metadata(
                        &on_disk,
                        &crate::overlays::Permissions {
                            mode: Some(crate::overlays::FileMode::from_bits(desired.mode())),
                            ..Default::default()
                        },
                    )?;
                }
            }
            let mut permissions = access.permissions.clone();
            permissions.mode = None;
            access.fs.set_metadata(&on_disk, &permissions)?;
        }
        Ok(())
    }
}

#[cfg(unix)]
pub(crate) fn executable_permissions(permissions: fs::Permissions, mode: i32) -> fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    // Git records executability, not private access bits such as 0600.
    let existing = permissions.mode();
    let bits = if mode & 0o111 != 0 {
        existing | ((existing & 0o444) >> 2)
    } else {
        existing & !0o111
    };
    fs::Permissions::from_mode(bits)
}

/// Git-blob hash of the file currently on disk at `path` — the same `Oid`
/// it would have if committed as-is, letting content be compared against a
/// tree's recorded blob oid without needing a real git index at `target`.
pub(crate) fn hash_file(path: &Path) -> Result<Oid> {
    let bytes = fs::read(path).with_context(|| format!("failed to read '{}'", path.display()))?;
    Oid::hash_object(ObjectType::Blob, &bytes).map_err(Into::into)
}

/// An absent source is a valid addition/deletion; a symlink or directory is
/// not an absent file. Following one during commit could overwrite unrelated
/// content, so reject it during preflight along with unstaged executable edits.
pub(crate) fn source_entry(repo: &Repository, relative: &Path) -> Result<Option<(Oid, i32)>> {
    let root = repo.workdir().context("source has no working directory")?;
    file_entry(root, relative, "source")
}

pub(crate) fn entries_match(left: Option<(Oid, i32)>, right: Option<(Oid, i32)>) -> bool {
    // Non-Unix targets cannot represent Git's executable bit. Comparing it
    // there would permanently block an otherwise identical checkout file.
    if cfg!(unix) {
        left == right
    } else {
        left.map(|entry| entry.0) == right.map(|entry| entry.0)
    }
}

/// Independent or converged edits are safe; overlapping complete-entry changes are not.
pub(crate) fn entries_conflict(
    base: Option<(Oid, i32)>,
    head: Option<(Oid, i32)>,
    local: Option<(Oid, i32)>,
) -> bool {
    !entries_match(base, head) && !entries_match(local, base) && !entries_match(local, head)
}

fn file_entry(root: &Path, relative: &Path, label: &str) -> Result<Option<(Oid, i32)>> {
    let mut path = root.to_path_buf();
    for component in relative.components() {
        path.push(component);
        match path.symlink_metadata() {
            Ok(metadata) => {
                anyhow::ensure!(
                    !metadata.is_symlink(),
                    "{label} path '{}' is a symlink",
                    path.display()
                );
                if path == root.join(relative) {
                    anyhow::ensure!(
                        metadata.is_file(),
                        "{label} path '{}' is not a regular file",
                        path.display()
                    );
                    return Ok(Some((
                        hash_file(&path)?,
                        i32::from(on_disk_filemode(&path)?),
                    )));
                }
                anyhow::ensure!(
                    metadata.is_dir(),
                    "{label} parent '{}' is not a directory",
                    path.display()
                );
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("failed to inspect '{}'", path.display()));
            }
        }
    }
    anyhow::bail!("{label} file path is empty")
}

/// A single file-level difference between a virtual checkout's target and
/// the tracked tree it's compared against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileChange {
    /// Path relative to the checkout's target root.
    pub path: PathBuf,
    pub kind: FileChangeKind,
    /// The on-disk file's current blob oid — `None` only for
    /// [`FileChangeKind::Deleted`] (nothing on disk to hash). Lets a
    /// caller distinguish "changed to genuinely different content" from
    /// "changed to content that happens to already match some other
    /// tree" (e.g. `status::virtual_checkout::conflicting_paths`, where a
    /// local edit that converged on exactly the source's new content
    /// isn't a real conflict) without re-hashing the file a second time.
    pub local_oid: Option<Oid>,
    /// Preserve executable identity so equal blobs do not hide incompatible mode edits.
    pub local_mode: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileChangeKind {
    /// Present on disk, not in the tracked tree.
    Added,
    /// Present in both, content differs.
    Modified,
    /// Tracked, missing on disk.
    Deleted,
}

/// Compare `target`'s current on-disk content against `tracked` (a tree's
/// blob paths/oids, see [`tracked_blobs`]): the core primitive behind
/// `over status`/`over diff`/`over commit`'s per-file reporting for a
/// virtual checkout, computed entirely from blob hashes since there's no
/// real git index at `target` to diff against.
#[cfg(test)]
pub(crate) fn diff_target_against_tree(
    target: &Path,
    tracked: &BTreeMap<PathBuf, Oid>,
) -> Result<Vec<FileChange>> {
    let mut changes = Vec::new();

    for (rel_path, expected_oid) in tracked {
        let on_disk = target.join(rel_path);
        match on_disk.symlink_metadata() {
            Ok(meta) if meta.is_file() => {
                let local_oid = hash_file(&on_disk)?;
                if local_oid != *expected_oid {
                    changes.push(FileChange {
                        path: rel_path.clone(),
                        kind: FileChangeKind::Modified,
                        local_oid: Some(local_oid),
                        local_mode: Some(i32::from(on_disk_filemode(&on_disk)?)),
                    });
                }
            }
            _ => changes.push(FileChange {
                path: rel_path.clone(),
                kind: FileChangeKind::Deleted,
                local_oid: None,
                local_mode: None,
            }),
        }
    }

    // Only tracked paths are compared: a target file Git does not track is not
    // this overlay's content until `over add` stages it, and listing the target
    // to find such files reads (and filters) unrelated working trees nested in it.
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(changes)
}

/// Shared status/commit/sync view: both content and executable changes use the
/// source repository's attributes and configuration, never the host repository's.
///
/// Only `tracked` paths are read. Target files that Git does not track are never
/// discovered here, so nested repositories below the target stay untouched.
pub(crate) fn diff_canonical_target(
    repo: &Repository,
    managed: &Path,
    target: &Path,
    tracked: &BTreeMap<PathBuf, (Oid, i32)>,
    reserved: &BTreeMap<PathBuf, (Oid, i32)>,
    scope: &CheckoutScope,
) -> Result<Vec<FileChange>> {
    // Target publication can succeed before its checkpoint is persisted. Accept
    // raw HEAD blobs too, or retrying would clean them twice and invent conflicts.
    let head = base_tree(repo, None)?;
    let head_entries = scoped_entries(repo, &head, managed, scope)?;
    // `reserved` paths (intent-to-add) are explicit admissions with no staged baseline.
    let local = tracked_target_entries(
        repo,
        managed,
        target,
        &[tracked, &head_entries, reserved],
        Some(scope),
        &scope.access,
    )?;
    // `over`'s own metadata names are never content, even when a tree lists them.
    let mut changes = entry_changes(tracked, &local);
    changes.retain(|change| !is_overlay_metadata(&change.path));
    Ok(changes)
}

/// The content a target is expected to hold before any local edit: the checkout's
/// base commit, plus only the changes the user staged in the source index.
///
/// Source commits made after the base are in the index but not yet in the target,
/// so comparing the target with the raw index would report each new source file as
/// a deleted target file. An index entry equal to HEAD is not a staged change and
/// therefore falls back to the base entry, unless the target already holds the
/// source's newer content: a local edit that converged on it is not a change.
pub(crate) fn staged_baseline(
    base: &BTreeMap<PathBuf, (Oid, i32)>,
    head: &BTreeMap<PathBuf, (Oid, i32)>,
    index: &BTreeMap<PathBuf, (Oid, i32)>,
    local: &BTreeMap<PathBuf, (Oid, i32)>,
) -> BTreeMap<PathBuf, (Oid, i32)> {
    let paths: std::collections::BTreeSet<_> =
        base.keys().chain(head.keys()).chain(index.keys()).collect();
    let mut baseline = BTreeMap::new();
    for path in paths {
        let indexed = index.get(path).copied();
        let entry = if !entries_match(indexed, head.get(path).copied())
            || (indexed.is_some() && entries_match(local.get(path).copied(), indexed))
        {
            indexed
        } else {
            base.get(path).copied()
        };
        if let Some(entry) = entry {
            baseline.insert(path.clone(), entry);
        }
    }
    baseline
}

/// Inspect only explicitly tracked paths: status must not import unrelated target
/// content or invoke the overlay's clean filters on mounted repositories.
///
/// `admitted` are leaves a projected checkout owns because `over add` admitted
/// them, even if the index no longer lists them (for example after `git reset`).
pub(crate) fn tracked_target_entries(
    repo: &Repository,
    managed: &Path,
    target: &Path,
    references: &[&BTreeMap<PathBuf, (Oid, i32)>],
    admitted: Option<&CheckoutScope>,
    access: &crate::target_fs::Access,
) -> Result<BTreeMap<PathBuf, (Oid, i32)>> {
    let mut paths: std::collections::BTreeSet<_> = references
        .iter()
        .flat_map(|entries| entries.keys().cloned())
        .collect();
    if let Some(scope) = admitted {
        paths.extend(
            scope
                .projection
                .iter()
                .flat_map(|leaves| leaves.iter())
                .filter(|path| scope.owns_target(path) && scope.owns_source(path))
                .filter(|path| !is_overlay_metadata(path))
                .cloned(),
        );
    }
    let scratch = crate::actions::git::diff::Scratch::new(repo)?;
    let mut entries = BTreeMap::new();
    for path in paths {
        if let Some((content, mode)) = super::snapshot::target_content(target, &path, access)? {
            // Any known canonical blob bypasses a potentially non-idempotent filter.
            let expected = references
                .iter()
                .map(|entries| entries.get(&path).copied())
                .collect::<Vec<_>>();
            let entry = super::snapshot::canonical_entry(
                repo,
                &scratch,
                &managed.join(&path),
                &content,
                mode,
                &expected,
            )?;
            entries.insert(path, entry);
        }
    }
    Ok(entries)
}

pub(crate) fn entry_changes(
    expected: &BTreeMap<PathBuf, (Oid, i32)>,
    local: &BTreeMap<PathBuf, (Oid, i32)>,
) -> Vec<FileChange> {
    let paths: std::collections::BTreeSet<_> = expected.keys().chain(local.keys()).collect();
    paths
        .into_iter()
        .filter_map(|path| {
            let before = expected.get(path).copied();
            let after = local.get(path).copied();
            (!entries_match(after, before)).then(|| FileChange {
                path: path.clone(),
                kind: match (before, after) {
                    (_, None) => FileChangeKind::Deleted,
                    (None, _) => FileChangeKind::Added,
                    _ => FileChangeKind::Modified,
                },
                local_oid: after.map(|entry| entry.0),
                local_mode: after.map(|entry| entry.1),
            })
        })
        .collect()
}

/// Number of commits reachable from `to` but not from `from` — used to
/// report how far behind a virtual checkout's recorded `base_oid` is from
/// the source repository's current `HEAD` (mirrors `status::git::ahead_behind`'s
/// own `repo.graph_ahead_behind`, but that API compares two branch tips;
/// here `from` is an arbitrary historical commit, not a ref, so a
/// `Revwalk` is used instead).
pub(crate) fn commits_between(repo: &Repository, from: Oid, to: Oid) -> Result<usize> {
    if from == to {
        return Ok(0);
    }
    let mut walk = repo.revwalk()?;
    walk.push(to)?;
    walk.hide(from)?;
    Ok(walk.count())
}

/// Whether `relative` (below the checkout `root`) is the root of another Git
/// working tree, repository or linked worktree. Its content belongs to that
/// repository's own history, never to the overlay. The checkout root itself is
/// never a nested repository.
fn is_nested_repository(root: &Path, relative: &Path, scope: &CheckoutScope) -> Result<bool> {
    if relative.as_os_str().is_empty() {
        return Ok(false);
    }
    match scope
        .access
        .child(relative, true)
        .fs
        .metadata(&root.join(relative).join(".git"), false)
    {
        Ok(_) => Ok(true),
        Err(error) if crate::target_fs::is_not_found(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Files `over add` may stage that the source repository does not track yet,
/// and the nested repositories it refused to enter.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Untracked {
    /// Regular files, relative to the checkout root.
    pub files: Vec<PathBuf>,
    /// Directories (relative to the checkout root) that are Git working trees of
    /// their own. They are recorded with `over git mount`, not staged as files.
    pub nested_repositories: Vec<PathBuf>,
}

/// Lists untracked files below `start` (relative to `root`; empty for the whole
/// checkout), for `over add` only. No other command lists the target: reporting
/// and synchronization read tracked paths, so unrelated content never costs time
/// or triggers Git filters.
///
/// `ignored` reports whether the source repository's ignore rules exclude a path.
/// It applies to files found by the walk, not to a file named explicitly.
pub(crate) fn untracked_files_below(
    root: &Path,
    scope: &CheckoutScope,
    start: &Path,
    ignored: &dyn Fn(&Path, bool) -> Result<bool>,
) -> Result<Untracked> {
    let mut found = Untracked::default();
    if let Some(paths) = &scope.projection {
        // A projected checkout owns finite leaves, never the shared container's content.
        for path in paths
            .iter()
            .filter(|path| path.starts_with(start) && scope.owns_target(path))
        {
            match scope
                .access
                .child(path, false)
                .fs
                .metadata(&root.join(path), false)
            {
                Ok(metadata) if metadata.is_file() => found.files.push(path.clone()),
                Ok(_) => {}
                Err(error) if crate::target_fs::is_not_found(&error) => {}
                Err(error) => return Err(error),
            }
        }
        return Ok(found);
    }
    // A path inside a nested repository is that repository's content, however
    // deep the named path is.
    let mut ancestor = PathBuf::new();
    for component in start.components() {
        ancestor.push(component);
        let is_directory = scope
            .access
            .child(&ancestor, false)
            .fs
            .metadata(&root.join(&ancestor), false)
            .map(|metadata| metadata.is_dir());
        match is_directory {
            Ok(true) if is_nested_repository(root, &ancestor, scope)? => {
                found.nested_repositories.push(ancestor);
                return Ok(found);
            }
            Ok(_) => {}
            // A missing path has nothing to list; the caller reports the selection.
            Err(error) if crate::target_fs::is_not_found(&error) => return Ok(found),
            Err(error) => return Err(error),
        }
    }
    let mut pending = vec![start.to_path_buf()];
    while let Some(relative) = pending.pop() {
        let path = root.join(&relative);
        let metadata = match scope
            .access
            .child(&relative, false)
            .fs
            .metadata(&path, false)
        {
            Ok(metadata) => metadata,
            Err(error) if crate::target_fs::is_not_found(&error) => continue,
            Err(error) => return Err(error),
        };
        if metadata.is_file() {
            // An explicit selection is the user's own decision, so ignore rules do not veto it.
            if relative == start && scope.owns_target(&relative) {
                found.files.push(relative);
            }
            continue;
        }
        if !metadata.is_dir() {
            continue;
        }
        for child in scope.access.child(&relative, true).fs.read_dir(&path)? {
            let child = child.strip_prefix(root)?.to_owned();
            let child_metadata = match scope
                .access
                .child(&child, false)
                .fs
                .metadata(&root.join(&child), false)
            {
                Ok(metadata) => metadata,
                // Removed while listing: it can no longer be staged.
                Err(error) if crate::target_fs::is_not_found(&error) => continue,
                Err(error) => return Err(error),
            };
            if !scope.owns_target_kind(&child, child_metadata.is_dir())
                || ignored(&child, child_metadata.is_dir())?
            {
                continue;
            }
            if child_metadata.is_dir() {
                if is_nested_repository(root, &child, scope)? {
                    found.nested_repositories.push(child);
                } else {
                    pending.push(child);
                }
            } else if child_metadata.is_file() {
                found.files.push(child);
            }
        }
    }
    found.files.sort();
    found.nested_repositories.sort();
    Ok(found)
}

/// Whether disposal would touch content beyond tracked files. A nested
/// repository counts as content: it is never listed file by file, and removing
/// its directory would destroy a working tree the overlay does not own.
pub(crate) fn has_owned_content(root: &Path, scope: &CheckoutScope) -> Result<bool> {
    for (path, metadata) in walk_target(root, scope, false)? {
        if !metadata.is_dir() || is_nested_repository(root, path.strip_prefix(root)?, scope)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whole-directory disposal needs a raw inventory: a filtered clean status
/// intentionally says nothing about ignored or independently owned content.
pub(crate) fn has_unowned_content(root: &Path, scope: &CheckoutScope) -> Result<bool> {
    for (path, metadata) in walk_target(root, scope, true)? {
        let relative = path.strip_prefix(root)?;
        if !scope.owns_target_kind(relative, metadata.is_dir())
            || (metadata.is_dir() && is_nested_repository(root, relative, scope)?)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Raw inventory for disposal checks. It lists a nested repository's directory
/// but never its content: nothing inside it is the overlay's, and reading it
/// would make every removal check cost as much as the repository is large.
fn walk_target(
    root: &Path,
    scope: &CheckoutScope,
    include_unowned: bool,
) -> Result<Vec<(PathBuf, fs::Metadata)>> {
    let mut result = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        let path = if relative.as_os_str().is_empty() {
            root.to_owned()
        } else {
            root.join(&relative)
        };
        let access = scope.access.child(&relative, false);
        let metadata = match access.fs.metadata(&path, false) {
            Ok(metadata) => metadata,
            Err(error)
                if crate::target_fs::is_not_found(&error) && relative.as_os_str().is_empty() =>
            {
                return Ok(result);
            }
            Err(error) => return Err(error),
        };
        if !relative.as_os_str().is_empty()
            && !include_unowned
            && !scope.owns_target_kind(&relative, metadata.is_dir())
        {
            continue;
        }
        if metadata.is_dir() && !is_nested_repository(root, &relative, scope)? {
            for child in access.fs.read_dir(&path)? {
                pending.push(child.strip_prefix(root)?.to_owned());
            }
        }
        if !relative.as_os_str().is_empty() {
            result.push((path, metadata));
        }
    }
    Ok(result)
}

/// Whether `rel_path` (relative to a managed subtree's own root) is
/// `over`'s own metadata rather than managed content: the overlay
/// descriptor (`over.{toml,yaml,yml}`) or a `.link.*`/`.partial.*`
/// sidecar. These must never be materialized as ordinary checked-out
/// files, mirroring symlink materialization. User selection is applied
/// separately through the operation's source policy, including to historical
/// trees and index entries that no longer exist in the source working tree.
pub(crate) fn is_overlay_metadata(rel_path: &Path) -> bool {
    crate::overlays::ignore::is_control_file(rel_path)
}

/// Every regular-file blob in `tree`, recursively, keyed by its path
/// relative to `tree`'s own root, alongside its raw git filemode. `over`'s
/// own metadata ([`is_overlay_metadata`]) is never included. Symlinks and
/// submodules (`git2::FileMode::Link`/`Commit`) are intentionally
/// excluded — comparing their on-disk content against a blob's recorded
/// content isn't meaningful the same way (a symlink's "content" on disk
/// is what it points to, not what `fs::read` returns); tracking those
/// precisely is a documented follow-up (ADR-022).
pub(crate) fn tracked_entries(tree: &Tree) -> Result<BTreeMap<PathBuf, (Oid, i32)>> {
    // A tree id names its content, so overlays of one commit share the walk during a
    // read-only run; callers get their own copy to filter.
    let key = PathBuf::from(tree.id().to_string());
    let entries = crate::memo::cached("tracked-entries", &key, || tracked_entries_uncached(tree))?;
    Ok((*entries).clone())
}

fn tracked_entries_uncached(tree: &Tree) -> Result<BTreeMap<PathBuf, (Oid, i32)>> {
    let mut paths = BTreeMap::new();
    tree.walk(TreeWalkMode::PreOrder, |root, entry| {
        let is_plain_blob = matches!(entry.kind(), Some(ObjectType::Blob))
            && is_supported_mode(entry.filemode() as u32);
        if is_plain_blob && let Ok(name) = entry.name() {
            let rel_path = Path::new(root).join(name);
            if !is_overlay_metadata(&rel_path) {
                paths.insert(rel_path, (entry.id(), entry.filemode()));
            }
        }
        TreeWalkResult::Ok
    })?;
    Ok(paths)
}

/// Build a tree object containing exactly `entries` (path -> (blob oid,
/// raw filemode)) and nothing else — used to materialize/refresh a
/// virtual checkout's target from [`tracked_entries`]'s already-filtered
/// view (excluding `over`'s own metadata) rather than checking out
/// `managed_subtree` directly, which would include it. Built from an
/// empty baseline via [`git2::build::TreeUpdateBuilder`] (the same
/// mechanism [`commit_changes`] uses to patch an existing tree) so nested
/// directories are created automatically from slash-containing paths.
pub(crate) fn build_content_tree<'repo>(
    repo: &'repo Repository,
    entries: &BTreeMap<PathBuf, (Oid, i32)>,
) -> Result<Tree<'repo>> {
    let empty_tree_id = repo.treebuilder(None)?.write()?;
    let empty_tree = repo.find_tree(empty_tree_id)?;

    let mut builder = git2::build::TreeUpdateBuilder::new();
    for (path, (oid, mode)) in entries {
        let mode =
            filemode_from_raw(*mode).ok_or_else(|| anyhow!("unsupported filemode {mode}"))?;
        builder.upsert(path.clone(), *oid, mode);
    }
    let tree_id = builder
        .create_updated(repo, &empty_tree)
        .context("failed to build the filtered content tree")?;
    repo.find_tree(tree_id).map_err(Into::into)
}

/// Reverse of `git2::FileMode`'s `Into<i32>`: libgit2 only ever reports one
/// of these fixed values from `TreeEntry::filemode`, so a linear scan
/// against the small, closed set is simplest.
pub(crate) fn filemode_from_raw(raw: i32) -> Option<git2::FileMode> {
    use git2::FileMode::*;
    [
        Unreadable,
        Tree,
        Blob,
        BlobGroupWritable,
        BlobExecutable,
        Link,
        Commit,
    ]
    .into_iter()
    .find(|mode| i32::from(*mode) == raw)
}

/// Just the blob `Oid`s from [`tracked_entries`] — what
/// [`diff_target_against_tree`]/`status::virtual_checkout` need for
/// content comparison, which never cares about filemode.
pub(crate) fn tracked_blobs(tree: &Tree) -> Result<BTreeMap<PathBuf, Oid>> {
    Ok(tracked_entries(tree)?
        .into_iter()
        .map(|(path, (oid, _mode))| (path, oid))
        .collect())
}

/// Snapshot staged content independently of target bytes: edits after `add`
/// must stay unstaged even if a commit happens much later.
pub(crate) fn staged_changes(
    repo: &Repository,
    managed: &Path,
    scope: &CheckoutScope,
) -> Result<Vec<FileChange>> {
    staged_changes_selected(repo, managed, scope, &|_| true)
}

pub(crate) fn staged_changes_selected(
    repo: &Repository,
    managed: &Path,
    scope: &CheckoutScope,
    selected: &impl Fn(&Path) -> bool,
) -> Result<Vec<FileChange>> {
    let head = base_tree(repo, None)?;
    let mut head_entries = scoped_entries(repo, &head, managed, scope)?;
    head_entries.retain(|path, _| selected(path));
    let index = repo.index()?;
    let mut staged = BTreeMap::new();
    for entry in index.iter() {
        // A reserved path has no staged content and must not publish its empty blob.
        if IndexEntryExtendedFlag::from_bits_truncate(entry.flags_extended).is_intent_to_add() {
            continue;
        }
        if let Some(relative) = relative_index_path(&entry.path, managed)?
            && selected(&relative)
            && scope.owns_source(&relative)
            && scope.owns_target(&relative)
            && !is_overlay_metadata(&relative)
        {
            anyhow::ensure!(
                entry.flags & 0x3000 == 0,
                "source index has unresolved conflicts at '{}'",
                relative.display()
            );
            if is_supported_mode(entry.mode) {
                staged.insert(relative.to_path_buf(), (entry.id, entry.mode as i32));
            }
        }
    }
    let paths: std::collections::BTreeSet<_> = head_entries.keys().chain(staged.keys()).collect();
    Ok(paths
        .into_iter()
        .filter_map(|path| {
            let old = head_entries.get(path);
            let new = staged.get(path);
            (old != new).then(|| FileChange {
                path: path.clone(),
                kind: match (old, new) {
                    (_, None) => FileChangeKind::Deleted,
                    (None, _) => FileChangeKind::Added,
                    _ => FileChangeKind::Modified,
                },
                local_oid: new.map(|(oid, _)| *oid),
                local_mode: new.map(|(_, mode)| *mode),
            })
        })
        .collect())
}

/// Keep index views symmetric with the regular-file-only tree view.
pub(crate) fn is_supported_mode(mode: u32) -> bool {
    matches!(mode, 0o100644 | 0o100755)
}

/// Unsupported entries may coexist with checkout content, but their staged
/// changes must not disappear silently when the user asks to commit this unit.
pub(crate) fn ensure_supported_staged_selected(
    repo: &Repository,
    managed: &Path,
    scope: &CheckoutScope,
    selected: &impl Fn(&Path) -> bool,
) -> Result<()> {
    let head = base_tree(repo, None)?;
    let index = repo.index()?;
    let mut unsupported = BTreeMap::new();
    head.walk(TreeWalkMode::PreOrder, |root, entry| {
        if entry.kind() != Some(ObjectType::Tree)
            && !is_supported_mode(entry.filemode() as u32)
            && let Ok(name) = entry.name()
        {
            unsupported.insert(
                Path::new(root).join(name),
                (entry.id(), entry.filemode() as u32),
            );
        }
        TreeWalkResult::Ok
    })?;
    for entry in index.iter().filter(|entry| !is_supported_mode(entry.mode)) {
        if relative_index_path(&entry.path, managed)?.is_none_or(|relative| !selected(&relative)) {
            continue;
        }
        let path = PathBuf::from(std::str::from_utf8(&entry.path)?);
        unsupported.entry(path.clone()).or_insert_with(|| {
            head.get_path(&path)
                .map(|entry| (entry.id(), entry.filemode() as u32))
                .unwrap_or((Oid::ZERO_SHA1, 0))
        });
    }
    for (path, old) in unsupported {
        // Gitlinks are directory entries even when absent from today's worktree.
        let is_dir = old.1 == 0o160000
            || index
                .get_path(&path, 0)
                .is_some_and(|entry| entry.mode == 0o160000);
        if let Ok(relative) = path.strip_prefix(managed)
            && selected(relative)
            && scope.owns_source_kind(relative, is_dir)
            && scope.owns_target_kind(relative, is_dir)
            && !is_overlay_metadata(relative)
        {
            anyhow::ensure!(
                index.get_path(&path, 0).map(|entry| (entry.id, entry.mode)) == Some(old),
                "unsupported staged checkout change at '{}'",
                path.display()
            );
        }
    }
    Ok(())
}

/// A regular target must not replace a source symlink/gitlink, including one
/// above it: that would silently convert unsupported source content on add.
pub(crate) fn ensure_supported_path(head: &Tree, index: &git2::Index, path: &Path) -> Result<()> {
    anyhow::ensure!(
        !crate::secrets::is_encrypted(path),
        "encrypted checkout staging is unsupported"
    );
    for ancestor in path.ancestors().filter(|path| !path.as_os_str().is_empty()) {
        let head_mode = head
            .get_path(ancestor)
            .ok()
            .map(|entry| entry.filemode() as u32);
        let index_mode = index.get_path(ancestor, 0).map(|entry| entry.mode);
        anyhow::ensure!(
            head_mode
                .into_iter()
                .chain(index_mode)
                .all(|mode| mode == 0o040000 || is_supported_mode(mode)),
            "cannot stage or commit unsupported checkout path '{}'",
            ancestor.display()
        );
    }
    Ok(())
}

/// Commit exactly these repository-relative staged paths, preserving unrelated
/// index entries and checking the source worktree before updating owned files.
pub(crate) fn commit_staged(repo: &Repository, paths: &[PathBuf], message: &str) -> Result<Oid> {
    commit_staged_prepared(repo, paths, message, &BTreeMap::new(), &mut |_| Ok(()))
}

/// A translated template has separate selected-index and unstaged-worktree results.
pub(crate) struct SourceUpdate {
    pub indexed: Vec<u8>,
    pub worktree: Vec<u8>,
    pub mode: u32,
    pub expected: (Oid, i32),
}

/// Explicit checkout operands replace selected snapshots without staging first.
pub(crate) struct OrdinaryUpdate {
    pub content: Option<(Vec<u8>, u32)>,
    pub expected: Option<(Oid, i32)>,
}

pub(crate) fn commit_staged_prepared(
    repo: &Repository,
    paths: &[PathBuf],
    message: &str,
    prepared: &BTreeMap<PathBuf, SourceUpdate>,
    before_publish: &mut dyn FnMut(Oid) -> Result<()>,
) -> Result<Oid> {
    commit_selected_prepared(
        repo,
        paths,
        message,
        prepared,
        &BTreeMap::new(),
        before_publish,
    )
}

pub(crate) fn commit_selected_prepared(
    repo: &Repository,
    paths: &[PathBuf],
    message: &str,
    prepared: &BTreeMap<PathBuf, SourceUpdate>,
    ordinary: &BTreeMap<PathBuf, &OrdinaryUpdate>,
    before_publish: &mut dyn FnMut(Oid) -> Result<()>,
) -> Result<Oid> {
    super::staging::begin(repo)?;
    let index_path = super::staging::path(repo);
    let source_index_path = repo.path().join("index");
    let original_head = fs::read(repo.path().join("HEAD"))?;
    // Pair the validation baseline with the actual replacement input; a cached
    // repository index could otherwise overwrite staging captured by neither.
    let (original_index, index_snapshot, mut index) = {
        let _reservation = crate::actions::git::index::IndexLock::acquire(&index_path)?;
        let bytes = crate::actions::git::index::read_index(&index_path)?;
        let snapshot = crate::actions::git::index::IndexSnapshot::from_bytes(bytes.as_deref())?;
        let mut index = repo.index()?;
        index.read(true)?;
        (bytes, snapshot, index)
    };
    let parent = repo.head()?.peel_to_commit()?;
    let head = parent.tree()?;
    for (path, update) in prepared {
        let mut entry = index
            .get_path(path, 0)
            .context("translated template is missing from the index")?;
        entry.id = repo.blob(&update.indexed)?;
        entry.mode = update.mode;
        index.add(&entry)?;
    }
    for (path, update) in ordinary {
        if let Some((bytes, mode)) = &update.content {
            // Preparation already ran clean filters; filtering again can corrupt canonical bytes.
            let entry = git2::IndexEntry {
                ctime: git2::IndexTime::new(0, 0),
                mtime: git2::IndexTime::new(0, 0),
                dev: 0,
                ino: 0,
                mode: *mode,
                uid: 0,
                gid: 0,
                file_size: bytes.len().try_into().context("file too large to commit")?,
                id: repo.blob(bytes)?,
                flags: 0,
                flags_extended: 0,
                path: encode_index_path(path)?,
            };
            index.add(&entry)?;
        } else if index.get_path(path, 0).is_some() {
            index.remove_path(path)?;
        }
    }
    let prepared_index = if prepared.is_empty() && ordinary.is_empty() {
        None
    } else {
        // Serialize privately: publication must not stage translations before preflight succeeds.
        let directory = tempfile::tempdir_in(repo.path())?;
        let path = directory.path().join("index");
        let mut output = git2::Index::open(&path)?;
        for entry in index.iter() {
            output.add(&entry)?;
        }
        output.write()?;
        Some(fs::read(path)?)
    };
    for entry in index.iter().filter(|entry| entry.flags & 0x3000 != 0) {
        // Selected paths are already UTF-8; invalid unrelated names cannot match them.
        let path = std::str::from_utf8(&entry.path).ok().map(Path::new);
        anyhow::ensure!(
            !path.is_some_and(|path| paths.iter().any(|selected| selected == path)),
            "source index has unresolved conflicts at a selected path"
        );
    }
    let workdir = repo.workdir().context("source has no working directory")?;
    let mut updates = Vec::new();
    let mut source_snapshots = Vec::new();
    let honor_mode = super::snapshot::honors_filemode(repo)?;
    let mut builder = git2::build::TreeUpdateBuilder::new();
    // Overlapping selections must not back up and replace the same path twice.
    for path in paths.iter().collect::<std::collections::BTreeSet<_>>() {
        ensure_supported_path(&head, &index, path)?;
        let old = head
            .get_path(path)
            .ok()
            .map(|entry| (entry.id(), entry.filemode()));
        let staged = index.get_path(path, 0);
        anyhow::ensure!(
            !staged.as_ref().is_some_and(|entry| {
                IndexEntryExtendedFlag::from_bits_truncate(entry.flags_extended).is_intent_to_add()
            }),
            "'{}' is intent-to-add; stage or unstage it before committing",
            path.display()
        );
        let new = staged.as_ref().map(|entry| (entry.id, entry.mode as i32));
        let file = workdir.join(path);
        source_snapshots.push((file.clone(), hook_source_snapshot(&file, honor_mode)?));
        let current = super::snapshot::canonical_source_entry(repo, path)?;
        anyhow::ensure!(
            if let Some(update) = prepared.get(path) {
                current == Some(update.expected)
            } else if let Some(update) = ordinary.get(path) {
                current == update.expected
            } else {
                entries_match(current, old) || entries_match(current, new)
            },
            "source file '{}' has unstaged edits in the source repository checkout, not in the \
             virtual checkout; commit or discard them in the source repository, then re-run",
            file.display()
        );
        if let Some(entry) = staged {
            let mode =
                filemode_from_raw(entry.mode as i32).context("unsupported staged file mode")?;
            anyhow::ensure!(
                matches!(mode, git2::FileMode::Blob | git2::FileMode::BlobExecutable),
                "cannot commit non-regular checkout path '{}'",
                path.display()
            );
            builder.upsert(path.clone(), entry.id, mode);
            // Already-converged sources need no filesystem writes, preserving
            // their metadata and avoiding failures on read-only directories.
            if let Some(update) = prepared.get(path) {
                updates.push((
                    file,
                    Some((zeroize::Zeroizing::new(update.worktree.clone()), entry.mode)),
                ));
            } else if !entries_match(current, new) {
                updates.push((
                    file,
                    Some((
                        zeroize::Zeroizing::new(source_worktree_blob(repo, path, entry.id)?),
                        entry.mode,
                    )),
                ));
            }
        } else {
            builder.remove(path.clone());
            if current.is_some() {
                updates.push((file, None));
            }
        }
    }
    let tree = repo.find_tree(builder.create_updated(repo, &head)?)?;
    crate::crypt::policy::validate_tree(repo, &tree)?;
    let commit = crate::actions::git::commit::PreparedCommit::prepare(
        repo,
        tree.id(),
        message,
        Some(parent.id()),
    )?;
    let mut index_lock = Some(crate::actions::git::index::IndexLock::acquire(&index_path)?);
    // Also held across publication, so native Git cannot commit its index meanwhile.
    let mut source_lock = Some(crate::actions::git::index::IndexLock::acquire(
        &source_index_path,
    )?);
    commit.validate(repo)?;
    anyhow::ensure!(
        fs::read(repo.path().join("HEAD"))? == original_head,
        "source branch changed while preparing selected snapshots"
    );
    anyhow::ensure!(
        crate::actions::git::index::IndexSnapshot::read(&index_path)? == index_snapshot,
        "source index changed while preparing selected snapshots"
    );
    for (file, expected) in source_snapshots {
        anyhow::ensure!(
            hook_source_snapshot(&file, honor_mode)? == expected,
            "source file '{}' changed during commit hooks",
            file.display()
        );
    }
    let planned_commit = commit.oid;
    let mut protected_updates = false;
    for (path, _) in &updates {
        // Attribute inspection errors must never select plaintext rollback handling.
        protected_updates |= crate::crypt::policy::protected(repo, path.strip_prefix(workdir)?)?;
    }
    let mut protected_files = Vec::new();
    let mut crypt_guard = None;
    if protected_updates {
        // Create the commit object before journaling, so recovery can recognize a published HEAD.
        let committed = planned_commit;
        crypt_guard = Some(crate::crypt::access::guard(repo, true)?);
        let key = crate::crypt::access::local_key(repo)?;
        let expected = updates
            .iter()
            .map(|(path, update)| {
                (
                    path.clone(),
                    update.as_ref().map(|(bytes, _)| bytes.to_vec()),
                )
            })
            .collect();
        #[cfg(unix)]
        let mut modes: BTreeMap<PathBuf, u32> = BTreeMap::new();
        #[cfg(not(unix))]
        let modes: BTreeMap<PathBuf, u32> = BTreeMap::new();
        #[cfg(unix)]
        for (path, update) in &updates {
            if let Some((_, mode)) = update {
                modes.insert(
                    path.clone(),
                    crate::crypt::transaction::desired_mode(
                        fs::metadata(path).ok().as_ref(),
                        Some(*mode),
                    ),
                );
            }
        }
        crate::crypt::policy::begin_commit_with_modes(
            repo,
            &key,
            &updates
                .iter()
                .map(|(path, _)| path.clone())
                .collect::<Vec<_>>(),
            Some(committed.to_string()),
            expected,
            modes,
        )?;
    }
    // Prepare every write on the destination filesystem before changing any
    // source file. Backups remain available until Git accepts the HEAD update.
    let mut transaction = SourceTransaction::default();
    let mut index_published = false;
    let result = (|| {
        for (file, update) in updates {
            if protected_updates
                && crate::crypt::policy::protected(repo, file.strip_prefix(workdir)?)?
            {
                // Protected rollback bytes live only in the encrypted journal, not adjacent backups.
                protected_files.push((file, update));
                continue;
            }
            transaction
                .prepare(
                    file.clone(),
                    update.map(|(mut bytes, mode)| (std::mem::take(&mut *bytes), mode)),
                )
                .with_context(|| {
                    format!("failed to prepare source update for '{}'", file.display())
                })?;
        }
        before_publish(planned_commit)?;
        if let (Some(lock), Some(bytes)) = (&mut index_lock, &prepared_index) {
            lock.replace_while_locked(&index_path, bytes)?;
            index_published = true;
        }
        transaction.apply()?;
        for (file, update) in &protected_files {
            if let Some((bytes, mode)) = update {
                crate::crypt::transaction::worktree_write(file, bytes, Some(*mode))?;
            } else {
                fs::remove_file(file)?;
            }
        }
        // Reference hooks may invoke filters; the journal excludes competing
        // crypt writers without keeping a lifecycle lock across external code.
        drop(crypt_guard.take());
        commit.publish(repo).context("failed to publish commit")
    })();
    match result {
        Ok(oid) => {
            if protected_updates && let Err(error) = crate::crypt::policy::finish(repo) {
                // HEAD is already authoritative; do not invite a duplicate commit on retry.
                tracing::warn!(
                    "commit {oid} was published, but encrypted recovery cleanup failed: {error:#}; run over crypt recover"
                );
            }
            // Cleanup failure must not report a failed commit after HEAD moved.
            if let Err(error) = transaction.cleanup() {
                tracing::warn!(
                    "commit {oid} succeeded, but source backup cleanup failed: {error:#}"
                );
            }
            drop(crypt_guard.take());
            drop(index_lock.take());
            if let Some(mut lock) = source_lock.take()
                && let Err(error) = super::staging::release(repo, &mut lock, oid, paths)
            {
                // HEAD is authoritative: the commit must not be reported as failed.
                tracing::warn!(
                    "commit {oid} succeeded, but the source index was not updated: {error:#}"
                );
            }
            crate::actions::git::commit::post_commit(repo);
            Ok(oid)
        }
        Err(error) => {
            if index_published && let (Some(lock), Some(bytes)) = (&mut index_lock, &original_index)
            {
                lock.replace_while_locked(&index_path, bytes)
                    .with_context(|| format!("{error:#}; source index rollback also failed"))?;
            }
            transaction
                .rollback()
                .with_context(|| format!("{error:#}; source rollback also failed"))?;
            if protected_updates {
                // Release the exclusive guard before the recovery routine reacquires it.
                drop(crypt_guard.take());
                drop(index_lock.take());
                drop(source_lock.take());
                crate::crypt::policy::recover_source(repo)?;
            }
            Err(error)
        }
    }
}

fn hook_source_snapshot(
    path: &Path,
    honor_mode: bool,
) -> Result<Option<(zeroize::Zeroizing<Vec<u8>>, u32)>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            anyhow::ensure!(
                metadata.is_file() && !metadata.is_symlink(),
                "source file '{}' is no longer regular",
                path.display()
            );
            let mode = if honor_mode {
                i32::from(on_disk_filemode(path)?) as u32
            } else {
                0o100644
            };
            Ok(Some((crate::crypt::buffer::read_file(path)?, mode)))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Native Git applies external/process smudge filters as well as EOL conversion;
/// raw blobs belong at virtual targets, never in the source's real worktree.
pub(crate) fn source_worktree_blob(repo: &Repository, path: &Path, oid: Oid) -> Result<Vec<u8>> {
    source_worktree_blob_in(repo, path, oid, None)
}

pub(crate) fn source_worktree_blob_in(
    repo: &Repository,
    path: &Path,
    oid: Oid,
    scratch: Option<&crate::actions::git::diff::Scratch>,
) -> Result<Vec<u8>> {
    // Smudge filters own inherited stderr until their subprocess exits.
    let _pause = crate::ui::progress::pause()?;
    let mut command = std::process::Command::new("git");
    command.current_dir(repo.workdir().context("source has no working directory")?);
    // Hooks and parent Git commands may export routing for another repository.
    for name in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
    ] {
        command.env_remove(name);
    }
    if let Some(scratch) = scratch {
        // Conversion may need a prepared plaintext object, which must never enter the source ODB.
        for (name, value) in scratch.environment() {
            command.env(name, value);
        }
    }
    let output = command
        .args(["cat-file", "--filters"])
        .arg({
            let mut argument = std::ffi::OsString::from("--path=");
            argument.push(path);
            argument
        })
        .arg(oid.to_string())
        .stderr(std::process::Stdio::inherit())
        .output()
        .context("failed to run Git smudge filters")?;
    anyhow::ensure!(
        output.status.success(),
        "Git smudge filters failed for '{}' ({})",
        path.display(),
        output.status
    );
    Ok(output.stdout)
}

/// Darwin clones preserve xattrs/resource forks, but ownership can differ and
/// ACLs are inherited from the destination directory. Correct those exceptions
/// explicitly; a best-effort `cp -p` can silently lose security metadata.
#[cfg(target_os = "macos")]
pub(crate) fn clone_macos_source(
    source: &Path,
    directory: &Path,
    expected: &fs::Metadata,
) -> Result<()> {
    use std::ffi::{c_char, c_int, c_void};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    // These are stable libSystem APIs (clonefile(2), acl(3)); no extra library
    // or command-line utility is needed, and all operations target open files.
    unsafe extern "C" {
        fn fclonefileat(
            source: c_int,
            directory: c_int,
            name: *const c_char,
            flags: c_int,
        ) -> c_int;
        fn acl_init(count: c_int) -> *mut c_void;
        fn acl_get_fd(file: c_int) -> *mut c_void;
        fn acl_set_fd(file: c_int, acl: *mut c_void) -> c_int;
        fn acl_free(acl: *mut c_void) -> c_int;
    }

    let original = fs::File::open(source)?;
    let metadata = original.metadata()?;
    anyhow::ensure!(
        metadata.is_file() && (metadata.dev(), metadata.ino()) == (expected.dev(), expected.ino()),
        "source '{}' changed before cloning",
        source.display()
    );
    let parent = fs::File::open(directory)?;
    // A clone initially inherits destination ACLs, so keep its directory private
    // until the original ACL is installed. Mode 0700 alone cannot remove an
    // inherited ACL that grants other users directory traversal.
    parent.set_permissions(fs::Permissions::from_mode(0o700))?;
    // SAFETY: zero allocates an owned empty ACL; the live parent descriptor is
    // used only before the allocation is freed exactly once below.
    let empty_acl = unsafe { acl_init(0) };
    anyhow::ensure!(
        !empty_acl.is_null(),
        "failed to allocate private clone directory ACL"
    );
    let result = unsafe { acl_set_fd(parent.as_raw_fd(), empty_acl) };
    let error = std::io::Error::last_os_error();
    // SAFETY: empty_acl is owned and no longer used after this call.
    unsafe { acl_free(empty_acl) };
    if result != 0 {
        return Err(error).context("failed to make clone directory private");
    }
    // SAFETY: both descriptors remain open and the destination name is a valid
    // NUL-terminated string. A failed clone never replaces an existing file.
    let result =
        unsafe { fclonefileat(original.as_raw_fd(), parent.as_raw_fd(), c"new".as_ptr(), 0) };
    if result != 0 {
        return Err(std::io::Error::last_os_error()).with_context(|| {
            format!("failed to clone native metadata for '{}'", source.display())
        });
    }
    let cloned = fs::OpenOptions::new()
        .write(true)
        .open(directory.join("new"))?;
    let metadata = cloned.metadata()?;
    // Unprivileged clones may use the caller's owner/group. Never publish that
    // silent ownership change, even when cloning itself reported success.
    anyhow::ensure!(
        (metadata.uid(), metadata.gid(), metadata.mode())
            == (expected.uid(), expected.gid(), expected.mode()),
        "cannot preserve native ownership or mode for '{}'",
        source.display()
    );
    // CLONE_ACL merges inherited destination entries and is not an exact copy.
    // acl_set_fd instead installs the complete original ACL, including inherited
    // entries, and reports failure before any live file is replaced.
    // SAFETY: the source descriptor is live; a non-null result is owned until
    // acl_free, and is only passed to the matching Darwin ACL APIs.
    let mut acl = unsafe { acl_get_fd(original.as_raw_fd()) };
    if acl.is_null() {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error).context("failed to read source ACL");
        }
        // Darwin reports an absent ACL as ENOENT. Install an explicit empty
        // ACL so inherited permissions on the clone cannot broaden access.
        // SAFETY: zero requests an owned empty ACL from Darwin's allocator.
        acl = unsafe { acl_init(0) };
    }
    anyhow::ensure!(
        !acl.is_null(),
        "failed to allocate source ACL: {}",
        std::io::Error::last_os_error()
    );
    // SAFETY: the destination descriptor and the ACL returned above are live.
    let result = unsafe { acl_set_fd(cloned.as_raw_fd(), acl) };
    let error = std::io::Error::last_os_error();
    // SAFETY: this releases the ACL exactly once, after its last use.
    unsafe { acl_free(acl) };
    if result != 0 {
        return Err(error).context("failed to preserve source ACL");
    }
    Ok(())
}

#[derive(Default)]
// Commit and restore share replacement/rollback semantics. Callers must validate
// ownership and regular-file ancestors before preparing any filesystem changes.
pub(crate) struct SourceTransaction {
    crypt: Option<crate::crypt::transaction::FileTransaction>,
    updates: Vec<PreparedSourceUpdate>,
    created_directories: Vec<PathBuf>,
}

struct PreparedSourceUpdate {
    file: PathBuf,
    directory: PathBuf,
    has_new: bool,
    backed_up: bool,
    installed: bool,
    #[cfg(not(target_os = "linux"))]
    in_place: bool,
}

impl SourceTransaction {
    pub(crate) fn for_repository(repo: &Repository) -> Result<Self> {
        let crypt = if crate::crypt::access::configured(repo)?
            && !crate::crypt::access::local_key_missing(repo)?
        {
            Some(crate::crypt::transaction::FileTransaction::new(repo))
        } else {
            None
        };
        Ok(Self {
            crypt,
            ..Default::default()
        })
    }

    pub(crate) fn prepare(&mut self, file: PathBuf, update: Option<(Vec<u8>, u32)>) -> Result<()> {
        if let Some(crypt) = &mut self.crypt {
            return crypt.prepare(file, update);
        }
        let existing = match file.symlink_metadata() {
            Ok(metadata) => {
                anyhow::ensure!(
                    metadata.is_file(),
                    "source '{}' is not a regular file",
                    file.display()
                );
                anyhow::ensure!(
                    !metadata.permissions().readonly(),
                    "source '{}' is read-only",
                    file.display()
                );
                Some(metadata)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        #[cfg(not(target_os = "linux"))]
        if update.is_some()
            && let Some(_metadata) = &existing
        {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                // Native cloning clears set-id bits; in-place writes can too.
                anyhow::ensure!(
                    _metadata.mode() & 0o6000 == 0,
                    "cannot preserve native metadata for '{}'",
                    file.display()
                );
                // Without a native clone, keep the original inode and its ACLs.
                // Shared inodes cannot be updated without changing other links.
                #[cfg(not(target_os = "macos"))]
                anyhow::ensure!(
                    _metadata.nlink() == 1,
                    "cannot preserve native metadata for '{}'",
                    file.display()
                );
            }
            #[cfg(windows)]
            anyhow::ensure!(
                winapi_util::file::information(fs::File::open(&file)?)?.number_of_links() == 1,
                "cannot preserve hard-linked source '{}'",
                file.display()
            );
            #[cfg(not(any(unix, windows)))]
            anyhow::bail!("cannot preserve native metadata for '{}'", file.display());
        }
        let parent = file.parent().context("source file has no parent")?;
        let mut missing = Vec::new();
        let mut ancestor = parent;
        while !ancestor.exists() {
            missing.push(ancestor.to_path_buf());
            ancestor = ancestor.parent().context("source parent has no ancestor")?;
        }
        for directory in missing.into_iter().rev() {
            fs::create_dir(&directory)?;
            self.created_directories.push(directory);
        }
        // create_dir is exclusive; a counter prevents collisions between units
        // and concurrent commits without relying on random-number dependencies.
        static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = loop {
            let counter = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let directory = parent.join(format!(".over-commit-{}-{counter}", std::process::id()));
            match fs::create_dir(&directory) {
                Ok(()) => break directory,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("failed to prepare '{}'", file.display()));
                }
            }
        };
        self.updates.push(PreparedSourceUpdate {
            file: file.clone(),
            directory: directory.clone(),
            has_new: update.is_some(),
            backed_up: false,
            installed: false,
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            in_place: existing.is_some() && update.is_some(),
            #[cfg(target_os = "macos")]
            in_place: update.is_some()
                && existing.as_ref().is_some_and(|metadata| {
                    use std::os::unix::fs::MetadataExt;
                    // Single-link files need no clone and work on non-APFS volumes.
                    metadata.nlink() == 1
                }),
        });
        if let Some((content, mode)) = update {
            let prepared = directory.join("new");
            // Private creation avoids exposing source secrets even temporarily.
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(target_os = "macos")]
            if let Some(metadata) = &existing
                && !self.updates.last().is_some_and(|update| update.in_place)
            {
                // Clone before truncating: writes must detach hard links while
                // retaining resource forks, xattrs, ownership and the exact ACL.
                clone_macos_source(&file, &directory, metadata)?;
                options.create_new(false).truncate(true);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut output = options.open(&prepared)?;
            use std::io::Write as _;
            output.write_all(&content)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut access = match file.symlink_metadata() {
                    Ok(metadata) => metadata.permissions().mode(),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0o600,
                    Err(error) => return Err(error.into()),
                };
                // Git records executability, not access permissions. Only toggle
                // execute bits when necessary, and only for existing readers.
                if (access & 0o111 != 0) != (mode == 0o100755) {
                    access &= !0o111;
                    if mode == 0o100755 {
                        access |= (access & 0o444) >> 2;
                    }
                }
                let desired = fs::Permissions::from_mode(access & 0o7777);
                #[cfg(target_os = "linux")]
                if let Some(metadata) = &existing {
                    crate::actions::fs::clone_linux_metadata(&file, &prepared, metadata, desired)?;
                } else {
                    output.set_permissions(desired)?;
                }
                #[cfg(not(target_os = "linux"))]
                output.set_permissions(desired)?;
            }
            #[cfg(not(unix))]
            let _ = mode;
            output.sync_all()?;
        }
        #[cfg(not(target_os = "linux"))]
        if self.updates.last().is_some_and(|update| update.in_place) {
            // Read every backup before applying any write, so unreadable sources
            // cannot fail halfway through an otherwise valid commit.
            fs::copy(&file, directory.join("old"))?;
        }
        Ok(())
    }

    pub(crate) fn apply(&mut self) -> Result<()> {
        if let Some(crypt) = &mut self.crypt {
            return crypt.apply();
        }
        for update in &mut self.updates {
            #[cfg(not(target_os = "linux"))]
            if update.in_place {
                update.backed_up = true;
                // Mark before the write: an I/O error can leave partial bytes.
                update.installed = true;
                let prepared = update.directory.join("new");
                let permissions = fs::metadata(&prepared)?.permissions();
                crate::actions::fs::replace_file(&update.file, fs::read(&prepared)?, |_| {
                    permissions
                })?;
                continue;
            }
            match fs::rename(&update.file, update.directory.join("old")) {
                Ok(()) => update.backed_up = true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("failed to back up '{}'", update.file.display()));
                }
            }
            if update.has_new {
                fs::rename(update.directory.join("new"), &update.file)
                    .with_context(|| format!("failed to update '{}'", update.file.display()))?;
                update.installed = true;
            }
        }
        Ok(())
    }

    pub(crate) fn rollback(&mut self) -> Result<()> {
        if let Some(crypt) = &mut self.crypt {
            return crypt.rollback();
        }
        let mut errors = Vec::new();
        for update in self.updates.iter_mut().rev() {
            let result = (|| -> Result<()> {
                #[cfg(not(target_os = "linux"))]
                if update.in_place && update.installed {
                    let backup = update.directory.join("old");
                    let permissions = fs::metadata(&backup)?.permissions();
                    crate::actions::fs::replace_file(&update.file, fs::read(&backup)?, |_| {
                        permissions
                    })?;
                    update.installed = false;
                    update.backed_up = false;
                    return Ok(());
                }
                if update.installed {
                    fs::remove_file(&update.file)?;
                    update.installed = false;
                }
                if update.backed_up {
                    fs::rename(update.directory.join("old"), &update.file)?;
                    update.backed_up = false;
                }
                Ok(())
            })();
            if let Err(error) = result {
                // Keep the backup on disk and name it in the error so failed
                // recovery never destroys the only remaining original copy.
                errors.push(format!(
                    "{} (backup '{}'): {error:#}",
                    update.file.display(),
                    update.directory.display()
                ));
            }
        }
        if !errors.is_empty() {
            anyhow::bail!("{}", errors.join("; "));
        }
        self.cleanup()?;
        for directory in self.created_directories.iter().rev() {
            fs::remove_dir(directory)?;
        }
        Ok(())
    }

    pub(crate) fn cleanup(&self) -> Result<()> {
        if let Some(crypt) = &self.crypt {
            return crypt.cleanup();
        }
        for update in &self.updates {
            fs::remove_dir_all(&update.directory)
                .with_context(|| format!("failed to remove '{}'", update.directory.display()))?;
        }
        Ok(())
    }
}

/// The git filemode a file currently on disk at `path` should be recorded
/// with if newly added: executable (`0o100755`) if any executable bit is
/// set (unix only — every other platform has no equivalent concept, and
/// checked-out files there are never executable in git's model), plain
/// (`0o100644`) otherwise.
#[cfg(unix)]
pub(crate) fn on_disk_filemode(path: &Path) -> Result<git2::FileMode> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path)
        .with_context(|| format!("failed to read metadata for '{}'", path.display()))?
        .permissions()
        .mode();
    Ok(if mode & 0o111 != 0 {
        git2::FileMode::BlobExecutable
    } else {
        git2::FileMode::Blob
    })
}

#[cfg(not(unix))]
pub(crate) fn on_disk_filemode(_path: &Path) -> Result<git2::FileMode> {
    Ok(git2::FileMode::Blob)
}

/// Create a new commit in `repo` recording `changes` (from
/// [`diff_target_against_tree`]) at `managed_path`, on top of `repo`'s
/// current `HEAD` — everything outside `managed_path` (sibling overlays,
/// other files in the same repository) is carried over unchanged via
/// [`git2::build::TreeUpdateBuilder`], which shares every untouched tree
/// object rather than rebuilding the whole tree by hand. This is an
/// ordinary, single-parent commit: fully inspectable and revertable with
/// plain `git log`/`git show`/`git revert` in the source repository.
#[cfg(test)]
pub(crate) fn commit_changes(
    repo: &Repository,
    managed_path: &Path,
    target: &Path,
    changes: &[FileChange],
    message: &str,
) -> Result<Oid> {
    let head_commit = repo
        .head()
        .context("source repository has no HEAD yet (no commits)")?
        .peel_to_commit()?;
    let head_tree = head_commit.tree()?;

    let mut builder = git2::build::TreeUpdateBuilder::new();
    for change in changes {
        let full_path = if managed_path.as_os_str().is_empty() {
            change.path.clone()
        } else {
            managed_path.join(&change.path)
        };
        match change.kind {
            FileChangeKind::Deleted => {
                builder.remove(full_path);
            }
            FileChangeKind::Added | FileChangeKind::Modified => {
                let on_disk = target.join(&change.path);
                let bytes = fs::read(&on_disk)
                    .with_context(|| format!("failed to read '{}'", on_disk.display()))?;
                let oid = repo.blob(&bytes)?;
                let mode = on_disk_filemode(&on_disk)?;
                builder.upsert(full_path, oid, mode);
            }
        }
    }

    let tree_id = builder
        .create_updated(repo, &head_tree)
        .with_context(|| format!("failed to build updated tree for '{}'", target.display()))?;
    let tree = repo.find_tree(tree_id)?;
    let sig = repo.signature()?;
    repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &[&head_commit])
        .with_context(|| "failed to create commit".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use git2::Signature;

    fn init_committed_repo(path: &Path) -> Repository {
        let repo = Repository::init(path).unwrap();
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

    #[test]
    fn committing_an_explicit_intent_to_add_path_fails_before_any_publication() {
        let source = TempDir::new().unwrap();
        let repo = init_committed_repo(source.path());
        source.child("new").write_str("").unwrap();
        assert!(
            std::process::Command::new("git")
                .current_dir(source.path())
                .args(["add", "-N", "new"])
                .status()
                .unwrap()
                .success()
        );
        // Native Git changed the index outside libgit2's cached handle.
        let mut index = repo.index().unwrap();
        index.read(true).unwrap();
        let head = repo.head().unwrap().target();
        let index = fs::read(repo.path().join("index")).unwrap();
        assert!(
            staged_changes(&repo, Path::new(""), &CheckoutScope::default())
                .unwrap()
                .is_empty()
        );
        let error = commit_staged(&repo, &[PathBuf::from("new")], "must not publish").unwrap_err();
        assert!(error.to_string().contains("intent-to-add"));
        assert_eq!(repo.head().unwrap().target(), head);
        assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
        assert_eq!(fs::read(source.path().join("new")).unwrap(), b"");
    }

    #[cfg(target_os = "linux")]
    #[rstest::rstest]
    fn virtual_refresh_preserves_metadata_without_touching_an_unowned_hardlink(
        #[values(false, true)] hardlinked: bool,
    ) {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let source = TempDir::new().unwrap();
        source.child("file").write_str("old").unwrap();
        let repo = init_committed_repo(source.path());
        let from = repo.head().unwrap().peel_to_tree().unwrap();
        let new_blob = repo.blob(b"new").unwrap();
        let to = build_content_tree(
            &repo,
            &BTreeMap::from([(PathBuf::from("file"), (new_blob, 0o100755))]),
        )
        .unwrap();
        let destination = TempDir::new().unwrap();
        let target = destination.path().join("file");
        let alias = destination.path().join("unowned");
        fs::write(&alias, "old").unwrap();
        fs::set_permissions(&alias, fs::Permissions::from_mode(0o600)).unwrap();
        xattr::set(&alias, "user.over-regression", b"keep metadata").unwrap();
        if hardlinked {
            fs::hard_link(&alias, &target).unwrap();
        } else {
            fs::copy(&alias, &target).unwrap();
            xattr::set(&target, "user.over-regression", b"keep metadata").unwrap();
        }
        let original = fs::metadata(&alias).unwrap();

        apply_tree_diff(&repo, destination.path(), &from, &to).unwrap();

        let refreshed = fs::metadata(&target).unwrap();
        let untouched = fs::metadata(&alias).unwrap();
        assert_eq!(
            (refreshed.uid(), refreshed.gid()),
            (original.uid(), original.gid())
        );
        assert_eq!(refreshed.permissions().mode() & 0o7777, 0o700);
        assert_eq!(untouched.mode(), original.mode());
        assert_eq!(untouched.ino(), original.ino());
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(fs::read(&alias).unwrap(), b"old");
        for path in [&target, &alias] {
            assert_eq!(
                xattr::get(path, "user.over-regression").unwrap(),
                Some(b"keep metadata".to_vec())
            );
        }
    }

    #[cfg(unix)]
    #[rstest::rstest]
    #[case(0o100644, 0o600)]
    #[case(0o100755, 0o700)]
    fn new_source_files_use_private_access_permissions(#[case] git_mode: u32, #[case] access: u32) {
        use std::os::unix::fs::PermissionsExt;

        let source = TempDir::new().unwrap();
        source.child("existing").write_str("existing").unwrap();
        let repo = init_committed_repo(source.path());
        let mut index = repo.index().unwrap();
        let mut entry = index.get_path(Path::new("existing"), 0).unwrap();
        entry.path = b"nested/new".to_vec();
        entry.mode = git_mode;
        index
            .add_frombuffer(&entry, b"new private content")
            .unwrap();
        index.write().unwrap();

        let oid = commit_staged(&repo, &[PathBuf::from("nested/new")], "add private file").unwrap();

        assert_eq!(repo.head().unwrap().target(), Some(oid));
        assert_eq!(
            fs::read(source.path().join("nested/new")).unwrap(),
            b"new private content"
        );
        assert_eq!(
            fs::metadata(source.path().join("nested/new"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            access
        );
        assert_eq!(
            repo.find_commit(oid)
                .unwrap()
                .tree()
                .unwrap()
                .get_path(Path::new("nested/new"))
                .unwrap()
                .filemode() as u32,
            git_mode
        );
    }

    #[cfg(unix)]
    #[test]
    fn staged_executability_changes_do_not_broaden_private_read_or_write_access() {
        use std::os::unix::fs::PermissionsExt;

        let source = TempDir::new().unwrap();
        source.child("script").write_str("original").unwrap();
        fs::set_permissions(
            source.path().join("script"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let repo = init_committed_repo(source.path());
        let mut index = repo.index().unwrap();
        let mut entry = index.get_path(Path::new("script"), 0).unwrap();
        entry.mode = 0o100755;
        index.add_frombuffer(&entry, b"staged script").unwrap();
        index.write().unwrap();

        commit_staged(&repo, &[PathBuf::from("script")], "make executable").unwrap();

        assert_eq!(
            fs::metadata(source.path().join("script"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    #[cfg(unix)]
    #[test]
    fn source_preparation_rejects_readonly_updates_and_deletions_before_mutation() {
        use std::os::unix::fs::PermissionsExt;

        let source = TempDir::new().unwrap();
        source.child("file").write_str("original").unwrap();
        let file = source.path().join("file");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();
        for update in [None, Some((b"new".to_vec(), 0o100644))] {
            let mut transaction = SourceTransaction::default();
            assert!(transaction.prepare(file.clone(), update).is_err());
            transaction.rollback().unwrap();
            assert_eq!(fs::read(&file).unwrap(), b"original");
            assert_eq!(fs::read_dir(source.path()).unwrap().count(), 1);
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[rstest::rstest]
    fn source_transactions_preserve_native_metadata_and_isolate_hardlinks(
        #[values(false, true)] rollback: bool,
    ) {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let source = TempDir::new().unwrap();
        let file = source.path().join("file");
        let alias = source.path().join("alias");
        fs::write(&file, b"original").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        #[cfg(target_os = "linux")]
        let acl = {
            xattr::set(&file, "user.over-regression", b"retain me").unwrap();
            let mut acl = 2_u32.to_le_bytes().to_vec();
            for (tag, access, id) in [
                (1_u16, 6_u16, u32::MAX),
                (2, 4, 12345),
                (4, 4, u32::MAX),
                (16, 4, u32::MAX),
                (32, 0, u32::MAX),
            ] {
                acl.extend(tag.to_le_bytes());
                acl.extend(access.to_le_bytes());
                acl.extend(id.to_le_bytes());
            }
            xattr::set(&file, "system.posix_acl_access", &acl).unwrap();
            acl
        };
        fs::hard_link(&file, &alias).unwrap();
        let original = fs::metadata(&file).unwrap();
        let mut transaction = SourceTransaction::default();
        transaction
            .prepare(file.clone(), Some((b"new".to_vec(), 0o100644)))
            .unwrap();
        transaction.apply().unwrap();
        if rollback {
            transaction.rollback().unwrap();
        } else {
            transaction.cleanup().unwrap();
        }
        let current = fs::metadata(&file).unwrap();
        assert_eq!(
            (current.uid(), current.gid(), current.mode()),
            (original.uid(), original.gid(), original.mode())
        );
        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                xattr::get(&file, "system.posix_acl_access").unwrap(),
                Some(acl)
            );
            assert_eq!(
                xattr::get(&file, "user.over-regression").unwrap(),
                Some(b"retain me".to_vec())
            );
        }
        assert_eq!(
            fs::read(&file).unwrap(),
            if rollback {
                b"original".as_slice()
            } else {
                b"new".as_slice()
            }
        );
        assert_eq!(fs::read(&alias).unwrap(), b"original");
        assert_eq!(fs::metadata(&alias).unwrap().ino(), original.ino());
        assert_eq!(current.ino() == original.ino(), rollback);
    }

    #[cfg(unix)]
    #[test]
    fn a_mid_apply_write_failure_rolls_back_prior_writes_and_deletions() {
        use std::os::unix::fs::PermissionsExt;

        let source = TempDir::new().unwrap();
        for (path, mode) in [("a", 0o600), ("b", 0o700), ("c", 0o600)] {
            source.child(path).write_str(path).unwrap();
            fs::set_permissions(source.path().join(path), fs::Permissions::from_mode(mode))
                .unwrap();
        }
        let mut transaction = SourceTransaction::default();
        transaction
            .prepare(source.path().join("a"), Some((b"new a".to_vec(), 0o100644)))
            .unwrap();
        transaction.prepare(source.path().join("b"), None).unwrap();
        transaction
            .prepare(
                source.path().join("nested/added"),
                Some((b"added".to_vec(), 0o100644)),
            )
            .unwrap();
        transaction
            .prepare(source.path().join("c"), Some((b"new c".to_vec(), 0o100644)))
            .unwrap();
        // Removing the last prepared write deterministically fails installation
        // after an earlier replacement and deletion, even when run as root.
        fs::remove_file(transaction.updates[3].directory.join("new")).unwrap();

        assert!(transaction.apply().is_err());
        transaction.rollback().unwrap();

        for (path, mode) in [("a", 0o600), ("b", 0o700), ("c", 0o600)] {
            assert_eq!(fs::read(source.path().join(path)).unwrap(), path.as_bytes());
            assert_eq!(
                fs::metadata(source.path().join(path))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                mode
            );
        }
        assert_eq!(fs::read_dir(source.path()).unwrap().count(), 3);
    }

    #[test]
    fn discover_source_finds_the_repository_and_relative_managed_path() {
        let td = TempDir::new().unwrap();
        let overlay = td.child("dotfiles/ov");
        overlay.create_dir_all().unwrap();
        init_committed_repo(td.path());

        let (repo, managed_path) = discover_source(overlay.path()).unwrap();
        assert_eq!(
            repo.workdir().unwrap().canonicalize().unwrap(),
            td.path().canonicalize().unwrap()
        );
        assert_eq!(managed_path, PathBuf::from("dotfiles/ov"));
    }

    #[test]
    fn discover_source_errors_outside_any_repository() {
        let td = TempDir::new().unwrap();
        let result = discover_source(td.path());
        assert!(result.is_err());
    }

    #[test]
    fn discover_source_errors_for_a_bare_repository() {
        let td = TempDir::new().unwrap();
        Repository::init_bare(td.path()).unwrap();
        let err = discover_source(td.path()).map(|_| ()).unwrap_err();
        assert!(err.to_string().contains("no working directory"));
    }

    #[test]
    fn base_tree_errors_for_an_unknown_oid() {
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(td.path());
        let bogus = "0".repeat(40);
        let err = base_tree(&repo, Some(&bogus)).unwrap_err();
        assert!(err.to_string().contains("no longer exists"));
        // Callers that can repair the record rely on the type, not the wording.
        assert!(err.downcast_ref::<MissingBaseCommit>().is_some());
    }

    #[test]
    fn a_missing_base_commit_error_names_the_recovery_options() {
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(td.path());
        let bogus = "0".repeat(40);
        let message = base_tree(&repo, Some(&bogus)).unwrap_err().to_string();
        for hint in [
            "git -C",
            "reflog --all",
            "fsck --lost-found",
            "over apply --rebase-base <REV>",
            "over doctor --fix",
        ] {
            assert!(message.contains(hint), "missing {hint:?} in {message}");
        }
    }

    #[test]
    fn base_tree_errors_for_a_malformed_oid() {
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(td.path());
        let err = base_tree(&repo, Some("not-an-oid")).unwrap_err();
        assert!(
            err.to_string()
                .contains("invalid stored virtual checkout base oid")
        );
    }

    #[test]
    fn managed_subtree_errors_for_a_path_not_in_the_tree() {
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(td.path());
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        let err = managed_subtree(&repo, &head_tree, Path::new("does-not-exist")).unwrap_err();
        assert!(err.to_string().contains("not found in the source tree"));
    }

    #[test]
    fn managed_subtree_errors_when_the_path_is_a_file_not_a_directory() {
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(td.path());
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        let err = managed_subtree(&repo, &head_tree, Path::new("a.txt")).unwrap_err();
        assert!(err.to_string().contains("is not a directory"));
    }

    #[test]
    fn checkout_subtree_produces_no_git_directory() {
        let src_td = TempDir::new().unwrap();
        src_td.child("sub/file.txt").write_str("hello").unwrap();
        src_td.child("other.txt").write_str("other").unwrap();
        let repo = init_committed_repo(src_td.path());

        let dst_td = TempDir::new().unwrap();
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        let subtree = managed_subtree(&repo, &head_tree, Path::new("sub")).unwrap();
        checkout_subtree(&repo, &subtree, dst_td.path()).unwrap();

        assert!(dst_td.path().join("file.txt").exists());
        assert!(!dst_td.path().join("other.txt").exists());
        assert!(!dst_td.path().join(".git").exists());
    }

    #[test]
    fn checkout_subtree_at_root_checks_out_the_whole_tree() {
        let src_td = TempDir::new().unwrap();
        src_td.child("sub/file.txt").write_str("hello").unwrap();
        src_td.child("other.txt").write_str("other").unwrap();
        let repo = init_committed_repo(src_td.path());

        let dst_td = TempDir::new().unwrap();
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        let subtree = managed_subtree(&repo, &head_tree, Path::new("")).unwrap();
        checkout_subtree(&repo, &subtree, dst_td.path()).unwrap();

        assert!(dst_td.path().join("sub/file.txt").exists());
        assert!(dst_td.path().join("other.txt").exists());
        assert!(!dst_td.path().join(".git").exists());
    }

    /// Target with an ordinary file, an ignored directory and a nested repository.
    fn target_with_nested_repository() -> TempDir {
        let target = TempDir::new().unwrap();
        target.child("plain.txt").write_str("plain").unwrap();
        target.child("sub/deep.txt").write_str("deep").unwrap();
        target.child(".venv/lib.py").write_str("ignored").unwrap();
        // A linked worktree has a `.git` file, a clone a `.git` directory: both count.
        target.child("clone/.git/HEAD").write_str("ref").unwrap();
        target.child("clone/file.txt").write_str("clone").unwrap();
        target
            .child("worktree/.git")
            .write_str("gitdir: x")
            .unwrap();
        target.child("worktree/file.txt").write_str("tree").unwrap();
        target
    }

    fn ignore_venv(path: &Path, _is_directory: bool) -> Result<bool> {
        Ok(path.file_name().is_some_and(|name| name == ".venv"))
    }

    #[test]
    fn untracked_discovery_lists_files_and_skips_ignored_paths_and_nested_repositories() {
        let target = target_with_nested_repository();
        let found = untracked_files_below(
            target.path(),
            &CheckoutScope::default(),
            Path::new(""),
            &ignore_venv,
        )
        .unwrap();
        assert_eq!(
            found.files,
            vec![PathBuf::from("plain.txt"), PathBuf::from("sub/deep.txt")]
        );
        assert_eq!(
            found.nested_repositories,
            vec![PathBuf::from("clone"), PathBuf::from("worktree")]
        );
    }

    #[test]
    fn untracked_discovery_only_looks_below_the_named_path() {
        let target = target_with_nested_repository();
        let found = untracked_files_below(
            target.path(),
            &CheckoutScope::default(),
            Path::new("sub"),
            &ignore_venv,
        )
        .unwrap();
        assert_eq!(found.files, vec![PathBuf::from("sub/deep.txt")]);
        assert!(found.nested_repositories.is_empty());
    }

    #[test]
    fn untracked_discovery_names_a_path_inside_a_nested_repository_instead_of_listing_it() {
        let target = target_with_nested_repository();
        let found = untracked_files_below(
            target.path(),
            &CheckoutScope::default(),
            Path::new("clone/file.txt"),
            &ignore_venv,
        )
        .unwrap();
        assert!(found.files.is_empty());
        assert_eq!(found.nested_repositories, vec![PathBuf::from("clone")]);
    }

    #[test]
    fn an_explicitly_named_ignored_file_is_still_listed() {
        let target = target_with_nested_repository();
        let found = untracked_files_below(
            target.path(),
            &CheckoutScope::default(),
            Path::new(".venv/lib.py"),
            &|_, _| Ok(true),
        )
        .unwrap();
        assert_eq!(found.files, vec![PathBuf::from(".venv/lib.py")]);
    }

    #[test]
    fn untracked_discovery_of_a_missing_path_finds_nothing() {
        let target = TempDir::new().unwrap();
        let found = untracked_files_below(
            target.path(),
            &CheckoutScope::default(),
            Path::new("missing/file"),
            &ignore_venv,
        )
        .unwrap();
        assert_eq!(found, Untracked::default());
    }

    #[test]
    fn a_nested_repository_is_content_that_blocks_disposal_without_being_entered() {
        let target = target_with_nested_repository();
        let scope = CheckoutScope::default();
        assert!(has_owned_content(target.path(), &scope).unwrap());
        assert!(has_unowned_content(target.path(), &scope).unwrap());
        // The raw inventory lists the nested directory but nothing inside it.
        let listed: Vec<_> = walk_target(target.path(), &scope, true)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path.strip_prefix(target.path()).unwrap().to_path_buf())
            .collect();
        assert!(listed.contains(&PathBuf::from("clone")));
        assert!(!listed.contains(&PathBuf::from("clone/file.txt")));
        assert!(!listed.contains(&PathBuf::from("worktree/file.txt")));
    }

    #[test]
    fn staged_baseline_keeps_source_only_changes_out_of_the_target_baseline() {
        let blob = |byte: u8| (Oid::from_bytes(&[byte; 20]).unwrap(), 0o100644);
        let entries = |items: &[(&str, u8)]| -> BTreeMap<PathBuf, (Oid, i32)> {
            items
                .iter()
                .map(|(path, byte)| (PathBuf::from(path), blob(*byte)))
                .collect()
        };
        // `new` and `moved` came from later source commits; `staged` is a user edit
        // and `gone` is a staged deletion; `converged` was edited to match the source.
        let base = entries(&[("moved", 1), ("staged", 1), ("gone", 1), ("converged", 1)]);
        let head = entries(&[
            ("new", 2),
            ("moved", 2),
            ("staged", 1),
            ("gone", 1),
            ("converged", 2),
        ]);
        let index = entries(&[("new", 2), ("moved", 2), ("staged", 3), ("converged", 2)]);
        let local = entries(&[("moved", 1), ("staged", 3), ("converged", 2)]);
        let baseline = staged_baseline(&base, &head, &index, &local);
        assert_eq!(
            baseline,
            entries(&[("moved", 1), ("staged", 3), ("converged", 2)])
        );
        assert!(entry_changes(&baseline, &local).is_empty());
    }

    #[test]
    fn hash_file_matches_the_committed_blob_oid() {
        let src_td = TempDir::new().unwrap();
        src_td.child("file.txt").write_str("hello").unwrap();
        let repo = init_committed_repo(src_td.path());

        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        let entry = head_tree.get_path(Path::new("file.txt")).unwrap();

        let disk_oid = hash_file(&src_td.path().join("file.txt")).unwrap();
        assert_eq!(disk_oid, entry.id());
    }

    #[test]
    fn tracked_blobs_lists_every_nested_file_relative_to_the_subtree() {
        let src_td = TempDir::new().unwrap();
        src_td.child("sub/a.txt").write_str("a").unwrap();
        src_td.child("sub/nested/b.txt").write_str("b").unwrap();
        src_td.child("other.txt").write_str("other").unwrap();
        let repo = init_committed_repo(src_td.path());

        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        let subtree = managed_subtree(&repo, &head_tree, Path::new("sub")).unwrap();
        let blobs = tracked_blobs(&subtree).unwrap();

        assert_eq!(blobs.len(), 2);
        assert!(blobs.contains_key(&PathBuf::from("a.txt")));
        assert!(blobs.contains_key(&PathBuf::from("nested/b.txt")));
    }

    #[test]
    fn apply_tree_diff_overwrites_a_file_already_present_with_different_content() {
        // The scenario `over sync`'s fast-forward hits: `target` already
        // has the file from an earlier materialization, and the source
        // moved it to different content — this must always win, unlike
        // `checkout_subtree`'s own `git2::checkout_tree`-based approach,
        // which proved unreliable at overwriting an already-present file
        // (see this function's own doc comment).
        let src_td = TempDir::new().unwrap();
        src_td.child("a.txt").write_str("original").unwrap();
        let repo = init_committed_repo(src_td.path());
        let from_tree = repo.head().unwrap().peel_to_tree().unwrap();

        fs::write(src_td.path().join("a.txt"), "advanced").unwrap();
        fs::write(src_td.path().join("b.txt"), "new file").unwrap();
        {
            let sig = Signature::now("Test", "test@test.com").unwrap();
            let mut index = repo.index().unwrap();
            index
                .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            index.write().unwrap();
            let tree_id = index.write_tree().unwrap();
            let tree = repo.find_tree(tree_id).unwrap();
            let parent = repo.head().unwrap().peel_to_commit().unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "advance", &tree, &[&parent])
                .unwrap();
        }
        let to_tree = repo.head().unwrap().peel_to_tree().unwrap();

        // `target` already has the pre-advance content materialized.
        let target_td = TempDir::new().unwrap();
        checkout_subtree(&repo, &from_tree, target_td.path()).unwrap();
        assert_eq!(
            fs::read_to_string(target_td.path().join("a.txt")).unwrap(),
            "original"
        );

        apply_tree_diff(&repo, target_td.path(), &from_tree, &to_tree).unwrap();

        assert_eq!(
            fs::read_to_string(target_td.path().join("a.txt")).unwrap(),
            "advanced"
        );
        assert_eq!(
            fs::read_to_string(target_td.path().join("b.txt")).unwrap(),
            "new file"
        );
    }

    #[test]
    fn apply_tree_diff_removes_a_file_deleted_upstream() {
        let src_td = TempDir::new().unwrap();
        src_td.child("a.txt").write_str("a").unwrap();
        src_td.child("b.txt").write_str("b").unwrap();
        let repo = init_committed_repo(src_td.path());
        let from_tree = repo.head().unwrap().peel_to_tree().unwrap();

        fs::remove_file(src_td.path().join("b.txt")).unwrap();
        {
            let sig = Signature::now("Test", "test@test.com").unwrap();
            let mut index = repo.index().unwrap();
            index.remove_all(["b.txt"].iter(), None).unwrap();
            index.write().unwrap();
            let tree_id = index.write_tree().unwrap();
            let tree = repo.find_tree(tree_id).unwrap();
            let parent = repo.head().unwrap().peel_to_commit().unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "remove b", &tree, &[&parent])
                .unwrap();
        }
        let to_tree = repo.head().unwrap().peel_to_tree().unwrap();

        let target_td = TempDir::new().unwrap();
        checkout_subtree(&repo, &from_tree, target_td.path()).unwrap();
        assert!(target_td.path().join("b.txt").exists());

        apply_tree_diff(&repo, target_td.path(), &from_tree, &to_tree).unwrap();

        assert!(!target_td.path().join("b.txt").exists());
        assert!(target_td.path().join("a.txt").exists());
    }

    #[test]
    fn apply_tree_diff_removing_an_already_missing_file_is_a_no_op() {
        // The `NotFound` arm: a file the tree says should disappear but
        // that's already gone from `target` (e.g. the user deleted it
        // themselves) must never be treated as an error.
        let src_td = TempDir::new().unwrap();
        src_td.child("a.txt").write_str("a").unwrap();
        src_td.child("b.txt").write_str("b").unwrap();
        let repo = init_committed_repo(src_td.path());
        let from_tree = repo.head().unwrap().peel_to_tree().unwrap();

        fs::remove_file(src_td.path().join("b.txt")).unwrap();
        {
            let sig = Signature::now("Test", "test@test.com").unwrap();
            let mut index = repo.index().unwrap();
            index.remove_all(["b.txt"].iter(), None).unwrap();
            index.write().unwrap();
            let tree_id = index.write_tree().unwrap();
            let tree = repo.find_tree(tree_id).unwrap();
            let parent = repo.head().unwrap().peel_to_commit().unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "remove b", &tree, &[&parent])
                .unwrap();
        }
        let to_tree = repo.head().unwrap().peel_to_tree().unwrap();

        let target_td = TempDir::new().unwrap();
        checkout_subtree(&repo, &from_tree, target_td.path()).unwrap();
        // Already gone at `target` before `apply_tree_diff` even runs.
        fs::remove_file(target_td.path().join("b.txt")).unwrap();

        apply_tree_diff(&repo, target_td.path(), &from_tree, &to_tree).unwrap();

        assert!(target_td.path().join("a.txt").exists());
    }

    #[test]
    fn diff_target_against_tree_reports_everything_deleted_when_target_is_entirely_missing() {
        let src_td = TempDir::new().unwrap();
        src_td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(src_td.path());
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        let tracked = tracked_blobs(&head_tree).unwrap();

        let dst_td = TempDir::new().unwrap();
        let missing_target = dst_td.path().join("does-not-exist");

        let changes = diff_target_against_tree(&missing_target, &tracked).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, FileChangeKind::Deleted);
    }

    #[cfg(unix)]
    #[test]
    fn commit_changes_preserves_an_executable_bit_for_a_newly_added_file() {
        use std::os::unix::fs::PermissionsExt;

        let src_td = TempDir::new().unwrap();
        src_td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(src_td.path());

        let target_td = TempDir::new().unwrap();
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        checkout_subtree(&repo, &head_tree, target_td.path()).unwrap();
        let script = target_td.path().join("run.sh");
        fs::write(&script, "#!/bin/sh\necho hi\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let changes = vec![FileChange {
            path: PathBuf::from("run.sh"),
            kind: FileChangeKind::Added,
            local_oid: Some(hash_file(&script).unwrap()),
            local_mode: Some(0o100755),
        }];
        let commit_oid = commit_changes(
            &repo,
            Path::new(""),
            target_td.path(),
            &changes,
            "add script",
        )
        .unwrap();

        let commit = repo.find_commit(commit_oid).unwrap();
        let tree = commit.tree().unwrap();
        let entry = tree.get_path(Path::new("run.sh")).unwrap();
        assert_eq!(entry.filemode(), i32::from(git2::FileMode::BlobExecutable));
    }

    #[test]
    fn commit_changes_removes_a_locally_deleted_file() {
        let src_td = TempDir::new().unwrap();
        src_td.child("a.txt").write_str("a").unwrap();
        src_td.child("b.txt").write_str("b").unwrap();
        let repo = init_committed_repo(src_td.path());

        let target_td = TempDir::new().unwrap();
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        checkout_subtree(&repo, &head_tree, target_td.path()).unwrap();
        fs::remove_file(target_td.path().join("b.txt")).unwrap();

        let changes = vec![FileChange {
            path: PathBuf::from("b.txt"),
            kind: FileChangeKind::Deleted,
            local_oid: None,
            local_mode: None,
        }];
        let commit_oid =
            commit_changes(&repo, Path::new(""), target_td.path(), &changes, "remove b").unwrap();

        let commit = repo.find_commit(commit_oid).unwrap();
        let tree = commit.tree().unwrap();
        assert!(tree.get_path(Path::new("b.txt")).is_err());
        assert!(tree.get_path(Path::new("a.txt")).is_ok());
    }

    #[test]
    fn checkout_subtree_resolves_a_relative_target_correctly() {
        // Regression test: libgit2's `target_dir` checkout silently failed
        // to create nested directories when given a relative path (only
        // reproducible with a *subtree* checkout — the root-only tests
        // above happened not to hit it). `checkout_subtree` canonicalizes
        // first specifically to guard against this.
        let src_td = TempDir::new().unwrap();
        let ov = src_td.child("myov");
        ov.create_dir_all().unwrap();
        ov.child("profile.sh").write_str("export FOO=bar").unwrap();
        ov.child("sub/nested.txt")
            .write_str("nested content")
            .unwrap();
        let repo = init_committed_repo(src_td.path());

        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        let subtree = managed_subtree(&repo, &head_tree, Path::new("myov")).unwrap();

        let dst_td = TempDir::new().unwrap();
        // Relative to the current directory, not absolute — each nextest
        // test runs in its own process, so changing it here doesn't affect
        // other tests.
        std::env::set_current_dir(dst_td.path().parent().unwrap()).unwrap();
        let relative_target = PathBuf::from(dst_td.path().file_name().unwrap());

        checkout_subtree(&repo, &subtree, &relative_target).unwrap();

        assert!(dst_td.path().join("profile.sh").exists());
        assert!(dst_td.path().join("sub/nested.txt").exists());
    }

    #[test]
    fn base_tree_falls_back_to_head_when_no_base_oid_recorded() {
        let src_td = TempDir::new().unwrap();
        src_td.child("file.txt").write_str("hello").unwrap();
        let repo = init_committed_repo(src_td.path());

        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        let tree = base_tree(&repo, None).unwrap();
        assert_eq!(tree.id(), head_tree.id());
    }

    #[test]
    fn diff_target_against_tree_detects_modified_and_deleted_and_never_lists_untracked_files() {
        let src_td = TempDir::new().unwrap();
        src_td.child("a.txt").write_str("a").unwrap();
        src_td.child("b.txt").write_str("b").unwrap();
        src_td.child("c.txt").write_str("c").unwrap();
        let repo = init_committed_repo(src_td.path());
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        let tracked = tracked_blobs(&head_tree).unwrap();

        let dst_td = TempDir::new().unwrap();
        dst_td.child("a.txt").write_str("a").unwrap(); // unchanged
        dst_td.child("b.txt").write_str("changed").unwrap(); // modified
        // c.txt deliberately absent -> deleted
        // An untracked file is not the overlay's content, so it is never listed.
        dst_td.child("new.txt").write_str("new").unwrap();

        let changes = diff_target_against_tree(dst_td.path(), &tracked).unwrap();
        let summary: Vec<_> = changes.iter().map(|c| (c.path.clone(), c.kind)).collect();
        assert_eq!(
            summary,
            vec![
                (PathBuf::from("b.txt"), FileChangeKind::Modified),
                (PathBuf::from("c.txt"), FileChangeKind::Deleted),
            ]
        );
        // Every non-`Deleted` change carries the on-disk file's current
        // blob oid, computed once, reusable without re-hashing.
        for change in &changes {
            match change.kind {
                FileChangeKind::Deleted => assert!(change.local_oid.is_none()),
                _ => assert!(change.local_oid.is_some()),
            }
        }
    }

    #[test]
    fn diff_target_against_tree_is_empty_when_nothing_changed() {
        let src_td = TempDir::new().unwrap();
        src_td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(src_td.path());
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        let tracked = tracked_blobs(&head_tree).unwrap();

        let dst_td = TempDir::new().unwrap();
        dst_td.child("a.txt").write_str("a").unwrap();

        assert!(
            diff_target_against_tree(dst_td.path(), &tracked)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn base_tree_resolves_an_explicit_recorded_oid() {
        let src_td = TempDir::new().unwrap();
        src_td.child("file.txt").write_str("hello").unwrap();
        let repo = init_committed_repo(src_td.path());
        let head_oid = repo.head().unwrap().peel_to_commit().unwrap().id();

        let tree = base_tree(&repo, Some(&head_oid.to_string())).unwrap();
        assert_eq!(tree.id(), repo.head().unwrap().peel_to_tree().unwrap().id());
    }

    fn commit_all(repo: &Repository, message: &str) {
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

    #[test]
    fn commits_between_counts_commits_reachable_only_from_to() {
        let td = TempDir::new().unwrap();
        td.child("a.txt").write_str("a").unwrap();
        let repo = init_committed_repo(td.path());
        let base = repo.head().unwrap().peel_to_commit().unwrap().id();

        fs::write(td.path().join("a.txt"), "aa").unwrap();
        commit_all(&repo, "second");
        fs::write(td.path().join("a.txt"), "aaa").unwrap();
        commit_all(&repo, "third");
        let head = repo.head().unwrap().peel_to_commit().unwrap().id();

        assert_eq!(commits_between(&repo, base, head).unwrap(), 2);
        assert_eq!(commits_between(&repo, head, head).unwrap(), 0);
    }
}
