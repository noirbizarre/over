use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;

use crate::actions::fs::remove_target;
use crate::actions::symlink::LinkType;
use crate::actions::{EnsureDir, EnsureLink, EnsureSymlink};
use crate::desired::{DesiredEntry, MaterializationIntent, Provenance};
use crate::exec::{Action, Ctx};
use crate::plan::actual::{self, ActualState};
use crate::plan::{Operation, PlanStep};
use crate::status::{self, Status};

use super::Materializer;

/// The default materialization backend (ADR-006): plain directories and
/// symlinks (file- or directory-level), dispatched to the existing
/// `actions::fs`/`actions::symlink` `Action` impls. Handles directory scaffolds
/// and ordinary file/directory links; specialized backends handle checkout,
/// generated, encrypted, ephemeral, and partial-file intents.
///
/// This is a pure move of the logic that used to live directly in
/// `plan::reconcile` (`classify`/`build_action`) — no behavior change.
pub struct SymlinkMaterializer;

#[async_trait(?Send)]
impl Materializer for SymlinkMaterializer {
    /// Classify a single entry against current filesystem state. Read-only.
    fn classify(&self, entry: &DesiredEntry) -> Result<Operation> {
        match &entry.intent {
            MaterializationIntent::Directory => {
                let actual = actual::inspect_with(&entry.target, &entry.access.fs)?;
                match actual {
                    ActualState::Missing => Ok(Operation::Create),
                    // Deliberately *not* checked for a checkout-migration
                    // here (unlike the `SymlinkDirectory` arm below):
                    // `collect_own_entries` unconditionally emits a
                    // `Directory` entry for every overlay's own target root
                    // (`src/desired/tree.rs`), regardless of whether
                    // `overlay.git` *also* declares that same root path
                    // (`git = "<url>"`, the common root-checkout shorthand)
                    // — so this entry's target legitimately has a `.git`
                    // any time a root-level checkout is configured, forever,
                    // not just when a rule changed. Treating that as a
                    // pending migration would delete the checkout on every
                    // single `apply`. Coordinating the two independent
                    // `DesiredEntry` sources for the same target is a
                    // pre-existing, separate gap (not #129's to fix — see
                    // the module's `SymlinkDirectory` arm doc, which isn't
                    // exposed to this ambiguity since the root's own base
                    // entry is always plain `Directory`, never
                    // `SymlinkDirectory`).
                    ActualState::Directory => Ok(Operation::Noop),
                    // A directory-level symlink used to sit here (#126); a
                    // rule change now recurses this path instead (#129).
                    // Only migrate when it's provably the *same* overlay
                    // source this `Directory` entry would itself walk —
                    // never a foreign symlink pointing elsewhere.
                    ActualState::Symlink { ref points_to } => match &entry.provenance {
                        Provenance::Overlay { source, .. } if points_to == source => {
                            Ok(Operation::Migrate {
                                from: MaterializationIntent::SymlinkDirectory {
                                    source: points_to.clone(),
                                    link_type: LinkType::Soft,
                                },
                                to: MaterializationIntent::Directory,
                                blocked: None,
                            })
                        }
                        _ => Ok(Operation::Conflict {
                            current: actual.clone(),
                        }),
                    },
                    other => Ok(Operation::Conflict { current: other }),
                }
            }
            MaterializationIntent::SymlinkFile { source, link_type } => {
                let actual = actual::inspect_with(&entry.target, &entry.access.fs)?;
                if matches!(link_type, LinkType::Hard)
                    && matches!(actual, ActualState::File)
                    && hard_link_matches(entry, source)?
                {
                    return Ok(Operation::Noop);
                }
                Ok(match actual {
                    ActualState::Missing => Operation::Create,
                    ActualState::Symlink { ref points_to } if points_to == source => {
                        Operation::Noop
                    }
                    other => Operation::Conflict { current: other },
                })
            }
            MaterializationIntent::SymlinkDirectory { source, .. } => {
                let actual = actual::inspect_with(&entry.target, &entry.access.fs)?;
                match actual {
                    ActualState::Missing => Ok(Operation::Create),
                    ActualState::Symlink { ref points_to } if points_to == source => {
                        Ok(Operation::Noop)
                    }
                    // A real directory sits where a directory-level symlink
                    // is now desired (#129): either it's actually a git
                    // checkout that should migrate (rule/`overlay.git`
                    // change), or it's a directory this same overlay
                    // previously walked file-by-file and can safely
                    // collapse (every leaf is exactly the symlink the
                    // overlay would create), or it's a genuine conflict.
                    ActualState::Directory => {
                        if let Some(op) = checkout_migration(entry)? {
                            return Ok(op);
                        }
                        if let Some(op) = virtual_checkout_migration(entry)? {
                            return Ok(op);
                        }
                        if directory_is_symlink_mirror_with(&entry.target, source, &entry.access)? {
                            return Ok(Operation::Migrate {
                                from: MaterializationIntent::Directory,
                                to: entry.intent.clone(),
                                blocked: None,
                            });
                        }
                        Ok(Operation::Conflict {
                            current: ActualState::Directory,
                        })
                    }
                    other => Ok(Operation::Conflict { current: other }),
                }
            }
            MaterializationIntent::Checkout
            | MaterializationIntent::RenderedFile(_)
            | MaterializationIntent::EphemeralFile(_)
            | MaterializationIntent::EncryptedFile(_)
            | MaterializationIntent::VirtualCheckout
            | MaterializationIntent::ScopedVirtualCheckout(_)
            | MaterializationIntent::PartialFile { .. } => {
                unreachable!("materializer() routes only this intent here")
            }
        }
    }

