//! Resolve owned Git comparisons independently of reconciliation health.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use git2::{IndexEntryExtendedFlag, Oid, Repository};

use crate::actions::git::diff::{Comparison, Retarget, Scratch, View};
use crate::actions::symlink::LinkType;
use crate::desired::{DesiredEntry, DesiredTree, MaterializationIntent, Provenance};
use crate::materialize::virtual_checkout::snapshot::{canonical_entry, target_content};
use crate::materialize::virtual_checkout::{git as vc, state};
use crate::materialize::{Materializer, PartialFileMaterializer, SymlinkMaterializer};
use crate::overlays::MaterializationKind;
use crate::overlays::mapping;
use crate::plan::actual::{self, ActualState};
use crate::plan::{Operation, Plan};

type Entries = BTreeMap<PathBuf, (Oid, i32)>;

#[derive(Default)]
pub(crate) struct Report {
    pub comparisons: Vec<Comparison>,
    pub diagnostics: Vec<String>,
}

impl Report {
    pub fn build(desired: &DesiredTree, views: &[View]) -> Result<Self> {
        Self::build_scoped(desired, views, None)
    }

    pub(crate) fn build_scoped(
        desired: &DesiredTree,
        views: &[View],
        paths: Option<&crate::reporting::Paths>,
    ) -> Result<Self> {
        let mut report = Self::default();
        let mut linked: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
        for selection in &desired.sources {
            let overlay = &selection.overlay;
            let repo = match Repository::discover(&overlay.root) {
                Ok(repo) => repo,
                Err(error) if error.code() == git2::ErrorCode::NotFound => {
                    if paths.is_none() || desired.entries().iter().any(|entry| {
                        matches!(&entry.provenance, Provenance::Overlay { overlay: owner, .. } if owner == &overlay.name)
                            && paths.is_some_and(|paths| paths.entry(entry))
                    }) {
                        report.diagnostics.push(format!(
                            "{}: no Git repository for source {}",
                            overlay.name,
                            overlay.root.display()
                        ));
                    }
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let workdir = repo.workdir().context("diff source repository is bare")?;
            let root = mapping::physical(&overlay.root)?;
            let prefix = root.strip_prefix(mapping::physical(workdir)?)?;
            let index = repo.index()?;
            let mut candidates: BTreeSet<PathBuf> = index
                .iter()
                .map(|entry| git_path(&entry.path))
                .collect::<Result<_>>()?;
            match repo.head() {
                Ok(head) => {
                    collect_tree_paths(&head.peel_to_tree()?, Path::new(""), &mut candidates)?
                }
                Err(error)
                    if matches!(
                        error.code(),
                        git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound
                    ) => {}
                Err(error) => return Err(error.into()),
            }
            for path in candidates {
                let Ok(relative) = path.strip_prefix(prefix) else {
                    continue;
                };
                let source = overlay.root.join(relative);
                let policy = crate::overlays::rules::resolve_with_origins(overlay, relative);
                if policy.template || policy.strip_extension {
                    continue;
                }
                // Ciphertext is not a linked plaintext destination and must not reach external diff drivers.
                if crate::secrets::is_encrypted(relative) {
                    continue;
                }
                if !selection.policy.includes(&source, false) {
                    continue;
                }
                // A terminal directory mode owns all descendants even if a child
                // rule would otherwise select checkout materialization.
                let boundary = selection
                    .routing
                    .boundaries
                    .keys()
                    .filter(|path| relative.starts_with(path))
                    .max_by_key(|path| path.components().count())
                    .map(PathBuf::as_path)
                    .unwrap_or(Path::new(""));
                let terminal = relative
                    .ancestors()
                    .skip(1)
                    .filter(|path| path.starts_with(boundary))
                    .filter_map(|path| {
                        let mode = overlay.materialization_for(path);
                        // Only checkout materializes the overlay root itself;
                        // directory-symlink defaults start at child directories.
                        (mode != MaterializationKind::Symlink
                            && (!path.as_os_str().is_empty()
                                || mode == MaterializationKind::Checkout))
                            .then_some((path, mode))
                    })
                    .last();
                // Mode assignments apply to directory units, not individual files.
                let mode = terminal
                    .map(|(_, mode)| mode)
                    .unwrap_or(MaterializationKind::Symlink);
                if mode == MaterializationKind::Checkout {
                    continue;
                }
                let target = selection.routing.target_for(relative);
                // Historical residual paths cannot claim a destination now
                // owned by an independently routed mapping.
                if selection.routing.logical_path_for(&target)? != relative {
                    continue;
                }
                if paths.is_some_and(|paths| !paths.matches(Some(&source), Some(&target))) {
                    continue;
                }
                if !source.exists() {
                    let logical = terminal.map(|(path, _)| path).unwrap_or(relative);
                    report.link_diagnostic(
                        &selection.routing.target_for(logical),
                        &overlay.root.join(logical),
                        &LinkType::Soft,
                        &selection.routing.access_for(logical),
                    )?;
                }
                linked
                    .entry(workdir.to_path_buf())
                    .or_default()
                    .insert(path);
            }
        }

        let checkout_state = if desired.entries().iter().any(|entry| {
            entry.intent.is_virtual_checkout() && paths.is_none_or(|paths| paths.entry(entry))
        }) {
            Some(state::state_file()?.inspect_blocking()?)
        } else {
            None
        };
        for entry in desired.entries() {
            if paths.is_some_and(|paths| !paths.entry(entry)) {
                continue;
            }
            match &entry.intent {
                MaterializationIntent::RenderedFile(file) => {
                    if views.contains(&View::Unstaged) {
                        // Comparing an existing dotfile is useful even through foreign file/parent links;
                        // read-only inspection deliberately does not grant apply/unapply ownership.
                        let default_branch = match &entry.provenance {
                            Provenance::Overlay { default_branch, .. } => default_branch.as_deref(),
                            _ => None,
                        };
                        let (repo, _) = vc::discover_source(&file.source, default_branch)?;
                        let scratch = Scratch::new(&repo)?;
                        let path = PathBuf::from(
                            entry
                                .target
                                .file_name()
                                .context("rendered destination has no filename")?,
                        );
                        let mut before = Entries::new();
                        let current = match actual::inspect_with(&entry.target, &entry.access.fs)? {
                            ActualState::Symlink { points_to } => {
                                // Referent/artifact reads keep the caller's identity, even when the link is protected.
                                let source = if points_to.is_absolute() {
                                    points_to
                                } else {
                                    entry
                                        .target
                                        .parent()
                                        .context("rendered target has no parent")?
                                        .join(points_to)
                                };
                                fs::read(source).map_err(anyhow::Error::from)
                            }
                            ActualState::Missing => {
                                Err(std::io::Error::from(std::io::ErrorKind::NotFound).into())
                            }
                            _ => entry.access.fs.read(&entry.target),
                        };
                        match current {
                            Ok(bytes) => {
                                before
                                    .insert(path.clone(), (scratch.repo.blob(&bytes)?, file.mode));
                            }
                            Err(error) if crate::target_fs::is_not_found(&error) => {}
                            Err(error) => return Err(error),
                        }
                        let after = Entries::from([(
                            path.clone(),
                            (scratch.repo.blob(&file.bytes)?, file.mode),
                        )]);
                        let left = vc::build_content_tree(&scratch.repo, &before)?.id();
                        let right = vc::build_content_tree(&scratch.repo, &after)?.id();
                        report.comparisons.push(Comparison {
                            repository: repo
                                .workdir()
                                .context("source has no worktree")?
                                .to_path_buf(),
                            scope: vec![path],
                            view: View::Unstaged,
                            trees: Some((left, right)),
                            baseline: Some(format!(
                                "current target -> desired rendered output; source template {}",
                                file.source.display()
                            )),
                            scratch,
                            // The tree holds only the file name; the header must show where the file lives.
                            retarget: Some(Retarget {
                                strip: PathBuf::new(),
                                target: entry
                                    .target
                                    .parent()
                                    .context("rendered target has no parent")?
                                    .to_path_buf(),
                            }),
                        });
                    }
                }
                MaterializationIntent::EncryptedFile(_) => {
                    report.entry_diagnostic(
                        entry,
                        super::classify_fs(
                            entry,
                            &crate::materialize::encrypted::EncryptedFileMaterializer
                                .classify(entry)?,
                        )?,
                    );
                }
                MaterializationIntent::SymlinkFile { source, link_type }
                | MaterializationIntent::SymlinkDirectory { source, link_type } => {
                    report.link_diagnostic(&entry.target, source, link_type, &entry.access)?;
                    // Sidecars can refer to another repository, outside the overlay tree.
                    if matches!(entry.provenance, Provenance::SymlinkSidecar { .. }) {
                        match vc::discover_source(source, None) {
                            Ok((repo, path)) => {
                                // Git rejects an empty pathspec; a directory link
                                // to the worktree root explicitly owns that root.
                                let path = if path.as_os_str().is_empty() {
                                    PathBuf::from(".")
                                } else {
                                    path
                                };
                                let scopes = if let (
                                    Some(paths),
                                    MaterializationIntent::SymlinkDirectory { .. },
                                    Provenance::SymlinkSidecar { config, .. },
                                ) = (paths, &entry.intent, &entry.provenance)
                                {
                                    paths
                                        .directory_subpaths(source, &entry.target, config)
                                        .into_iter()
                                        .map(|relative| path.join(relative))
                                        .collect::<Vec<_>>()
                                } else {
                                    vec![path]
                                };
                                linked
                                    .entry(
                                        repo.workdir()
                                            .context("source has no worktree")?
                                            .to_path_buf(),
                                    )
                                    .or_default()
                                    .extend(scopes);
                            }
                            Err(error) => report
                                .diagnostics
                                .push(format!("{}: {error}", entry.target.display())),
                        }
                    }
                }
                intent if intent.is_virtual_checkout() => {
                    let state = checkout_state.as_ref().context("missing checkout state")?;
                    state::verify_live_target_snapshot(state, entry)?;
                    let Some(record) = state::record_in_snapshot(state, entry)? else {
                        report.diagnostics.push(format!(
                            "{}: virtual checkout has no recorded base; apply it first",
                            entry.target.display()
                        ));
                        continue;
                    };
                    state::verify_scoped(entry, &record, paths)?;
                    let mut comparisons = virtual_comparisons(entry, &record, views, paths)?;
                    if let Some(paths) = paths {
                        let checkout_scope = entry.intent.checkout_scope();
                        let source = match &entry.provenance {
                            Provenance::Overlay { source, .. } => source,
                            _ => unreachable!(
                                "only entries tracked in the overlay tree (Provenance::Overlay) reach this point"
                            ),
                        };
                        let physical_source = mapping::physical(source)?;
                        for comparison in &mut comparisons {
                            let generated = comparison
                                .baseline
                                .as_deref()
                                .is_some_and(|label| label.starts_with("recorded base generated"));
                            comparison.scope.retain(|path| {
                                let absolute_source = if generated {
                                    checkout_scope
                                        .rendered
                                        .as_ref()
                                        .and_then(|inventory| inventory.get(path))
                                        .map(|file| file.source.clone())
                                        .or_else(|| {
                                            record.generated.as_ref().and_then(|generated| {
                                                generated.sources.get(path).cloned()
                                            })
                                        })
                                        .unwrap_or_else(|| source.join(path))
                                } else {
                                    comparison.repository.join(path)
                                };
                                let relative = if generated {
                                    Some(path.as_path())
                                } else {
                                    absolute_source
                                        .strip_prefix(source)
                                        .or_else(|_| absolute_source.strip_prefix(&physical_source))
                                        .ok()
                                };
                                let target = relative.map(|relative| entry.target.join(relative));
                                paths.matches(Some(&absolute_source), target.as_deref())
                            });
                        }
                    }
                    report.comparisons.extend(comparisons);
                }
                MaterializationIntent::PartialFile { .. } => {
                    // Partial ownership is a managed block, never a whole-file Git snapshot.
                    report.entry_diagnostic(
                        entry,
                        super::classify_fs(entry, &PartialFileMaterializer.classify(entry)?)?,
                    );
                }
                MaterializationIntent::Directory => report.entry_diagnostic(
                    entry,
                    super::classify_fs(entry, &SymlinkMaterializer.classify(entry)?)?,
                ),
                MaterializationIntent::Checkout => {
                    report.entry_diagnostic(entry, super::classify_checkout(entry)?)
                }
                _ => {}
            }
            // The backends above compare content and type; `status` adds ownership and
            // permission drift on top, so it has to be added here too. Declared Git
            // checkouts are the exception: `status` does not report it for them.
            if !matches!(entry.intent, MaterializationIntent::Checkout)
                && (entry.access.has_metadata() || entry.intent.is_virtual_checkout())
                && let operation @ Operation::RepairMetadata { .. } =
                    Plan::classify_for_reporting(desired, entry)?
            {
                report.entry_diagnostic(entry, super::classify_fs(entry, &operation)?);
            }
        }
        for (root, scope) in linked {
            let repo = Repository::open(&root)?;
            for &view in views {
                report.comparisons.push(Comparison {
                    repository: root.clone(),
                    scope: scope.iter().cloned().collect(),
                    view,
                    trees: None,
                    baseline: None,
                    scratch: Scratch::new(&repo)?,
                    // Index and worktree views diff the source repository itself.
                    retarget: None,
                });
            }
        }
        report.diagnostics.sort();
        report.diagnostics.dedup();
        Ok(report)
    }

    fn entry_diagnostic(&mut self, entry: &DesiredEntry, change: super::Change) {
        let diagnostic = super::DiffEntry {
            entry: entry.clone(),
            change,
        };
        if diagnostic.needs_attention() {
            self.diagnostics.push(diagnostic.to_string());
        }
    }

    fn link_diagnostic(
        &mut self,
        target: &Path,
        source: &Path,
        link_type: &LinkType,
        access: &crate::target_fs::Access,
    ) -> Result<()> {
        let problem = match actual::inspect_with(target, &access.fs)? {
            // Equal bytes alone cannot establish hard-link identity: a replaced
            // target must be reported even when its content has not changed.
            ActualState::File if matches!(link_type, LinkType::Hard) => {
                match crate::materialize::symlink::hard_link_matches_with(source, target, access) {
                    Ok(true) => None,
                    Ok(false) => Some(format!(
                        "replaced hard link (expected {})",
                        source.display()
                    )),
                    // Removing either name leaves the other inode intact; report
                    // drift without hiding diagnostics for the rest of the tree.
                    Err(error)
                        if error
                            .downcast_ref::<std::io::Error>()
                            .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
                    {
                        Some(format!(
                            "missing source or target for hard link (expected {})",
                            source.display()
                        ))
                    }
                    Err(error) => return Err(error),
                }
            }
            ActualState::Symlink { points_to } => {
                // Ownership requires the exact managed referent. Physical equivalence
                // alone must not hide a conflict that status and unapply retain.
                if points_to != source {
                    Some(format!(
                        "misdirected symlink (expected {})",
                        source.display()
                    ))
                } else if {
                    match access.fs.metadata(target, true) {
                        Ok(_) => false,
                        Err(error) if crate::target_fs::is_not_found(&error) => true,
                        Err(error) => return Err(error),
                    }
                } {
                    Some("broken symlink".into())
                } else {
                    None
                }
            }
            ActualState::Missing => Some("missing symlink".into()),
            actual => Some(format!("expected symlink, found {actual}")),
        };
        if let Some(problem) = problem {
            self.diagnostics
                .push(format!("{}: {problem}", target.display()));
        }
        Ok(())
    }
}

fn git_path(bytes: &[u8]) -> Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        Ok(PathBuf::from(std::str::from_utf8(bytes)?))
    }
}

