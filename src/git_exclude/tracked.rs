//! Offer to resolve a path that Git and an overlay both track.
//!
//! An exclude entry cannot hide a tracked file, so such a path stays managed by
//! two owners. The only fix over can make on its own is to stop managing the
//! file, which means deleting it from the overlay. That is destructive, so it is
//! offered per path and never happens without an answer.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context as _, Result, anyhow};

use super::{ExcludeReport, TrackedConflict};
use crate::desired::{DesiredTree, MaterializationIntent, Provenance};
use crate::ui;
use crate::ui::prompt::Prompts;
use crate::ui::{emojis, style};

/// A tracked conflict whose overlay file over knows how to delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removable {
    pub overlay: String,
    /// Path inside the Git repository that tracks it.
    pub path: PathBuf,
    pub repo_root: PathBuf,
    /// The file in the overlay that manages the target.
    pub source: PathBuf,
}

/// The overlay file behind a conflict, or `None` when it cannot be named with
/// certainty. A wrong guess would delete an unrelated file, so every case that
/// is not a plain one-to-one file mapping is left to the user.
pub fn resolve(desired: &DesiredTree, conflict: &TrackedConflict) -> Option<Removable> {
    // The deepest entry wins, as it does when exclusions are computed: a file
    // declared inside a checkout is owned by its own entry, not by the checkout.
    let entry = desired
        .entries()
        .iter()
        .filter(|entry| {
            entry.provenance.overlay() == conflict.overlay
                && conflict.target.starts_with(&entry.target)
                && (entry.target == conflict.target || entry.intent.is_virtual_checkout())
        })
        .max_by_key(|entry| entry.target.components().count())?;
    let source = match (&entry.intent, &entry.provenance) {
        (MaterializationIntent::SymlinkFile { source, .. }, _)
            if entry.target == conflict.target =>
        {
            source.clone()
        }
        // A generated file has no source file of its own to delete.
        (
            MaterializationIntent::RenderedFile(file) | MaterializationIntent::EphemeralFile(file),
            _,
        ) if entry.target == conflict.target && !file.generated => file.source.clone(),
        (
            MaterializationIntent::VirtualCheckout
            | MaterializationIntent::ScopedVirtualCheckout(_),
            Provenance::Overlay { source, .. },
        ) if entry.target != conflict.target => {
            let relative = conflict.target.strip_prefix(&entry.target).ok()?;
            match entry.intent.checkout_scope().rendered {
                Some(inventory) => {
                    let file = inventory.get(relative)?;
                    if file.generated {
                        return None;
                    }
                    file.source.clone()
                }
                None => source.join(relative),
            }
        }
        _ => return None,
    };
    // Only a file: removing a directory would take unrelated overlay content too.
    let metadata = fs::symlink_metadata(&source).ok()?;
    (!metadata.is_dir()).then(|| Removable {
        overlay: conflict.overlay.clone(),
        path: conflict.path.clone(),
        repo_root: conflict.repo_root.clone(),
        source,
    })
}

/// One removable entry per conflicting path, even when several groups report it.
pub fn removable(desired: &DesiredTree, report: &ExcludeReport) -> Vec<Removable> {
    let mut seen = BTreeSet::new();
    report
        .tracked_conflicts
        .iter()
        .filter(|conflict| seen.insert((conflict.overlay.clone(), conflict.target.clone())))
        .filter_map(|conflict| resolve(desired, conflict))
        .collect()
}

/// Delete the overlay file of every conflict `ask` confirms, and return those.
///
/// The files in the target repository are never touched: Git keeps tracking
/// them, which is the state the user chose by confirming.
pub fn remove_confirmed(
    candidates: Vec<Removable>,
    mut ask: impl FnMut(&Removable) -> Result<bool>,
) -> Result<Vec<Removable>> {
    let mut removed = Vec::new();
    for candidate in candidates {
        if !ask(&candidate)? {
            continue;
        }
        fs::remove_file(&candidate.source).with_context(|| {
            format!(
                "failed to remove '{}' from overlay '{}'",
                candidate.source.display(),
                candidate.overlay
            )
        })?;
        removed.push(candidate);
    }
    Ok(removed)
}

/// Ask, once per path, whether to remove the overlay file. Without a user to
/// answer (`interactive` is false) it neither asks nor changes anything.
pub fn offer_removal(
    desired: &DesiredTree,
    report: &ExcludeReport,
    interactive: bool,
) -> Result<Vec<Removable>> {
    if !interactive {
        return Ok(Vec::new());
    }
    let candidates = removable(desired, report);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let removed = remove_confirmed(candidates, |candidate| {
        Prompts::for_question(&question(candidate))
            .confirm()
            // A deletion must never be the answer to pressing Enter.
            .default(false)
            .interact()
            .map_err(|error| anyhow!("could not read the removal confirmation: {error}"))
    })?;
    for item in &removed {
        ui::info(format!(
            "{} removed {} from overlay {}; Git still tracks {} in {}",
            emojis::checkmark(),
            style::path(item.source.display()),
            style::overlay(&item.overlay),
            style::path(item.path.display()),
            style::repository(item.repo_root.display()),
        ));
    }
    Ok(removed)
}

