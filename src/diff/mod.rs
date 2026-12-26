//! What `over diff` prints: Git comparisons live in [`git`], and the entries Git
//! cannot compare (managed blocks, directories, checkouts, ciphertext) become
//! diagnostics built from [`Change`].
//!
//! [`Change`] is deliberately its own taxonomy, distinct from
//! [`status::Status`] (ADR-013): `status` says whether an entry needs
//! attention, while a diagnostic says what differs.

mod content;
pub(crate) mod git;

use std::fmt;

use anyhow::{Context as _, Result};

use crate::actions::partial::{self, BlockState};
use crate::desired::{DesiredEntry, MaterializationIntent};
use crate::plan::actual;
use crate::plan::{ActualState, Operation};
use crate::status::{self, Status};
use crate::ui::{emojis, style};

pub(crate) use content::ContentDiff;

/// What differs (if anything) between a [`DesiredEntry`] and actual state.
#[derive(Debug, Clone)]
pub(crate) enum Change {
    /// Target already matches desired state — nothing to show.
    Unchanged,
    /// Target doesn't exist yet.
    Missing,
    /// Same kind of entity as desired, but its content or metadata differs.
    Modified(ContentDiff),
    /// A fundamentally different kind of entity occupies the target than
    /// what's desired (e.g. a file where a directory was expected) — no
    /// meaningful line diff to show.
    Unexpected { actual: ActualState },
    /// A checkout path that isn't a valid git repository.
    Broken,
    /// Git checkout state, or content that needs unlocking. Reuses
    /// [`status::Status`] so both commands word it the same way.
    Checkout(Status),
}

/// One [`DesiredEntry`] paired with what differs about it.
#[derive(Debug, Clone)]
pub(crate) struct DiffEntry {
    pub entry: DesiredEntry,
    pub change: Change,
}

impl DiffEntry {
    /// Whether this entry has anything worth showing.
    pub fn needs_attention(&self) -> bool {
        !matches!(self.change, Change::Unchanged)
    }
}

impl fmt::Display for DiffEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let target = style::path(self.entry.target.display());
        match &self.change {
            Change::Unchanged => write!(
                f,
                "{} {} {}",
                emojis::checkmark(),
                style::white("unchanged:"),
                target
            ),
            Change::Missing => write!(
                f,
                "{} {} {}",
                emojis::crossmark(),
                style::white("missing:"),
                target
            ),
            Change::Broken => write!(
                f,
                "{} {} {}",
                emojis::warning(),
                style::yellow("broken:"),
                target
            ),
            Change::Unexpected { actual } => write!(
                f,
                "{} {} {} (found {})",
                emojis::warning(),
                style::yellow("unexpected:"),
                target,
                actual,
            ),
            Change::Modified(diff) => {
                writeln!(
                    f,
                    "{} {} {}",
                    emojis::warning(),
                    style::yellow("modified:"),
                    target
                )?;
                write!(f, "{diff}")
            }
            // Delegate to `status::EntryStatus`'s own `Display` for the
            // ahead/behind/diverged/modified/conflict wording, rather
            // than re-deriving it here.
            Change::Checkout(current) => {
                let entry_status = status::EntryStatus {
                    entry: self.entry.clone(),
                    status: current.clone(),
                };
                write!(f, "{entry_status}")
            }
        }
    }
}

