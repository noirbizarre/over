//! Restore explicit owned checkout paths without reconciling or advancing state.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};

use crate::actions::git::restore::{RestorePath, restore_paths};
use crate::desired::{DesiredEntry, DesiredTree, MaterializationIntent, Provenance};
use crate::exec::Ctx;
use crate::materialize::virtual_checkout::state::VirtualCheckoutRecord;
use crate::materialize::virtual_checkout::{git, state};
use crate::overlays::Overlay;

#[derive(Clone, Debug, Default)]
pub struct RestoreOptions {
    pub source: Option<String>,
    pub staged: bool,
    pub worktree: bool,
    /// Restore every owned tracked file of the overlay instead of explicit paths.
    pub whole_overlay: bool,
}

impl RestoreOptions {
    pub(crate) fn writes_worktree(&self) -> bool {
        self.worktree || !self.staged
    }
}

/// Fail closed unless a path has exactly one own virtual-checkout owner.
pub(crate) fn owner<'a>(
    tree: &'a DesiredTree,
    path: &Path,
    overlay: &str,
) -> Result<&'a crate::desired::DesiredEntry> {
    ensure!(
        !tree.entries().iter().any(|entry| {
            !entry.intent.is_virtual_checkout()
                && !matches!(entry.intent, MaterializationIntent::Directory)
                && path.starts_with(&entry.target)
        }),
        "'{}' belongs to an independent materialization",
        path.display()
    );
    let owners: Vec<_> = tree
        .entries()
        .iter()
        .filter(|entry| entry.intent.is_virtual_checkout() && crate::stage::owns(entry, path))
        .collect();
    // Each failure needs its own advice: a name the user can fix differs from an ambiguity.
    match owners.as_slice() {
        [only] => Ok(only),
        [] => {
            // A checkout root is owned by no entry but is the most likely operand mistake.
            let is_root = tree
                .entries()
                .iter()
                .any(|entry| entry.intent.is_virtual_checkout() && entry.target == path);
            if is_root {
                bail!(checkout_root_message(path, overlay))
            }
            bail!(
                "'{}' is not inside a checkout of overlay '{overlay}'; pass --overlay NAME to select another overlay",
                path.display()
            )
        }
        several => bail!(
            "'{}' is owned by several checkouts ({}); restore it through a more specific path",
            path.display(),
            several
                .iter()
                .map(|entry| entry.target.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn checkout_root_message(path: &Path, overlay: &str) -> String {
    format!(
        "'{}' is a checkout root; name the overlay '{overlay}' to restore all of its files, or give files inside it",
        path.display()
    )
}

/// Everything restore needs, gathered without changing anything.
struct Collected {
    requests: Vec<RestorePath>,
    associations: Vec<(DesiredEntry, VirtualCheckoutRecord)>,
    generated: BTreeMap<PathBuf, (DesiredEntry, Vec<PathBuf>)>,
}

impl Collected {
    /// Target files this request would touch, in a stable order.
    fn files(&self) -> Vec<PathBuf> {
        let mut files: BTreeSet<PathBuf> = self
            .requests
            .iter()
            .map(|request| request.root.join(&request.relative))
            .collect();
        for (entry, paths) in self.generated.values() {
            files.extend(paths.iter().map(|path| entry.target.join(path)));
        }
        files.into_iter().collect()
    }
}

/// Validate the request exactly as `restore` would, and list the target files it covers.
///
/// The CLI calls this before asking for approval, so a request that cannot succeed fails
/// first and nothing privileged is started for it.
pub async fn check(
    ctx: &Ctx,
    overlay: &Overlay,
    paths: &[PathBuf],
    options: &RestoreOptions,
) -> Result<Vec<PathBuf>> {
    let (ctx, overlay, paths, options) = (
        ctx.clone(),
        overlay.clone(),
        paths.to_vec(),
        options.clone(),
    );
    tokio::task::spawn_blocking(move || {
        collect(&ctx, &overlay, &paths, &options).map(|collected| collected.files())
    })
    .await?
}

pub async fn restore(
    ctx: &Ctx,
    overlay: &Overlay,
    paths: &[PathBuf],
    options: &RestoreOptions,
) -> Result<()> {
    let (ctx, overlay, paths, options) = (
        ctx.clone(),
        overlay.clone(),
        paths.to_vec(),
        options.clone(),
    );
    tokio::task::spawn_blocking(move || restore_blocking(&ctx, &overlay, &paths, &options)).await?
}

/// The files an overlay-wide restore would change, as target paths.
///
/// The same inspection `over status` reports decides which files differ, so restore
/// and status never disagree about what is modified. `--source` compares with an
/// arbitrary revision that status does not inspect, so it covers every tracked file.
fn overlay_files(tree: &DesiredTree, options: &RestoreOptions) -> Result<Vec<PathBuf>> {
    let mut files = BTreeSet::new();
    let mut snapshots = crate::status::virtual_checkout::Snapshots::default();
    for entry in tree.entries() {
        if !entry.intent.is_virtual_checkout() {
            continue;
        }
        let Provenance::Overlay {
            source,
            default_branch,
            ..
        } = &entry.provenance
        else {
            continue;
        };
        let mut relatives: BTreeSet<PathBuf> = BTreeSet::new();
        if options.source.is_some() {
            let scope = entry.intent.checkout_scope();
            let (repo, managed) = git::discover_source(source, default_branch.as_deref())?;
            let head = crate::materialize::virtual_checkout::host::tip(&repo)?.tree()?;
            relatives.extend(git::scoped_entries(&repo, &head, &managed, &scope)?.into_keys());
            // Files staged but not yet committed are tracked by the index only.
            for (indexed, _) in git::index_entries(&repo)?.iter() {
                if let Some(relative) = git::relative_index_path(indexed, &managed)?
                    && scope.owns_source(&relative)
                    && !crate::secrets::is_encrypted(&relative)
                {
                    relatives.insert(relative);
                }
            }
            relatives
                .extend(crate::materialize::virtual_checkout::generated::generated_paths(entry)?);
        } else {
            let inspection =
                crate::status::virtual_checkout::inspect_tracked_cached(entry, &mut snapshots)?;
            // Without --staged the index is the source and the worktree the destination;
            // --staged alone reads HEAD into the index, so status's staged list applies.
            if options.writes_worktree() {
                relatives.extend(inspection.unstaged.iter().map(|change| change.path.clone()));
            }
            if options.staged {
                relatives.extend(inspection.staged.iter().map(|change| change.path.clone()));
            }
        }
        for relative in relatives {
            // Metadata files are never restorable, so listing them would fail the whole request.
            if !relative.as_os_str().is_empty() && !git::is_overlay_metadata(&relative) {
                files.insert(entry.target.join(relative));
            }
        }
    }
    Ok(files.into_iter().collect())
}

fn restore_blocking(
    ctx: &Ctx,
    overlay: &Overlay,
    paths: &[PathBuf],
    options: &RestoreOptions,
) -> Result<()> {
    let _ownership = if ctx.dry_run {
        None
    } else {
        Some(state::mutation_guard()?)
    };
    let collected = collect(ctx, overlay, paths, options)?;
    for (entry, paths) in collected.generated.values() {
        crate::materialize::virtual_checkout::generated::restore(entry, paths, true)?;
    }
    restore_paths(&collected.requests, options, ctx.dry_run, || {
        for (entry, original) in &collected.associations {
            let current = state::record_for_entry(entry)?
                .context("checkout association disappeared while preparing restore")?;
            state::verify(entry, &current)?;
            ensure!(
                current == *original,
                "checkout state changed while preparing restore; rerun over restore"
            );
        }
        Ok(())
    })?;
    for (entry, paths) in collected.generated.values() {
        crate::materialize::virtual_checkout::generated::restore(entry, paths, ctx.dry_run)?;
    }
    if !ctx.dry_run && options.writes_worktree() {
        // A restored file holds the version the user chose, so its merge is settled.
        let restored = collected.files();
        for (entry, _) in &collected.associations {
            state::clear_unresolved(entry, &restored)?;
        }
    }
    Ok(())
}

fn collect(
    ctx: &Ctx,
    overlay: &Overlay,
    paths: &[PathBuf],
    options: &RestoreOptions,
) -> Result<Collected> {
    let tree = DesiredTree::build_restore(ctx, overlay)?;
    let expanded;
    let paths = if options.whole_overlay {
        ensure!(
            paths.is_empty(),
            "name an overlay or files to restore, not both"
        );
        // An overlay with no differences is a normal outcome the caller reports.
        expanded = overlay_files(&tree, options)?;
        &expanded[..]
    } else {
        ensure!(!paths.is_empty(), "specify at least one file to restore");
        paths
    };
    let routing = overlay.resolve_mappings(ctx)?;
    let policy = crate::overlays::ignore::SourcePolicy::new(&ctx.repository.root, overlay)?;
    let mut checked = BTreeSet::new();
    let mut requests = Vec::new();
    let mut associations = Vec::new();
    let mut generated_requests: BTreeMap<PathBuf, (DesiredEntry, Vec<PathBuf>)> = BTreeMap::new();
    for input in paths {
        let logical = routing.logical_path_for(input)?;
        ensure!(
            !crate::secrets::is_encrypted(&logical),
            "encrypted checkout restore is unsupported"
        );
        let target = routing.target_for(&logical);
        if !checked.insert(target.clone()) {
            continue;
        }
        ensure!(
            policy.includes(&overlay.root.join(&logical), false),
            "'{}' is ignored or is control metadata",
            target.display()
        );
        let entry = owner(&tree, &target, &overlay.name)?;
        let relative = target.strip_prefix(&entry.target)?;
        // A directory root can have an owner, so the root is rejected here as well as in `owner`.
        ensure!(
            !relative.as_os_str().is_empty(),
            "{}",
            checkout_root_message(&target, &overlay.name)
        );
        if crate::materialize::virtual_checkout::generated::generated_paths(entry)?
            .contains(relative)
        {
            ensure!(
                !options.staged && options.source.is_none(),
                "generated output can only be restored from its generated desired snapshot; edit the source template for source changes"
            );
            generated_requests
                .entry(entry.target.clone())
                .or_insert_with(|| (entry.clone(), Vec::new()))
                .1
                .push(relative.to_path_buf());
            continue;
        }
        let scope = entry.intent.checkout_scope();
        ensure!(
            !relative.as_os_str().is_empty()
                && scope.owns_source(relative)
                && !git::is_overlay_metadata(relative),
            "'{}' is not an owned checkout file",
            target.display()
        );
        let record = state::record_for_entry(entry)?.with_context(|| {
            format!(
                "no checkout at '{}'; run over apply first",
                entry.target.display()
            )
        })?;
        state::verify(entry, &record)?;
        let Provenance::Overlay {
            source,
            default_branch,
            ..
        } = &entry.provenance
        else {
            unreachable!("checkout entries carry overlay provenance")
        };
        let (repo, managed) = git::discover_source(source, default_branch.as_deref())?;
        requests.push(RestorePath {
            access: entry.access.clone(),
            repository: repo.path().to_path_buf(),
            tracked: repo.tracked().map(str::to_owned),
            source: managed.join(relative),
            root: entry.target.clone(),
            relative: relative.to_path_buf(),
        });
        associations.push((entry.clone(), record));
    }
    Ok(Collected {
        requests,
        associations,
        generated: generated_requests,
    })
}