    async fn materialize(&self, ctx: Ctx, step: &PlanStep) -> Result<()> {
        let mut effective = step.clone();
        if let MaterializationIntent::SymlinkFile {
            source,
            link_type: LinkType::Hard,
        } = &step.entry.intent
        {
            let source = source.clone();
            let access = step.entry.access.clone();
            if tokio::task::spawn_blocking(move || access.needs_independent_link_ownership(&source))
                .await??
            {
                if !ctx.dry_run {
                    let entry = step.entry.clone();
                    tokio::task::spawn_blocking(move || -> Result<()> {
                        let MaterializationIntent::SymlinkFile { source, .. } = &entry.intent
                        else {
                            unreachable!("the enclosing check already matched a SymlinkFile intent")
                        };
                        if matches!(
                            actual::inspect_with(&entry.target, &entry.access.fs)?,
                            ActualState::File
                        ) && hard_link_matches(&entry, source)?
                        {
                            // A soft-link fallback keeps independent ownership and verifiable provenance.
                            // An unmarked regular copy would let unapply mistake equal foreign bytes for ownership.
                            entry.access.fs.remove_file(&entry.target)?;
                        }
                        Ok(())
                    })
                    .await??;
                }
                if let MaterializationIntent::SymlinkFile { link_type, .. } =
                    &mut effective.entry.intent
                {
                    *link_type = LinkType::Soft;
                }
            }
        }
        let step = &effective;
        if step.entry.access.fs.is_privileged() {
            if ctx.dry_run {
                return Ok(());
            }
            let step = step.clone();
            return tokio::task::spawn_blocking(move || materialize_privileged(ctx, &step)).await?;
        }
        match &step.operation {
            Operation::Migrate {
                from,
                to,
                blocked: None,
            } => materialize_migration(ctx, &step.entry, from, to).await,
            // Defensive: `Plan::execute`'s `is_actionable` never calls
            // `materialize` for a blocked migration — but never silently
            // fall through to the plain `build_action` path below either,
            // which could force-discard whatever's blocking it (e.g. a
            // dirty checkout) if this were ever invoked directly. Treat it
            // exactly like `Noop`.
            Operation::Migrate {
                blocked: Some(reason),
                ..
            } => {
                tracing::warn!(
                    target = %step.entry.target.display(),
                    reason = %reason,
                    "materialize called for a blocked migration; skipping",
                );
                Ok(())
            }
            _ => {
                let action = build_action(ctx.clone(), &step.entry);
                action.execute(ctx).await
            }
        }
    }
}

pub(crate) fn hard_link_matches(entry: &DesiredEntry, source: &Path) -> Result<bool> {
    hard_link_matches_with(source, &entry.target, &entry.access)
}

