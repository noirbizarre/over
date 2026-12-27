use std::fmt;

use crate::desired::{DesiredEntry, MaterializationIntent};
use crate::overlays::FileMode;
use crate::ui::{emojis, style};

use super::actual::ActualState;

/// What a single [`PlanStep`] needs to do to reconcile actual state with
/// [`DesiredEntry`] intent.
///
/// #108 already replaced [`super::Plan::execute`]'s direct dispatch on
/// [`MaterializationIntent`] with a lookup into a registered
/// [`crate::materialize::Materializer`] per intent — `Operation` itself
/// didn't need to change for that.
#[derive(Debug, Clone)]
pub enum Operation {
    /// Content cannot be verified without unlocking; previews never prompt.
    NeedsUnlock,
    /// Target is missing; safe to materialize.
    Create,
    /// Target already matches the desired intent — nothing to do.
    Noop,
    /// Target exists and does not match the desired intent.
    Conflict { current: ActualState },
    /// A rule/config change means this target should now be materialized
    /// differently than it currently is (symlink ↔ checkout, file-level ↔
    /// directory-level symlink — #129), reconstructed from `ActualState`
    /// (plus git inspection when a checkout is involved) rather than an
    /// implicit delete/recreate or a blunt [`Operation::Conflict`].
    Migrate {
        from: MaterializationIntent,
        to: MaterializationIntent,
        /// `None`: executable with the backend's authorization checks (real
        /// checkout disposal still requires consent). `Some(reason)`: the
        /// migration is understood but can't proceed yet (e.g. a dirty
        /// checkout) — never executed, even under `--force`
        /// ([`super::Plan::execute`] skips it exactly like `Noop`), but
        /// still reported so it isn't silently invisible like a bare
        /// `Noop` would be.
        blocked: Option<String>,
    },
    /// Classification is pending replacement of a known ancestor scaffold,
    /// or no registered materializer claims the intent. The plan records the
    /// structural dependency separately and reclassifies after replacement;
    /// unresolved fallback entries are never executed.
    Deferred,
    /// Target already matches desired content/kind, but its permission mode
    /// differs from what's declared (#65) — auto-fixable, unlike a real
    /// `Conflict`: nothing structural is wrong, only a `chmod` is needed.
    /// Produced for partial blocks with declared permissions (ADR-020) and
    /// encrypted whole files, which default to private permissions (#62).
    Repair {
        current: FileMode,
        desired: FileMode,
    },
    RepairMetadata {
        current: crate::overlays::Permissions,
        desired: crate::overlays::Permissions,
    },
}

/// Short, human-readable word for a [`MaterializationIntent`], used only by
/// [`Operation::Migrate`]'s `Display` rendering (`<from> -> <to>`) — not a
/// full description of the intent's fields, just enough to name the shape
/// that changed.
fn intent_label(intent: &MaterializationIntent) -> &'static str {
    match intent {
        MaterializationIntent::EphemeralFile(_) => "ephemeral file",
        MaterializationIntent::RenderedFile(_) => "rendered file",
        MaterializationIntent::EncryptedFile(_) => "encrypted file",
        MaterializationIntent::Directory => "directory",
        MaterializationIntent::SymlinkFile { .. } => "symlink",
        MaterializationIntent::SymlinkDirectory { .. } => "directory symlink",
        MaterializationIntent::Checkout => "checkout",
        MaterializationIntent::VirtualCheckout
        | MaterializationIntent::ScopedVirtualCheckout(_) => "virtual checkout",
        MaterializationIntent::PartialFile { .. } => "partial file",
    }
}

/// One [`DesiredEntry`] paired with the [`Operation`] needed to reconcile it
/// against actual filesystem state.
#[derive(Debug, Clone)]
pub struct PlanStep {
    pub entry: DesiredEntry,
    pub operation: Operation,
}

