//! What virtual checkouts have staged, kept apart from the source repository's index.
//!
//! Staging in the source index made `git status` there report changes to files nobody
//! had modified. Over records its own staging under a per-worktree ref instead: a
//! commit holding the staged view, whose parent holds the source index it was made
//! against. The difference between the two is what Over staged; applying it on top of
//! the current source index gives the view every virtual checkout command reads.
//! Trees behind a ref also survive `git gc`, which a private index file would not.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use git2::{Index, Oid, Signature, Time, Tree};

use super::source::Source;

use crate::actions::git::index::{IndexLock, IndexSnapshot, read_index};

const REF: &str = "refs/worktree/over/staged";

/// Staging for a tracked branch that does not own `host/<hostname>`.
fn staged_reference(repo: &Source) -> String {
    match repo.suffix() {
        Some(branch) => format!("{REF}-on/{branch}"),
        None => REF.to_owned(),
    }
}

fn directory(repo: &Source) -> PathBuf {
    match repo.suffix() {
        Some(branch) => repo.private_directory(branch),
        None => repo.path().join("over"),
    }
}

/// Where writers publish the view. Only meaningful after [`begin`].
pub(crate) fn path(repo: &Source) -> PathBuf {
    directory(repo).join("index")
}

/// Make `repo.index()` return the staged view, without writing anything.
///
/// A repository where nothing was ever staged keeps its own index. The view is held
/// in memory, so a writer that forgot [`begin`] fails instead of touching the source.
pub(crate) fn attach(repo: &Source) -> Result<()> {
    // A deleted tracked branch must not stop `over switch` from replacing it; whatever
    // reads the branch reports it.
    if !repo.follows_head() && repo.upstream().is_err() {
        return Ok(());
    }
    let delta = delta(repo)?;
    if delta.is_none()
        && repo.follows_head()
        && super::host::position(repo).ok() == Some(super::host::Position::Integrated)
    {
        return Ok(());
    }
    let mut view = Index::new()?;
    for entry in baseline(repo)?.iter() {
        view.add(&entry)?;
    }
    if let Some(delta) = delta {
        apply(&mut view, delta)?;
    }
    repo.set_index(&mut view)?;
    Ok(())
}

/// Write the staged view to [`path`] and make `repo.index()` return it, for a command
/// that is about to change staging. A preview uses [`write_view`] instead.
pub(crate) fn begin(repo: &Source) -> Result<()> {
    let destination = path(repo);
    let directory = destination.parent().context("staging path has no parent")?;
    fs::create_dir_all(directory)
        .with_context(|| format!("failed to create directory {}", directory.display()))?;
    // Built privately first: the destination must never hold a half-applied view.
    let temporary = tempfile::tempdir_in(directory)?;
    let built = temporary.path().join("index");
    // Read before building, so a change racing with the build is still noticed.
    let base = source_state(repo)?;
    write_view(repo, &built)?;
    match base {
        Some(bytes) => fs::write(base_path(repo), bytes)?,
        None => {
            if base_path(repo).try_exists()? {
                fs::remove_file(base_path(repo))?;
            }
        }
    }
    // A writer that already read the file compares its bytes again before publishing,
    // so an identical view must not be rewritten.
    let unchanged = destination.try_exists()?
        && IndexSnapshot::read(&destination)? == IndexSnapshot::read(&built)?;
    if !unchanged {
        fs::rename(&built, &destination)
            .with_context(|| format!("failed to write '{}'", destination.display()))?;
    }
    repo.set_index(&mut Index::open(&destination)?)?;
    Ok(())
}

/// Write the staged view as an index file at `destination`, leaving the repository alone.
pub(crate) fn write_view(repo: &Source, destination: &Path) -> Result<()> {
    let mut view = Index::open(destination)?;
    view.clear()?;
    for entry in baseline(repo)?.iter() {
        view.add(&entry)?;
    }
    if let Some(delta) = delta(repo)? {
        apply(&mut view, delta)?;
    }
    view.write()?;
    Ok(())
}

fn base_path(repo: &Source) -> PathBuf {
    directory(repo).join("source")
}

/// What the view is built on: the source index for the checked-out branch, the tip of
/// any other branch.
fn source_state(repo: &Source) -> Result<Option<Vec<u8>>> {
    if repo.follows_head() {
        return read_index(&repo.path().join("index"));
    }
    Ok(Some(repo.upstream()?.id().to_string().into_bytes()))
}