pub(crate) fn hard_link_matches_with(
    source: &Path,
    target: &Path,
    access: &crate::target_fs::Access,
) -> Result<bool> {
    if !access.fs.is_privileged() {
        return crate::actions::symlink::hard_link_matches(source, target);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let source_metadata = fs::metadata(source)?;
        let target_metadata = access.fs.metadata(target, false)?;
        if source_metadata.dev() == target_metadata.dev()
            && source_metadata.ino() == target_metadata.ino()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn materialize_privileged(ctx: Ctx, step: &PlanStep) -> Result<()> {
    use crate::actions::fs::{ConflictChoice, prompt_conflict_policy};
    let entry = &step.entry;
    let target_fs = &entry.access.fs;
    if matches!(step.operation, Operation::Migrate { .. }) {
        anyhow::bail!("privileged layout migration requires unapplying the previous layout first");
    }
    let source = match &entry.intent {
        MaterializationIntent::SymlinkFile { source, .. }
        | MaterializationIntent::SymlinkDirectory { source, .. } => Some(source.as_path()),
        _ => None,
    };
    let current = actual::inspect_with(&entry.target, target_fs)?;
    let already_matches = match (&entry.intent, &current) {
        (MaterializationIntent::Directory, ActualState::Directory) => true,
        (_, ActualState::Symlink { points_to }) => source == Some(points_to.as_path()),
        (
            MaterializationIntent::SymlinkFile {
                source,
                link_type: LinkType::Hard,
            },
            ActualState::File,
        ) => hard_link_matches(entry, source)?,
        _ => false,
    };
    if already_matches {
        return Ok(());
    }
    if !matches!(current, ActualState::Missing) {
        let source = source
            .or(match &entry.provenance {
                Provenance::Overlay { source, .. } => Some(source.as_path()),
                _ => None,
            })
            .ok_or_else(|| anyhow::anyhow!("missing source identity for conflict"))?;
        let source_location = crate::overlays::mapping::physical(source)?;
        let target_location = target_fs.location(&entry.target)?;
        anyhow::ensure!(
            !source_location.starts_with(&target_location)
                && !target_location.starts_with(&source_location),
            "refusing overlapping source and target replacement"
        );
        loop {
            let choice = if ctx.force {
                ConflictChoice::Overwrite
            } else if ctx.no_prompt {
                anyhow::bail!(
                    "protected target conflict at '{}' (use --force or run interactively)",
                    entry.target.display()
                );
            } else {
                prompt_conflict_policy(source, &entry.target, ctx.source_read_only)?
            };
            match choice {
                ConflictChoice::Skip => return Ok(()),
                ConflictChoice::Overwrite => break,
                ConflictChoice::Diff => {
                    let before = target_fs.read(&entry.target)?;
                    let after = fs::read(source)?;
                    // A binary file has no line diff; say so and keep offering the choices.
                    let diff = match (std::str::from_utf8(&before), std::str::from_utf8(&after)) {
                        (Ok(before), Ok(after)) => {
                            Some(crate::diff::ContentDiff::from_texts(before, after))
                                .filter(crate::diff::ContentDiff::has_diff)
                                .map(|diff| diff.to_string())
                        }
                        _ => (before[..] != after[..]).then(|| "Binary files differ".to_string()),
                    };
                    crate::ui::literal(diff.unwrap_or_else(|| "No differences".to_string()))?;
                }
                ConflictChoice::Absorb => {
                    anyhow::ensure!(
                        !ctx.source_read_only,
                        "read-only apply cannot absorb target changes into source"
                    );
                    anyhow::ensure!(
                        matches!(current, ActualState::File),
                        "directory absorb from a protected target is unsupported"
                    );
                    let bytes = target_fs.read(&entry.target)?;
                    // Source updates remain local and retain the ordinary replacement safeguards.
                    crate::actions::fs::replace_file(source, bytes, |permissions| permissions)?;
                    break;
                }
            }
        }
        entry.access.remove_target(&entry.target)?;
    }
    match &entry.intent {
        MaterializationIntent::Directory => target_fs.create_dir_all(&entry.target),
        MaterializationIntent::SymlinkFile { source, link_type }
        | MaterializationIntent::SymlinkDirectory { source, link_type } => {
            if let Some(parent) = entry.target.parent() {
                target_fs.create_dir_all(parent)?;
            }
            if matches!(link_type, LinkType::Hard)
                && !source.is_dir()
                && target_fs.hard_link(source, &entry.target).is_ok()
            {
                return Ok(());
            }
            target_fs.symlink(source, &entry.target)
        }
        _ => anyhow::bail!("unexpected privileged symlink materialization intent"),
    }
}

/// `entry.target` already exists as a real directory. If it's actually a
/// git checkout, return a migration with disposal-specific authority checks.
/// Consent-required steps remain actionable so execution can request the
/// dedicated authorization; forbidden ownership boundaries stay blocked.
fn checkout_migration(entry: &DesiredEntry) -> Result<Option<Operation>> {
    if !entry.target.join(".git").exists() {
        return Ok(None);
    }
    let assessment = super::disposal::assess(entry)?;
    Ok(Some(Operation::Migrate {
        from: MaterializationIntent::Checkout,
        to: entry.intent.clone(),
        // Consent-required removal stays actionable; hard boundaries do not.
        blocked: match assessment {
            super::disposal::Assessment::Forbidden(reason) => Some(reason),
            super::disposal::Assessment::RequiresConsent { .. } => None,
        },
    }))
}

/// `entry.target` already exists as a real directory. If it's actually a
/// virtual checkout (#141) — has a recorded XDG association — return the
/// [`Operation::Migrate`] reconciling it to `entry.intent`: safe
/// (`blocked: None`) only when fully clean (`Status::Applied`, no local
/// edits and not behind the source repository), blocked otherwise. Mirrors
/// [`checkout_migration`] exactly, for the same reason: never silently
/// discard uncommitted virtual-checkout content, never route it through
/// force/no_prompt/absorb-diff. `None` when `entry.target` isn't a
/// recognized virtual checkout at all.
fn virtual_checkout_migration(entry: &DesiredEntry) -> Result<Option<Operation>> {
    use crate::materialize::virtual_checkout::state;

    let Some(record) = state::record_for_blocking(&entry.target)? else {
        return Ok(None);
    };
    if record.scope.projection.is_some() || !record.scope.target_excludes.is_empty() {
        return Ok(Some(Operation::Migrate {
            from: MaterializationIntent::ScopedVirtualCheckout(record.scope),
            to: entry.intent.clone(),
            blocked: Some(
                "checkout contains independent mapped directories; unapply its old layout first"
                    .into(),
            ),
        }));
    }
    Ok(match status::virtual_checkout::inspect(entry)? {
        Status::Applied => Some(Operation::Migrate {
            from: MaterializationIntent::VirtualCheckout,
            to: entry.intent.clone(),
            blocked: untracked_blocker(entry, &record)?,
        }),
        unsafe_status => Some(Operation::Migrate {
            from: MaterializationIntent::VirtualCheckout,
            to: entry.intent.clone(),
            blocked: Some(status::describe(&unsafe_status)),
        }),
    })
}

/// Why a clean checkout still cannot be deleted: `status` reads tracked paths
/// only, so it says nothing about files the user created and never added.
fn untracked_blocker(
    entry: &DesiredEntry,
    record: &crate::materialize::virtual_checkout::state::VirtualCheckoutRecord,
) -> Result<Option<String>> {
    use crate::materialize::virtual_checkout::git;

    let Provenance::Overlay {
        source,
        default_branch,
        ..
    } = &entry.provenance
    else {
        return Ok(Some(
            "checkout has no overlay source to compare with".into(),
        ));
    };
    let (repo, managed) = git::discover_source(source, default_branch.as_deref())?;
    let base = git::base_tree(&repo, Some(&record.base_oid))?;
    let tracked = git::scoped_entries(&repo, &base, &managed, &record.scope)?;
    Ok(
        git::first_untracked_content(&entry.target, &record.scope, &tracked)?.map(|path| {
            format!(
                "checkout holds untracked content such as '{}'; move it aside or `over add` it first",
                path.display()
            )
        }),
    )
}

/// Recursively confirm every entry under `target` is exactly the symlink
/// the overlay would itself create for it under `source` — a directory
/// "fully owned" by the overlay, nothing foreign, nothing real. Lets a
/// `recurse -> directory-level symlink` rule change (#129) collapse the
/// directory safely instead of falling back to `Operation::Conflict`;
/// removing it loses nothing the overlay didn't already provide.
pub(crate) fn directory_is_symlink_mirror(target: &Path, source: &Path) -> Result<bool> {
    directory_is_symlink_mirror_with(target, source, &crate::target_fs::Access::default())
}

pub(crate) fn directory_is_symlink_mirror_with(
    target: &Path,
    source: &Path,
    access: &crate::target_fs::Access,
) -> Result<bool> {
    if !source.is_dir() {
        return Ok(false);
    }
    for path in access.fs.read_dir(target)? {
        let relative = path.strip_prefix(target)?;
        let child_access = access.child(relative);
        let file_type = child_access.fs.metadata(&path, false)?.file_type();
        let expected = source.join(relative);
        if file_type.is_symlink() {
            if child_access.fs.read_link(&path)? != expected {
                return Ok(false);
            }
        } else if file_type.is_dir() {
            if !directory_is_symlink_mirror_with(&path, &expected, &child_access)? {
                return Ok(false);
            }
        } else {
            // A real file (or anything else): not reconstructible from the
            // overlay alone.
            return Ok(false);
        }
    }
    Ok(true)
}

/// Perform an unblocked `Operation::Migrate` (#129): remove whatever
/// currently occupies `entry.target` (re-verifying a checkout's safety
/// right before deleting — classify → execute isn't atomic, and a checkout
/// must never be discarded even if it turned dirty in between), then
/// materialize `entry.intent` fresh via the same tested `Action`s
/// `build_action` already dispatches to. The target is empty/gone by the
/// time that action runs, so it always takes the plain `Create` path —
/// never the force/no_prompt/absorb-diff conflict machinery, which is
/// exactly what a rule-driven migration must avoid triggering.
async fn materialize_migration(
    ctx: Ctx,
    entry: &DesiredEntry,
    from: &MaterializationIntent,
    to: &MaterializationIntent,
) -> Result<()> {
    if ctx.dry_run {
        return Ok(());
    }
    let association_key = from
        .is_virtual_checkout()
        .then(|| crate::materialize::virtual_checkout::state::key_for(&entry.target));

    if let MaterializationIntent::SymlinkDirectory { source, .. } = &entry.intent
        && let Provenance::Overlay { overlay, .. } = &entry.provenance
        && !ctx.repository.root.as_os_str().is_empty()
        && source.starts_with(&ctx.repository.root)
    {
        let overlay = ctx.repository.get(overlay)?;
        let policy = crate::overlays::ignore::SourcePolicy::new(&ctx.repository.root, &overlay)?;
        // Recheck disposal at execution time too: filtered cleanliness alone
        // cannot authorize removing ignored files added after classification.
        policy.validate_directory_link(&entry.target, source)?;
    }

    if matches!(from, MaterializationIntent::Checkout) {
        if let super::disposal::Removal::Retained(reason) =
            super::disposal::remove_checkout(ctx.clone(), entry.clone()).await?
        {
            bail!("{reason}");
        }
    } else if !from.is_virtual_checkout() {
        // Re-run the exact transition check; a newly added real file or a
        // changed link must not inherit an old migration's authority.
        anyhow::ensure!(
            matches!(
                SymlinkMaterializer.classify(entry)?,
                Operation::Migrate { from: current_from, to: current_to, blocked: None }
                    if same_link_transition_intent(from, &current_from)
                        && same_link_transition_intent(to, &current_to)
            ),
            "migration target '{}' changed since classification",
            entry.target.display()
        );
    }
    if from.is_virtual_checkout() {
        match status::virtual_checkout::inspect(entry)? {
            Status::Applied => {
                let record = crate::materialize::virtual_checkout::state::record_for_blocking(
                    &entry.target,
                )?
                .context("virtual checkout record disappeared since classification")?;
                if let Some(reason) = untracked_blocker(entry, &record)? {
                    bail!("refusing to migrate '{}': {reason}", entry.target.display());
                }
            }
            other => {
                bail!(
                    "refusing to migrate '{}': virtual checkout {} since it was classified — rerun to re-evaluate",
                    entry.target.display(),
                    status::describe(&other),
                );
            }
        }
    }

    if !matches!(from, MaterializationIntent::Checkout) {
        let target = entry.target.clone();
        tokio::task::spawn_blocking(move || remove_target(&target)).await??;
    }

    build_action(ctx.clone(), entry).execute(ctx).await?;
    if let Some(key) = association_key {
        // Keep recovery information until the filesystem transition succeeds.
        crate::materialize::virtual_checkout::state::remove_key(key).await?;
    }
    Ok(())
}

fn same_link_transition_intent(
    left: &MaterializationIntent,
    right: &MaterializationIntent,
) -> bool {
    // Only reconstructible link/scaffold transitions carry automatic deletion
    // authority; a newly initialized checkout must require its own consent.
    match (left, right) {
        (MaterializationIntent::Directory, MaterializationIntent::Directory) => true,
        (
            MaterializationIntent::SymlinkDirectory {
                source: left_source,
                link_type: left_type,
            },
            MaterializationIntent::SymlinkDirectory {
                source: right_source,
                link_type: right_type,
            },
        ) => left_source == right_source && left_type == right_type,
        _ => false,
    }
}

/// Translate an entry into the existing, tested `Action` that materializes
/// it — the single place that knows about concrete `actions::fs`/
/// `actions::symlink` types.
///
/// Dispatches on `provenance`, not just `intent`, because two different
/// existing actions handle symlinks with different link capabilities:
/// regular per-file overlay entries go through `EnsureLink`
/// (interactive skip/overwrite/absorb/diff resolution, ADR-006), while
/// `.link.*` sidecar entries go through `EnsureSymlink` (which also supports
/// hard links). Both honor the same conflict authorization policy.
fn build_action(ctx: Ctx, entry: &DesiredEntry) -> Box<dyn Action> {
    let is_sidecar = matches!(entry.provenance, Provenance::SymlinkSidecar { .. });

    match &entry.intent {
        MaterializationIntent::Directory => Box::new(EnsureDir::new(entry.target.clone())),
        MaterializationIntent::SymlinkFile { source, link_type } => {
            if is_sidecar {
                Box::new(EnsureSymlink::new(
                    source.clone(),
                    entry.target.clone(),
                    link_type.clone(),
                    false,
                ))
            } else {
                Box::new(EnsureLink::new(ctx, source.clone(), entry.target.clone()))
            }
        }
        MaterializationIntent::SymlinkDirectory { source, link_type } => {
            if is_sidecar {
                Box::new(EnsureSymlink::new(
                    source.clone(),
                    entry.target.clone(),
                    link_type.clone(),
                    true,
                ))
            } else {
                Box::new(EnsureLink::directory(
                    ctx,
                    source.clone(),
                    entry.target.clone(),
                ))
            }
        }
        MaterializationIntent::Checkout
        | MaterializationIntent::EphemeralFile(_)
        | MaterializationIntent::RenderedFile(_)
        | MaterializationIntent::EncryptedFile(_)
        | MaterializationIntent::VirtualCheckout
        | MaterializationIntent::ScopedVirtualCheckout(_)
        | MaterializationIntent::PartialFile { .. } => {
            unreachable!("`materializer` routes no Checkout/VirtualCheckout/PartialFile entry here")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::symlink::LinkType;
    use crate::exec::Context;
    use crate::test_support::isolate_xdg_state;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use std::path::PathBuf;

    #[test]
    fn ownership_policy_does_not_make_equal_foreign_bytes_a_managed_hardlink() {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        fs::write(&source, "same bytes").unwrap();
        fs::write(&target, "same bytes").unwrap();
        let mut managed = entry(MaterializationIntent::SymlinkFile {
            source,
            link_type: LinkType::Hard,
        });
        managed.target = target.clone();
        managed.access.permissions.owner = Some(crate::overlays::Identity::Id(0));
        assert!(matches!(
            SymlinkMaterializer.classify(&managed).unwrap(),
            Operation::Conflict { .. }
        ));
        let desired = crate::desired::DesiredTree::from_entries(vec![managed]);
        let report = crate::unapply::Report::build(&desired).unwrap();
        assert!(matches!(
            report.entries()[0].outcome,
            crate::unapply::Outcome::NotOwned { .. }
        ));
        assert_eq!(fs::read_to_string(target).unwrap(), "same bytes");
    }

    fn entry(intent: MaterializationIntent) -> DesiredEntry {
        DesiredEntry {
            access: Default::default(),
            target: PathBuf::from("/tmp/does-not-matter-for-this-test"),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: PathBuf::from("/repo/ov"),
                default_branch: None,
            },
            intent,
            permissions: None,
        }
    }

    /// `git2::Repository::init` + one commit, mirroring
    /// `materialize::checkout::tests::init_committed_repo` — a clean
    /// checkout by default (no upstream configured, so `ahead_behind`
    /// reports `None` -> `Status::Applied`).
    fn init_committed_repo(path: &std::path::Path) {
        std::fs::write(path.join("README.md"), "# Test").unwrap();
        crate::test_support::init_committed_repo(path);
    }

    #[test]
    fn missing_directory_classifies_as_create() {
        let m = SymlinkMaterializer;
        let e = entry(MaterializationIntent::Directory);
        assert!(matches!(m.classify(&e).unwrap(), Operation::Create));
    }

    #[test]
    fn existing_directory_classifies_as_noop() {
        use assert_fs::TempDir;
        let td = TempDir::new().unwrap();
        let m = SymlinkMaterializer;
        let e = DesiredEntry {
            target: td.path().to_path_buf(),
            ..entry(MaterializationIntent::Directory)
        };
        assert!(matches!(m.classify(&e).unwrap(), Operation::Noop));
    }

    #[test]
    fn file_where_directory_expected_is_a_conflict() {
        use assert_fs::TempDir;
        let td = TempDir::new().unwrap();
        let blocked = td.path().join("blocked");
        fs::write(&blocked, "in the way").unwrap();
        let m = SymlinkMaterializer;
        let e = DesiredEntry {
            target: blocked,
            ..entry(MaterializationIntent::Directory)
        };
        assert!(matches!(
            m.classify(&e).unwrap(),
            Operation::Conflict { .. }
        ));
    }

    #[test]
    fn build_action_directory() {
        let entry = DesiredEntry {
            access: Default::default(),
            target: PathBuf::from("/tmp/does-not-matter"),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: PathBuf::from("/repo/ov"),
                default_branch: None,
            },
            intent: MaterializationIntent::Directory,
            permissions: None,
        };
        let ctx = Context::builder().build();
        let action = build_action(ctx, &entry);
        assert!(format!("{action}").contains("create directory:"));
    }

    #[test]
    fn directory_intent_coexisting_with_a_checkout_is_noop_not_migrate() {
        // `collect_own_entries` unconditionally emits a `Directory` entry
        // for every overlay's own target root, regardless of whether
        // `overlay.git` *also* declares that same root as a checkout
        // (`git = "<url>"`) — a legitimate, permanent coexistence, not a
        // rule change. Misclassifying this as `Migrate` would delete the
        // checkout on every single `apply` (a real regression #129 must
        // not reintroduce).
        let td = TempDir::new().unwrap();
        init_committed_repo(td.path());
        let m = SymlinkMaterializer;
        let e = DesiredEntry {
            access: Default::default(),
            target: td.path().to_path_buf(),
            ..entry(MaterializationIntent::Directory)
        };
        assert!(matches!(m.classify(&e).unwrap(), Operation::Noop));
    }

    #[test]
    fn a_clean_checkout_without_ownership_cannot_migrate_automatically() {
        let td = TempDir::new().unwrap();
        init_committed_repo(td.path());
        let m = SymlinkMaterializer;
        let e = DesiredEntry {
            access: Default::default(),
            target: td.path().to_path_buf(),
            ..entry(MaterializationIntent::SymlinkDirectory {
                source: PathBuf::from("/repo/ov"),
                link_type: LinkType::Soft,
            })
        };
        match m.classify(&e).unwrap() {
            Operation::Migrate { from, to, blocked } => {
                assert!(matches!(from, MaterializationIntent::Checkout));
                assert!(matches!(to, MaterializationIntent::SymlinkDirectory { .. }));
                assert!(blocked.unwrap().contains("association"));
            }
            other => panic!("expected Migrate, got {other:?}"),
        }
    }

    #[test]
    fn a_dirty_checkout_without_ownership_has_a_non_overridable_block() {
        // A dirty checkout must never classify as `Operation::Conflict`
        // (force/no_prompt/absorb-diff would discard it) nor as a bare
        // `Noop`/`Migrate{blocked: None}` (silently invisible) — it must be
        // reported as a blocked migration.
        let td = TempDir::new().unwrap();
        init_committed_repo(td.path());
        fs::write(td.path().join("README.md"), "changed").unwrap();
        let m = SymlinkMaterializer;
        let e = DesiredEntry {
            access: Default::default(),
            target: td.path().to_path_buf(),
            ..entry(MaterializationIntent::SymlinkDirectory {
                source: PathBuf::from("/repo/ov"),
                link_type: LinkType::Soft,
            })
        };
        match m.classify(&e).unwrap() {
            Operation::Migrate {
                from,
                blocked: Some(reason),
                ..
            } => {
                assert!(matches!(from, MaterializationIntent::Checkout));
                assert!(reason.contains("association"));
            }
            other => panic!("expected blocked Migrate, got {other:?}"),
        }
    }

    /// Materializes a whole-repository virtual checkout at `target` and
    /// persists its XDG association — the shared setup for the
    /// `virtual_checkout_migration` tests below.
    async fn setup_virtual_checkout(source_root: &std::path::Path, target: &std::path::Path) {
        let repo = git2::Repository::open(source_root).unwrap();
        fs::create_dir_all(target).unwrap();
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        crate::materialize::virtual_checkout::git::checkout_subtree(&repo, &head_tree, target)
            .unwrap();
        let base_oid = repo
            .head()
            .unwrap()
            .peel_to_commit()
            .unwrap()
            .id()
            .to_string();
        crate::materialize::virtual_checkout::state::persist(
            target,
            crate::materialize::virtual_checkout::state::VirtualCheckoutRecord {
                overlay: "ov".to_string(),
                managed_path: PathBuf::new(),
                base_oid,
                created_at: 0,
                last_commit_at: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn classify_clean_virtual_checkout_is_migrate_to_symlink_directory() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        init_committed_repo(td.path());
        let destination = TempDir::new().unwrap();
        let target = destination.child("checkout");
        setup_virtual_checkout(td.path(), target.path()).await;

        let m = SymlinkMaterializer;
        let e = DesiredEntry {
            access: Default::default(),
            target: target.path().to_path_buf(),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: td.path().to_path_buf(),
                default_branch: None,
            },
            ..entry(MaterializationIntent::SymlinkDirectory {
                source: PathBuf::from("/repo/ov"),
                link_type: LinkType::Soft,
            })
        };
        match m.classify(&e).unwrap() {
            Operation::Migrate { from, to, blocked } => {
                assert!(matches!(from, MaterializationIntent::VirtualCheckout));
                assert!(matches!(to, MaterializationIntent::SymlinkDirectory { .. }));
                assert!(blocked.is_none());
            }
            other => panic!("expected Migrate, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn classify_dirty_virtual_checkout_is_migrate_blocked_not_conflict() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        init_committed_repo(td.path());
        let destination = TempDir::new().unwrap();
        let target = destination.child("checkout");
        setup_virtual_checkout(td.path(), target.path()).await;
        fs::write(target.path().join("README.md"), "changed").unwrap();

        let m = SymlinkMaterializer;
        let e = DesiredEntry {
            target: target.path().to_path_buf(),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: td.path().to_path_buf(),
                default_branch: None,
            },
            ..entry(MaterializationIntent::SymlinkDirectory {
                source: PathBuf::from("/repo/ov"),
                link_type: LinkType::Soft,
            })
        };
        match m.classify(&e).unwrap() {
            Operation::Migrate {
                from,
                blocked: Some(reason),
                ..
            } => {
                assert!(matches!(from, MaterializationIntent::VirtualCheckout));
                assert!(reason.contains("uncommitted"));
            }
            other => panic!("expected blocked Migrate, got {other:?}"),
        }
    }

    #[test]
    fn classify_directory_symlink_matching_source_is_migrate_to_directory() {
        let td = TempDir::new().unwrap();
        let source = td.child("source_dir");
        source.create_dir_all().unwrap();
        let target = td.path().join("target_dir");
        symlink::symlink_dir(source.path(), &target).unwrap();

        let m = SymlinkMaterializer;
        let e = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: source.path().to_path_buf(),
                default_branch: None,
            },
            intent: MaterializationIntent::Directory,
            permissions: None,
        };
        match m.classify(&e).unwrap() {
            Operation::Migrate { from, to, blocked } => {
                assert!(matches!(
                    from,
                    MaterializationIntent::SymlinkDirectory { .. }
                ));
                assert!(matches!(to, MaterializationIntent::Directory));
                assert!(blocked.is_none());
            }
            other => panic!("expected Migrate, got {other:?}"),
        }
    }

    #[test]
    fn classify_foreign_symlink_is_still_conflict() {
        // A symlink at the target that does *not* point at this same
        // entry's overlay source must never be treated as a migration —
        // only reconstructible, overlay-owned state is safe to collapse.
        let td = TempDir::new().unwrap();
        let foreign = td.child("foreign_dir");
        foreign.create_dir_all().unwrap();
        let target = td.path().join("target_dir");
        symlink::symlink_dir(foreign.path(), &target).unwrap();

        let m = SymlinkMaterializer;
        let e = DesiredEntry {
            access: Default::default(),
            target,
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: PathBuf::from("/repo/ov/somewhere-else"),
                default_branch: None,
            },
            intent: MaterializationIntent::Directory,
            permissions: None,
        };
        assert!(matches!(
            m.classify(&e).unwrap(),
            Operation::Conflict { .. }
        ));
    }

    #[test]
    fn classify_symlink_mirror_directory_is_migrate_to_symlink_directory() {
        let td = TempDir::new().unwrap();
        let source = td.child("source_dir");
        source.create_dir_all().unwrap();
        source.child("a.txt").write_str("a").unwrap();
        source.child("sub").create_dir_all().unwrap();
        source.child("sub/b.txt").write_str("b").unwrap();

        // A directory previously walked file-by-file: every leaf is a
        // symlink pointing under `source`, nothing foreign.
        let target = td.path().join("target_dir");
        fs::create_dir_all(target.join("sub")).unwrap();
        symlink::symlink_file(source.path().join("a.txt"), target.join("a.txt")).unwrap();
        symlink::symlink_file(source.path().join("sub/b.txt"), target.join("sub/b.txt")).unwrap();

        let m = SymlinkMaterializer;
        let e = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: source.path().to_path_buf(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkDirectory {
                source: source.path().to_path_buf(),
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        match m.classify(&e).unwrap() {
            Operation::Migrate { from, to, blocked } => {
                assert!(matches!(from, MaterializationIntent::Directory));
                assert!(matches!(to, MaterializationIntent::SymlinkDirectory { .. }));
                assert!(blocked.is_none());
            }
            other => panic!("expected Migrate, got {other:?}"),
        }
    }

    #[test]
    fn classify_directory_with_foreign_file_is_still_conflict() {
        // A real (non-symlink) file inside the directory means it isn't a
        // pure mirror of the overlay source — never safe to auto-collapse.
        let td = TempDir::new().unwrap();
        let source = td.child("source_dir");
        source.create_dir_all().unwrap();

        let target = td.path().join("target_dir");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("foreign.txt"), "not from the overlay").unwrap();

        let m = SymlinkMaterializer;
        let e = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: source.path().to_path_buf(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkDirectory {
                source: source.path().to_path_buf(),
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        assert!(matches!(
            m.classify(&e).unwrap(),
            Operation::Conflict { .. }
        ));
    }

    #[tokio::test]
    async fn a_new_real_file_prevents_execution_of_an_old_mirror_migration() {
        let td = TempDir::new().unwrap();
        let source = td.path().join("source");
        let target = td.path().join("target");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(source.join("file"), "overlay").unwrap();
        symlink::symlink_file(source.join("file"), target.join("file")).unwrap();
        let entry = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::Overlay {
                overlay: "ov".into(),
                source: source.clone(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkDirectory {
                source,
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        let operation = SymlinkMaterializer.classify(&entry).unwrap();
        assert!(matches!(
            operation,
            Operation::Migrate { blocked: None, .. }
        ));
        fs::write(target.join("private"), "new user data").unwrap();
        let ctx = Context::builder()
            .force(true)
            .discard_checkout(true)
            .build();
        assert!(
            SymlinkMaterializer
                .materialize(ctx, &PlanStep { entry, operation })
                .await
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(target.join("private")).unwrap(),
            "new user data"
        );
        assert!(target.join("file").is_symlink());
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn a_checkout_initialized_in_a_mirror_cannot_inherit_its_deletion_authority() {
        use std::os::unix::fs::MetadataExt;

        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        let source = td.path().join("source");
        let target = td.path().join("target");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(source.join("file"), "overlay").unwrap();
        symlink::symlink_file(source.join("file"), target.join("file")).unwrap();
        let entry = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::Overlay {
                overlay: "ov".into(),
                source: source.clone(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkDirectory {
                source,
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        let operation = SymlinkMaterializer.classify(&entry).unwrap();
        assert!(matches!(
            operation,
            Operation::Migrate {
                from: MaterializationIntent::Directory,
                blocked: None,
                ..
            }
        ));
        let inode = fs::metadata(&target).unwrap().ino();
        // Initialize in place: inode guards alone cannot detect this change
        // from reconstructible links into consent-requiring repository data.
        init_committed_repo(&target);
        git2::Repository::open(&target)
            .unwrap()
            .config()
            .unwrap()
            .set_str("over.overlay", "ov")
            .unwrap();
        fs::write(target.join("private"), "local data").unwrap();
        assert_eq!(fs::metadata(&target).unwrap().ino(), inode);
        assert!(matches!(
            SymlinkMaterializer.classify(&entry).unwrap(),
            Operation::Migrate {
                from: MaterializationIntent::Checkout,
                blocked: None,
                ..
            }
        ));

        let error = SymlinkMaterializer
            .materialize(
                Context::builder().no_prompt(true).build(),
                &PlanStep { entry, operation },
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("changed since classification"));
        assert!(target.join(".git").is_dir());
        assert!(target.join("file").is_symlink());
        assert_eq!(
            fs::read_to_string(target.join("private")).unwrap(),
            "local data"
        );
        assert_eq!(
            git2::Repository::open(&target)
                .unwrap()
                .config()
                .unwrap()
                .get_string("over.overlay")
                .unwrap(),
            "ov"
        );
    }

    #[tokio::test]
    async fn materialize_migrate_checkout_to_symlink_replaces_directory() {
        let td = TempDir::new().unwrap();
        let checkout_dir = td.child("checkout");
        checkout_dir.create_dir_all().unwrap();
        init_committed_repo(checkout_dir.path());
        git2::Repository::open(checkout_dir.path())
            .unwrap()
            .config()
            .unwrap()
            .set_str("over.overlay", "ov")
            .unwrap();

        let source = td.child("elsewhere");
        source.create_dir_all().unwrap();

        let m = SymlinkMaterializer;
        let target = checkout_dir.path().to_path_buf();
        let e = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: source.path().to_path_buf(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkDirectory {
                source: source.path().to_path_buf(),
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        let step = PlanStep {
            entry: e,
            operation: Operation::Migrate {
                from: MaterializationIntent::Checkout,
                to: MaterializationIntent::SymlinkDirectory {
                    source: source.path().to_path_buf(),
                    link_type: LinkType::Soft,
                },
                blocked: None,
            },
        };
        let ctx = Context::builder().discard_checkout(true).build();
        m.materialize(ctx, &step).await.unwrap();

        assert!(
            target.is_symlink(),
            "checkout should be gone, replaced by a symlink"
        );
        assert_eq!(fs::read_link(&target).unwrap(), source.path());
    }

    #[tokio::test]
    async fn materialize_migrate_virtual_checkout_to_symlink_replaces_directory_and_drops_state() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        init_committed_repo(td.path());
        let destination = TempDir::new().unwrap();
        let checkout_dir = destination.child("checkout");
        setup_virtual_checkout(td.path(), checkout_dir.path()).await;

        let source = td.child("elsewhere");
        source.create_dir_all().unwrap();
        let old_key = crate::materialize::virtual_checkout::state::key_for(checkout_dir.path());
        let mut other =
            crate::materialize::virtual_checkout::state::record_for_blocking(checkout_dir.path())
                .unwrap()
                .unwrap();
        other.overlay = "independent".into();
        crate::materialize::virtual_checkout::state::persist(source.path(), other.clone())
            .await
            .unwrap();

        let m = SymlinkMaterializer;
        let target = checkout_dir.path().to_path_buf();
        let e = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            // The real, discoverable source repository — needed for
            // `status::virtual_checkout::inspect`'s safety re-check right
            // before deleting; independent of where the *new* symlink
            // below points.
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: td.path().to_path_buf(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkDirectory {
                source: source.path().to_path_buf(),
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        let step = PlanStep {
            entry: e,
            operation: Operation::Migrate {
                from: MaterializationIntent::VirtualCheckout,
                to: MaterializationIntent::SymlinkDirectory {
                    source: source.path().to_path_buf(),
                    link_type: LinkType::Soft,
                },
                blocked: None,
            },
        };
        let ctx = Context::builder().build();
        m.materialize(ctx, &step).await.unwrap();

        assert!(
            target.is_symlink(),
            "virtual checkout should be gone, replaced by a symlink"
        );
        assert_eq!(fs::read_link(&target).unwrap(), source.path());
        // The XDG association must be dropped too, so a virtual checkout
        // later re-materialized at the same path never gets misattributed
        // to this stale `base_oid`.
        let saved = crate::materialize::virtual_checkout::state::state_file()
            .unwrap()
            .inspect_blocking()
            .unwrap();
        assert!(
            !saved.checkouts.contains_key(&old_key),
            "old deployment association must actually be removed"
        );
        assert_eq!(
            crate::materialize::virtual_checkout::state::record_for_blocking(source.path())
                .unwrap(),
            Some(other),
            "replacement link must not redirect association cleanup to another checkout"
        );
    }

    #[tokio::test]
    async fn a_checkout_holding_untracked_files_is_never_replaced_by_a_link() {
        let _xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        init_committed_repo(td.path());
        let destination = TempDir::new().unwrap();
        let checkout_dir = destination.child("checkout");
        setup_virtual_checkout(td.path(), checkout_dir.path()).await;
        // Never given to `over add`, so no status reports it.
        checkout_dir
            .child("sub/notes.txt")
            .write_str("mine")
            .unwrap();

        let e = DesiredEntry {
            access: Default::default(),
            target: checkout_dir.path().to_path_buf(),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: td.path().to_path_buf(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkDirectory {
                source: td.path().to_path_buf(),
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        assert!(matches!(
            SymlinkMaterializer.classify(&e).unwrap(),
            Operation::Migrate {
                blocked: Some(_),
                ..
            }
        ));

        let step = PlanStep {
            entry: e,
            operation: Operation::Migrate {
                from: MaterializationIntent::VirtualCheckout,
                to: MaterializationIntent::SymlinkDirectory {
                    source: td.path().to_path_buf(),
                    link_type: LinkType::Soft,
                },
                blocked: None,
            },
        };
        // Execution re-checks: the file may appear after classification.
        let result = SymlinkMaterializer
            .materialize(Context::builder().build(), &step)
            .await;
        assert!(result.is_err());
        checkout_dir.child("sub/notes.txt").assert("mine");
    }

    #[tokio::test]
    async fn materialize_migrate_dirty_virtual_checkout_refuses_even_if_invoked_directly() {
        let _xdg = isolate_xdg_state();
        // `Plan::execute`'s `is_actionable` never calls `materialize` for a
        // blocked migration, but `materialize_migration` re-verifies
        // safety right before deleting regardless — classify -> execute
        // isn't atomic, and dirty virtual-checkout content must never be
        // discarded even if this were ever invoked directly.
        let td = TempDir::new().unwrap();
        init_committed_repo(td.path());
        let destination = TempDir::new().unwrap();
        let checkout_dir = destination.child("checkout");
        setup_virtual_checkout(td.path(), checkout_dir.path()).await;
        fs::write(checkout_dir.path().join("README.md"), "changed").unwrap();

        let symlink_target = PathBuf::from("/repo/ov/somewhere");
        let m = SymlinkMaterializer;
        let target = checkout_dir.path().to_path_buf();
        let e = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: td.path().to_path_buf(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkDirectory {
                source: symlink_target.clone(),
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        let step = PlanStep {
            entry: e,
            operation: Operation::Migrate {
                from: MaterializationIntent::VirtualCheckout,
                to: MaterializationIntent::SymlinkDirectory {
                    source: symlink_target,
                    link_type: LinkType::Soft,
                },
                blocked: None,
            },
        };
        let ctx = Context::builder().build();
        let result = m.materialize(ctx, &step).await;

        assert!(result.is_err());
        assert_eq!(
            fs::read_to_string(target.join("README.md")).unwrap(),
            "changed",
            "uncommitted change must remain"
        );
    }

    #[tokio::test]
    async fn materialize_migrate_blocked_never_invoked_is_defensive_noop() {
        // Even if something ever called `materialize` directly for a
        // blocked migration (bypassing `Plan::execute`'s `is_actionable`
        // filter), and even with `--force`, the dirty checkout must remain
        // untouched — never silently discarded.
        let td = TempDir::new().unwrap();
        init_committed_repo(td.path());
        fs::write(td.path().join("README.md"), "changed").unwrap();

        let m = SymlinkMaterializer;
        let target = td.path().to_path_buf();
        let source = PathBuf::from("/repo/ov/somewhere");
        let e = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: source.clone(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkDirectory {
                source: source.clone(),
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        let step = PlanStep {
            entry: e,
            operation: Operation::Migrate {
                from: MaterializationIntent::Checkout,
                to: MaterializationIntent::SymlinkDirectory {
                    source,
                    link_type: LinkType::Soft,
                },
                blocked: Some("has uncommitted changes".to_string()),
            },
        };
        let ctx = Context::builder().force(true).build();
        m.materialize(ctx, &step).await.unwrap();

        assert!(
            target.join(".git").exists(),
            "checkout must remain a git repo"
        );
        assert_eq!(
            fs::read_to_string(target.join("README.md")).unwrap(),
            "changed",
            "uncommitted change must remain"
        );
    }

    #[test]
    fn build_action_symlink_sidecar_uses_ensure_symlink() {
        let entry = DesiredEntry {
            access: Default::default(),
            target: PathBuf::from("/tmp/link"),
            provenance: Provenance::SymlinkSidecar {
                overlay: "ov".to_string(),
                config: PathBuf::from("/repo/ov/x.link.toml"),
                template: "/opt/x".to_string(),
                resolved: PathBuf::from("/opt/x"),
            },
            intent: MaterializationIntent::SymlinkFile {
                source: PathBuf::from("/opt/x"),
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        let ctx = Context::builder().build();
        let action = build_action(ctx, &entry);
        assert!(format!("{action}").contains("symlink"));
    }
}