fn question(candidate: &Removable) -> String {
    format!(
        "{} is tracked by Git in {} and managed by overlay {}. Remove {} from the overlay?",
        style::path(candidate.path.display()).for_stderr(),
        style::repository(candidate.repo_root.display()).for_stderr(),
        style::overlay(&candidate.overlay).for_stderr(),
        style::path(candidate.source.display()).for_stderr(),
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use assert_fs::TempDir;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::actions::symlink::LinkType;
    use crate::desired::DesiredEntry;

    fn symlink_entry(overlay: &str, source: &Path, target: &Path) -> DesiredEntry {
        DesiredEntry {
            access: Default::default(),
            target: target.to_path_buf(),
            provenance: Provenance::Overlay {
                overlay: overlay.into(),
                source: source.to_path_buf(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkFile {
                source: source.to_path_buf(),
                link_type: LinkType::Soft,
            },
            permissions: None,
        }
    }

    fn conflict(overlay: &str, root: &Path, target: &Path) -> TrackedConflict {
        TrackedConflict {
            repo_root: root.to_path_buf(),
            path: target.strip_prefix(root).unwrap().to_path_buf(),
            target: target.to_path_buf(),
            overlay: overlay.into(),
        }
    }

    #[test]
    fn a_symlinked_file_resolves_to_its_overlay_source() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("overlay/mise.toml");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, "x").unwrap();
        let target = temp.path().join("repo/mise.toml");
        let desired = DesiredTree::from_entries(vec![symlink_entry("demo", &source, &target)]);

        let found = resolve(
            &desired,
            &conflict("demo", &temp.path().join("repo"), &target),
        );

        assert_eq!(found.map(|found| found.source), Some(source));
    }

    #[test]
    fn a_conflict_owned_by_another_overlay_is_not_resolved() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("overlay/mise.toml");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, "x").unwrap();
        let target = temp.path().join("repo/mise.toml");
        let desired = DesiredTree::from_entries(vec![symlink_entry("demo", &source, &target)]);

        let found = resolve(
            &desired,
            &conflict("other", &temp.path().join("repo"), &target),
        );

        assert_eq!(found, None);
    }

    #[test]
    fn a_missing_overlay_file_is_not_resolved() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("overlay/mise.toml");
        let target = temp.path().join("repo/mise.toml");
        let desired = DesiredTree::from_entries(vec![symlink_entry("demo", &source, &target)]);

        let found = resolve(
            &desired,
            &conflict("demo", &temp.path().join("repo"), &target),
        );

        assert_eq!(found, None);
    }

    #[test]
    fn a_directory_source_is_never_offered_for_removal() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("overlay/dir");
        fs::create_dir_all(&source).unwrap();
        let target = temp.path().join("repo/dir");
        let desired = DesiredTree::from_entries(vec![symlink_entry("demo", &source, &target)]);

        let found = resolve(
            &desired,
            &conflict("demo", &temp.path().join("repo"), &target),
        );

        assert_eq!(found, None);
    }

    #[test]
    fn only_a_confirmed_conflict_is_removed() {
        let temp = TempDir::new().unwrap();
        let kept = temp.path().join("kept.toml");
        let gone = temp.path().join("gone.toml");
        fs::write(&kept, "x").unwrap();
        fs::write(&gone, "x").unwrap();
        let candidate = |source: &Path| Removable {
            overlay: "demo".into(),
            path: source.file_name().unwrap().into(),
            repo_root: temp.path().to_path_buf(),
            source: source.to_path_buf(),
        };

        let removed = remove_confirmed(vec![candidate(&kept), candidate(&gone)], |item| {
            Ok(item.source == gone)
        })
        .unwrap();

        assert_eq!(removed.len(), 1);
        assert!(kept.exists());
        assert!(!gone.exists());
    }

    #[test]
    fn a_non_interactive_run_never_removes_or_asks() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("overlay/mise.toml");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, "x").unwrap();
        let target = temp.path().join("repo/mise.toml");
        let desired = DesiredTree::from_entries(vec![symlink_entry("demo", &source, &target)]);
        let report = ExcludeReport {
            tracked_conflicts: vec![conflict("demo", &temp.path().join("repo"), &target)],
            ..Default::default()
        };

        let removed = offer_removal(&desired, &report, false).unwrap();

        assert!(removed.is_empty());
        assert!(source.exists());
    }

    #[test]
    fn a_path_reported_twice_is_offered_once() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("overlay/mise.toml");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, "x").unwrap();
        let target = temp.path().join("repo/mise.toml");
        let desired = DesiredTree::from_entries(vec![symlink_entry("demo", &source, &target)]);
        let one = conflict("demo", &temp.path().join("repo"), &target);
        let report = ExcludeReport {
            tracked_conflicts: vec![one.clone(), one],
            ..Default::default()
        };

        assert_eq!(removable(&desired, &report).len(), 1);
    }
}
