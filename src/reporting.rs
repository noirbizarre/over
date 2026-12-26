//! Shared operand and path selection for read-only reports.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};

use crate::desired::{DesiredEntry, MaterializationIntent, Provenance};
use crate::exec::Context;
use crate::overlays::{Overlay, Repository, mapping};

fn relative_to(path: &Path, base: &Path) -> Option<PathBuf> {
    if let Ok(relative) = path.strip_prefix(base) {
        return Some(relative.to_path_buf());
    }
    // Resolve parent aliases without dereferencing a managed link at the leaf.
    let path = mapping::location(path).ok()?;
    let base = mapping::location(base).ok()?;
    path.strip_prefix(base).ok().map(Path::to_path_buf)
}

fn source_owner(repo: &Repository, source: &Path) -> Result<Option<String>> {
    let root = mapping::physical(&repo.root)?;
    let Some(relative) = relative_to(source, &root) else {
        return Ok(None);
    };
    let mut directory = if source.is_dir() {
        relative
    } else {
        relative.parent().unwrap_or(Path::new("")).to_path_buf()
    };
    while !directory.as_os_str().is_empty() {
        let candidate = root.join(&directory);
        if crate::overlays::EXTENSIONS.iter().any(|extension| {
            candidate
                .join(format!("{}.{}", crate::overlays::BASENAME, extension))
                .is_file()
        }) {
            return Ok(Some(repo.canonical_name(&directory.to_string_lossy())?));
        }
        directory.pop();
    }
    Ok(None)
}

#[derive(Clone, Default)]
pub(crate) struct Paths {
    paths: Vec<PathBuf>,
    matched: Arc<Mutex<Vec<bool>>>,
}

impl Paths {
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub fn owners(&self, repo: &Repository, root: &Path, sudo: bool) -> Result<Vec<Overlay>> {
        let mut names = BTreeSet::new();
        let mut state = None;
        for selected in &self.paths {
            let mut found = false;
            let mut candidates = vec![selected.clone()];
            if selected.is_dir() {
                for entry in walkdir::WalkDir::new(selected).min_depth(1) {
                    let entry = entry?;
                    if entry.file_type().is_symlink() {
                        candidates.push(entry.path().to_path_buf());
                    }
                }
            }
            for candidate in candidates {
                let source = match fs::canonicalize(&candidate) {
                    Ok(path) => path,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        if let Ok(link) = fs::read_link(&candidate) {
                            mapping::absolute(
                                &candidate.parent().unwrap_or(Path::new(".")).join(link),
                            )?
                        } else {
                            candidate.clone()
                        }
                    }
                    Err(error) => return Err(error.into()),
                };
                if let Some(name) = source_owner(repo, &source)? {
                    names.insert(name);
                    found = true;
                }
            }
            if !found || selected.is_dir() {
                if state.is_none() {
                    state = Some(
                        crate::materialize::virtual_checkout::state::state_file()?
                            .inspect_blocking()?,
                    );
                }
                for (key, record) in &state.as_ref().expect("state initialized above").checkouts {
                    let target = crate::materialize::virtual_checkout::state::target_for_key(key)?;
                    let selected_within = relative_to(selected, &target);
                    if selected_within.as_ref().is_some_and(|relative| {
                        record.scope.owns_target_kind(relative, selected.is_dir())
                    }) || (selected.is_dir() && relative_to(&target, selected).is_some())
                    {
                        names.insert(record.overlay.clone());
                        found = true;
                    }
                }
            }
            if !found {
                let ctx = crate::exec::Context::builder()
                    .read_only(true)
                    .privileged_inspection(sudo)
                    .root(root.to_path_buf())
                    .repository(repo.clone())
                    .no_uses(true)
                    .build();
                if let Some(overlay) = crate::selection::infer_reporting_path(&ctx, selected)? {
                    names.insert(overlay.name);
                }
            }
        }
        names.into_iter().map(|name| repo.get(&name)).collect()
    }

    pub fn matches(&self, source: Option<&Path>, target: Option<&Path>) -> bool {
        let mut matched = crate::utils::lock_ignoring_poison(&self.matched);
        let mut any = false;
        for (index, selected) in self.paths.iter().enumerate() {
            if [source, target]
                .into_iter()
                .flatten()
                .any(|path| relative_to(&mapping::lexical(path), selected).is_some())
            {
                matched[index] = true;
                any = true;
            }
        }
        any
    }

    pub fn entry(&self, entry: &DesiredEntry) -> bool {
        let source = match &entry.intent {
            MaterializationIntent::SymlinkDirectory { source, .. } => Some(source.as_path()),
            _ => match &entry.provenance {
                Provenance::Overlay { source, .. } => Some(source.as_path()),
                Provenance::SymlinkSidecar { config, .. }
                | Provenance::PartialSidecar { config, .. } => Some(config.as_path()),
                Provenance::Git { .. } => None,
            },
        };
        let mut direct = self.matches(source, Some(&entry.target));
        if let Provenance::SymlinkSidecar {
            config, resolved, ..
        } = &entry.provenance
        {
            direct |= self.matches(Some(config), Some(resolved));
        }
        if entry.intent.is_virtual_checkout()
            && let Some(inventory) = &entry.intent.checkout_scope().rendered
        {
            for (relative, file) in inventory.iter() {
                direct |= self.matches(Some(&file.source), Some(&entry.target.join(relative)));
            }
        }
        // A directory claim owns descendants even though it has only one status row.
        if entry.intent.is_virtual_checkout()
            || matches!(entry.intent, MaterializationIntent::SymlinkDirectory { .. })
        {
            let mut matched = crate::utils::lock_ignoring_poison(&self.matched);
            let mut any = false;
            for (index, selected) in self.paths.iter().enumerate() {
                let relative = relative_to(selected, &entry.target)
                    .or_else(|| source.and_then(|source| relative_to(selected, source)));
                if let Some(relative) = relative {
                    let source_path = source.map(|source| source.join(&relative));
                    let target_path = entry.target.join(&relative);
                    let owned = !entry.intent.is_virtual_checkout()
                        || entry.intent.checkout_scope().owns_target_kind(
                            &relative,
                            target_path.is_dir()
                                || source_path.as_ref().is_some_and(|path| path.is_dir()),
                        );
                    // Inspect the containing unit even when the selected leaf is deleted.
                    any |= owned;
                    if owned
                        && (target_path.symlink_metadata().is_ok()
                            || source_path.is_some_and(|path| path.symlink_metadata().is_ok()))
                    {
                        matched[index] = true;
                    }
                }
            }
            return direct || any;
        }
        direct
    }

    pub fn check(&self) -> Result<()> {
        let matched = crate::utils::lock_ignoring_poison(&self.matched);
        for (path, found) in self.paths.iter().zip(matched.iter()) {
            ensure!(*found, "no managed files match '{}'", path.display());
        }
        Ok(())
    }

    pub fn directory_subpaths(&self, source: &Path, target: &Path, config: &Path) -> Vec<PathBuf> {
        let mut result = BTreeSet::new();
        for selected in &self.paths {
            if relative_to(source, selected).is_some()
                || relative_to(target, selected).is_some()
                || relative_to(config, selected).is_some()
            {
                result.insert(PathBuf::new());
            } else if let Some(relative) =
                relative_to(selected, source).or_else(|| relative_to(selected, target))
            {
                result.insert(relative);
            }
        }
        result.into_iter().collect()
    }
}