/// Fail when the source index no longer holds what the view was built on: recording the
/// view then would stage a reversal of whatever changed it.
pub(crate) fn ensure_current(repo: &Source) -> Result<()> {
    let unchanged = if repo.follows_head() {
        IndexSnapshot::read(&repo.path().join("index"))? == IndexSnapshot::read(&base_path(repo))?
    } else {
        source_state(repo)? == read_index(&base_path(repo))?
    };
    ensure!(unchanged, "source index changed during staging; retry");
    Ok(())
}

/// Record what [`path`] now holds as Over's staging.
pub(crate) fn record(repo: &Source) -> Result<()> {
    ensure_current(repo)?;
    let mut view = Index::open(&path(repo))?;
    let mut base = baseline(repo)?;
    // Unmerged paths have no tree representation and are never staged by Over.
    ensure!(
        !view.has_conflicts() && !base.has_conflicts(),
        "source index has unresolved conflicts"
    );
    let view = view.write_tree_to(repo)?;
    let base = base.write_tree_to(repo)?;
    if view == base {
        return clear(repo);
    }
    // A fixed signature: this commit is bookkeeping and must not need a Git identity.
    let signature = Signature::new("over", "over@localhost", &Time::new(0, 0))?;
    let parent = repo.find_commit(repo.commit(
        None,
        &signature,
        &signature,
        "over: source index",
        &repo.find_tree(base)?,
        &[],
    )?)?;
    let staged = repo.commit(
        None,
        &signature,
        &signature,
        "over: staged",
        &repo.find_tree(view)?,
        &[&parent],
    )?;
    repo.reference(&staged_reference(repo), staged, true, "over staging")?;
    // Checking out another branch with Git must not move this staging to that branch.
    if repo.suffix().is_some() {
        repo.record_host_owner()?;
    }
    Ok(())
}

/// Drop what was staged for `paths`, now that `commit` holds them.
pub(crate) fn release(repo: &Source, commit: Oid, paths: &[PathBuf]) -> Result<()> {
    let tree = repo.find_commit(commit)?.tree()?;
    begin(repo)?;
    let mut view = Index::open(&self::path(repo))?;
    take(&mut view, &tree, paths)?;
    view.write()?;
    record(repo)
}

/// Unstage `paths` from the source index held by `lock` too, keeping the recorded view.
/// Entries staged there, by Git or before Over kept its own staging, would otherwise
/// stay behind after `over restore --staged`.
pub(crate) fn unstage_source(repo: &Source, lock: &mut IndexLock, paths: &[PathBuf]) -> Result<()> {
    // The source index belongs to the checked-out branch.
    if !repo.follows_head() {
        return Ok(());
    }
    let index_path = repo.path().join("index");
    let temporary = tempfile::tempdir_in(repo.path())?;
    let copy = temporary.path().join("index");
    if let Some(bytes) = read_index(&index_path)? {
        fs::write(&copy, bytes)?;
    }
    let mut index = Index::open(&copy)?;
    if !take(&mut index, &repo.head()?.peel_to_tree()?, paths)? {
        return Ok(());
    }
    index.write()?;
    let bytes = fs::read(&copy)?;
    lock.replace_while_locked(&index_path, &bytes)?;
    fs::write(base_path(repo), bytes)?;
    record(repo)
}

/// Drop what was staged for `paths`, so they read as the source index has them.
pub(crate) fn forget(repo: &Source, paths: &[PathBuf]) -> Result<()> {
    if revision(repo)?.is_none() {
        return Ok(());
    }
    begin(repo)?;
    let source = baseline(repo)?;
    let mut view = Index::open(&path(repo))?;
    for path in paths {
        match source.get_path(path, 0) {
            Some(current) => view.add(&current)?,
            None => {
                if view.get_path(path, 0).is_some() {
                    view.remove_path(path)?;
                }
            }
        }
    }
    view.write()?;
    record(repo)
}

