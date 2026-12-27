//! First initialization merges committed paths into an existing container.

use super::source::Source;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use git2::{Oid, Repository};

use crate::actions::fs::{
    ConflictChoice, ensure_unprotected_target, prompt_conflict, show_diff_from,
};
use crate::desired::{CheckoutScope, DesiredEntry, Provenance};
use crate::exec::Context;
use crate::materialize::disposal::PathGuard;

use super::{git, legacy, snapshot, state::VirtualCheckoutRecord};

#[derive(PartialEq, Eq)]
pub(crate) enum Node {
    Directory,
    File(Vec<u8>, i32),
    Link(PathBuf),
}

impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Directory => f.write_str("Directory"),
            Self::File(_, mode) => f
                .debug_tuple("File")
                .field(&"[REDACTED]")
                .field(mode)
                .finish(),
            Self::Link(path) => f.debug_tuple("Link").field(path).finish(),
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        if let Self::File(bytes, _) = self {
            use zeroize::Zeroize;
            bytes.zeroize();
        }
    }
}

pub(crate) type Inventory = BTreeMap<PathBuf, Node>;

fn join_relative(root: &Path, relative: &Path) -> PathBuf {
    // Joining an empty relative path adds a trailing separator, which makes
    // regular file reads/writes fail with a directory requirement on Unix.
    if relative.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(relative)
    }
}

// Inventories include empty directories and links, so consent cannot silently
// authorize new children or a changed symlink after the prompt.
fn inventory(path: &Path) -> Result<Inventory> {
    let mut result = BTreeMap::new();
    match path.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(result),
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    for entry in walkdir::WalkDir::new(path)
        .follow_links(false)
        .follow_root_links(false)
    {
        let entry = entry?;
        let relative = entry.path().strip_prefix(path)?.to_path_buf();
        let node = if entry.file_type().is_symlink() {
            Node::Link(fs::read_link(entry.path())?)
        } else if entry.file_type().is_dir() {
            Node::Directory
        } else {
            ensure!(
                entry.file_type().is_file(),
                "unsupported entry '{}'",
                entry.path().display()
            );
            Node::File(
                fs::read(entry.path())?,
                i32::from(git::on_disk_filemode(entry.path())?),
            )
        };
        result.insert(relative, node);
    }
    Ok(result)
}

fn referent_inventory(path: &Path) -> Result<Inventory> {
    let resolved = fs::canonicalize(path)
        .with_context(|| format!("cannot read symlink referent '{}'", path.display()))?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A substituted FIFO must not hang conflict resolution.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = options.open(&resolved)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file(),
        "symlink referent '{}' is not a regular file",
        path.display()
    );
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            0o100644
        } else {
            0o100755
        }
    };
    #[cfg(not(unix))]
    let mode = 0o100644;
    use std::io::Read;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(BTreeMap::from([(PathBuf::new(), Node::File(bytes, mode))]))
}

fn inventory_with(path: &Path, access: &crate::target_fs::Access) -> Result<Inventory> {
    let mut result = Inventory::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        let destination = join_relative(path, &relative);
        let node_access = access.child(&relative);
        let metadata = match node_access.fs.metadata(&destination, false) {
            Ok(metadata) => metadata,
            Err(error)
                if crate::target_fs::is_not_found(&error) && relative.as_os_str().is_empty() =>
            {
                return Ok(result);
            }
            Err(error) => return Err(error),
        };
        let node = if metadata.is_symlink() {
            Node::Link(node_access.fs.read_link(&destination)?)
        } else if metadata.is_dir() {
            for child in node_access.fs.read_dir(&destination)? {
                pending.push(child.strip_prefix(path)?.to_owned());
            }
            Node::Directory
        } else {
            ensure!(
                metadata.is_file(),
                "unsupported virtual checkout target entry"
            );
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    0o100644
                } else {
                    0o100755
                }
            };
            #[cfg(not(unix))]
            let mode = 0o100644;
            Node::File(node_access.fs.read(&destination)?, mode)
        };
        result.insert(relative, node);
    }
    Ok(result)
}

struct Group {
    path: PathBuf,
    before: Inventory,
    conflict: bool,
    /// Git repositories, relative to the checkout root, that the overlay does not declare
    /// and that this group's path goes through. The user decides what happens to them.
    foreign: Vec<PathBuf>,
}

struct Initial {
    repo: Source,
    default_branch: Option<String>,
    managed: PathBuf,
    base: Oid,
    entries: BTreeMap<PathBuf, (Oid, i32)>,
    groups: Vec<Group>,
}