/// Classify a filesystem entry's `Operation` into a [`Change`].
fn classify_fs(entry: &DesiredEntry, operation: &Operation) -> Result<Change> {
    match operation {
        Operation::NeedsUnlock => Ok(Change::Checkout(Status::Locked)),
        Operation::Create => Ok(Change::Missing),
        // Links are compared by `git::Report::link_diagnostic`, so no entry
        // reaching this function can be applied yet broken.
        Operation::Noop => Ok(Change::Unchanged),
        Operation::Conflict { current } => classify_conflict(entry, current),
        // A pending rule-change migration (#129, blocked or not): a
        // fundamentally different kind of entity occupies the target than
        // what's currently desired — exactly what `Unexpected` already
        // means, no meaningful line diff to show either way.
        Operation::Migrate { .. } => Ok(Change::Unexpected {
            actual: actual::inspect_with(&entry.target, &entry.access.fs)?,
        }),
        // A permission-only drift (#65): content/kind already matches, only
        // the mode differs, so render it as a one-line text diff.
        Operation::Repair { current, desired } => Ok(Change::Modified(ContentDiff::from_texts(
            &current.to_string(),
            &desired.to_string(),
        ))),
        Operation::RepairMetadata { current, desired } => Ok(Change::Modified(
            ContentDiff::from_texts(&current.to_string(), &desired.to_string()),
        )),
        Operation::Deferred => {
            anyhow::bail!("entry classification is deferred without a scaffold blocker")
        }
    }
}

/// Classify an `Operation::Conflict` into a [`Change`].
fn classify_conflict(entry: &DesiredEntry, current: &ActualState) -> Result<Change> {
    match (&entry.intent, current) {
        // A partial-managed block drifted (or its markers are malformed):
        // diff just the block's content, not the whole file — the rest of
        // the target is never `over`'s concern.
        (MaterializationIntent::PartialFile { content, marker }, ActualState::File) => {
            let current_text = entry
                .access
                .fs
                .read_to_string(&entry.target)
                .with_context(|| format!("failed to read {}", entry.target.display()))?;
            let existing_block = match partial::find_block(&current_text, marker) {
                BlockState::Found(x) => x.to_string(),
                // Absent/malformed: nothing block-shaped to diff against —
                // fall back to the whole file so at least something useful
                // is shown.
                _ => current_text,
            };
            Ok(Change::Modified(ContentDiff::from_texts(
                &existing_block,
                content,
            )))
        }
        // Everything else structurally mismatched (a directory expected,
        // or a directory-symlink expected but a real file/directory
        // found): nothing meaningful to diff.
        _ => Ok(Change::Unexpected {
            actual: current.clone(),
        }),
    }
}

