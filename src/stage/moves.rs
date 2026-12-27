//! Move tracked checkout files and stage the rename in Over's staged view, as `git mv` does.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};

use super::{acquire_paths, checkout_entries, owns, prepare_index};
use crate::desired::{DesiredEntry, DesiredTree, Provenance};
use crate::exec::Ctx;
use crate::materialize::virtual_checkout::{git, snapshot, staging, state};
use crate::overlays::{Overlay, mapping};

/// One file renamed in the checkout, with the paths that file has in the target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rename {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// Spell `path` as the checkout that holds it does.
///
/// A symlinked directory above the target, such as `/var` on macOS, gives one file two
/// spellings: the current directory reports the resolved one, `apply` recorded the other.
fn as_recorded(entries: &[DesiredEntry], path: &Path) -> PathBuf {
    if entries.iter().any(|entry| path.starts_with(&entry.target)) {
        return path.to_path_buf();
    }
    // Only the parent is resolved, so that a symlink being moved stays itself.
    let resolved = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => mapping::physical(parent).map(|parent| parent.join(name)),
        _ => mapping::physical(path),
    };
    let Ok(resolved) = resolved else {
        return path.to_path_buf();
    };
    entries
        .iter()
        .find_map(|entry| {
            let target = mapping::physical(&entry.target).ok()?;
            let relative = resolved.strip_prefix(target).ok()?;
            Some(entry.target.join(relative))
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// What was done, or with `--dry-run` what would be done.
pub(crate) fn run_blocking(
    ctx: &Ctx,
    overlay: &Overlay,
    sources: &[PathBuf],
    destination: &Path,
) -> Result<Vec<Rename>> {
    let has_checkouts = DesiredTree::build_own(ctx, overlay)?
        .entries()
        .iter()
        .any(|entry| entry.intent.is_virtual_checkout());
    ensure!(
        has_checkouts,
        "overlay '{}' has no virtual checkout; `over mv` only moves checkout files",
        overlay.name
    );
    // The same ownership lock `over add` takes: a claim for the new path must not race another
    // command that is acquiring paths in the same checkout.
    let _ownership = if ctx.dry_run {
        None
    } else {
        Some(state::mutation_guard()?)
    };

    let tree = DesiredTree::build_own(ctx, overlay)?;
    let recorded = state::state_file()?.inspect_blocking()?;
    let mut entries = Vec::new();
    for entry in tree
        .entries()
        .iter()
        .filter(|entry| entry.intent.is_virtual_checkout())
    {
        if state::record_in_snapshot(&recorded, entry)?.is_some() {
            entries.push(entry.clone());
        }
    }
    ensure!(
        !entries.is_empty(),
        "no checkout of overlay '{}'; run over apply first",
        overlay.name
    );

    let sources: Vec<PathBuf> = sources
        .iter()
        .map(|path| as_recorded(&entries, path))
        .collect();
    let sources = sources.as_slice();
    let destination = as_recorded(&entries, destination);
    let destination = destination.as_path();

    let owner = owning_entry(&entries, sources)?;
    let routing = overlay.resolve_mappings(ctx)?;
    let policy = crate::overlays::ignore::SourcePolicy::new(&ctx.repository.root, overlay)?;

    // Everything is inspected through the entry that owns the sources, so a replaced checkout
    // root or a privileged path is read the way the rest of the checkout is.
    let entry = entries[owner].clone();
    let Provenance::Overlay {
        source,
        default_branch,
        ..
    } = &entry.provenance
    else {
        unreachable!("only entries tracked in the overlay tree (Provenance::Overlay) get here")
    };
    let record = state::record_for_entry(&entry)?.with_context(|| {
        format!(
            "no checkout at '{}'; run over apply first",
            entry.target.display()
        )
    })?;
    ensure!(
        !record.initializing,
        "checkout initialization was interrupted; rerun over apply before moving files"
    );
    let (repo, managed) = git::discover_source(source, default_branch.as_deref())?;
    repo.ensure_safe_to_record()?;
    if !ctx.dry_run {
        staging::begin(&repo)?;
    }
    let original = crate::actions::git::index::read_index(&staging::path(&repo))?;
    let mut index = repo.index()?;
    ensure!(
        !index.has_conflicts(),
        "source index has unresolved conflicts"
    );
    let head = git::base_tree(&repo, None)?;
    // Also fails when the checkout is behind its source, so a rename never lands on stale content.
    let tracked = checkout_entries(&entry, &record, &repo, &managed)?;
    let scope = entry.intent.checkout_scope();

    let destination_is_directory =
        inspect(&entry, destination)?.is_some_and(|metadata| metadata.is_dir());
    ensure!(
        sources.len() == 1 || destination_is_directory,
        "destination '{}' is not a directory",
        destination.display()
    );

    // Pair every file with its new path before anything changes.
    let mut renames = Vec::new();
    let mut directories = Vec::new();
    for source in sources {
        let base = if destination_is_directory {
            destination.join(source.file_name().context("source has no file name")?)
        } else {
            destination.to_path_buf()
        };
        ensure!(
            base.starts_with(&entry.target),
            "destination '{}' is outside the checkout '{}'",
            base.display(),
            entry.target.display()
        );
        let metadata = inspect(&entry, source)?
            .with_context(|| format!("cannot move '{}': it does not exist", source.display()))?;
        if metadata.is_dir() {
            ensure!(
                !base.starts_with(source),
                "cannot move '{}' into itself",
                source.display()
            );
            ensure!(
                inspect(&entry, &base)?.is_none(),
                "destination '{}' already exists",
                base.display()
            );
            let from_relative = source.strip_prefix(&entry.target)?;
            let before = renames.len();
            for indexed in index.iter() {
                let Some(relative) = git::relative_index_path(&indexed.path, &managed)? else {
                    continue;
                };
                if relative.strip_prefix(from_relative).is_err()
                    // Entries of a merge conflict (stage above zero) are not movable.
                    || indexed.flags & 0x3000 != 0
                    || !git::is_supported_mode(indexed.mode)
                    || !scope.owns_source(&relative)
                    || !scope.owns_target(&relative)
                {
                    continue;
                }
                let from = entry.target.join(&relative);
                // A tracked file that is already missing has nothing to move; its deletion
                // stays an unstaged change.
                if inspect(&entry, &from)?.is_none() {
                    continue;
                }
                let to = base.join(relative.strip_prefix(from_relative)?);
                renames.push(Rename { from, to });
            }
            ensure!(
                renames.len() > before,
                "'{}' has no tracked files owned by this checkout",
                source.display()
            );
            directories.push(source.clone());
        } else {
            ensure!(
                owns(&entry, source),
                "'{}' is not owned by this overlay's checkout",
                source.display()
            );
            let relative = source.strip_prefix(&entry.target)?;
            ensure!(
                index
                    .get_path(&managed.join(relative), 0)
                    .is_some_and(|indexed| git::is_supported_mode(indexed.mode)),
                "'{}' is not tracked by the checkout; run `over add` on it first",
                source.display()
            );
            // `git mv` does not create directories for a single file.
            let parent = base.parent().context("destination has no parent")?;
            ensure!(
                inspect(&entry, parent)?.is_some_and(|metadata| metadata.is_dir()),
                "destination directory '{}' does not exist",
                parent.display()
            );
            renames.push(Rename {
                from: source.clone(),
                to: base,
            });
        }
    }

    let mut seen = BTreeSet::new();
    let moving: BTreeSet<_> = renames.iter().map(|rename| &rename.from).collect();
    for rename in &renames {
        ensure!(
            seen.insert(&rename.to),
            "more than one file would be moved to '{}'",
            rename.to.display()
        );
        ensure!(
            !moving.contains(&rename.to),
            "'{}' is both a source and a destination",
            rename.to.display()
        );
    }

    // A destination that is not owned yet is acquired, as `over add` does for a named file.
    let destinations: Vec<_> = renames.iter().map(|rename| rename.to.clone()).collect();
    acquire_paths(
        ctx,
        overlay,
        &destinations,
        &mut entries,
        &mut BTreeSet::new(),
    )?;
    let acquired = &entries[owner];
    let scope = acquired.intent.checkout_scope();

    for rename in &renames {
        let from_relative = rename.from.strip_prefix(&entry.target)?;
        let to_relative = rename.to.strip_prefix(&entry.target)?;
        ensure!(
            owns(acquired, &rename.to)
                && scope.owns_source(to_relative)
                && scope.owns_target(to_relative),
            "'{}' is not owned by this overlay's checkout; select its owner explicitly",
            rename.to.display()
        );
        ensure!(
            !git::is_overlay_metadata(to_relative),
            "'{}' is control metadata",
            rename.to.display()
        );
        let logical = routing.logical_path_for(&rename.to)?;
        ensure!(
            policy.includes(&overlay.root.join(&logical), false),
            "'{}' is ignored or is control metadata",
            rename.to.display()
        );
        ensure!(
            !overlay.is_excluded(&source.strip_prefix(&overlay.root)?.join(to_relative)),
            "'{}' is excluded from the overlay",
            rename.to.display()
        );
        let from_source = managed.join(from_relative);
        let to_source = managed.join(to_relative);
        git::ensure_supported_path(&head, &index, &to_source)?;

        if let Some(metadata) = inspect(&entry, &rename.to)? {
            ensure!(
                !metadata.is_dir(),
                "destination '{}' is a directory",
                rename.to.display()
            );
            ensure!(
                ctx.force,
                "destination '{}' exists; use --force to overwrite it",
                rename.to.display()
            );
        }
        ensure!(
            ctx.force || index.get_path(&to_source, 0).is_none(),
            "destination '{}' is already tracked; use --force to replace it",
            rename.to.display()
        );

        // The source worktree is not touched, so it must already agree with HEAD or the index;
        // otherwise the staged rename would hide edits made there.
        for (relative, path) in [(from_relative, &from_source), (to_relative, &to_source)] {
            let worktree = snapshot::canonical_source_entry(&repo, path)?;
            let indexed = index
                .get_path(path, 0)
                .map(|item| (item.id, item.mode as i32));
            let head_entry = tracked.get(relative).copied();
            ensure!(
                git::entries_match(worktree, head_entry) || git::entries_match(worktree, indexed),
                "source file '{}' has unstaged edits",
                repo.workdir()
                    .context("source has no working directory")?
                    .join(path)
                    .display()
            );
        }
    }

    if ctx.dry_run {
        return Ok(renames);
    }

    // Rebuild the index in memory first, so the entry updates are checked before any file moves.
    for rename in &renames {
        let from = managed.join(rename.from.strip_prefix(&entry.target)?);
        let to = managed.join(rename.to.strip_prefix(&entry.target)?);
        let mut item = index
            .get_path(&from, 0)
            .with_context(|| format!("'{}' left the source index", from.display()))?;
        index.remove_path(&from)?;
        item.path = git::encode_index_path(&to)?;
        // The name length is stored in the flags, and the entry is at stage zero.
        item.flags = 0;
        index.add(&item)?;
    }

    state::reserve(acquired)?;
    let mut moved = Moved::new(&entry);
    if let Err(error) = moved.apply(&renames) {
        moved.rollback();
        return Err(error);
    }
    let published = prepare_index(&repo, &index, &original)
        .and_then(|(path, mut lock, bytes)| lock.publish(&path, &bytes))
        .and_then(|()| staging::record(&repo));
    if let Err(error) = published {
        moved.rollback();
        return Err(error.context("the source index was not updated; the files were moved back"));
    }
    moved.remove_empty_directories(&directories, &renames);
    Ok(renames)
}

/// The checkout holding every source; a move never crosses from one checkout to another.
fn owning_entry(entries: &[DesiredEntry], sources: &[PathBuf]) -> Result<usize> {
    let mut owner = None;
    for source in sources {
        let found = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                source.starts_with(&entry.target) && (owns(entry, source) || source.is_dir())
            })
            .max_by_key(|(_, entry)| entry.target.components().count())
            .map(|(position, _)| position)
            .with_context(|| {
                format!(
                    "'{}' is not owned by this overlay's checkout",
                    source.display()
                )
            })?;
        ensure!(
            owner.is_none_or(|owner| owner == found),
            "cannot move files from more than one checkout in a single command"
        );
        owner = Some(found);
    }
    owner.context("no source to move")
}

