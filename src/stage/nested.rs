//! Repositories nested in a checkout that an `over add` selection reaches.
//!
//! A directory holding `.git` is another repository's working tree: its own files
//! belong to its history, and the overlay may own only the files that repository
//! does not track (for example a project's `.config/mise.toml`). Whether to track
//! such a repository, and which of its untracked files to add, is the user's
//! decision, so this module only reports what is there; the command asks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use super::{GitIgnore, declared_repository_targets, is_nested_repository};
use crate::desired::DesiredTree;
use crate::exec::Ctx;
use crate::overlays::Overlay;

/// A nested repository and what the selection asks of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedRepository {
    /// The directory holding `.git` (the container directory of a bare worktree workspace).
    pub path: PathBuf,
    /// Whether the overlay already records it in its `git:` entries.
    pub declared: bool,
    /// Files inside it that the selection names, which are added without a question.
    pub files: Vec<PathBuf>,
    /// Directories inside it (or the repository itself) whose untracked files are offered.
    pub scan: Vec<PathBuf>,
}

impl NestedRepository {
    /// Whether `selection` is this repository's content, so it cannot be added as an
    /// ordinary selection.
    pub fn contains(&self, selection: &Path) -> bool {
        selection.starts_with(&self.path)
    }
}

/// Find the nested repositories the (physical) `selections` reach inside a virtual checkout.
pub fn discover(
    ctx: &Ctx,
    overlay: &Overlay,
    selections: &[PathBuf],
) -> Result<Vec<NestedRepository>> {
    let tree = DesiredTree::build_own(ctx, overlay)?;
    let routing = overlay.resolve_mappings(ctx)?;
    let policy = crate::overlays::ignore::SourcePolicy::new(&ctx.repository.root, overlay)?;
    let git_ignore = GitIgnore::open(&ctx.repository.root);
    let declared = declared_repository_targets(overlay, &routing);
    let checkouts: Vec<PathBuf> = tree
        .entries()
        .iter()
        .filter(|entry| entry.intent.is_virtual_checkout())
        .map(|entry| entry.target.clone())
        .collect();
    let mut found: BTreeMap<PathBuf, NestedRepository> = BTreeMap::new();
    for selection in selections {
        let logical = routing.logical_path_for(selection)?;
        let selection = routing.target_for(&logical);
        let Some(checkout) = checkouts
            .iter()
            .filter(|target| selection.starts_with(target))
            .max_by_key(|target| target.components().count())
        else {
            continue;
        };
        // The outermost repository below the checkout owns everything inside it.
        let enclosing = selection
            .ancestors()
            .take_while(|ancestor| *ancestor != checkout.as_path())
            .filter(|ancestor| ancestor.join(".git").symlink_metadata().is_ok())
            .last()
            .map(Path::to_path_buf);
        if let Some(repository) = enclosing {
            let entry = record(&mut found, &declared, repository);
            if selection.is_dir() {
                entry.scan.push(selection);
            } else {
                entry.files.push(selection);
            }
            continue;
        }
        if !selection.is_dir() {
            continue;
        }
        for item in walkdir::WalkDir::new(&selection)
            .min_depth(1)
            .into_iter()
            .filter_entry(|item| {
                if is_nested_repository(item) {
                    return true;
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
            if is_nested_repository(&item) {
                record(&mut found, &declared, item.path().to_path_buf())
                    .scan
                    .push(item.into_path());
            }
        }
    }
    Ok(found.into_values().collect())
}

fn record<'a>(
    found: &'a mut BTreeMap<PathBuf, NestedRepository>,
    declared: &std::collections::BTreeSet<PathBuf>,
    path: PathBuf,
) -> &'a mut NestedRepository {
    found
        .entry(path.clone())
        .or_insert_with(|| NestedRepository {
            declared: declared.contains(&path),
            path,
            files: Vec::new(),
            scan: Vec::new(),
        })
}

/// Files below the repository's scan roots that the repository does not track and its own
/// ignore rules do not hide, and that the overlay does not already own.
pub fn untracked_files(
    ctx: &Ctx,
    overlay: &Overlay,
    repository: &NestedRepository,
) -> Result<Vec<PathBuf>> {
    let routing = overlay.resolve_mappings(ctx)?;
    let policy = crate::overlays::ignore::SourcePolicy::new(&ctx.repository.root, overlay)?;
    let git_ignore = GitIgnore::open(&ctx.repository.root);
    let repo = git2::Repository::open(&repository.path)
        .with_context(|| format!("failed to open '{}'", repository.path.display()))?;
    let roots: Vec<&Path> = if repository.scan.is_empty() {
        vec![repository.path.as_path()]
    } else {
        repository.scan.iter().map(PathBuf::as_path).collect()
    };
    let mut candidates = Vec::new();
    if repo.workdir().is_some() {
        // The repository's own `.gitignore` files and `info/exclude` apply. The user's global
        // ignore file does not: it hides personal files such as a project's `mise.toml`,
        // which are exactly what an overlay manages.
        let index = repo.index()?;
        // The repository's directory in the caller's path form. libgit2's own working
        // directory is resolved (`/var` becomes `/private/var` on macOS), so paths built
        // from the selection would not sit below it and every file would look untracked.
        let workdir = repository.path.clone();
        for root in &roots {
            let walker = ignore::WalkBuilder::new(root)
                .hidden(false)
                .git_global(false)
                .git_ignore(true)
                .git_exclude(true)
                .filter_entry({
                    let root = root.to_path_buf();
                    move |item| {
                        // Another repository's files, and Git's own, are not this one's to add.
                        item.file_name() != ".git"
                            && !(item.path() != root
                                && item.path().is_dir()
                                && item.path().join(".git").symlink_metadata().is_ok())
                    }
                })
                .build();
            for item in walker {
                let item = item?;
                if !item.file_type().is_some_and(|kind| kind.is_file()) {
                    continue;
                }
                let tracked = item
                    .path()
                    .strip_prefix(&workdir)
                    .is_ok_and(|relative| index.get_path(relative, 0).is_some());
                if !tracked {
                    candidates.push(item.into_path());
                }
            }
        }
    } else {
        // A bare repository workspace keeps its own files beside the worktrees, outside any
        // working tree, so Git has no untracked listing for them.
        for root in &roots {
            for item in walkdir::WalkDir::new(root)
                .min_depth(1)
                .into_iter()
                .filter_entry(|item| !is_nested_repository(item) && item.file_name() != ".git")
            {
                let item = item?;
                if item.file_type().is_file() {
                    candidates.push(item.into_path());
                }
            }
        }
    }
    let mut files = Vec::new();
    for path in candidates {
        let Ok(logical) = routing.logical_path_for(&path) else {
            continue;
        };
        let source = overlay.root.join(logical);
        // An owned file has a source path in the overlay; the overlay's own ignore rules
        // and the source repository's `.gitignore` apply as for any other addition.
        if source.symlink_metadata().is_ok()
            || !policy.includes(&source, false)
            || git_ignore.excludes(&source, false)
            || !roots.iter().any(|root| path.starts_with(root))
        {
            continue;
        }
        files.push(path);
    }
    files.sort();
    files.dedup();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_contains_the_paths_below_it_and_not_its_siblings() {
        let repository = NestedRepository {
            path: PathBuf::from("/home/ws/project"),
            declared: false,
            files: Vec::new(),
            scan: Vec::new(),
        };
        assert!(repository.contains(Path::new("/home/ws/project/.config/mise.toml")));
        assert!(repository.contains(Path::new("/home/ws/project")));
        assert!(!repository.contains(Path::new("/home/ws/project-other/file")));
    }
}
