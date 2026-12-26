//! Partial-file materialization backend (#66).
//!
//! Owns [`MaterializationIntent::PartialFile`]: a managed block injected
//! into an existing (possibly foreign) file, rather than a whole-target
//! symlink/directory/checkout. Classification is content-aware (it reads
//! the target file, unlike [`super::symlink::SymlinkMaterializer`]'s
//! purely structural `symlink_metadata` comparison) but still strictly
//! read-only. Writes happen in [`reconcile_partials`], once per target file, so
//! that several blocks share one edit and one final metadata policy.

use std::path::Path;

use anyhow::{Context as _, Result};
use async_trait::async_trait;

use crate::actions::partial::{BlockState, canonical_content, find_block};
use crate::desired::{DesiredEntry, MaterializationIntent};
use crate::exec::Ctx;
use crate::overlays::FileMode;
use crate::plan::actual::{self, ActualState};
use crate::plan::{Operation, PlanStep};

use super::Materializer;

/// Compare `entry`'s declared permission (if any) against what's actually
/// on disk at `path`, returning `Some((current, desired))` on a mismatch —
/// `None` either because nothing is declared (unmanaged, pre-#65 behavior)
/// or because it already matches.
#[cfg(unix)]
fn permission_drift(
    path: &Path,
    desired: Option<FileMode>,
) -> Result<Option<(FileMode, FileMode)>> {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let Some(desired) = desired else {
        return Ok(None);
    };
    let current = FileMode::from_bits(
        fs::metadata(path)
            .with_context(|| format!("failed to read metadata for {}", path.display()))?
            .permissions()
            .mode(),
    );
    Ok((current.bits() != desired.bits()).then_some((current, desired)))
}

/// Permission bits aren't a meaningful concept to enforce here on
/// non-unix platforms (see ADR-020) — never any drift to report.
#[cfg(not(unix))]
fn permission_drift(
    _path: &Path,
    _desired: Option<FileMode>,
) -> Result<Option<(FileMode, FileMode)>> {
    Ok(None)
}

/// Owns [`MaterializationIntent::PartialFile`]. See the module docs for
/// how this differs from [`super::symlink::SymlinkMaterializer`].
pub struct PartialFileMaterializer;

#[async_trait(?Send)]
impl Materializer for PartialFileMaterializer {
    fn handles(&self, intent: &MaterializationIntent) -> bool {
        matches!(intent, MaterializationIntent::PartialFile { .. })
    }

    /// Reads the target's content (when it's a plain file) to compare the
    /// managed block, not just its `symlink_metadata` — the one
    /// materializer backend for which "actual state" must mean more than
    /// structural type, since two different `PartialFile` entries can
    /// legitimately share the same target file (distinct `marker`s).
    fn classify(&self, entry: &DesiredEntry) -> Result<Operation> {
        let MaterializationIntent::PartialFile { content, marker } = &entry.intent else {
            unreachable!("MaterializerRegistry only calls classify() after handles() passed")
        };
        crate::actions::partial::validate_block(marker, content)?;
        match actual::inspect_with(&entry.target, &entry.access.fs)? {
            ActualState::Missing => Ok(Operation::Create),
            ActualState::File => {
                let current = entry
                    .access
                    .fs
                    .read_to_string(&entry.target)
                    .with_context(|| format!("failed to read {}", entry.target.display()))?;
                Ok(match find_block(&current, marker) {
                    // No block yet: inserting one is purely additive, same
                    // "nothing here yet" spirit as `Operation::Create`.
                    BlockState::Absent => Operation::Create,
                    // Content already correct — but a declared permission
                    // (#65) might still be wrong, in which case only a
                    // `chmod` is needed, not a rewrite.
                    BlockState::Found(existing) if existing == canonical_content(content) => {
                        match permission_drift_with(entry)? {
                            Some((current, desired)) => Operation::Repair { current, desired },
                            None => Operation::Noop,
                        }
                    }
                    // Drifted (hand-edited, or another overlay's stale
                    // write) or malformed markers: never touched
                    // automatically — surfaced as a conflict exactly like
                    // `SymlinkMaterializer` does for a mismatched symlink.
                    BlockState::Found(_) | BlockState::Malformed => Operation::Conflict {
                        current: ActualState::File,
                    },
                })
            }
            // A directory or symlink sits where a plain file was expected.
            other => Ok(Operation::Conflict { current: other }),
        }
    }