/// The overlays a report covers: the owners of the given paths plus the named ones, else the
/// named ones, else all of them, else the active or host overlay, else all of them.
///
/// The flag is true when the report covers the whole collection. `sanitize` rewrites the errors
/// of selecting without any operand, for reports that must not print their causes.
pub(crate) fn overlays(
    repo: &Repository,
    root: &Path,
    names: &BTreeSet<String>,
    paths: &Paths,
    all: bool,
    sudo: bool,
    sanitize: fn(anyhow::Error) -> anyhow::Error,
) -> Result<(Vec<Result<Overlay>>, bool)> {
    if !paths.is_empty() {
        let mut selected = paths.owners(repo, root, sudo)?;
        for name in names {
            if !selected.iter().any(|overlay| &overlay.name == name) {
                selected.push(repo.get(name)?);
            }
        }
        return Ok((selected.into_iter().map(Ok).collect(), false));
    }
    if !names.is_empty() {
        return Ok((names.iter().map(|name| repo.get(name)).collect(), false));
    }
    if !all {
        let ctx = Context::builder()
            .read_only(true)
            .privileged_inspection(sudo)
            .root(root.to_path_buf())
            .repository(repo.clone())
            .build();
        if let Some(overlay) = crate::selection::infer_or_host(&ctx).map_err(sanitize)? {
            return Ok((vec![Ok(overlay)], false));
        }
    }
    let mut overlays = repo.inspect_overlays().map_err(sanitize)?;
    // Discovery lists only the innermost directories, so a parent directory or the repository
    // root that was applied by name has to be added back, or it would never be reported.
    for name in crate::applied::listed(repo, root) {
        if overlays
            .iter()
            .flatten()
            .all(|overlay| overlay.name != name)
            && let Ok(overlay) = repo.get(&name)
        {
            overlays.push(Ok(overlay));
        }
    }
    Ok((overlays, true))
}

pub(crate) fn operands(
    repo: &Repository,
    operands: &[String],
) -> Result<(BTreeSet<String>, Paths)> {
    if operands.is_empty() {
        return Ok((BTreeSet::new(), Paths::default()));
    }
    if !repo.root.exists() && !Path::new(&operands[0]).is_absolute() {
        // Preserve the established missing-overlay diagnostic when the repository itself is absent.
        repo.get(&operands[0])?;
    }
    let mut selected = BTreeSet::new();
    let mut paths = Vec::new();
    for operand in operands {
        if !matches!(
            Path::new(operand).components().next(),
            Some(std::path::Component::CurDir | std::path::Component::ParentDir)
        ) && repo.root.join(operand).is_dir()
            && !Path::new(operand).is_absolute()
        {
            selected.insert(repo.canonical_name(operand)?);
        } else {
            // A quoted `~` reaches us unexpanded, and would otherwise name a directory of that name.
            paths.push(mapping::absolute(&crate::utils::expand_tilde(operand))?);
        }
    }
    let matched = Arc::new(Mutex::new(vec![false; paths.len()]));
    Ok((selected, Paths { paths, matched }))
}