fn collect_tree_paths(
    tree: &git2::Tree<'_>,
    prefix: &Path,
    paths: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    let mut failure = None;
    tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
        if entry.kind() != Some(git2::ObjectType::Tree) {
            match git_path(entry.name_bytes()) {
                Ok(path) => {
                    paths.insert(prefix.join(root).join(path));
                }
                Err(error) => {
                    failure = Some(error);
                    return git2::TreeWalkResult::Abort;
                }
            }
        }
        git2::TreeWalkResult::Ok
    })?;
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(())
}

fn virtual_comparisons(
    entry: &DesiredEntry,
    record: &state::VirtualCheckoutRecord,
    views: &[View],
    selection: Option<&crate::reporting::Paths>,
) -> Result<Vec<Comparison>> {
    if record.generated.is_some() || entry.intent.checkout_scope().rendered.is_some() {
        let mut comparisons = generated_comparisons(entry, record, views, selection)?;
        comparisons.extend(source_virtual_comparisons(entry, record, views, selection)?);
        return Ok(comparisons);
    }
    source_virtual_comparisons(entry, record, views, selection)
}

fn source_virtual_comparisons(
    entry: &DesiredEntry,
    record: &state::VirtualCheckoutRecord,
    views: &[View],
    selection: Option<&crate::reporting::Paths>,
) -> Result<Vec<Comparison>> {
    let Provenance::Overlay {
        source,
        default_branch,
        ..
    } = &entry.provenance
    else {
        anyhow::bail!("virtual checkout has no source");
    };
    let (repo, managed) = vc::discover_source(source, default_branch.as_deref())?;
    let scope = entry.intent.checkout_scope();
    let mut generated_destinations: BTreeSet<_> = scope
        .rendered
        .iter()
        .flat_map(|inventory| {
            inventory
                .iter()
                .filter(|(_, file)| file.generated)
                .map(|(path, _)| path.clone())
        })
        .collect();
    if let Some(generated) = &record.generated {
        generated_destinations.extend(generated.sources.keys().cloned());
    }
    let base = vc::base_tree(&repo, Some(&record.base_oid))?;
    let head = vc::base_tree(&repo, None)?;
    let mut base_entries = vc::tracked_entries(&base)?;
    let owns = |path: &Path| -> bool {
        path.strip_prefix(&managed).is_ok_and(|relative| {
            !generated_destinations.contains(relative)
                && scope.owns_source(relative)
                && !vc::is_overlay_metadata(relative)
                && selection.is_none_or(|selection| {
                    selection.matches(
                        Some(&source.join(relative)),
                        Some(&entry.target.join(relative)),
                    )
                })
        })
    };
    base_entries.retain(|path, _| owns(path));
    let index = repo.index()?;
    let mut index_entries = Entries::new();
    // Paths the user explicitly admitted without staging content: intent-to-add
    // reservations, and leaves `over add` recorded in a projected checkout.
    let mut admitted = BTreeSet::new();
    for item in index.iter() {
        let path = git_path(&item.path)?;
        if owns(&path) {
            ensure!(
                item.flags & 0x3000 == 0,
                "owned path '{}' has unresolved index conflicts",
                path.display()
            );
            // Intent-to-add reserves an index path, not a staged empty blob.
            // Its target content must remain an unstaged new-file addition.
            if IndexEntryExtendedFlag::from_bits_truncate(item.flags_extended).is_intent_to_add() {
                admitted.insert(path);
                continue;
            }
            if vc::is_supported_mode(item.mode) {
                index_entries.insert(path, (item.id, item.mode as i32));
            } else {
                ensure!(
                    base.get_path(&path)
                        .ok()
                        .map(|old| (old.id(), old.filemode() as u32))
                        == Some((item.id, item.mode)),
                    "unsupported staged virtual checkout entry at '{}'",
                    path.display()
                );
            }
        }
    }
    for path in base_entries.keys().chain(index_entries.keys()) {
        ensure!(
            scope.owns_target(path.strip_prefix(&managed)?),
            "source path '{}' collides with a protected target namespace",
            path.display()
        );
    }
    let mut head_entries = vc::tracked_entries(&head)?;
    head_entries.retain(|path, _| owns(path));
    // Only tracked paths are compared; target files Git does not track are never
    // discovered by listing the target.
    admitted.extend(
        scope
            .projection
            .iter()
            .flat_map(|leaves| leaves.iter())
            .map(|leaf| managed.join(leaf)),
    );
    let paths: BTreeSet<_> = base_entries
        .keys()
        .chain(index_entries.keys())
        .chain(head_entries.keys())
        .cloned()
        .chain(admitted)
        .collect();
    let mut comparisons = Vec::new();
    for &view in views {
        let scratch = Scratch::new(&repo)?;
        let mut right_entries = Entries::new();
        let left_entries;
        if view == View::Staged {
            left_entries = base_entries.clone();
            right_entries.clone_from(&index_entries);
        } else {
            ensure!(
                matches!(
                    actual::inspect_with(&entry.target, &entry.access.fs)?,
                    ActualState::Directory | ActualState::Missing
                ),
                "virtual checkout '{}' is not an ordinary directory",
                entry.target.display()
            );
            for path in paths.iter().cloned() {
                let relative = path.strip_prefix(&managed)?;
                if !owns(&path) || !scope.owns_target(relative) {
                    continue;
                }
                if let Some((content, mode)) =
                    target_content(&entry.target, relative, &entry.access)?
                {
                    vc::ensure_supported_path(&base, &index, &path)
                        .context("cannot compare unsupported virtual checkout content")?;
                    let canonical = canonical_entry(
                        &repo,
                        &scratch,
                        &path,
                        &content,
                        mode,
                        &[
                            // Keep index mode precedence while recognizing materializer-written
                            // base/HEAD blobs that a non-idempotent filter would corrupt.
                            index_entries.get(&path).copied(),
                            base_entries.get(&path).copied(),
                            head.get_path(&path)
                                .ok()
                                // A directory replaced by a file cannot supply its fallback mode.
                                .filter(|entry| entry.kind() == Some(git2::ObjectType::Blob))
                                .map(|entry| (entry.id(), entry.filemode())),
                        ],
                    )?;
                    right_entries.insert(path, canonical);
                }
            }
            // Commits newer than the base are in the index but not in the target
            // yet, so they are not part of what the target held before local edits.
            left_entries =
                vc::staged_baseline(&base_entries, &head_entries, &index_entries, &right_entries);
        }
        let left = vc::build_content_tree(&scratch.repo, &left_entries)?.id();
        let right = vc::build_content_tree(&scratch.repo, &right_entries)?.id();
        // Both trees hold only owned paths, so equal ids mean Git would print
        // nothing; without this skip every unchanged checkout floods the
        // output with a header that has no diff under it.
        if left == right {
            continue;
        }
        let scope: Vec<_> = left_entries
            .keys()
            .chain(right_entries.keys())
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        comparisons.push(Comparison {
            repository: repo
                .workdir()
                .context("source has no worktree")?
                .to_path_buf(),
            scope,
            view,
            trees: Some((left, right)),
            baseline: Some(format!("recorded base {}", record.base_oid)),
            scratch,
            // Tree paths include the overlay's directory in the source repository.
            retarget: Some(Retarget {
                strip: managed.clone(),
                target: entry.target.clone(),
            }),
        });
    }
    Ok(comparisons)
}