    async fn materialize(&self, _ctx: Ctx, _step: &PlanStep) -> Result<()> {
        anyhow::bail!("partial files are written together by reconcile_partials")
    }
}

fn permission_drift_with(entry: &DesiredEntry) -> Result<Option<(FileMode, FileMode)>> {
    if !entry.access.fs.is_privileged() {
        return permission_drift(&entry.target, entry.permissions);
    }
    #[cfg(unix)]
    if let Some(desired) = entry.permissions {
        use std::os::unix::fs::PermissionsExt;
        let current = FileMode::from_bits(
            entry
                .access
                .fs
                .metadata(&entry.target, false)?
                .permissions()
                .mode(),
        );
        return Ok((current != desired).then_some((current, desired)));
    }
    Ok(None)
}

/// Validate deployed claims before mutation can erase evidence of another selected owner.
pub(crate) fn validate_partial_targets(entries: &[DesiredEntry]) -> Result<()> {
    let mut groups = std::collections::BTreeMap::new();
    for entry in entries {
        if let MaterializationIntent::PartialFile { marker, .. } = &entry.intent {
            groups
                .entry(entry.access.fs.location(&entry.target)?)
                .or_insert_with(Vec::new)
                .push((entry, marker.as_str()));
        }
    }
    for group in groups.values() {
        let entry = group[0].0;
        if matches!(
            actual::inspect_with(&entry.target, &entry.access.fs)?,
            ActualState::File
        ) {
            let text = entry.access.fs.read_to_string(&entry.target)?;
            let markers: Vec<_> = group.iter().map(|(_, marker)| *marker).collect();
            crate::actions::partial::validate_independent_blocks(&text, &markers)?;
        }
    }
    Ok(())
}

