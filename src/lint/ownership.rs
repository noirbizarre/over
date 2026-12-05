//! Present shared desired-state ownership errors as lint diagnostics.

use std::collections::HashSet;

use crate::desired::{DesiredTree, ownership};

use super::Diagnostic;

pub(super) fn resolution_error(root: &str, error: &anyhow::Error) -> Diagnostic {
    use crate::materialize::virtual_checkout::safety::ProtectedSourceOverlap;
    use crate::ui::style;

    if let Some(overlap) = error.downcast_ref::<ProtectedSourceOverlap>() {
        let destination = overlap.destination.display();
        let (detail, hint) = if overlap.leaf_alias_into_source {
            (
                "is a symlink into protected source storage",
                "inspect the link and reapply interactively to migrate the legacy layout",
            )
        } else {
            (
                "overlaps protected source storage",
                "inspect and remap the destination away from protected source storage",
            )
        };
        return Diagnostic::error(root, format!("cannot resolve desired ownership: virtual checkout destination {destination} {detail}"))
            .with_human_message(format!("cannot resolve desired ownership: virtual checkout destination {} {detail}", style::path(destination)))
            .with_hint(hint);
    }
    let message = format!("cannot resolve desired ownership: {error:#}");
    Diagnostic::error(root, &message)
        .with_human_message(style::paths_in_error(&message, false))
        .with_hint("inspect the reported path or declaration and its template data, then retry")
}

pub(super) type ConflictKey = ownership::OwnershipIssue;

pub(super) fn check(
    root: &str,
    tree: &DesiredTree,
    seen: &mut HashSet<ConflictKey>,
) -> Vec<Diagnostic> {
    ownership::check(tree)
        .into_iter()
        .filter_map(|issue| {
            let message = issue.message.clone();
            seen.insert(issue).then(|| {
                Diagnostic::error(root, message).with_hint(
                    "rename, remap, exclude, or remove one conflicting declaration; uses is a flat union and has no override order",
                )
            })
        })
        .collect()
}