/// Make `paths` in `index` match `tree`, and say whether anything had to change.
fn take(index: &mut Index, tree: &Tree<'_>, paths: &[PathBuf]) -> Result<bool> {
    let mut changed = false;
    for path in paths {
        let current = index.get_path(path, 0).map(|entry| (entry.id, entry.mode));
        match tree.get_path(path) {
            Ok(committed) => {
                let wanted = (committed.id(), committed.filemode() as u32);
                if current != Some(wanted) {
                    index.add(&crate::utils::index_entry(
                        super::git::encode_index_path(path)?,
                        wanted.0,
                        wanted.1,
                    ))?;
                    changed = true;
                }
            }
            Err(error) if error.code() == git2::ErrorCode::NotFound => {
                if current.is_some() {
                    index.remove_path(path)?;
                    changed = true;
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(changed)
}

/// The paths Over holds staged changes for.
pub(crate) fn staged_paths(repo: &Source) -> Result<Vec<PathBuf>> {
    delta(repo)?
        .unwrap_or_default()
        .iter()
        .map(|(path, _)| path_from(path))
        .collect()
}

/// Identifies the recorded staging, so callers can tell that it changed under them.
pub(crate) fn revision(repo: &Source) -> Result<Option<Oid>> {
    match repo.refname_to_id(&staged_reference(repo)) {
        Ok(oid) => Ok(Some(oid)),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn clear(repo: &Source) -> Result<()> {
    match repo.find_reference(&staged_reference(repo)) {
        Ok(mut reference) => reference.delete()?,
        Err(error) if error.code() == git2::ErrorCode::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

/// The source index as it is on disk, ignoring any view attached to `repo`.
fn source(repo: &Source) -> Result<Index> {
    if !repo.follows_head() {
        let mut index = Index::new()?;
        index.read_tree(&repo.upstream()?.tree()?)?;
        return Ok(index);
    }
    let path = repo.path().join("index");
    if !path.try_exists()? {
        return Ok(Index::new()?);
    }
    Ok(Index::open(&path)?)
}

/// The source index, with the commits only the host branch holds applied on top.
fn baseline(repo: &Source) -> Result<Index> {
    let mut index = source(repo)?;
    // An unborn branch has no host commits to apply.
    let Ok(head) = repo.upstream() else {
        // A missing tracked branch is reported by the command that reads it.
        return Ok(index);
    };
    let tip = super::host::tip(repo)?;
    if tip.id() == head.id() {
        return Ok(index);
    }
    let base = repo.find_commit(repo.merge_base(head.id(), tip.id())?)?;
    apply(&mut index, changes(repo, &base.tree()?, &tip.tree()?)?)?;
    Ok(index)
}

/// Staged changes by raw path; `None` is a staged deletion.
type Delta = Vec<(Vec<u8>, Option<(Oid, u32)>)>;

fn delta(repo: &Source) -> Result<Option<Delta>> {
    let Some(oid) = revision(repo)? else {
        return Ok(None);
    };
    let staged = repo.find_commit(oid)?;
    let base: Tree<'_> = staged.parent(0)?.tree()?;
    Ok(Some(changes(repo, &base, &staged.tree()?)?))
}

fn changes(repo: &Source, base: &Tree<'_>, new: &Tree<'_>) -> Result<Delta> {
    let diff = repo.diff_tree_to_tree(Some(base), Some(new), None)?;
    let mut delta = Delta::new();
    for change in diff.deltas() {
        let file = if change.status() == git2::Delta::Deleted {
            change.old_file()
        } else {
            change.new_file()
        };
        let path = file.path_bytes().context("staged entry has no path")?;
        delta.push((
            path.to_vec(),
            (change.status() != git2::Delta::Deleted).then(|| (file.id(), u32::from(file.mode()))),
        ));
    }
    Ok(delta)
}

fn apply(index: &mut Index, delta: Delta) -> Result<()> {
    // Deletions first: a staged file may replace a staged-away directory.
    for (path, _) in delta.iter().filter(|(_, staged)| staged.is_none()) {
        let path = path_from(path)?;
        if index.get_path(&path, 0).is_some() {
            index.remove_path(&path)?;
        }
    }
    for (path, staged) in delta {
        if let Some((oid, mode)) = staged {
            index.add(&crate::utils::index_entry(path, oid, mode))?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn path_from(bytes: &[u8]) -> Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    Ok(Path::new(std::ffi::OsStr::from_bytes(bytes)).to_path_buf())
}

#[cfg(not(unix))]
fn path_from(bytes: &[u8]) -> Result<PathBuf> {
    Ok(Path::new(std::str::from_utf8(bytes)?).to_path_buf())
}