pub(crate) fn reconcile_partials(entries: &[DesiredEntry], ctx: Ctx) -> Result<()> {
    use crate::actions::partial::{
        append_block, authorize_structural_conflict, replace_block, resolve_block_conflict,
    };
    use std::collections::BTreeMap;
    let mut groups: BTreeMap<std::path::PathBuf, Vec<&DesiredEntry>> = BTreeMap::new();
    for entry in entries
        .iter()
        .filter(|entry| matches!(entry.intent, MaterializationIntent::PartialFile { .. }))
    {
        if let MaterializationIntent::PartialFile { marker, content } = &entry.intent {
            // Validate every group before the first target can be changed.
            crate::actions::partial::validate_block(marker, content)?;
        }
        groups
            .entry(entry.access.fs.location(&entry.target)?)
            .or_default()
            .push(entry);
    }
    validate_partial_targets(entries)?;
    for group in groups.values() {
        let entry = group[0];
        let fs = &entry.access.fs;
        let guard = crate::materialize::disposal::PathGuard::capture_with(&entry.target, fs)?;
        let current = actual::inspect_with(&entry.target, fs)?;
        let original = if matches!(current, ActualState::File) {
            fs.read_to_string(&entry.target)?
        } else {
            String::new()
        };
        let structural = matches!(
            current,
            ActualState::Directory | ActualState::Symlink { .. }
        );
        if structural {
            entry.access.validate_removal(&entry.target)?;
            if !authorize_structural_conflict(&ctx, &entry.target)? {
                continue;
            }
        }
        let mut updated = original.clone();
        let markers: Vec<_> = group
            .iter()
            .filter_map(|entry| {
                if let MaterializationIntent::PartialFile { marker, .. } = &entry.intent {
                    Some(marker.as_str())
                } else {
                    None
                }
            })
            .collect();
        crate::actions::partial::validate_independent_blocks(&original, &markers)?;
        let mut permissions = crate::overlays::Permissions::default();
        for entry in group {
            let MaterializationIntent::PartialFile { content, marker } = &entry.intent else {
                unreachable!("this materializer is only selected for PartialFile entries")
            };
            match find_block(&updated, marker) {
                BlockState::Absent => updated = append_block(&updated, marker, content),
                BlockState::Found(existing) if existing == canonical_content(content) => {}
                BlockState::Found(_) | BlockState::Malformed => {
                    if !resolve_block_conflict(&ctx, &entry.target, marker, &updated, content)? {
                        continue;
                    }
                    updated = match find_block(&updated, marker) {
                        BlockState::Found(_) => replace_block(&updated, marker, content),
                        _ => append_block(&updated, marker, content),
                    };
                }
            }
            permissions.merge(&entry.access.permissions);
        }
        crate::actions::partial::validate_independent_blocks(&updated, &markers)?;
        guard.verify()?;
        if matches!(current, ActualState::File) {
            anyhow::ensure!(
                fs.read_to_string(&entry.target)? == original,
                "partial target changed while awaiting authorization"
            );
        }
        if structural {
            entry.access.remove_target(&entry.target)?;
        }
        if updated != original || !matches!(current, ActualState::File) {
            if let Some(parent) = entry.target.parent() {
                fs.create_dir_all(parent)?;
            }
            fs.write(&entry.target, updated.as_bytes(), permissions.mode)?;
        }
        fs.set_metadata(&entry.target, &permissions)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::desired::Provenance;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use std::path::PathBuf;

    fn entry(target: PathBuf, content: &str, marker: &str) -> DesiredEntry {
        DesiredEntry {
            access: Default::default(),
            target,
            provenance: Provenance::PartialSidecar {
                overlay: "ov".to_string(),
                config: PathBuf::from("/repo/ov/aliases.partial.toml"),
            },
            intent: MaterializationIntent::PartialFile {
                content: content.to_string(),
                marker: marker.to_string(),
            },
            permissions: None,
        }
    }

    // Only the unix permission tests use it; unused on Windows (-D warnings).
    #[cfg(unix)]
    fn entry_with_permissions(
        target: PathBuf,
        content: &str,
        marker: &str,
        mode: &str,
    ) -> DesiredEntry {
        DesiredEntry {
            permissions: Some(FileMode::parse(mode).unwrap()),
            ..entry(target, content, marker)
        }
    }

    #[test]
    fn handles_only_partial_file_intent() {
        let m = PartialFileMaterializer;
        assert!(m.handles(&MaterializationIntent::PartialFile {
            content: "x".to_string(),
            marker: "m".to_string(),
        }));
        assert!(!m.handles(&MaterializationIntent::Directory));
        assert!(!m.handles(&MaterializationIntent::Checkout));
    }

    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    #[tokio::test]
    async fn nested_selected_claims_are_rejected_before_apply_or_unapply(#[case] reverse: bool) {
        let td = TempDir::new().unwrap();
        let target = td.path().join("shellrc");
        let inner = crate::actions::partial::append_block("", "inner", "owned");
        let original = crate::actions::partial::append_block("unmanaged\n", "outer", &inner);
        fs::write(&target, &original).unwrap();
        let mut entries = vec![
            entry(target.clone(), &inner, "outer"),
            entry(target.clone(), "owned", "inner"),
        ];
        if reverse {
            entries.reverse();
        }
        let desired = crate::desired::DesiredTree::from_entries(entries.clone());
        assert!(desired.validate_ownership().is_err());
        assert!(crate::unapply::Report::build(&desired).is_err());
        let ctx = crate::exec::Context::builder()
            .force(true)
            .no_prompt(true)
            .build();
        assert!(reconcile_partials(&entries, ctx).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), original);
    }

    #[test]
    fn crossing_claims_are_rejected_but_unclaimed_literal_markers_are_allowed() {
        let text = "# >>> over: a >>>\n# >>> over: b >>>\n# <<< over: a <<<\n# <<< over: b <<<\n";
        assert!(crate::actions::partial::validate_independent_blocks(text, &["a", "b"]).is_err());
        assert!(crate::actions::partial::validate_independent_blocks(text, &["a"]).is_ok());
    }

    #[rstest::rstest]
    #[case("")]
    #[case("alias x=y")]
    #[case("alias x=y\n")]
    #[case("alias x=y\n\n")]
    #[case("\n")]
    #[tokio::test]
    async fn partial_newlines_round_trip_without_drift(#[case] content: &str) {
        let td = TempDir::new().unwrap();
        let target = td.path().join("shellrc");
        fs::write(&target, "before\n").unwrap();
        let e = entry(target.clone(), content, "m");
        let ctx = context(false, true);
        reconcile_partials(std::slice::from_ref(&e), ctx.clone()).unwrap();
        let applied = fs::read_to_string(&target).unwrap();
        assert!(matches!(
            PartialFileMaterializer.classify(&e).unwrap(),
            Operation::Noop
        ));
        let desired = crate::desired::DesiredTree::from_entries(vec![e.clone()]);
        assert!(
            crate::diff::git::Report::build(&desired, &[])
                .unwrap()
                .diagnostics
                .is_empty()
        );
        reconcile_partials(&[e], ctx.clone()).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), applied);
        assert_eq!(
            crate::actions::partial::remove_block(&applied, "m"),
            "before\n"
        );
        crate::unapply::Report::build(&desired)
            .unwrap()
            .execute(ctx)
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "before\n");
    }

    #[test]
    fn classify_missing_target_is_create() {
        let m = PartialFileMaterializer;
        let td = TempDir::new().unwrap();
        let e = entry(td.path().join("does-not-exist"), "alias x=y", "m");
        assert!(matches!(m.classify(&e).unwrap(), Operation::Create));
    }

    #[test]
    fn classify_file_without_block_is_create() {
        let m = PartialFileMaterializer;
        let td = TempDir::new().unwrap();
        let target = td.child("file.txt");
        target.write_str("unrelated content\n").unwrap();
        let e = entry(target.path().to_path_buf(), "alias x=y", "m");
        assert!(matches!(m.classify(&e).unwrap(), Operation::Create));
    }

    #[test]
    #[cfg(unix)]
    fn classify_reports_context_when_target_is_unreadable() {
        use std::os::unix::fs::PermissionsExt;

        let m = PartialFileMaterializer;
        let td = TempDir::new().unwrap();
        let target = td.child("file.txt");
        target.write_str("unrelated content\n").unwrap();
        fs::set_permissions(target.path(), fs::Permissions::from_mode(0o000)).unwrap();

        let e = entry(target.path().to_path_buf(), "alias x=y", "m");
        let result = m.classify(&e);

        fs::set_permissions(target.path(), fs::Permissions::from_mode(0o644)).unwrap();

        let err = result.unwrap_err();
        assert!(err.to_string().contains("failed to read"));
    }

    #[test]
    fn classify_file_with_matching_block_is_noop() {
        let m = PartialFileMaterializer;
        let td = TempDir::new().unwrap();
        let target = td.child("file.txt");
        target
            .write_str("# >>> over: m >>>\nalias x=y\n# <<< over: m <<<\n")
            .unwrap();
        let e = entry(target.path().to_path_buf(), "alias x=y", "m");
        assert!(matches!(m.classify(&e).unwrap(), Operation::Noop));
    }

    #[test]
    fn classify_file_with_drifted_block_is_conflict() {
        let m = PartialFileMaterializer;
        let td = TempDir::new().unwrap();
        let target = td.child("file.txt");
        target
            .write_str("# >>> over: m >>>\nhand-edited\n# <<< over: m <<<\n")
            .unwrap();
        let e = entry(target.path().to_path_buf(), "alias x=y", "m");
        assert!(matches!(
            m.classify(&e).unwrap(),
            Operation::Conflict { .. }
        ));
    }

    #[test]
    fn classify_malformed_markers_is_conflict() {
        let m = PartialFileMaterializer;
        let td = TempDir::new().unwrap();
        let target = td.child("file.txt");
        target
            .write_str("# >>> over: m >>>\nstray, no end marker\n")
            .unwrap();
        let e = entry(target.path().to_path_buf(), "alias x=y", "m");
        assert!(matches!(
            m.classify(&e).unwrap(),
            Operation::Conflict { .. }
        ));
    }

    #[test]
    fn classify_directory_in_the_way_is_conflict() {
        let m = PartialFileMaterializer;
        let td = TempDir::new().unwrap();
        let target = td.child("adir");
        target.create_dir_all().unwrap();
        let e = entry(target.path().to_path_buf(), "alias x=y", "m");
        assert!(matches!(
            m.classify(&e).unwrap(),
            Operation::Conflict {
                current: ActualState::Directory
            }
        ));
    }

    // ── #65: permission classification/materialization ──────────────────

    #[test]
    fn classify_matching_block_without_declared_permission_is_noop() {
        // No `permissions` declared at all — must behave exactly like
        // before #65, regardless of the target's actual mode.
        let m = PartialFileMaterializer;
        let td = TempDir::new().unwrap();
        let target = td.child("file.txt");
        target
            .write_str("# >>> over: m >>>\nalias x=y\n# <<< over: m <<<\n")
            .unwrap();
        let e = entry(target.path().to_path_buf(), "alias x=y", "m");
        assert!(matches!(m.classify(&e).unwrap(), Operation::Noop));
    }

    #[test]
    #[cfg(unix)]
    fn classify_matching_block_with_correct_permission_is_noop() {
        use std::os::unix::fs::PermissionsExt;

        let m = PartialFileMaterializer;
        let td = TempDir::new().unwrap();
        let target = td.child("file.txt");
        target
            .write_str("# >>> over: m >>>\nalias x=y\n# <<< over: m <<<\n")
            .unwrap();
        fs::set_permissions(target.path(), fs::Permissions::from_mode(0o600)).unwrap();
        let e = entry_with_permissions(target.path().to_path_buf(), "alias x=y", "m", "600");
        assert!(matches!(m.classify(&e).unwrap(), Operation::Noop));
    }

    #[test]
    #[cfg(unix)]
    fn classify_matching_block_with_wrong_permission_is_repair() {
        use std::os::unix::fs::PermissionsExt;

        let m = PartialFileMaterializer;
        let td = TempDir::new().unwrap();
        let target = td.child("file.txt");
        target
            .write_str("# >>> over: m >>>\nalias x=y\n# <<< over: m <<<\n")
            .unwrap();
        fs::set_permissions(target.path(), fs::Permissions::from_mode(0o644)).unwrap();
        let e = entry_with_permissions(target.path().to_path_buf(), "alias x=y", "m", "600");
        match m.classify(&e).unwrap() {
            Operation::Repair { current, desired } => {
                assert_eq!(current.bits(), 0o644);
                assert_eq!(desired.bits(), 0o600);
            }
            other => panic!("expected Repair, got {other:?}"),
        }
    }

    // ── reconcile_partials: the writer `over apply` uses ───────────────────

    fn context(force: bool, no_prompt: bool) -> Ctx {
        crate::exec::Context::builder()
            .force(force)
            .no_prompt(no_prompt)
            .build()
    }

    const BLOCK: &str = "# >>> over: m >>>\nalias x=y\n# <<< over: m <<<\n";
    const DRIFTED: &str = "before\n# >>> over: m >>>\nhand-edited\n# <<< over: m <<<\nafter\n";

    #[rstest::rstest]
    #[case::a_missing_file_is_created(None, false, BLOCK.to_string())]
    #[case::a_block_is_appended(Some("export FOO=bar\n"), false, format!("export FOO=bar\n{BLOCK}"))]
    #[case::a_matching_block_is_left_alone(Some(BLOCK), false, BLOCK.to_string())]
    #[case::force_replaces_a_drifted_block(
        Some(DRIFTED),
        true,
        format!("before\n{BLOCK}after\n")
    )]
    #[case::force_appends_after_malformed_markers(
        Some("# >>> over: m >>>\nstray\n"),
        true,
        format!("# >>> over: m >>>\nstray\n{BLOCK}")
    )]
    fn reconciling_a_block(
        #[case] before: Option<&str>,
        #[case] force: bool,
        #[case] after: String,
    ) {
        let td = TempDir::new().unwrap();
        let target = td.path().join("nested/dir/.zshrc");
        if let Some(before) = before {
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(&target, before).unwrap();
        }

        let entries = [entry(target.clone(), "alias x=y", "m")];
        reconcile_partials(&entries, context(force, true)).unwrap();

        assert_eq!(fs::read_to_string(target).unwrap(), after);
    }

    #[rstest::rstest]
    #[case::a_drifted_block(false)]
    #[case::a_directory_in_the_way(true)]
    fn a_conflict_without_a_prompt_is_an_error_and_changes_nothing(#[case] directory: bool) {
        let td = TempDir::new().unwrap();
        let target = td.path().join(".zshrc");
        if directory {
            fs::create_dir(&target).unwrap();
        } else {
            fs::write(&target, DRIFTED).unwrap();
        }

        let entries = [entry(target.clone(), "alias x=y", "m")];
        assert!(reconcile_partials(&entries, context(false, true)).is_err());

        if directory {
            assert!(target.is_dir());
        } else {
            assert_eq!(fs::read_to_string(target).unwrap(), DRIFTED);
        }
    }

    #[test]
    fn force_replaces_a_directory_in_the_way() {
        let td = TempDir::new().unwrap();
        let target = td.path().join("blocked");
        fs::create_dir(&target).unwrap();

        let entries = [entry(target.clone(), "alias x=y", "m")];
        reconcile_partials(&entries, context(true, false)).unwrap();

        assert_eq!(fs::read_to_string(target).unwrap(), BLOCK);
    }

    #[rstest::rstest]
    #[case("m\nnext", "text")]
    #[case("m\0next", "text")]
    #[case("m", "text\n# <<< over: m <<<\nmore")]
    fn an_invalid_block_fails_before_creating_any_target(
        #[case] marker: &str,
        #[case] content: &str,
    ) {
        let td = TempDir::new().unwrap();
        // The valid entry sorts first, so only up-front validation keeps it unwritten.
        let entries = [
            entry(td.path().join("a/target"), "ok", "valid"),
            entry(td.path().join("b/target"), content, marker),
        ];

        assert!(reconcile_partials(&entries, context(true, true)).is_err());

        assert!(!td.path().join("a").exists());
        assert!(!td.path().join("b").exists());
    }

    #[cfg(unix)]
    #[rstest::rstest]
    #[case::on_a_new_file(None)]
    #[case::when_appending(Some("before\n"))]
    #[case::when_only_the_mode_drifted(Some(BLOCK))]
    fn a_declared_permission_is_applied(#[case] before: Option<&str>) {
        use std::os::unix::fs::PermissionsExt;

        let td = TempDir::new().unwrap();
        let target = td.path().join("file.txt");
        if let Some(before) = before {
            fs::write(&target, before).unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let mut declared = entry_with_permissions(target.clone(), "alias x=y", "m", "600");
        declared.access.permissions.mode = declared.permissions;

        reconcile_partials(&[declared], context(false, true)).unwrap();

        let content = fs::read_to_string(&target).unwrap();
        assert_eq!(
            content,
            format!("{}{BLOCK}", before.filter(|b| *b != BLOCK).unwrap_or(""))
        );
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn writing_a_block_preserves_the_surviving_file_metadata() {
        use std::os::unix::fs::MetadataExt;

        let td = TempDir::new().unwrap();
        let target = td.path().join("shellrc");
        fs::write(&target, "export PRIVATE=keep\n").unwrap();
        xattr::set(&target, "user.over-regression", b"keep metadata").unwrap();
        let before = fs::metadata(&target).unwrap();

        let entries = [entry(target.clone(), "alias x=y", "m")];
        reconcile_partials(&entries, context(false, true)).unwrap();

        let after = fs::metadata(&target).unwrap();
        assert_eq!(
            (after.uid(), after.gid(), after.mode()),
            (before.uid(), before.gid(), before.mode())
        );
        assert_eq!(
            xattr::get(&target, "user.over-regression").unwrap(),
            Some(b"keep metadata".to_vec())
        );
    }
}