/// Look at a target path without following a link; absent paths are `None`.
fn inspect(entry: &DesiredEntry, path: &Path) -> Result<Option<fs::Metadata>> {
    let relative = path.strip_prefix(&entry.target).with_context(|| {
        format!(
            "'{}' is outside the checkout '{}'",
            path.display(),
            entry.target.display()
        )
    })?;
    match entry.access.child(relative).fs.metadata(path, false) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error)
            if matches!(
                error
                    .downcast_ref::<std::io::Error>()
                    .map(std::io::Error::kind),
                Some(std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Renames already made, so a later failure can put every file back.
struct Moved<'a> {
    entry: &'a DesiredEntry,
    done: Vec<Rename>,
    created: Vec<PathBuf>,
}

impl<'a> Moved<'a> {
    fn new(entry: &'a DesiredEntry) -> Self {
        Self {
            entry,
            done: Vec::new(),
            created: Vec::new(),
        }
    }

    fn apply(&mut self, renames: &[Rename]) -> Result<()> {
        for rename in renames {
            let parent = rename.to.parent().context("destination has no parent")?;
            // Directories the move creates are removed again if it is undone.
            let missing: Vec<_> = parent
                .ancestors()
                .take_while(|ancestor| ancestor.starts_with(&self.entry.target))
                .filter(|ancestor| inspect(self.entry, ancestor).ok().flatten().is_none())
                .map(Path::to_path_buf)
                .collect();
            let relative = parent.strip_prefix(&self.entry.target)?;
            self.entry
                .access
                .child(relative)
                .fs
                .create_dir_all(parent)?;
            self.created.extend(missing);
            let relative = rename.from.strip_prefix(&self.entry.target)?;
            self.entry
                .access
                .child(relative)
                .fs
                .rename(&rename.from, &rename.to)
                .with_context(|| {
                    format!(
                        "failed to move '{}' to '{}'",
                        rename.from.display(),
                        rename.to.display()
                    )
                })?;
            self.done.push(rename.clone());
        }
        Ok(())
    }

    /// Undo in reverse order. A failure here cannot be reported better than the original one,
    /// so it is logged and the remaining files are still restored.
    fn rollback(&mut self) {
        for rename in self.done.drain(..).rev() {
            let restored = rename
                .from
                .parent()
                .context("source has no parent")
                .and_then(|parent| {
                    let relative = parent.strip_prefix(&self.entry.target)?;
                    self.entry.access.child(relative).fs.create_dir_all(parent)
                })
                .and_then(|()| {
                    let relative = rename.to.strip_prefix(&self.entry.target)?;
                    self.entry
                        .access
                        .child(relative)
                        .fs
                        .rename(&rename.to, &rename.from)
                });
            if let Err(error) = restored {
                crate::ui::warn(format!(
                    "could not move '{}' back to '{}': {error:#}",
                    rename.to.display(),
                    rename.from.display()
                ));
            }
        }
        // Deepest first, so a directory is empty by the time its turn comes.
        let mut created = std::mem::take(&mut self.created);
        created.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
        for directory in created {
            let relative = directory.strip_prefix(&self.entry.target).ok();
            if let Some(relative) = relative {
                // A directory that is not empty holds something this move did not create.
                let _ = self.entry.access.child(relative).fs.remove_dir(&directory);
            }
        }
    }

    /// A directory move leaves the directories its files came from empty; remove those, but
    /// never one that still holds other files.
    fn remove_empty_directories(&self, roots: &[PathBuf], renames: &[Rename]) {
        let mut candidates = BTreeSet::new();
        for root in roots {
            candidates.insert(root.clone());
            for rename in renames
                .iter()
                .filter(|rename| rename.from.starts_with(root))
            {
                candidates.extend(
                    rename
                        .from
                        .ancestors()
                        .skip(1)
                        .take_while(|ancestor| ancestor.starts_with(root))
                        .map(Path::to_path_buf),
                );
            }
        }
        let mut candidates: Vec<_> = candidates.into_iter().collect();
        candidates.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
        for directory in candidates {
            if let Ok(relative) = directory.strip_prefix(&self.entry.target) {
                // Non-empty directories refuse removal, which is the check wanted here.
                let _ = self.entry.access.child(relative).fs.remove_dir(&directory);
            }
        }
    }
}