impl fmt::Display for PlanStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let target = style::path(self.entry.target.display());

        match (&self.entry.intent, &self.operation) {
            (MaterializationIntent::EphemeralFile(file), operation) => write!(
                f,
                "ephemeral file: {target} from {} ({operation:?})",
                style::path(file.source.display())
            ),
            (_, Operation::RepairMetadata { current, desired }) => {
                write!(f, "metadata: {target} ({current} -> {desired})")
            }
            (MaterializationIntent::RenderedFile(file), operation) => write!(
                f,
                "rendered file: {target} from {} ({operation:?})",
                style::path(file.source.display())
            ),
            (_, Operation::NeedsUnlock) => {
                write!(
                    f,
                    "{} {target} (set OVER_SECRET to verify)",
                    style::severity("locked:", style::Severity::Warning)
                )
            }
            (MaterializationIntent::EncryptedFile(_), operation) => write!(
                f,
                "encrypted file: {target} ({operation:?}; content redacted)"
            ),
            (MaterializationIntent::Directory, Operation::Create) => write!(
                f,
                "{} {} {}",
                emojis::DIRECTORY,
                style::white("create directory:"),
                target,
            ),
            (MaterializationIntent::Directory, Operation::Noop) => write!(
                f,
                "{} {} {} ({})",
                emojis::checkmark(),
                style::white("directory:"),
                target,
                style::white("already exists"),
            ),
            (MaterializationIntent::Directory, Operation::Conflict { current }) => write!(
                f,
                "{} {} expected directory at {}, found {}",
                emojis::crossmark(),
                style::severity("conflict:", style::Severity::Error),
                target,
                current,
            ),
            (
                MaterializationIntent::SymlinkFile { source, .. }
                | MaterializationIntent::SymlinkDirectory { source, .. },
                Operation::Create,
            ) => write!(
                f,
                "{} {} {} -> {}",
                emojis::LINK,
                style::white("link:"),
                style::path(source.display()),
                target,
            ),
            (
                MaterializationIntent::SymlinkFile { source, .. }
                | MaterializationIntent::SymlinkDirectory { source, .. },
                Operation::Noop,
            ) => write!(
                f,
                "{} {} {} ({} {})",
                emojis::checkmark(),
                style::white("link:"),
                target,
                style::white("already linked to"),
                style::path(source.display()),
            ),
            (
                MaterializationIntent::SymlinkFile { source, .. }
                | MaterializationIntent::SymlinkDirectory { source, .. },
                Operation::Conflict { current },
            ) => write!(
                f,
                "{} {} {} already exists ({}), overlay expects a link to {}",
                emojis::crossmark(),
                style::severity("conflict:", style::Severity::Error),
                target,
                current,
                style::path(source.display()),
            ),
            (MaterializationIntent::Checkout, Operation::Create) => write!(
                f,
                "{} {} {}",
                emojis::THREAD,
                style::white("clone repository:"),
                target,
            ),
            (MaterializationIntent::Checkout, Operation::Noop) => write!(
                f,
                "{} {} {} ({})",
                emojis::checkmark(),
                style::white("checkout:"),
                target,
                style::white("present (use `over sync` to update)"),
            ),
            // `CheckoutMaterializer::classify` never returns `Conflict` (git
            // states are surfaced by `over status`/`over diff`/`over sync`
            // instead, never routed through filesystem conflict
            // resolution) — unreachable in practice, but a clear fallback
            // beats a silently wrong line.
            (MaterializationIntent::Checkout, Operation::Conflict { current }) => write!(
                f,
                "{} {} {} ({})",
                emojis::crossmark(),
                style::severity("conflict:", style::Severity::Error),
                target,
                current,
            ),
            (
                MaterializationIntent::VirtualCheckout
                | MaterializationIntent::ScopedVirtualCheckout(_),
                Operation::Create,
            ) => write!(
                f,
                "{} {} {}",
                emojis::THREAD,
                style::white("checkout:"),
                target,
            ),
            (
                MaterializationIntent::VirtualCheckout
                | MaterializationIntent::ScopedVirtualCheckout(_),
                Operation::Noop,
            ) => write!(
                f,
                "{} {} {} ({})",
                emojis::checkmark(),
                style::white("checkout:"),
                target,
                style::white("present (use `over status`/`over sync` for details)"),
            ),
            // `VirtualCheckoutMaterializer::classify` never returns
            // `Conflict` for a *known* virtual checkout (dirty/behind/
            // conflict states are surfaced by `over status`/`over diff`/
            // `over sync` instead) — only for genuinely foreign content at
            // the target with no recorded association. Kept for
            // completeness, same reasoning as the `Checkout` arm above.
            (
                MaterializationIntent::VirtualCheckout
                | MaterializationIntent::ScopedVirtualCheckout(_),
                Operation::Conflict { current },
            ) => write!(
                f,
                "{} {} {} ({})",
                emojis::crossmark(),
                style::severity("conflict:", style::Severity::Error),
                target,
                current,
            ),
            (MaterializationIntent::PartialFile { marker, .. }, Operation::Create) => write!(
                f,
                "{} {} {} ({} '{}')",
                emojis::BLOCK,
                style::white("insert block:"),
                target,
                style::white("marker"),
                marker,
            ),
            (MaterializationIntent::PartialFile { marker, .. }, Operation::Noop) => write!(
                f,
                "{} {} {} ({} '{}' {})",
                emojis::checkmark(),
                style::white("block:"),
                target,
                style::white("marker"),
                marker,
                style::white("already present"),
            ),
            (
                MaterializationIntent::PartialFile { marker, .. },
                Operation::Conflict { current },
            ) => {
                write!(
                    f,
                    "{} {} block '{}' in {} doesn't match ({})",
                    emojis::crossmark(),
                    style::severity("conflict:", style::Severity::Error),
                    marker,
                    target,
                    current,
                )
            }
            (
                _,
                Operation::Migrate {
                    from,
                    to,
                    blocked: None,
                },
            ) => write!(
                f,
                "{} {} {} ({} -> {}; removes the old target before replacement{})",
                emojis::MIGRATE,
                style::white("migrate:"),
                target,
                intent_label(from),
                intent_label(to),
                if matches!(from, MaterializationIntent::Checkout) {
                    "; local files and Git history require confirmation or --discard-checkout"
                } else {
                    ""
                },
            ),
            (
                _,
                Operation::Migrate {
                    from,
                    to,
                    blocked: Some(reason),
                },
            ) => write!(
                f,
                "{} {} {} ({} -> {}, {})",
                emojis::crossmark(),
                style::severity("migrate blocked:", style::Severity::Error),
                target,
                intent_label(from),
                intent_label(to),
                reason,
            ),
            // Every intent has a registered `Materializer` since #110; no
            // step should ever classify as `Deferred` anymore — unreachable
            // in practice, but a clear fallback beats a silently wrong line.
            (_, Operation::Deferred) => write!(
                f,
                "{} {} {}",
                emojis::warning(),
                style::severity("deferred:", style::Severity::Warning),
                target
            ),
            (_, Operation::Repair { current, desired }) => write!(
                f,
                "{} {} {} ({} -> {})",
                emojis::LOCK,
                style::severity("repair permissions:", style::Severity::Warning),
                target,
                current,
                desired,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::symlink::LinkType;
    use crate::desired::Provenance;
    use std::path::PathBuf;

    fn entry(intent: MaterializationIntent) -> DesiredEntry {
        DesiredEntry {
            access: Default::default(),
            target: PathBuf::from("/home/user/.config/app"),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: PathBuf::from("/repo/ov/app"),
                default_branch: None,
            },
            intent,
            permissions: None,
        }
    }

    #[test]
    fn create_directory_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::Directory),
            operation: Operation::Create,
        };
        let s = format!("{step}");
        assert!(s.contains("create directory:"));
        assert!(s.contains(".config/app"));
    }

    #[test]
    fn noop_directory_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::Directory),
            operation: Operation::Noop,
        };
        let s = format!("{step}");
        assert!(s.contains("already exists"));
    }

    #[test]
    fn conflict_directory_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::Directory),
            operation: Operation::Conflict {
                current: ActualState::File,
            },
        };
        let s = format!("{step}");
        assert!(s.contains("conflict:"));
        assert!(s.contains("a file"));
    }

    #[test]
    fn create_symlink_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::SymlinkFile {
                source: PathBuf::from("/repo/ov/app/file.txt"),
                link_type: LinkType::Soft,
            }),
            operation: Operation::Create,
        };
        let s = format!("{step}");
        assert!(s.contains("link:"));
        assert!(s.contains("file.txt"));
    }

    #[test]
    fn noop_symlink_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::SymlinkDirectory {
                source: PathBuf::from("/repo/ov/app/dir"),
                link_type: LinkType::Soft,
            }),
            operation: Operation::Noop,
        };
        let s = format!("{step}");
        assert!(s.contains("already linked to"));
    }

    #[test]
    fn conflict_symlink_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::SymlinkFile {
                source: PathBuf::from("/repo/ov/app/file.txt"),
                link_type: LinkType::Soft,
            }),
            operation: Operation::Conflict {
                current: ActualState::Symlink {
                    points_to: PathBuf::from("/somewhere/else"),
                },
            },
        };
        let s = format!("{step}");
        assert!(s.contains("conflict:"));
        assert!(s.contains("a symlink to"));
    }

    #[test]
    fn create_checkout_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::Checkout),
            operation: Operation::Create,
        };
        let s = format!("{step}");
        assert!(s.contains("clone repository:"));
    }

    #[test]
    fn noop_checkout_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::Checkout),
            operation: Operation::Noop,
        };
        let s = format!("{step}");
        assert!(s.contains("checkout:"));
        assert!(s.contains("over sync"));
    }

    #[test]
    fn create_virtual_checkout_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::VirtualCheckout),
            operation: Operation::Create,
        };
        let s = format!("{step}");
        assert!(s.contains("checkout:"));
    }

    #[test]
    fn noop_virtual_checkout_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::VirtualCheckout),
            operation: Operation::Noop,
        };
        let s = format!("{step}");
        assert!(s.contains("checkout:"));
        assert!(s.contains("over status"));
    }

    #[test]
    fn conflict_virtual_checkout_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::VirtualCheckout),
            operation: Operation::Conflict {
                current: ActualState::Directory,
            },
        };
        let s = format!("{step}");
        assert!(s.contains("conflict:"));
        assert!(s.contains("a directory"));
    }

    #[test]
    fn migrate_labels_cover_every_intent_kind() {
        // `intent_label` is only ever exercised through `Migrate`'s own
        // `Display` — a direct assertion per intent, rather than relying
        // on incidentally hitting each one through unrelated fixtures.
        for (intent, label) in [
            (MaterializationIntent::Directory, "directory"),
            (
                MaterializationIntent::SymlinkFile {
                    source: PathBuf::from("/src"),
                    link_type: LinkType::Soft,
                },
                "symlink",
            ),
            (
                MaterializationIntent::SymlinkDirectory {
                    source: PathBuf::from("/src"),
                    link_type: LinkType::Soft,
                },
                "directory symlink",
            ),
            (MaterializationIntent::Checkout, "checkout"),
            (MaterializationIntent::VirtualCheckout, "virtual checkout"),
            (
                MaterializationIntent::PartialFile {
                    content: "x".to_string(),
                    marker: "m".to_string(),
                },
                "partial file",
            ),
        ] {
            let step = PlanStep {
                entry: entry(MaterializationIntent::Directory),
                operation: Operation::Migrate {
                    from: intent.clone(),
                    to: intent,
                    blocked: None,
                },
            };
            let s = format!("{step}");
            assert!(
                s.contains(label),
                "expected label '{label}' in migrate display: {s}"
            );
        }
    }

    #[test]
    fn create_partial_file_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::PartialFile {
                content: "alias x=y".to_string(),
                marker: "aliases".to_string(),
            }),
            operation: Operation::Create,
        };
        let s = format!("{step}");
        assert!(s.contains("insert block:"));
        assert!(s.contains("aliases"));
    }

    #[test]
    fn noop_partial_file_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::PartialFile {
                content: "alias x=y".to_string(),
                marker: "aliases".to_string(),
            }),
            operation: Operation::Noop,
        };
        let s = format!("{step}");
        assert!(s.contains("already present"));
    }

    #[test]
    fn conflict_partial_file_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::PartialFile {
                content: "alias x=y".to_string(),
                marker: "aliases".to_string(),
            }),
            operation: Operation::Conflict {
                current: ActualState::File,
            },
        };
        let s = format!("{step}");
        assert!(s.contains("conflict:"));
        assert!(s.contains("aliases"));
    }

    #[test]
    fn migrate_symlink_to_checkout_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::Checkout),
            operation: Operation::Migrate {
                from: MaterializationIntent::SymlinkDirectory {
                    source: PathBuf::from("/repo/ov/app"),
                    link_type: LinkType::Soft,
                },
                to: MaterializationIntent::Checkout,
                blocked: None,
            },
        };
        let s = format!("{step}");
        assert!(s.contains("migrate:"));
        assert!(s.contains("directory symlink -> checkout"));
    }

    #[test]
    fn migrate_checkout_to_symlink_blocked_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::SymlinkDirectory {
                source: PathBuf::from("/repo/ov/app"),
                link_type: LinkType::Soft,
            }),
            operation: Operation::Migrate {
                from: MaterializationIntent::Checkout,
                to: MaterializationIntent::SymlinkDirectory {
                    source: PathBuf::from("/repo/ov/app"),
                    link_type: LinkType::Soft,
                },
                blocked: Some("has uncommitted changes".to_string()),
            },
        };
        let s = format!("{step}");
        assert!(s.contains("migrate blocked:"));
        assert!(s.contains("checkout -> directory symlink"));
        assert!(s.contains("has uncommitted changes"));
    }

    #[test]
    fn repair_permissions_display() {
        let step = PlanStep {
            entry: entry(MaterializationIntent::PartialFile {
                content: "alias x=y".to_string(),
                marker: "aliases".to_string(),
            }),
            operation: Operation::Repair {
                current: FileMode::parse("644").unwrap(),
                desired: FileMode::parse("600").unwrap(),
            },
        };
        let s = format!("{step}");
        assert!(s.contains("repair permissions:"));
        assert!(s.contains("644 -> 600"));
    }

    #[test]
    fn deferred_checkout_display() {
        // Unreachable in practice since #110 (every intent has a
        // registered Materializer), but the fallback message must still
        // render something sensible if ever constructed directly.
        let step = PlanStep {
            entry: entry(MaterializationIntent::Checkout),
            operation: Operation::Deferred,
        };
        let s = format!("{step}");
        assert!(s.contains("deferred"));
    }
}