fn generated_comparisons(
    entry: &DesiredEntry,
    record: &state::VirtualCheckoutRecord,
    views: &[View],
    selection: Option<&crate::reporting::Paths>,
) -> Result<Vec<Comparison>> {
    if !views.contains(&View::Unstaged) {
        return Ok(Vec::new());
    }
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
    let (repo, _) = vc::discover_source(source, default_branch.as_deref())?;
    let analysis = crate::materialize::virtual_checkout::generated::analyze_scoped(
        entry,
        Some(record),
        selection,
    )?;
    let mut comparisons = Vec::new();
    for (label, right) in [("local", &analysis.local), ("desired", &analysis.desired)] {
        let scratch = Scratch::new(&repo)?;
        let tree = |inventory: &crate::desired::content::RenderedInventory| -> Result<_> {
            let entries = inventory
                .iter()
                .filter(|(path, _)| {
                    analysis.base.get(*path).is_some_and(|file| file.generated)
                        || analysis
                            .desired
                            .get(*path)
                            .is_some_and(|file| file.generated)
                })
                .map(|(path, file)| {
                    Ok((path.clone(), (scratch.repo.blob(&file.bytes)?, file.mode)))
                })
                .collect::<Result<_>>()?;
            Ok(vc::build_content_tree(&scratch.repo, &entries)?.id())
        };
        let left = tree(&analysis.base)?;
        let right_id = tree(right)?;
        if left == right_id {
            continue;
        }
        comparisons.push(Comparison {
            repository: repo
                .workdir()
                .context("source has no worktree")?
                .to_path_buf(),
            scope: analysis
                .base
                .keys()
                .chain(right.keys())
                .cloned()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            view: View::Unstaged,
            trees: Some((left, right_id)),
            baseline: Some(format!(
                "recorded base generated {label}: {}",
                record
                    .generated
                    .as_ref()
                    .map(|state| state.base.as_str())
                    .unwrap_or(&record.base_oid)
            )),
            scratch,
            // Generated paths are already relative to the checkout target.
            retarget: Some(Retarget {
                strip: PathBuf::new(),
                target: entry.target.clone(),
            }),
        });
    }
    Ok(comparisons)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::symlink::LinkType;
    use crate::plan::{Operation, PlanStep};

    #[cfg(unix)]
    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    fn equivalent_but_noncanonical_links_remain_conflicts_in_diff(#[case] alias: bool) {
        let td = tempfile::TempDir::new().unwrap();
        Repository::init(td.path()).unwrap();
        let source = td.path().join("source");
        let target = td.path().join("target");
        fs::write(&source, "same content").unwrap();
        let referent = if alias {
            let alias = td.path().join("alias");
            std::os::unix::fs::symlink(&source, &alias).unwrap();
            alias
        } else {
            PathBuf::from("source")
        };
        std::os::unix::fs::symlink(&referent, &target).unwrap();
        let entry = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::SymlinkSidecar {
                overlay: "ov".into(),
                config: td.path().join("link.link.toml"),
                template: source.display().to_string(),
                resolved: source.clone(),
            },
            intent: MaterializationIntent::SymlinkFile {
                source,
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        let desired = DesiredTree::from_entries(vec![entry]);
        assert!(
            crate::status::Report::build(&desired).unwrap().entries()[0]
                .status
                .needs_attention()
        );
        let report = Report::build(&desired, &[]).unwrap();
        assert_eq!(report.diagnostics.len(), 1);
        assert!(report.diagnostics[0].contains("misdirected symlink"));
        assert_eq!(fs::read_link(target).unwrap(), referent);
    }

    #[test]
    fn a_missing_hard_link_source_does_not_hide_other_diagnostics() {
        let td = tempfile::TempDir::new().unwrap();
        let source = td.path().join("source");
        let target = td.path().join("target");
        let missing_target = td.path().join("missing-target");
        fs::write(&source, "retained hard-link content").unwrap();
        fs::hard_link(&source, &target).unwrap();
        let entry = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::Overlay {
                overlay: "ov".into(),
                source: source.clone(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkFile {
                source: source.clone(),
                link_type: LinkType::Hard,
            },
            permissions: None,
        };
        let mut second = entry.clone();
        second.target = missing_target.clone();
        fs::remove_file(&source).unwrap();
        let desired = DesiredTree::from_entries(vec![entry, second]);
        let report = Report::build(&desired, &[]).unwrap();
        assert_eq!(report.diagnostics.len(), 2);
        assert!(report.diagnostics.iter().any(|diagnostic| {
            diagnostic.contains(&target.display().to_string())
                && diagnostic.contains("missing source")
        }));
        assert!(
            report
                .diagnostics
                .iter()
                .any(|diagnostic| { diagnostic.contains(&missing_target.display().to_string()) })
        );
        assert_eq!(
            fs::read_to_string(target).unwrap(),
            "retained hard-link content"
        );
    }

    #[rstest::rstest]
    #[case(LinkType::Hard, false)]
    #[case(LinkType::Hard, true)]
    #[case(LinkType::Soft, false)]
    #[tokio::test]
    async fn applied_links_agree_across_status_and_git_diff(
        #[case] link_type: LinkType,
        #[case] soft_fallback: bool,
    ) {
        let td = tempfile::TempDir::new().unwrap();
        Repository::init(td.path()).unwrap();
        let source = td.path().join("source");
        let target = td.path().join("target");
        fs::write(&source, "same content").unwrap();
        let entry = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::SymlinkSidecar {
                overlay: "ov".into(),
                config: td.path().join("link.link.toml"),
                template: source.display().to_string(),
                resolved: source.clone(),
            },
            intent: MaterializationIntent::SymlinkFile {
                source: source.clone(),
                link_type,
            },
            permissions: None,
        };
        let ctx = crate::exec::Context::builder().no_prompt(true).build();
        let mut applied = entry.clone();
        if soft_fallback {
            // A supported hard-link fallback must remain healthy for hard intent.
            applied.intent = MaterializationIntent::SymlinkFile {
                source: source.clone(),
                link_type: LinkType::Soft,
            };
        }
        SymlinkMaterializer
            .materialize(
                ctx,
                &PlanStep {
                    entry: applied,
                    operation: Operation::Create,
                },
            )
            .await
            .unwrap();
        let desired = DesiredTree::from_entries(vec![entry]);
        assert_eq!(
            crate::status::Report::build(&desired).unwrap().entries()[0].status,
            crate::status::Status::Applied
        );
        assert!(Report::build(&desired, &[]).unwrap().diagnostics.is_empty());
        fs::remove_file(&target).unwrap();
        fs::write(&target, "same content").unwrap();
        assert!(
            crate::status::Report::build(&desired).unwrap().entries()[0]
                .status
                .needs_attention()
        );
        assert_eq!(Report::build(&desired, &[]).unwrap().diagnostics.len(), 1);
    }
}