fn declared_git_boundary(directory: &Path, scope: &CheckoutScope) -> Result<bool> {
    for (root, config) in &scope.declared_git {
        // The overlay declares this repository, so its own files at the root are
        // expected: a bare worktree container (`worktree: true`) holds them outside
        // every worktree, and failing here blocks a fresh install after cloning.
        if directory == root {
            return Ok(true);
        }
        let Ok(name) = directory.strip_prefix(root) else {
            continue;
        };
        let Some(name) = name.to_str().filter(|name| !name.contains('/')) else {
            continue;
        };
        if !config.worktree && config.worktrees.is_none() {
            continue;
        }
        let repo = match Repository::open(root.join(".git")) {
            Ok(repo) => repo,
            Err(error) if error.code() == git2::ErrorCode::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let declared = config
            .worktrees
            .as_ref()
            .is_some_and(|trees| trees.contains_key(name))
            || (config.worktree && crate::actions::git::detect_default_branch(&repo)? == name);
        if declared
            && crate::actions::git::worktree_presence(&repo, name, directory)?
                == crate::actions::git::WorktreePresence::Valid
        {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Initial {
    fn assess(
        source: &Path,
        default_branch: Option<&str>,
        target: &Path,
        scope: &CheckoutScope,
    ) -> Result<Self> {
        match scope.access.fs.metadata(target, false) {
            Ok(metadata) => ensure!(
                metadata.is_dir() && !metadata.is_symlink(),
                "virtual checkout root is not a real directory"
            ),
            Err(error) if crate::target_fs::is_not_found(&error) => {}
            Err(error) => return Err(error),
        }
        let (repo, managed) = git::discover_source(source, default_branch)?;
        let base = super::host::tip(&repo)?.id();
        let entries = {
            let head = git::base_tree(&repo, Some(&base.to_string()))?;
            // Classification must not publish synthetic trees into the source
            // object database just to decide whether a prompt is necessary.
            git::scoped_entries(&repo, &head, &managed, scope)?
        };
        let protection = super::safety::SourceProtection::new(&repo)?;
        protection.validate_container(target, &scope.access)?;
        protection.validate_initial_paths(target, entries.keys(), &scope.access, Some(scope))?;
        for (path, link) in scope.legacy_links.iter().flat_map(|links| links.iter()) {
            link.verify_committed(entries.get(path))?;
        }
        let mut groups: Vec<Group> = Vec::new();
        for (path, expected) in &entries {
            // Sorted tree paths keep descendants contiguous, so only the last
            // obstruction can cover this entry (avoid a quadratic full scan).
            if groups
                .last()
                .is_some_and(|group| path.starts_with(&group.path))
            {
                continue;
            }
            let mut current = PathBuf::new();
            let mut obstruction = None;
            let mut foreign = Vec::new();
            for component in path.components() {
                current.push(component);
                match scope
                    .access
                    .child(&current)
                    .fs
                    .metadata(&target.join(&current), false)
                {
                    Ok(metadata) if metadata.is_dir() && current != *path => {
                        // Only verified worktrees of this overlay's declared repositories
                        // may be used as scaffolds; foreign checkout units stay protected.
                        let directory = target.join(&current);
                        let git = scope
                            .access
                            .child(&current)
                            .fs
                            .metadata(&directory.join(".git"), false);
                        let declared = match git {
                            Ok(_) => declared_git_boundary(&directory, scope)?,
                            Err(error) if crate::target_fs::is_not_found(&error) => true,
                            Err(error) => return Err(error),
                        };
                        if !declared {
                            // A repository the user cloned themselves is not a reason to
                            // refuse the whole overlay: the user is asked what to do with
                            // its files once all of them are known.
                            foreign.push(current.clone());
                        }
                        // Another overlay's whole-directory checkout owns this directory;
                        // writing into it would corrupt that overlay's state, so it stays an error.
                        ensure!(
                            super::state::record_for_blocking(&directory)?
                                .is_none_or(|record| record.scope.projection.is_some()),
                            "virtual checkout path crosses protected checkout '{}'",
                            directory.display()
                        );
                    }
                    Ok(_) => {
                        obstruction = Some(current.clone());
                        break;
                    }
                    Err(error) if crate::target_fs::is_not_found(&error) => break,
                    Err(error) => return Err(error),
                }
            }
            if let Some(obstruction) = obstruction {
                protection.validate_initial_paths(
                    target,
                    [&obstruction],
                    &scope.access,
                    Some(scope),
                )?;
                let before = inventory_with(
                    &target.join(&obstruction),
                    &scope.access.child(&obstruction),
                )?;
                ensure!(
                    legacy::observation(scope, &obstruction).is_some()
                        || scope.projection.is_none()
                        || !before.values().any(|node| matches!(node, Node::Link(_))),
                    "cannot convert deployed symlinks at '{}'; unapply the old layout first",
                    target.join(&obstruction).display()
                );
                if obstruction == *path && matches!(before.get(Path::new("")), Some(Node::File(..)))
                {
                    let actual = snapshot::canonical_target_entry(
                        &repo,
                        target,
                        path,
                        &managed.join(path),
                        &[Some(*expected)],
                        &scope.access,
                    )?;
                    if git::entries_match(actual, Some(*expected)) {
                        continue;
                    }
                }
                groups.push(Group {
                    path: obstruction,
                    before,
                    conflict: true,
                    foreign,
                });
            } else {
                groups.push(Group {
                    path: path.clone(),
                    before: BTreeMap::new(),
                    conflict: false,
                    foreign,
                });
            }
        }
        Ok(Self {
            repo,
            default_branch: default_branch.map(str::to_owned),
            managed,
            base,
            entries,
            groups,
        })
    }

    fn committed_group(&self, group: &Group) -> Result<Inventory> {
        let mut result = BTreeMap::new();
        for (path, (oid, mode)) in self
            .entries
            .range(group.path.clone()..)
            .take_while(|(path, _)| path.starts_with(&group.path))
        {
            let relative = path.strip_prefix(&group.path)?;
            result.insert(
                relative.to_path_buf(),
                Node::File(
                    {
                        let mut bytes = crate::crypt::policy::materialized_blob(
                            &self.repo,
                            &self.managed.join(path),
                            *oid,
                        )?;
                        // Node owns and wipes the moved allocation; no extra plaintext copy.
                        std::mem::take(&mut *bytes)
                    },
                    *mode,
                ),
            );
        }
        Ok(result)
    }
}

pub(super) fn has_conflicts(entry: &DesiredEntry) -> Result<bool> {
    let Provenance::Overlay {
        source,
        default_branch,
        ..
    } = &entry.provenance
    else {
        unreachable!(
            "only entries tracked in the overlay tree (Provenance::Overlay) reach this point"
        )
    };
    Ok(Initial::assess(
        source,
        default_branch.as_deref(),
        &entry.target,
        &entry.intent.checkout_scope(),
    )?
    .groups
    .iter()
    .any(|group| group.conflict))
}

// Check ancestors of holes too: replacing `a` must not delete a mapping at `a/b`.
fn validate_group(root: &Path, group: &Group, scope: &CheckoutScope, source: bool) -> Result<()> {
    let excludes = if source {
        &scope.source_excludes
    } else {
        &scope.target_excludes
    };
    ensure!(
        !excludes
            .iter()
            .any(|hole| hole.starts_with(&group.path) || group.path.starts_with(hole)),
        "conflict '{}' overlaps an independent mapping",
        group.path.display()
    );
    let access = if source {
        crate::target_fs::Access::default()
    } else {
        scope.access.as_ref().clone()
    };
    crate::materialize::disposal::validate_relative_ancestors_with(
        root,
        &root.join(&group.path),
        &access,
    )?;
    if !access.child(&group.path).fs.is_privileged() {
        ensure_unprotected_target(&root.join(&group.path))?;
    } else {
        access
            .child(&group.path)
            .validate_removal(&root.join(&group.path))?;
    }
    let metadata = access
        .child(&group.path)
        .fs
        .metadata(&root.join(&group.path), false)?;
    ensure!(
        metadata.is_symlink() || !metadata.permissions().readonly(),
        "conflict '{}' is read-only",
        group.path.display()
    );
    for (relative, node) in &group.before {
        let path = join_relative(&group.path, relative);
        ensure!(
            scope.owns_source_kind(&path, matches!(node, Node::Directory))
                && scope.owns_target_kind(&path, matches!(node, Node::Directory)),
            "conflict contains ignored or unmanaged path '{}'",
            path.display()
        );
        ensure!(
            !path.components().any(|part| part.as_os_str() == ".git"),
            "conflict contains Git metadata"
        );
    }
    Ok(())
}

pub(super) fn initialize(
    ctx: &Context,
    target: &Path,
    overlay: &str,
    source: &Path,
    default_branch: Option<&str>,
    scope: CheckoutScope,
    finalize: impl FnOnce(&VirtualCheckoutRecord) -> Result<()>,
) -> Result<VirtualCheckoutRecord> {
    initialize_with_finalize(
        ctx,
        target,
        overlay,
        source,
        default_branch,
        scope,
        prompt_conflict,
        |source, target, root| show_diff_from(source, target, Some(root)),
        |directory, files| super::foreign::resolve(ctx, overlay, directory, files),
        finalize,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn initialize_with(
    ctx: &Context,
    target: &Path,
    overlay: &str,
    source: &Path,
    default_branch: Option<&str>,
    scope: CheckoutScope,
    prompt: impl FnMut(&Path, &Path) -> Result<ConflictChoice>,
    diff: impl FnMut(&Path, &Path) -> Result<()>,
) -> Result<VirtualCheckoutRecord> {
    initialize_with_foreign(
        ctx,
        target,
        overlay,
        source,
        default_branch,
        scope,
        prompt,
        diff,
        |directory, _| panic!("unexpected undeclared repository {}", directory.display()),
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn initialize_with_foreign(
    ctx: &Context,
    target: &Path,
    overlay: &str,
    source: &Path,
    default_branch: Option<&str>,
    scope: CheckoutScope,
    prompt: impl FnMut(&Path, &Path) -> Result<ConflictChoice>,
    mut diff: impl FnMut(&Path, &Path) -> Result<()>,
    foreign: impl FnMut(&Path, usize) -> Result<super::foreign::Decision>,
) -> Result<VirtualCheckoutRecord> {
    initialize_with_finalize(
        ctx,
        target,
        overlay,
        source,
        default_branch,
        scope,
        prompt,
        |source, target, _| diff(source, target),
        foreign,
        |_| Ok(()),
    )
}

#[allow(clippy::too_many_arguments)]
fn initialize_with_finalize(
    ctx: &Context,
    target: &Path,
    overlay: &str,
    source: &Path,
    default_branch: Option<&str>,
    scope: CheckoutScope,
    mut prompt: impl FnMut(&Path, &Path) -> Result<ConflictChoice>,
    mut diff: impl FnMut(&Path, &Path, &Path) -> Result<()>,
    // Receives the absolute repository directory and the number of overlay files below it.
    mut foreign: impl FnMut(&Path, usize) -> Result<super::foreign::Decision>,
    finalize: impl FnOnce(&VirtualCheckoutRecord) -> Result<()>,
) -> Result<VirtualCheckoutRecord> {
    let initial = Initial::assess(source, default_branch, target, &scope)?;
    let guard = PathGuard::capture_with(target, &scope.access.fs)?;
    let source_guard = PathGuard::capture(source)?;
    let target_guards = initial
        .groups
        .iter()
        .map(|group| {
            PathGuard::capture_with(
                &target.join(&group.path),
                &scope.access.child(&group.path).fs,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let protection = super::safety::SourceProtection::new(&initial.repo)?;
    let mut decisions = Vec::new();
    let mut referents = BTreeMap::new();
    // Ask once per undeclared repository, not once per file: a repository with many
    // overlay files would otherwise repeat the same question.
    let mut foreign_files: BTreeMap<&Path, usize> = BTreeMap::new();
    for group in &initial.groups {
        let files = initial
            .entries
            .keys()
            .filter(|path| path.starts_with(&group.path))
            .count();
        for repository in &group.foreign {
            *foreign_files.entry(repository).or_default() += files;
        }
    }
    let mut foreign_decisions = BTreeMap::new();
    for (repository, files) in foreign_files {
        foreign_decisions.insert(repository, foreign(&target.join(repository), files)?);
    }
    for group in &initial.groups {
        if group.foreign.iter().any(|repository| {
            foreign_decisions[repository.as_path()] == super::foreign::Decision::Skip
        }) {
            // Skipping leaves the checkout incomplete, which is what makes the next
            // apply ask again instead of treating the skipped files as settled.
            decisions.push(ConflictChoice::Skip);
            continue;
        }
        let mut protected = false;
        for path in initial
            .entries
            .keys()
            .filter(|path| path.starts_with(&group.path))
        {
            protected |=
                crate::crypt::policy::protected(&initial.repo, &initial.managed.join(path))?;
        }
        let leaf_link = group.before.len() == 1
            && matches!(group.before.get(Path::new("")), Some(Node::Link(_)))
            && initial.entries.contains_key(&group.path);
        ensure!(
            !protected
                || !group.conflict
                || (group.before.len() == 1
                    && matches!(group.before.get(Path::new("")), Some(Node::File(..))))
                || leaf_link,
            "protected directory-shape conflict at '{}' requires manual resolution before apply",
            target.join(&group.path).display()
        );
        // Protected links need no referent read for overwrite or skip.
        // Defer errors for other links so dangling links can still be overwritten.
        let referent = (!protected
            && matches!(group.before.get(Path::new("")), Some(Node::Link(_))))
        .then(|| referent_inventory(&target.join(&group.path)));
        let choice = if !group.conflict || ctx.force {
            ConflictChoice::Overwrite
        } else {
            ensure!(
                !ctx.no_prompt,
                "virtual checkout conflict: '{}' already exists (use --force to overwrite or run interactively to choose)",
                target.join(&group.path).display()
            );
            loop {
                let choice = prompt(&source.join(&group.path), &target.join(&group.path))?;
                if choice != ConflictChoice::Diff {
                    break choice;
                }
                ensure!(
                    !protected,
                    "protected conflicts cannot create plaintext comparison directories; inspect the intended destination explicitly"
                );
                validate_group(target, group, &scope, false)?;
                let comparison = tempfile::tempdir()?;
                let (source_label, target_label) = comparison_labels(
                    ctx,
                    overlay,
                    &source.join(&group.path),
                    &target.join(&group.path),
                );
                let committed = comparison.path().join(source_label);
                let existing = comparison.path().join(target_label);
                write_inventory(&committed, &initial.committed_group(group)?)?;
                if matches!(group.before.get(Path::new("")), Some(Node::Link(_))) {
                    let observed = referent
                        .as_ref()
                        .context("symlink conflict has no inspected referent")?
                        .as_ref()
                        .map_err(|error| anyhow::anyhow!("{error:#}"))?;
                    ensure!(
                        referent_inventory(&target.join(&group.path))? == *observed,
                        "symlink referent changed during conflict resolution"
                    );
                    write_inventory(&existing, observed)?;
                    diff(&committed, &existing, comparison.path())?;
                } else if scope.access.child(&group.path).fs.is_privileged()
                    || !group
                        .before
                        .values()
                        .any(|node| matches!(node, Node::Link(_)))
                {
                    write_inventory(&existing, &group.before)?;
                    diff(&committed, &existing, comparison.path())?;
                } else {
                    // Preserve directory comparisons containing links: snapshots cannot reproduce them.
                    diff(&committed, &target.join(&group.path), comparison.path())?;
                }
            }
        };
        ensure!(
            !(protected && leaf_link && choice == ConflictChoice::Absorb),
            "cannot absorb protected symlink conflict at '{}'; overwrite or skip it instead",
            target.join(&group.path).display()
        );
        if matches!(choice, ConflictChoice::Overwrite | ConflictChoice::Absorb) && group.conflict {
            validate_group(target, group, &scope, false)?;
        }
        if choice == ConflictChoice::Absorb
            && matches!(group.before.get(Path::new("")), Some(Node::Link(_)))
        {
            let observed = referent.context("symlink conflict has no inspected referent")??;
            ensure!(
                referent_inventory(&target.join(&group.path))? == observed,
                "symlink referent changed during conflict resolution"
            );
            referents.insert(group.path.clone(), observed);
        }
        decisions.push(choice);
    }
    let remaining_links: legacy::Links = initial
        .groups
        .iter()
        .zip(&decisions)
        .filter(|(_, choice)| **choice == ConflictChoice::Skip)
        .filter_map(|(group, _)| {
            legacy::observation(&scope, &group.path).map(|link| (group.path.clone(), link.clone()))
        })
        .collect();
    let incomplete = decisions.contains(&ConflictChoice::Skip);
    guard.verify()?;
    source_guard.verify()?;
    // Prompt callbacks may run arbitrary programs; no previously observed path
    // may gain new deletion authority while the user is deciding.
    for group in &initial.groups {
        ensure!(
            inventory_with(&target.join(&group.path), &scope.access.child(&group.path))?
                == group.before,
            "virtual checkout target changed during conflict resolution"
        );
    }
    let mut regular = git::SourceTransaction::for_repository(&initial.repo)?;
    let mut replacements = Vec::new();
    #[cfg(unix)]
    let mut migrations = Vec::new();
    let mut source_observations = Vec::new();
    let prepared = (|| -> Result<()> {
        for (group, choice) in initial.groups.iter().zip(decisions) {
            match choice {
                ConflictChoice::Skip => {}
                ConflictChoice::Overwrite => {
                    let contents = initial.committed_group(group)?;
                    #[cfg(unix)]
                    if let Some(link) = legacy::observation(&scope, &group.path) {
                        validate_group(target, group, &scope, false)?;
                        let Some(Node::File(bytes, mode)) = contents.get(Path::new("")) else {
                            anyhow::bail!("symlink replacement requires a committed regular file");
                        };
                        migrations.push(legacy::Replacement::prepare(
                            target,
                            &group.path,
                            link,
                            bytes,
                            *mode,
                        )?);
                        continue;
                    }
                    let group_access = scope.access.child(&group.path);
                    ensure!(
                        contents
                            .keys()
                            .all(|path| group_access.child(path).fs.is_privileged()
                                == group_access.fs.is_privileged()),
                        "a structural checkout replacement cannot cross differing sudo policies; resolve its directory obstruction first"
                    );
                    prepare_update(
                        &mut regular,
                        &mut replacements,
                        target.join(&group.path),
                        &contents,
                        false,
                        Some(&scope.access.child(&group.path).fs),
                    )?;
                }
                ConflictChoice::Absorb => {
                    let ov = ctx.repository.get(overlay)?;
                    crate::secrets::validate_ingestion(ctx, &ov, &[target.join(&group.path)])?;
                    let source_group = Group {
                        path: group.path.clone(),
                        before: inventory(&source.join(&group.path))?,
                        conflict: true,
                        foreign: Vec::new(),
                    };
                    validate_group(source, &source_group, &scope, true)?;
                    validate_source(&initial, source, &source_group)?;
                    source_observations.push(source_group);
                    let scratch = crate::actions::git::diff::Scratch::new(&initial.repo)?;
                    let mut contents = BTreeMap::new();
                    let observed = referents.get(&group.path).unwrap_or(&group.before);
                    for (relative, node) in observed {
                        let node = match node {
                            Node::File(bytes, mode) => {
                                let path = join_relative(&group.path, relative);
                                let logical = initial.managed.join(&path);
                                let (oid, mode) = snapshot::canonical_entry(
                                    &initial.repo,
                                    &scratch,
                                    &logical,
                                    bytes,
                                    *mode,
                                    &[initial.entries.get(&path).copied()],
                                )?;
                                // Publishing is intentional only after an explicit Absorb;
                                // the real index and HEAD remain untouched.
                                let canonical = git::read_blob(&scratch.repo, oid)?;
                                let oid = initial.repo.blob(&canonical)?;
                                Node::File(
                                    git::source_worktree_blob(&initial.repo, &logical, oid)?,
                                    mode,
                                )
                            }
                            Node::Directory => Node::Directory,
                            Node::Link(_) => anyhow::bail!(
                                "cannot absorb symlinks into a virtual checkout source"
                            ),
                        };
                        contents.insert(relative.clone(), node);
                    }
                    #[cfg(unix)]
                    if let Some(link) = legacy::observation(&scope, &group.path) {
                        let Some(Node::File(bytes, mode)) = observed.get(Path::new("")) else {
                            anyhow::bail!("symlink referent is not a regular file");
                        };
                        migrations.push(legacy::Replacement::prepare(
                            target,
                            &group.path,
                            link,
                            bytes,
                            *mode,
                        )?);
                    }
                    prepare_update(
                        &mut regular,
                        &mut replacements,
                        source.join(&group.path),
                        &contents,
                        true,
                        None,
                    )?;
                }
                ConflictChoice::Diff => {
                    unreachable!("the conflict prompt loop repeats until the choice is not Diff")
                }
            }
        }
        Ok(())
    })();
    if let Err(error) = prepared {
        regular
            .rollback()
            .with_context(|| format!("{error:#}; preparation cleanup also failed"))?;
        return Err(error);
    }
    // Every blob, permission check and source ingestion is prepared before the
    // first target write; a late obstruction must not leave earlier files applied.
    let mut association = VirtualCheckoutRecord {
        generated: None,
        initializing: incomplete,
        overlay: overlay.into(),
        managed_path: initial.managed.clone(),
        base_oid: initial.base.to_string(),
        created_at: super::now(),
        last_commit_at: None,
        scope: scope.clone(),
        source_repository: initial.repo.workdir().map(Path::to_path_buf),
        unresolved: Default::default(),
        root: Some(ctx.root.clone()),
    };
    let mut reserved = false;
    let migrating = scope
        .legacy_links
        .as_ref()
        .is_some_and(|links| !links.is_empty());
    let applied = (|| -> Result<()> {
        guard.verify()?;
        source_guard.verify()?;
        protection.validate_initial_paths(
            target,
            initial.entries.keys(),
            &scope.access,
            Some(&scope),
        )?;
        protection.validate_initial_paths(
            target,
            initial.groups.iter().map(|group| &group.path),
            &scope.access,
            Some(&scope),
        )?;
        for path_guard in &target_guards {
            path_guard.verify()?;
        }
        for group in &source_observations {
            validate_group(source, group, &scope, true)?;
            ensure!(
                inventory(&source.join(&group.path))? == group.before,
                "overlay source changed before absorb"
            );
            validate_source(&initial, source, group)?;
        }
        for group in &initial.groups {
            crate::materialize::disposal::validate_relative_ancestors_with(
                target,
                &target.join(&group.path),
                &scope.access,
            )?;
            ensure!(
                inventory_with(&target.join(&group.path), &scope.access.child(&group.path))?
                    == group.before,
                "virtual checkout target changed before initialization"
            );
            if let Some(referent) = referents.get(&group.path) {
                ensure!(
                    referent_inventory(&target.join(&group.path))? == *referent,
                    "symlink referent changed before initialization"
                );
            }
        }
        if scope.projection.is_some() {
            // Reserve before publication so another owner cannot claim a partially installed file.
            super::state::reserve_initial(target, association.clone())?;
            reserved = true;
        }
        regular.apply()?;
        for replacement in &mut replacements {
            replacement.apply()?;
        }
        #[cfg(unix)]
        for migration in &mut migrations {
            migration.apply()?;
        }
        scope.access.fs.create_dir_all(target)?;
        #[cfg(unix)]
        for migration in &migrations {
            migration.verify_installed()?;
        }
        association.scope.legacy_links =
            (!remaining_links.is_empty()).then(|| std::sync::Arc::new(remaining_links));
        finalize(&association)?;
        Ok(())
    })();
    if let Err(error) = applied {
        let mut failures = Vec::new();
        #[cfg(unix)]
        for migration in migrations.iter_mut().rev() {
            if let Err(rollback) = migration.rollback() {
                failures.push(format!("{rollback:#}"));
            }
        }
        for replacement in replacements.iter_mut().rev() {
            if let Err(rollback) = replacement.rollback() {
                failures.push(format!("{rollback:#}"));
            }
        }
        if let Err(rollback) = regular.rollback() {
            failures.push(format!("{rollback:#}"));
        }
        if migrating
            && reserved
            && failures.is_empty()
            && let Err(rollback) = super::state::cancel_initial(target, &association)
        {
            failures.push(format!("{rollback:#}"));
        }
        ensure!(
            failures.is_empty(),
            "{error:#}; rollback also failed: {}",
            failures.join("; ")
        );
        return Err(error);
    }
    if let Err(error) = regular.cleanup() {
        // The content is installed; reporting failure would conceal a completed
        // initialization and prevent persistence of its comparison base.
        tracing::warn!("virtual checkout initialized, but backup cleanup failed: {error:#}");
    }
    Ok(association)
}

fn comparison_labels(
    ctx: &Context,
    overlay: &str,
    source: &Path,
    target: &Path,
) -> (PathBuf, PathBuf) {
    let overlay_root = ctx.repository.root.join(overlay);
    let source_label = source
        .strip_prefix(&overlay_root)
        .ok()
        // The Unicode separator resembles a colon but is valid in Windows filenames.
        .map(|relative| {
            let mut label = std::ffi::OsString::from(format!("{overlay}׃"));
            label.push(relative.as_os_str());
            PathBuf::from(label)
        })
        .filter(|path| safe_comparison_label(path))
        .unwrap_or_else(|| PathBuf::from("overlay-source"));
    let shortened = crate::utils::short_path(&target.to_string_lossy());
    let target_path = Path::new(&shortened);
    // Windows rooted paths can lack a drive prefix and still must not escape the snapshot root.
    let target_label = if target_path.is_relative() && !target_path.has_root() {
        target_path.to_path_buf()
    } else {
        let mut label = PathBuf::from("target");
        label.extend(target_path.components().filter_map(|part| match part {
            std::path::Component::Normal(part) => Some(part),
            _ => None,
        }));
        label
    };
    let target_label = if safe_comparison_label(&target_label)
        && !target_label.starts_with(&source_label)
        && !source_label.starts_with(&target_label)
    {
        target_label
    } else {
        PathBuf::from("existing-target")
    };
    (source_label, target_label)
}

fn safe_comparison_label(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

fn validate_source(initial: &Initial, source: &Path, group: &Group) -> Result<()> {
    // Absorbing writes the source files, which belong to the checked-out branch.
    ensure!(
        initial.repo.follows_head(),
        "cannot absorb into '{}': the overlay tracks '{}', which is not checked out in the source repository",
        source.display(),
        initial.repo.tracked().unwrap_or("HEAD")
    );
    // The base is the host branch tip, which is ahead of `HEAD` until `over sync`.
    ensure!(
        super::host::tip(&initial.repo)?.id() == initial.base,
        "source repository changed during virtual checkout initialization"
    );
    // Reopened rather than re-read: the staged view is held in memory while the host
    // branch is ahead, and an in-memory index cannot be read from disk.
    let index = git::discover_source(source, initial.default_branch.as_deref())?
        .0
        .index()?;
    let head = git::base_tree(&initial.repo, Some(&initial.base.to_string()))?;
    let head = git::tracked_entries(&head)?;
    let mut paths = std::collections::BTreeSet::new();
    for path in head.keys() {
        if path.starts_with(initial.managed.join(&group.path)) {
            paths.insert(path.clone());
        }
    }
    for (relative, node) in &group.before {
        if !matches!(node, Node::Directory) {
            paths.insert(join_relative(&initial.managed.join(&group.path), relative));
        }
    }
    for entry in index.iter() {
        let path = PathBuf::from(std::str::from_utf8(&entry.path)?);
        if path.starts_with(initial.managed.join(&group.path)) {
            ensure!(
                entry.flags & 0x3000 == 0,
                "cannot absorb over an unmerged source index entry"
            );
            paths.insert(path);
        }
    }
    let integrated = initial.repo.head()?.peel_to_tree()?;
    let integrated = git::tracked_entries(&integrated)?;
    for path in paths {
        let expected = head.get(&path).copied();
        // The source files still hold `HEAD`, so writing this one would drop the pending commit.
        ensure!(
            integrated.get(&path).copied() == expected,
            "cannot absorb '{}' while '{}' has commits that change it; run over sync first",
            source.join(path.strip_prefix(&initial.managed)?).display(),
            super::host::branch(&initial.repo)
        );
        let indexed = index
            .get_path(&path, 0)
            .map(|entry| (entry.id, entry.mode as i32));
        ensure!(
            git::entries_match(expected, indexed)
                && git::entries_match(
                    expected,
                    snapshot::canonical_source_entry(&initial.repo, &path)?
                ),
            "cannot absorb over independently modified source '{}'",
            source.join(path.strip_prefix(&initial.managed)?).display()
        );
    }
    Ok(())
}

fn write_inventory(destination: &Path, contents: &Inventory) -> Result<()> {
    for (relative, node) in contents {
        let path = join_relative(destination, relative);
        match node {
            Node::Directory => fs::create_dir_all(&path)?,
            Node::File(bytes, mode) => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&path, bytes)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(
                        &path,
                        fs::Permissions::from_mode(if mode & 0o111 != 0 { 0o755 } else { 0o644 }),
                    )?;
                }
                #[cfg(not(unix))]
                let _ = mode;
            }
            Node::Link(_) => anyhow::bail!("cannot materialize a symlink in a virtual checkout"),
        }
    }
    Ok(())
}

// Regular files use the existing metadata-preserving transaction. Structural
// replacements retain an entire original group for rollback instead of deleting it.
pub(crate) fn prepare_update(
    regular: &mut git::SourceTransaction,
    replacements: &mut Vec<Replacement>,
    destination: PathBuf,
    contents: &Inventory,
    private: bool,
    target_fs: Option<&crate::target_fs::TargetFs>,
) -> Result<()> {
    if let Some(fs) = target_fs.filter(|fs| fs.is_privileged()) {
        let contents = contents
            .iter()
            .map(|(path, node)| {
                Ok((
                    path.clone(),
                    match node {
                        Node::Directory => crate::target_fs::PreparedNode::Directory,
                        Node::File(bytes, mode) => {
                            crate::target_fs::PreparedNode::File(bytes.clone(), *mode)
                        }
                        Node::Link(_) => {
                            anyhow::bail!("cannot materialize a link in a virtual checkout")
                        }
                    },
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        replacements.push(Replacement::Privileged(
            fs.prepare_inventory(&destination, contents)?,
        ));
        return Ok(());
    }
    if let Some(Node::File(bytes, mode)) = contents.get(Path::new(""))
        && destination
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_file())
    {
        regular.prepare(destination, Some((bytes.clone(), *mode as u32)))?;
    } else {
        let scratch = tempfile::tempdir()?;
        write_inventory(&scratch.path().join("new"), contents)?;
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::PermissionsExt;
            // Newly ingested source paths follow SourceTransaction's private
            // creation policy rather than inheriting public target access bits.
            for entry in walkdir::WalkDir::new(scratch.path().join("new")) {
                let entry = entry?;
                // walkdir 3 returns its own `Metadata`/`Permissions` types, whose
                // `mode()` needs a different trait; read through `std::fs` so the
                // `PermissionsExt` import above keeps covering both calls. walkdir
                // does not follow symlinks, so `symlink_metadata` matches its view.
                let mode = fs::symlink_metadata(entry.path())?.permissions().mode();
                fs::set_permissions(
                    entry.path(),
                    fs::Permissions::from_mode(
                        if entry.file_type().is_dir() || mode & 0o111 != 0 {
                            0o700
                        } else {
                            0o600
                        },
                    ),
                )?;
            }
        }
        #[cfg(not(unix))]
        let _ = private;
        replacements.push(Replacement::Local(LocalReplacement {
            destination,
            scratch,
            backup: None,
        }));
    }
    Ok(())
}

pub(crate) enum Replacement {
    Local(LocalReplacement),
    Privileged(crate::target_fs::PreparedEffect),
}

impl Replacement {
    pub(crate) fn apply(&mut self) -> Result<()> {
        match self {
            Self::Local(replacement) => replacement.apply(),
            Self::Privileged(replacement) => replacement.apply(),
        }
    }
    pub(crate) fn rollback(&mut self) -> Result<()> {
        match self {
            Self::Local(replacement) => replacement.rollback(),
            Self::Privileged(replacement) => replacement.rollback(),
        }
    }
}

pub(crate) struct LocalReplacement {
    destination: PathBuf,
    scratch: tempfile::TempDir,
    backup: Option<tempfile::TempDir>,
}

impl LocalReplacement {
    fn apply(&mut self) -> Result<()> {
        let parent = self
            .destination
            .parent()
            .context("replacement has no parent")?;
        fs::create_dir_all(parent)?;
        // Stage on the destination filesystem so rename works across mounts.
        let backup = tempfile::tempdir_in(parent)?;
        if self.destination.symlink_metadata().is_ok() {
            fs::rename(&self.destination, backup.path().join("old"))?;
        }
        self.backup = Some(backup);
        copy_prepared(&self.scratch.path().join("new"), &self.destination)?;
        Ok(())
    }

    fn rollback(&mut self) -> Result<()> {
        if let Some(backup) = self.backup.take() {
            let restored = (|| -> Result<()> {
                if self.destination.symlink_metadata().is_ok() {
                    crate::actions::fs::remove_target(&self.destination)?;
                }
                if backup.path().join("old").symlink_metadata().is_ok() {
                    fs::rename(backup.path().join("old"), &self.destination)?;
                }
                Ok(())
            })();
            if let Err(error) = restored {
                let retained = backup.keep();
                anyhow::bail!(
                    "{error:#}; original retained at '{}'",
                    retained.join("old").display()
                );
            }
        }
        Ok(())
    }
}

fn copy_prepared(source: &Path, target: &Path) -> Result<()> {
    if source.is_dir() {
        fs::create_dir(target)?;
        fs::set_permissions(target, fs::metadata(source)?.permissions())?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_prepared(&entry.path(), &target.join(entry.file_name()))?;
        }
    } else {
        // Exclusive creation prevents a raced-in link from redirecting a write
        // outside the approved group after its original was backed up.
        let mut input = fs::File::open(source)?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(target)?;
        std::io::copy(&mut input, &mut output)?;
        output.set_permissions(input.metadata()?.permissions())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[test]
    fn comparison_labels_identify_target_and_overlay_source_without_temporary_paths() {
        let mut ctx = Context::default();
        ctx.repository.root = PathBuf::from("/overlays");
        let (source, target) = comparison_labels(
            &ctx,
            "apps/editor",
            Path::new("/overlays/apps/editor/.config/editor.json"),
            Path::new("/target/.config/editor.json"),
        );
        assert_eq!(source, PathBuf::from("apps/editor׃.config/editor.json"));
        assert_eq!(target, PathBuf::from("target/target/.config/editor.json"));
    }

    #[test]
    fn comparison_labels_use_a_safe_fallback_for_sources_outside_the_overlay_root() {
        let mut ctx = Context::default();
        ctx.repository.root = PathBuf::from("/overlays");
        let (source, _) = comparison_labels(
            &ctx,
            "apps/editor",
            Path::new("/elsewhere/config"),
            Path::new("/target/config"),
        );
        assert_eq!(source, PathBuf::from("overlay-source"));
    }

    #[test]
    fn git_diff_displays_relative_snapshot_names_without_the_temporary_root() {
        let directory = tempfile::tempdir().unwrap();
        let source_label = "apps/editor׃.config/editor.json";
        let source = directory.path().join(source_label);
        let target = directory.path().join("~/.config/editor.json");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&source, "desired\n").unwrap();
        fs::write(&target, "existing\n").unwrap();
        let output = std::process::Command::new("git")
            .current_dir(directory.path())
            .args([
                "-c",
                "core.quotePath=false",
                "diff",
                "--no-index",
                "--",
                "~/.config/editor.json",
                source_label,
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let output = String::from_utf8(output.stdout).unwrap();
        assert!(output.contains("~/.config/editor.json"), "{output}");
        assert!(output.contains(source_label), "{output}");
        assert!(!output.contains(&directory.path().to_string_lossy().to_string()));
    }

    struct Fixture {
        home: tempfile::TempDir,
        target: tempfile::TempDir,
        source: PathBuf,
        ctx: std::sync::Arc<Context>,
    }

    impl Fixture {
        fn new(files: &[(&str, &str)]) -> Self {
            let home = tempfile::tempdir().unwrap();
            let target = tempfile::tempdir().unwrap();
            let source = home.path().join("ov");
            fs::create_dir(&source).unwrap();
            for (path, content) in files {
                let path = source.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, content).unwrap();
            }
            let repo = Repository::init(home.path()).unwrap();
            let mut index = repo.index().unwrap();
            index
                .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            index.write().unwrap();
            let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
            let signature = git2::Signature::now("Test", "test@example.com").unwrap();
            repo.commit(Some("HEAD"), &signature, &signature, "initial", &tree, &[])
                .unwrap();
            let ctx = Context::builder()
                .repository(crate::overlays::Repository::new(home.path().into()))
                .root(target.path().into())
                .build();
            Self {
                home,
                target,
                source,
                ctx,
            }
        }

        fn run(&self, choice: ConflictChoice) -> Result<VirtualCheckoutRecord> {
            initialize_with(
                &self.ctx,
                self.target.path(),
                "ov",
                &self.source,
                None,
                CheckoutScope::default(),
                |_, _| Ok(choice),
                |_, _| panic!("unexpected diff"),
            )
        }

        fn run_with_foreign(
            &self,
            foreign: impl FnMut(&Path, usize) -> Result<super::super::foreign::Decision>,
        ) -> Result<VirtualCheckoutRecord> {
            initialize_with_foreign(
                &self.ctx,
                self.target.path(),
                "ov",
                &self.source,
                None,
                CheckoutScope::default(),
                |_, _| panic!("unexpected collision"),
                |_, _| panic!("unexpected diff"),
                foreign,
            )
        }
    }

    #[test]
    fn existing_containers_and_identical_files_need_no_prompt() {
        let fixture = Fixture::new(&[("dir/new", "new"), ("same", "same")]);
        fs::create_dir(fixture.target.path().join("dir")).unwrap();
        fs::write(fixture.target.path().join("same"), "same").unwrap();
        fs::write(fixture.target.path().join("extra"), "keep me").unwrap();
        initialize_with(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            CheckoutScope::default(),
            |_, _| panic!("no collision"),
            |_, _| panic!("no diff"),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("dir/new")).unwrap(),
            "new"
        );
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("extra")).unwrap(),
            "keep me"
        );
        assert!(!fixture.target.path().join(".git").exists());
    }

    /// A clone the user made themselves, sitting where the overlay has files.
    fn undeclared_repository(fixture: &Fixture) {
        Repository::init(fixture.target.path().join("repo")).unwrap();
    }

    #[test]
    fn skipping_an_undeclared_repository_applies_the_other_files_and_leaves_the_checkout_incomplete()
     {
        let fixture = Fixture::new(&[("repo/file", "inside"), ("other", "outside")]);
        undeclared_repository(&fixture);
        let record = initialize_with_foreign(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            CheckoutScope::default(),
            |_, _| panic!("no collision"),
            |_, _| panic!("no diff"),
            |_, _| Ok(super::super::foreign::Decision::Skip),
        )
        .unwrap();
        assert!(!fixture.target.path().join("repo/file").exists());
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("other")).unwrap(),
            "outside"
        );
        // An incomplete checkout is what makes the next apply ask again.
        assert!(record.initializing);
    }

    #[test]
    fn applying_into_an_undeclared_repository_writes_its_files() {
        let fixture = Fixture::new(&[("repo/file", "inside")]);
        undeclared_repository(&fixture);
        let record = initialize_with_foreign(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            CheckoutScope::default(),
            |_, _| panic!("no collision"),
            |_, _| panic!("no diff"),
            |_, _| Ok(super::super::foreign::Decision::Apply),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("repo/file")).unwrap(),
            "inside"
        );
        assert!(!record.initializing);
    }

    #[test]
    fn an_undeclared_repository_is_asked_about_once_with_the_count_of_its_files() {
        let fixture = Fixture::new(&[("repo/a", "a"), ("repo/sub/b", "b"), ("other", "c")]);
        undeclared_repository(&fixture);
        let mut asked = Vec::new();
        initialize_with_foreign(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            CheckoutScope::default(),
            |_, _| panic!("no collision"),
            |_, _| panic!("no diff"),
            |directory, files| {
                asked.push((directory.to_path_buf(), files));
                Ok(super::super::foreign::Decision::Apply)
            },
        )
        .unwrap();
        assert_eq!(asked, vec![(fixture.target.path().join("repo"), 2)]);
    }

    #[test]
    fn a_declared_repository_is_not_asked_about() {
        let fixture = Fixture::new(&[("repo/file", "inside")]);
        undeclared_repository(&fixture);
        let scope = CheckoutScope {
            declared_git: vec![(
                fixture.target.path().join("repo"),
                serde_json::from_value(serde_json::json!("https://example.com/repo.git")).unwrap(),
            )],
            ..Default::default()
        };
        // The default helper panics if the user is asked.
        initialize_with(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            scope,
            |_, _| panic!("no collision"),
            |_, _| panic!("no diff"),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("repo/file")).unwrap(),
            "inside"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_conflicts_are_decided_individually_and_diff_reads_the_referent() {
        use std::os::unix::fs::symlink;

        let fixture = Fixture::new(&[("a", "committed a"), ("b", "committed b")]);
        let referents = tempfile::tempdir().unwrap();
        let referent = referents.path().join("local");
        fs::write(&referent, "local").unwrap();
        symlink(&referent, fixture.target.path().join("a")).unwrap();
        symlink(&referent, fixture.target.path().join("b")).unwrap();
        let mut choices = [
            ConflictChoice::Diff,
            ConflictChoice::Skip,
            ConflictChoice::Overwrite,
        ]
        .into_iter();
        initialize_with(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            CheckoutScope::default(),
            |_, _| Ok(choices.next().unwrap()),
            |committed, existing| {
                assert_eq!(fs::read_to_string(committed)?, "committed a");
                assert_eq!(fs::read_to_string(existing)?, "local");
                Ok(())
            },
        )
        .unwrap();
        assert!(fixture.target.path().join("a").is_symlink());
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("b")).unwrap(),
            "committed b"
        );
        assert_eq!(fs::read_to_string(referent).unwrap(), "local");
    }

    #[cfg(unix)]
    #[test]
    fn absorbing_a_symlink_uses_the_referent_content() {
        use std::os::unix::fs::symlink;

        let fixture = Fixture::new(&[("file", "committed")]);
        let referents = tempfile::tempdir().unwrap();
        let referent = referents.path().join("local");
        fs::write(&referent, "local").unwrap();
        symlink(&referent, fixture.target.path().join("file")).unwrap();
        fixture.run(ConflictChoice::Absorb).unwrap();
        assert_eq!(
            fs::read_to_string(fixture.source.join("file")).unwrap(),
            "local"
        );
        assert!(fixture.target.path().join("file").is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn changing_a_symlink_referent_during_the_prompt_refuses_absorb() {
        use std::os::unix::fs::symlink;

        let fixture = Fixture::new(&[("file", "committed")]);
        let referents = tempfile::tempdir().unwrap();
        let referent = referents.path().join("local");
        fs::write(&referent, "before").unwrap();
        symlink(&referent, fixture.target.path().join("file")).unwrap();
        let error = initialize_with(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            CheckoutScope::default(),
            |_, _| {
                fs::write(&referent, "after")?;
                Ok(ConflictChoice::Absorb)
            },
            |_, _| panic!("no diff"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("referent changed"));
        assert_eq!(
            fs::read_to_string(fixture.source.join("file")).unwrap(),
            "committed"
        );
    }

    #[rstest]
    #[case(ConflictChoice::Skip, "local", "committed")]
    #[case(ConflictChoice::Overwrite, "committed", "committed")]
    #[case(ConflictChoice::Absorb, "local", "local")]
    fn resolving_a_collision_preserves_siblings_and_source_staging(
        #[case] choice: ConflictChoice,
        #[case] target: &str,
        #[case] source: &str,
    ) {
        let fixture = Fixture::new(&[("collision", "committed"), ("missing", "new")]);
        fs::write(fixture.target.path().join("collision"), "local").unwrap();
        fs::write(fixture.target.path().join("extra"), "keep").unwrap();
        let repo = Repository::open(fixture.home.path()).unwrap();
        let head = repo.head().unwrap().target().unwrap();
        let index = fs::read(repo.path().join("index")).unwrap();
        let record = fixture.run(choice).unwrap();
        assert_eq!(record.base_oid, head.to_string());
        assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
        assert_eq!(repo.head().unwrap().target().unwrap(), head);
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("collision")).unwrap(),
            target
        );
        assert_eq!(
            fs::read_to_string(fixture.source.join("collision")).unwrap(),
            source
        );
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("missing")).unwrap(),
            "new"
        );
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("extra")).unwrap(),
            "keep"
        );
    }

    #[rstest]
    #[case(ConflictChoice::Skip)]
    #[case(ConflictChoice::Overwrite)]
    #[case(ConflictChoice::Absorb)]
    fn a_file_obstructing_descendants_is_resolved_as_one_group(#[case] choice: ConflictChoice) {
        let fixture = Fixture::new(&[("dir/a", "a"), ("dir/b", "b"), ("sibling", "new")]);
        fs::write(fixture.target.path().join("dir"), "local file").unwrap();
        let mut prompts = 0;
        initialize_with(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            CheckoutScope::default(),
            |_, path| {
                prompts += 1;
                assert_eq!(path, fixture.target.path().join("dir"));
                Ok(choice)
            },
            |_, _| panic!("no diff"),
        )
        .unwrap();
        assert_eq!(prompts, 1);
        assert!(fixture.target.path().join("sibling").is_file());
        if choice == ConflictChoice::Overwrite {
            assert_eq!(
                fs::read_to_string(fixture.target.path().join("dir/b")).unwrap(),
                "b"
            );
        } else {
            assert_eq!(
                fs::read_to_string(fixture.target.path().join("dir")).unwrap(),
                "local file"
            );
        }
        if choice == ConflictChoice::Absorb {
            assert_eq!(
                fs::read_to_string(fixture.source.join("dir")).unwrap(),
                "local file"
            );
        }
    }

    #[rstest]
    #[case(ConflictChoice::Skip)]
    #[case(ConflictChoice::Overwrite)]
    #[case(ConflictChoice::Absorb)]
    fn a_directory_at_a_committed_leaf_is_one_collision(#[case] choice: ConflictChoice) {
        let fixture = Fixture::new(&[("leaf", "committed")]);
        fs::create_dir(fixture.target.path().join("leaf")).unwrap();
        fs::write(fixture.target.path().join("leaf/local"), "local").unwrap();
        fixture.run(choice).unwrap();
        if choice == ConflictChoice::Overwrite {
            assert_eq!(
                fs::read_to_string(fixture.target.path().join("leaf")).unwrap(),
                "committed"
            );
        } else {
            assert_eq!(
                fs::read_to_string(fixture.target.path().join("leaf/local")).unwrap(),
                "local"
            );
        }
        if choice == ConflictChoice::Absorb {
            assert_eq!(
                fs::read_to_string(fixture.source.join("leaf/local")).unwrap(),
                "local"
            );
        }
    }

    #[test]
    fn diff_uses_committed_content_and_returns_to_the_prompt() {
        let fixture = Fixture::new(&[("file", "committed")]);
        fs::write(fixture.source.join("file"), "dirty source").unwrap();
        fs::write(fixture.target.path().join("file"), "local").unwrap();
        let mut choices = [ConflictChoice::Diff, ConflictChoice::Skip].into_iter();
        let mut shown = false;
        initialize_with(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            CheckoutScope::default(),
            |_, _| Ok(choices.next().unwrap()),
            |committed, target| {
                assert_eq!(fs::read_to_string(committed)?, "committed");
                assert_eq!(fs::read_to_string(target)?, "local");
                shown = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(shown);
    }

    #[test]
    fn noninteractive_conflicts_do_not_write_earlier_missing_files() {
        let mut fixture = Fixture::new(&[("a-missing", "new"), ("z-conflict", "committed")]);
        fs::write(fixture.target.path().join("z-conflict"), "local").unwrap();
        std::sync::Arc::make_mut(&mut fixture.ctx).no_prompt = true;
        assert!(fixture.run(ConflictChoice::Overwrite).is_err());
        assert!(!fixture.target.path().join("a-missing").exists());
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("z-conflict")).unwrap(),
            "local"
        );
    }

    #[test]
    fn absorb_refuses_independent_source_edits_before_target_writes() {
        let fixture = Fixture::new(&[("a-missing", "new"), ("z-conflict", "committed")]);
        fs::write(fixture.target.path().join("z-conflict"), "local").unwrap();
        fs::write(fixture.source.join("z-conflict"), "source edit").unwrap();
        assert!(fixture.run(ConflictChoice::Absorb).is_err());
        assert!(!fixture.target.path().join("a-missing").exists());
        assert_eq!(
            fs::read_to_string(fixture.source.join("z-conflict")).unwrap(),
            "source edit"
        );
    }

    /// What `over commit` leaves behind until the next `over sync`: a commit on the host
    /// branch that neither `HEAD` nor the source files have.
    fn commit_on_host_branch(repo: &Repository, path: &str, content: &[u8]) {
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        let mut update = git2::build::TreeUpdateBuilder::new();
        update.upsert(path, repo.blob(content).unwrap(), git2::FileMode::Blob);
        let tree = update.create_updated(repo, &head.tree().unwrap()).unwrap();
        let tree = repo.find_tree(tree).unwrap();
        let signature = git2::Signature::now("Test", "test@example.com").unwrap();
        repo.commit(
            Some(&super::super::host::reference(
                &crate::materialize::virtual_checkout::source::Source::tracking(
                    git2::Repository::open(repo.path()).unwrap(),
                    None,
                ),
            )),
            &signature,
            &signature,
            "pending",
            &tree,
            &[&head],
        )
        .unwrap();
    }

    #[test]
    fn absorb_works_while_the_host_branch_has_unsynced_commits() {
        let fixture = Fixture::new(&[("file", "committed"), ("other", "old")]);
        let repo = Repository::open(fixture.home.path()).unwrap();
        commit_on_host_branch(&repo, "ov/other", b"pending");
        fs::write(fixture.target.path().join("file"), "local").unwrap();

        fixture.run(ConflictChoice::Absorb).unwrap();

        assert_eq!(
            fs::read_to_string(fixture.source.join("file")).unwrap(),
            "local"
        );
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("other")).unwrap(),
            "pending"
        );
    }

    #[test]
    fn absorb_refuses_a_file_that_the_host_branch_already_changes() {
        let fixture = Fixture::new(&[("file", "committed")]);
        let repo = Repository::open(fixture.home.path()).unwrap();
        commit_on_host_branch(&repo, "ov/file", b"pending");
        fs::write(fixture.target.path().join("file"), "local").unwrap();

        let error = fixture.run(ConflictChoice::Absorb).unwrap_err();

        assert!(error.to_string().contains("run over sync first"), "{error}");
        assert_eq!(
            fs::read_to_string(fixture.source.join("file")).unwrap(),
            "committed"
        );
    }

    #[test]
    fn changed_target_content_invalidates_the_prompt_decision() {
        let fixture = Fixture::new(&[("file", "committed")]);
        fs::write(fixture.target.path().join("file"), "local").unwrap();
        let result = initialize_with(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            CheckoutScope::default(),
            |_, path| {
                fs::write(path, "changed during prompt")?;
                Ok(ConflictChoice::Overwrite)
            },
            |_, _| panic!("no diff"),
        );
        assert!(result.is_err());
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("file")).unwrap(),
            "changed during prompt"
        );
    }

    #[test]
    fn force_cannot_replace_a_group_containing_an_independent_mapping() {
        let mut fixture = Fixture::new(&[("leaf", "committed")]);
        fs::create_dir(fixture.target.path().join("leaf")).unwrap();
        fs::write(fixture.target.path().join("leaf/hole"), "independent").unwrap();
        std::sync::Arc::make_mut(&mut fixture.ctx).force = true;
        let scope = CheckoutScope {
            target_excludes: vec!["leaf/hole".into()],
            ..Default::default()
        };
        let result = initialize(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            scope,
            |_| Ok(()),
        );
        assert!(result.is_err());
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("leaf/hole")).unwrap(),
            "independent"
        );
    }

    #[test]
    fn initialization_preserves_unrelated_repositories_and_asks_before_writing_inside_them() {
        let fixture = Fixture::new(&[("new", "committed")]);
        Repository::init(fixture.target.path().join("unrelated")).unwrap();
        fixture.run(ConflictChoice::Overwrite).unwrap();
        assert!(fixture.target.path().join("unrelated/.git").is_dir());

        let fixture = Fixture::new(&[("nested/new", "committed")]);
        Repository::init(fixture.target.path().join("nested")).unwrap();
        let mut asked = 0;
        fixture
            .run_with_foreign(|_, _| {
                asked += 1;
                Ok(super::super::foreign::Decision::Skip)
            })
            .unwrap();
        assert_eq!(asked, 1);
        assert!(!fixture.target.path().join("nested/new").exists());
    }

    #[test]
    fn initialization_asks_before_writing_inside_an_unrelated_worktree_gitfile() {
        let fixture = Fixture::new(&[("nested/new", "committed")]);
        fs::create_dir(fixture.target.path().join("nested")).unwrap();
        fs::write(
            fixture.target.path().join("nested/.git"),
            "gitdir: elsewhere\n",
        )
        .unwrap();
        let mut asked = 0;
        fixture
            .run_with_foreign(|_, _| {
                asked += 1;
                Ok(super::super::foreign::Decision::Skip)
            })
            .unwrap();
        assert_eq!(asked, 1);
        assert!(!fixture.target.path().join("nested/new").exists());
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("nested/.git")).unwrap(),
            "gitdir: elsewhere\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn absorb_cleans_target_content_and_smudges_it_for_the_source_worktree() {
        let fixture = Fixture::new(&[("file", "COMMITTED")]);
        let repo = Repository::open(fixture.home.path()).unwrap();
        repo.config()
            .unwrap()
            .set_str("filter.upper.clean", "tr '[:lower:]' '[:upper:]'")
            .unwrap();
        repo.config()
            .unwrap()
            .set_str("filter.upper.smudge", "tr '[:upper:]' '[:lower:]'")
            .unwrap();
        fs::write(fixture.source.join(".gitattributes"), "file filter=upper\n").unwrap();
        fs::write(fixture.source.join("file"), "committed").unwrap();
        fs::write(fixture.target.path().join("file"), "LOCAL").unwrap();
        let index = fs::read(repo.path().join("index")).unwrap();
        fixture.run(ConflictChoice::Absorb).unwrap();
        assert_eq!(
            fs::read_to_string(fixture.source.join("file")).unwrap(),
            "local"
        );
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("file")).unwrap(),
            "LOCAL"
        );
        assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
    }

    #[cfg(unix)]
    #[test]
    fn canonical_identical_content_does_not_prompt_for_line_ending_differences() {
        let fixture = Fixture::new(&[("file", "committed\n")]);
        fs::write(
            fixture.source.join(".gitattributes"),
            "file text eol=crlf\n",
        )
        .unwrap();
        fs::write(fixture.target.path().join("file"), "committed\r\n").unwrap();
        initialize_with(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            CheckoutScope::default(),
            |_, _| panic!("canonical identical file must be adopted"),
            |_, _| panic!("no diff"),
        )
        .unwrap();
        assert_eq!(
            fs::read(fixture.target.path().join("file")).unwrap(),
            b"committed\r\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn retargeting_a_missing_paths_parent_during_a_prompt_cannot_redirect_writes() {
        let fixture = Fixture::new(&[("dir/new", "new"), ("z-conflict", "committed")]);
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(fixture.target.path().join("dir")).unwrap();
        fs::write(fixture.target.path().join("z-conflict"), "local").unwrap();
        let result = initialize_with(
            &fixture.ctx,
            fixture.target.path(),
            "ov",
            &fixture.source,
            None,
            CheckoutScope::default(),
            |_, _| {
                fs::remove_dir(fixture.target.path().join("dir"))?;
                std::os::unix::fs::symlink(outside.path(), fixture.target.path().join("dir"))?;
                Ok(ConflictChoice::Skip)
            },
            |_, _| panic!("no diff"),
        );
        assert!(result.is_err());
        assert!(!outside.path().join("new").exists());
    }

    #[cfg(unix)]
    #[rstest]
    #[case(false)]
    #[case(true)]
    fn overwrite_unlinks_a_leaf_symlink_without_touching_its_destination(#[case] directory: bool) {
        let fixture = Fixture::new(&[("file", "committed")]);
        let outside = tempfile::tempdir().unwrap();
        let marker = outside.path().join("marker");
        fs::write(&marker, "outside").unwrap();
        let destination = if directory { outside.path() } else { &marker };
        std::os::unix::fs::symlink(destination, fixture.target.path().join("file")).unwrap();
        fixture.run(ConflictChoice::Overwrite).unwrap();
        assert_eq!(fs::read_to_string(marker).unwrap(), "outside");
        assert!(!fixture.target.path().join("file").is_symlink());
        assert_eq!(
            fs::read_to_string(fixture.target.path().join("file")).unwrap(),
            "committed"
        );
    }

    #[cfg(unix)]
    #[rstest]
    #[case(false)]
    #[case(true)]
    fn overwriting_a_protected_leaf_symlink_preserves_its_referent(#[case] dangling: bool) {
        let fixture = Fixture::new(&[("file", "committed")]);
        fs::write(fixture.source.join(".gitattributes"), "file filter=over\n").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let referent = outside.path().join("referent");
        if !dangling {
            fs::write(&referent, "outside").unwrap();
        }
        let target = fixture.target.path().join("file");
        std::os::unix::fs::symlink(&referent, &target).unwrap();

        fixture.run(ConflictChoice::Overwrite).unwrap();

        assert!(!target.is_symlink());
        assert_eq!(fs::read_to_string(target).unwrap(), "committed");
        if dangling {
            assert!(!referent.exists());
        } else {
            assert_eq!(fs::read_to_string(referent).unwrap(), "outside");
        }
    }

    #[cfg(unix)]
    #[rstest]
    #[case(false)]
    #[case(true)]
    fn overwriting_a_leaf_symlink_never_modifies_the_source_referent(#[case] dangling: bool) {
        let fixture = Fixture::new(&[("file", "committed")]);
        let referent = fixture
            .source
            .join(if dangling { "missing" } else { "file" });
        let target = fixture.target.path().join("file");
        std::os::unix::fs::symlink(&referent, &target).unwrap();

        fixture.run(ConflictChoice::Overwrite).unwrap();

        assert!(!target.is_symlink());
        assert_eq!(fs::read_to_string(target).unwrap(), "committed");
        if dangling {
            assert!(!referent.exists());
        } else {
            assert_eq!(fs::read_to_string(referent).unwrap(), "committed");
        }
    }

    #[cfg(unix)]
    #[test]
    fn protected_directory_shape_conflicts_identify_the_obstruction() {
        let fixture = Fixture::new(&[("file", "committed")]);
        fs::write(fixture.source.join(".gitattributes"), "file filter=over\n").unwrap();
        let target = fixture.target.path().join("file");
        fs::create_dir(&target).unwrap();

        let error = fixture
            .run(ConflictChoice::Overwrite)
            .err()
            .unwrap()
            .to_string();

        assert!(error.contains("protected directory-shape conflict"));
        assert!(error.contains(target.to_str().unwrap()));
        assert!(target.is_dir());
    }

    #[cfg(unix)]
    #[rstest]
    #[case(ConflictChoice::Absorb)]
    #[case(ConflictChoice::Diff)]
    fn protected_symlinks_cannot_be_absorbed_or_compared(#[case] choice: ConflictChoice) {
        let fixture = Fixture::new(&[("file", "committed")]);
        fs::write(fixture.source.join(".gitattributes"), "file filter=over\n").unwrap();
        let target = fixture.target.path().join("file");
        std::os::unix::fs::symlink("elsewhere", &target).unwrap();

        assert!(fixture.run(choice).is_err());
        assert!(target.is_symlink());
    }
}
