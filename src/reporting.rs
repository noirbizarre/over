//! Shared operand and path selection for read-only reports.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};

use crate::desired::{DesiredEntry, MaterializationIntent, Provenance};
use crate::overlays::{Repository, mapping};

fn relative_to(path: &Path, base: &Path) -> Option<PathBuf> {
    if let Ok(relative) = path.strip_prefix(base) {
        return Some(relative.to_path_buf());
    }
    // Resolve parent aliases without dereferencing a managed link at the leaf.
    let path = mapping::location(path).ok()?;
    let base = mapping::location(base).ok()?;
    path.strip_prefix(base).ok().map(Path::to_path_buf)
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

    pub fn matches(&self, source: Option<&Path>, target: Option<&Path>) -> bool {
        let mut matched = self.matched.lock().expect("reporting path lock poisoned");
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
            let mut matched = self.matched.lock().expect("reporting path lock poisoned");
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
        let matched = self.matched.lock().expect("reporting path lock poisoned");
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
    let names = repo
        .overlay_dirs(true)?
        .into_iter()
        .map(|directory| {
            repo.canonical_name(&directory.strip_prefix(&repo.root)?.to_string_lossy())
        })
        .collect::<Result<BTreeSet<_>>>()?;
    let mut selected = BTreeSet::new();
    let mut paths = Vec::new();
    for operand in operands {
        if !matches!(
            Path::new(operand).components().next(),
            Some(std::path::Component::CurDir | std::path::Component::ParentDir)
        ) && (names.contains(operand) || repo.root.join(operand).is_dir())
            && !Path::new(operand).is_absolute()
        {
            selected.insert(repo.canonical_name(operand)?);
        } else {
            paths.push(mapping::absolute(Path::new(operand))?);
        }
    }
    let matched = Arc::new(Mutex::new(vec![false; paths.len()]));
    Ok((selected, Paths { paths, matched }))
}