/// Classify a `MaterializationIntent::Checkout` entry, reusing
/// `status::git::inspect` unchanged.
fn classify_checkout(entry: &DesiredEntry) -> Result<Change> {
    Ok(match status::git::inspect(entry)? {
        Status::Applied => Change::Unchanged,
        Status::Missing => Change::Missing,
        Status::Broken => Change::Broken,
        other => Change::Checkout(other),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::symlink::LinkType;
    use assert_fs::TempDir;
    use std::fs;

    /// Build a declared (non-root, `repo_key != "."`) `Checkout` entry
    /// backed by a real committed git repo at `path`, whose `origin`
    /// remote is set to `url` — the shared fixture for the two declared-
    /// repo tests below (#140).
    fn declared_checkout_entry(path: &std::path::Path, url: &str) -> DesiredEntry {
        use crate::actions::git::config::GitRepoConfig;
        use git2::{Repository as GitRepository, Signature};

        let repo = GitRepository::init(path).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "test@test.com").unwrap();
        drop(cfg);
        let sig = Signature::now("Test", "test@test.com").unwrap();
        fs::write(path.join("README.md"), "# Test").unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
            .unwrap();
        repo.remote("origin", url).unwrap();

        DesiredEntry {
            access: Default::default(),
            target: path.to_path_buf(),
            provenance: crate::desired::Provenance::Git {
                overlay: "ov".to_string(),
                repo_key: ".config/nvim".to_string(),
                config: Box::new(GitRepoConfig {
                    url: url.to_string(),
                    branch: None,
                    tag: None,
                    rev: None,
                    recurse_submodules: false,
                    worktree: false,
                    per_worktree_config: false,
                    worktrees: None,
                    remotes: None,
                    config: None,
                    worktree_config: None,
                }),
            },
            intent: MaterializationIntent::Checkout,
            permissions: None,
        }
    }

    #[test]
    fn drifted_partial_block_produces_block_level_diff() {
        let td = TempDir::new().unwrap();
        let target = td.path().join("file.txt");
        fs::write(
            &target,
            "before\n# >>> over: m >>>\nhand-edited\n# <<< over: m <<<\nafter\n",
        )
        .unwrap();
        let entry = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: crate::desired::Provenance::PartialSidecar {
                overlay: "ov".to_string(),
                config: std::path::PathBuf::from("/repo/ov/aliases.partial.toml"),
            },
            intent: MaterializationIntent::PartialFile {
                content: "alias x=y".to_string(),
                marker: "m".to_string(),
            },
            permissions: None,
        };
        let change = classify_conflict(&entry, &ActualState::File).unwrap();
        match change {
            Change::Modified(diff) => {
                let s = format!("{diff}");
                assert!(s.contains("hand-edited"));
                assert!(s.contains("alias x=y"));
                assert!(!s.contains("before"));
                assert!(!s.contains("after"));
            }
            other => panic!("expected Modified, got {other:?}"),
        }
    }

    #[test]
    #[cfg(unix)]
    fn drifted_partial_block_reports_context_when_target_is_unreadable() {
        use std::os::unix::fs::PermissionsExt;

        let td = TempDir::new().unwrap();
        let target = td.path().join("file.txt");
        fs::write(
            &target,
            "before\n# >>> over: m >>>\nhand-edited\n# <<< over: m <<<\nafter\n",
        )
        .unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();
        let entry = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: crate::desired::Provenance::PartialSidecar {
                overlay: "ov".to_string(),
                config: std::path::PathBuf::from("/repo/ov/aliases.partial.toml"),
            },
            intent: MaterializationIntent::PartialFile {
                content: "alias x=y".to_string(),
                marker: "m".to_string(),
            },
            permissions: None,
        };
        let result = classify_conflict(&entry, &ActualState::File);

        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();

        let err = result.unwrap_err();
        assert!(err.to_string().contains("failed to read"));
    }

    #[test]
    fn malformed_partial_block_falls_back_to_whole_file_diff() {
        let td = TempDir::new().unwrap();
        let target = td.path().join("file.txt");
        // Begin marker with no matching end marker: `find_block` reports
        // `Malformed`, which has no block-shaped region to diff against.
        fs::write(&target, "# >>> over: m >>>\nstray, no end marker\n").unwrap();
        let entry = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: crate::desired::Provenance::PartialSidecar {
                overlay: "ov".to_string(),
                config: std::path::PathBuf::from("/repo/ov/aliases.partial.toml"),
            },
            intent: MaterializationIntent::PartialFile {
                content: "alias x=y".to_string(),
                marker: "m".to_string(),
            },
            permissions: None,
        };
        let change = classify_conflict(&entry, &ActualState::File).unwrap();
        match change {
            Change::Modified(diff) => {
                let s = format!("{diff}");
                assert!(s.contains("stray, no end marker"));
                assert!(s.contains("alias x=y"));
            }
            other => panic!("expected Modified, got {other:?}"),
        }
    }

    #[test]
    fn a_file_occupying_a_directory_target_is_unexpected() {
        let entry = DesiredEntry {
            access: Default::default(),
            target: std::path::PathBuf::from("/repo/target"),
            provenance: crate::desired::Provenance::Overlay {
                overlay: "ov".to_string(),
                source: std::path::PathBuf::from("/repo/ov"),
            },
            intent: MaterializationIntent::Directory,
            permissions: None,
        };

        let change = classify_conflict(&entry, &ActualState::File).unwrap();

        assert!(matches!(
            change,
            Change::Unexpected {
                actual: ActualState::File
            }
        ));
    }

    #[test]
    fn migrate_operation_is_unexpected_with_current_actual_state() {
        let td = TempDir::new().unwrap();
        let target = td.path().join("target");
        fs::create_dir_all(&target).unwrap();
        let entry = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: crate::desired::Provenance::Overlay {
                overlay: "ov".to_string(),
                source: std::path::PathBuf::from("/repo/ov"),
            },
            intent: MaterializationIntent::SymlinkDirectory {
                source: std::path::PathBuf::from("/repo/ov"),
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        let operation = Operation::Migrate {
            from: MaterializationIntent::Checkout,
            to: entry.intent.clone(),
            blocked: None,
        };
        let change = classify_fs(&entry, &operation).unwrap();
        match change {
            Change::Unexpected { actual } => assert_eq!(actual, ActualState::Directory),
            other => panic!("expected Unexpected, got {other:?}"),
        }
    }

    #[test]
    fn a_checkout_that_is_not_cloned_yet_is_missing() {
        let td = TempDir::new().unwrap();
        let mut entry = declared_checkout_entry(td.path(), "https://example.com/nvim.git");
        entry.target = td.path().join("absent");

        let change = classify_checkout(&entry).unwrap();

        assert!(matches!(change, Change::Missing));
    }

    #[test]
    fn dirty_git_checkout_maps_to_checkout_modified() {
        use crate::actions::git::config::GitRepoConfig;
        use git2::{Repository as GitRepository, Signature};

        let td = TempDir::new().unwrap();
        let repo = GitRepository::init(td.path()).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "test@test.com").unwrap();
        drop(cfg);
        let sig = Signature::now("Test", "test@test.com").unwrap();
        fs::write(td.path().join("README.md"), "# Test").unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
            .unwrap();
        fs::write(td.path().join("README.md"), "changed").unwrap();

        let entry = DesiredEntry {
            access: Default::default(),
            target: td.path().to_path_buf(),
            provenance: crate::desired::Provenance::Git {
                overlay: "ov".to_string(),
                repo_key: ".".to_string(),
                config: Box::new(GitRepoConfig {
                    url: String::new(),
                    branch: None,
                    tag: None,
                    rev: None,
                    recurse_submodules: false,
                    worktree: false,
                    per_worktree_config: false,
                    worktrees: None,
                    remotes: None,
                    config: None,
                    worktree_config: None,
                }),
            },
            intent: MaterializationIntent::Checkout,
            permissions: None,
        };

        let change = classify_checkout(&entry).unwrap();
        assert!(matches!(change, Change::Checkout(Status::Modified)));
        let display = format!("{}", DiffEntry { entry, change });
        assert!(display.contains("modified:"));
    }

    #[test]
    fn declared_repo_with_unrelated_dirty_content_is_unchanged() {
        // #140: unlike the root checkout (see
        // `dirty_git_checkout_maps_to_checkout_modified`), unrelated dirty
        // content in a declared (non-root) repository must never surface
        // as a diff — only its declared configuration matters.
        let td = TempDir::new().unwrap();
        let entry = declared_checkout_entry(td.path(), "https://example.com/nvim.git");
        fs::write(td.path().join("README.md"), "written by the plugin").unwrap();
        fs::write(td.path().join("state.json"), "{}").unwrap();

        let change = classify_checkout(&entry).unwrap();
        assert!(matches!(change, Change::Unchanged));
    }

    #[test]
    fn declared_repo_config_drift_is_reported_as_checkout_conflict() {
        let td = TempDir::new().unwrap();
        let mut entry = declared_checkout_entry(td.path(), "https://example.com/nvim.git");
        // Declared config now points elsewhere than what's actually cloned.
        if let crate::desired::Provenance::Git { config, .. } = &mut entry.provenance {
            config.url = "https://example.com/different-plugin.git".to_string();
        }

        let change = classify_checkout(&entry).unwrap();
        assert!(matches!(change, Change::Checkout(Status::Conflict)));
    }
}
