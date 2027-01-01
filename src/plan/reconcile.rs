use std::fmt;
use std::fs;

use anyhow::{Context as _, Result};

use crate::desired::{DesiredEntry, DesiredTree, MaterializationIntent};
use crate::exec::Ctx;
use crate::materialize::{Materializer, materializer};
use crate::ui::style;

use super::step::{Operation, PlanStep};

type MetadataRepair = (
    crate::target_fs::MetadataGuard,
    crate::overlays::Permissions,
);

/// Operation-wide finalization keeps restrictive parents writable until all children exist.
#[derive(Default)]
pub(crate) struct DirectoryMetadata(
    Vec<MetadataRepair>,
    std::collections::BTreeMap<std::path::PathBuf, crate::overlays::Permissions>,
);

impl DirectoryMetadata {
    pub(crate) fn prepare(desired: &DesiredTree) -> Result<Self> {
        Self::prepare_many(std::slice::from_ref(desired))
    }

    pub(crate) fn prepare_many(desired: &[DesiredTree]) -> Result<Self> {
        Ok(Self(
            Vec::new(),
            crate::desired::ownership::directory_metadata_many(desired)?,
        ))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Capture established checkout containers around publication, including newly created parents.
    pub(crate) fn capture_checkout(&mut self, entry: &DesiredEntry) -> Result<()> {
        for (path, access) in
            crate::materialize::virtual_checkout::metadata::directory_assignments(entry)?
        {
            if !access.has_metadata() {
                continue;
            }
            match access.fs.metadata(&path, false) {
                Ok(node) if node.is_dir() => self.0.push((
                    crate::target_fs::MetadataGuard::capture(&access.fs, &path)?,
                    access.permissions,
                )),
                Ok(_) => {}
                Err(error) if crate::target_fs::is_not_found(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub(crate) async fn finish(self, result: Result<()>) -> Result<()> {
        // Published children remain after failure, so their parents still need the declared policy.
        match (result, self.finalize().await) {
            (Ok(()), metadata) => metadata,
            (Err(error), Ok(())) => Err(error),
            (Err(error), Err(metadata)) => Err(error.context(format!(
                "directory metadata finalization also failed: {metadata:#}"
            ))),
        }
    }

    pub(crate) async fn finalize(mut self) -> Result<()> {
        tokio::task::spawn_blocking(move || {
            // Check every captured identity before any restrictive parent can hide a stale child.
            // Deduplicating first would discard evidence of a replacement between participants.
            for (guard, _) in &self.0 {
                guard.verify()?;
            }
            let mut merged = std::collections::BTreeMap::<_, MetadataRepair>::new();
            for (guard, mut permissions) in self.0.drain(..) {
                let location = guard.location()?;
                if let Some(policy) = self.1.get(&location) {
                    // A Noop participant enqueues no repair, but its declared fields
                    // must survive another participant's ownership or mode repair.
                    permissions = crate::desired::ownership::merge_directory_permissions(
                        &permissions,
                        policy,
                    )?;
                }
                if let Some((_, previous)) = merged.get_mut(&location) {
                    *previous = crate::desired::ownership::merge_directory_permissions(
                        previous,
                        &permissions,
                    )?;
                } else {
                    merged.insert(location, (guard, permissions));
                }
            }
            let mut repairs: Vec<_> = merged.into_iter().collect();
            // Physical depth, unlike alias spelling or participant order, keeps parents last.
            repairs.sort_by(|(a, _), (b, _)| {
                b.components()
                    .count()
                    .cmp(&a.components().count())
                    .then_with(|| a.cmp(b))
            });
            for (_, (guard, permissions)) in repairs {
                guard.apply(&permissions)?;
            }
            anyhow::Ok(())
        })
        .await?
    }
}

fn snapshot_metadata(entry: &DesiredEntry) -> Result<Vec<MetadataRepair>> {
    let assignments = if entry.intent.is_virtual_checkout() {
        crate::materialize::virtual_checkout::metadata::assignments(entry)?
    } else {
        vec![(entry.target.clone(), entry.access.clone())]
    };
    let mut repairs = Vec::new();
    for (path, access) in assignments {
        if access.has_metadata() {
            match crate::target_fs::MetadataGuard::capture(&access.fs, &path) {
                Ok(guard) => repairs.push((guard, access.permissions)),
                Err(error)
                    if entry.intent.is_virtual_checkout()
                        && crate::target_fs::is_not_found(&error) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(repairs)
}

/// Whether a step needs [`Materializer::materialize`](crate::materialize::Materializer::materialize)
/// called for it: `Create`/`Conflict` always did; an unblocked `Migrate`
/// does too (#129) — a blocked one doesn't, exactly like `Noop`/`Deferred`.
fn is_actionable(operation: &Operation) -> bool {
    match operation {
        Operation::Create
        | Operation::Conflict { .. }
        | Operation::Repair { .. }
        | Operation::RepairMetadata { .. }
        | Operation::NeedsUnlock => true,
        Operation::Migrate { blocked, .. } => blocked.is_none(),
        Operation::Noop | Operation::Deferred => false,
    }
}

/// Why a run that must not fail on obstacles leaves `step` alone, and what the user can do.
fn obstacle(
    step: &PlanStep,
    no_prompt: bool,
) -> Result<Option<(String, Option<crate::ui::rich::Rich>)>> {
    use crate::ui::rich::{command, rich};
    let path = crate::utils::short_path(&step.entry.target.to_string_lossy()).to_string();
    let settle = || {
        Some(rich![
            "rerun in a terminal to choose, or replace it with ",
            command("over apply --force")
        ])
    };
    Ok(match &step.operation {
        Operation::Migrate {
            blocked: Some(reason),
            ..
        } => Some((format!("{path} cannot change layout: {reason}"), None)),
        // Never offered for replacement, even with a person to ask.
        Operation::Conflict { current }
            if matches!(step.entry.intent, MaterializationIntent::Checkout) =>
        {
            Some((
                format!("{path} is {current}, not the declared repository"),
                Some(rich!["move it aside and rerun"]),
            ))
        }
        Operation::Conflict { current } if no_prompt => Some((
            format!("{path} already exists ({current}) and differs from the overlay"),
            settle(),
        )),
        Operation::Migrate {
            from: MaterializationIntent::Checkout,
            ..
        } if no_prompt => Some((
            format!("replacing the repository at {path} needs a confirmation"),
            Some(rich!["rerun in a terminal"]),
        )),
        Operation::NeedsUnlock if no_prompt => Some((
            format!("{path} cannot be compared with the overlay while its key is locked"),
            Some(rich!["run ", command("over unlock")]),
        )),
        Operation::Create if no_prompt => match &step.entry.intent {
            MaterializationIntent::EncryptedFile(recipe) if !recipe.crypto.available()? => Some((
                format!("{path} cannot be decrypted while its key is locked"),
                Some(rich!["run ", command("over unlock")]),
            )),
            _ => None,
        },
        _ => None,
    })
}

/// What a preview says it would do to a target, or `None` for a plain directory: the files
/// inside already say where they go.
fn planned_action(step: &PlanStep) -> Option<String> {
    if matches!(step.entry.intent, MaterializationIntent::Directory)
        && matches!(step.operation, Operation::Create)
    {
        return None;
    }
    let path = crate::utils::short_path(&step.entry.target.to_string_lossy()).to_string();
    Some(match (&step.operation, &step.entry.intent) {
        (Operation::Create, MaterializationIntent::Checkout) => format!("clone {path}"),
        (Operation::Create, intent) if intent.is_virtual_checkout() => {
            format!("create the checkout at {path}")
        }
        (Operation::Create, _) => format!("add {path}"),
        (Operation::Conflict { .. }, _) => format!("ask how to replace {path}"),
        _ => format!("update {path}"),
    })
}

fn classify(desired: &DesiredTree, entry: &DesiredEntry) -> Result<Operation> {
    let operation = materializer(&entry.intent).classify(entry)?;
    classify_layout(desired, entry, operation)
}

fn classify_layout(
    desired: &DesiredTree,
    entry: &DesiredEntry,
    mut operation: Operation,
) -> Result<Operation> {
    if let crate::desired::Provenance::Git {
        overlay, repo_key, ..
    } = &entry.provenance
        && matches!(operation, Operation::Migrate { .. })
    {
        // Only the composed tree knows the declaring overlay source;
        // arbitrary symlinks are not proof of a legacy installation.
        let source = desired
            .sources
            .iter()
            .find(|selection| selection.overlay.name == *overlay)
            .map(|selection| (selection.overlay.root.join(repo_key), &selection.policy));
        let owned = match source {
            Some((source, policy)) => {
                let matches = if entry.target.is_symlink() {
                    fs::read_link(&entry.target)? == source
                } else {
                    crate::materialize::symlink::directory_is_symlink_mirror(
                        &entry.target,
                        &source,
                    )?
                };
                if matches {
                    policy.validate_directory_link(&entry.target, &source)?;
                }
                matches
            }
            None => false,
        };
        if !owned {
            operation = Operation::Conflict {
                current: super::actual::inspect_with(&entry.target, &entry.access.fs)?,
            };
        }
    }
    if matches!(entry.intent, MaterializationIntent::Directory)
        && !desired.entries().iter().any(|other| {
            other.target == entry.target && matches!(other.intent, MaterializationIntent::Checkout)
        })
        && !entry.target.is_symlink()
        && ((entry.target.join(".git").exists()
            && {
                let repo = git2::Repository::open(&entry.target)?;
                crate::actions::git::association::read(&repo)?
                .is_some_and(|name| matches!(&entry.provenance, crate::desired::Provenance::Overlay { overlay, .. } if *overlay == name))
            })
            // Another overlay can keep its own checkout in a shared directory such as `~`.
            || crate::materialize::virtual_checkout::state::record_for_blocking(&entry.target)?
                .is_some_and(|record| record.overlay == entry.provenance.overlay()))
    {
        // A parent checkout is indivisible: never force-overwrite its
        // individual editable files after a recursive-rule change.
        operation = Operation::Migrate {
            from: MaterializationIntent::VirtualCheckout,
            to: entry.intent.clone(),
            blocked: Some(
                "checkout to recursive links requires unapplying its old layout first".into(),
            ),
        };
    }
    if matches!(operation, Operation::Noop)
        && let Some((current, desired)) = metadata_drift(entry)?
    {
        operation = Operation::RepairMetadata { current, desired };
    }
    Ok(operation)
}

fn metadata_drift(
    entry: &DesiredEntry,
) -> Result<Option<(crate::overlays::Permissions, crate::overlays::Permissions)>> {
    let drift = if entry.intent.is_virtual_checkout() {
        crate::materialize::virtual_checkout::metadata::drift(entry)?
    } else {
        entry.access.metadata_drift(&entry.target)?
    };
    #[cfg(unix)]
    if drift.is_some() && matches!(entry.intent, MaterializationIntent::EncryptedFile(_)) {
        use std::os::unix::fs::MetadataExt;
        // Metadata repair must not bypass encrypted output's no-plaintext-staging invariant.
        anyhow::ensure!(
            entry.access.fs.metadata(&entry.target, false)?.nlink() == 1,
            "hard-linked encrypted destinations are unsupported"
        );
    }
    Ok(drift)
}

/// The reconciliation plan for a [`DesiredTree`]: one [`PlanStep`] per
/// [`DesiredEntry`], classified against actual state by whichever
/// [`crate::materialize::Materializer`] owns its intent.
///
/// Building a plan never touches the filesystem beyond read-only inspection
/// (see [`Materializer::classify`](crate::materialize::Materializer::classify));
/// only [`Plan::execute`] mutates anything, and it still honors `ctx.dry_run`
/// exactly like every `Action` already does.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    steps: Vec<PlanStep>,
    guards: Vec<Option<crate::materialize::disposal::PathGuard>>,
    metadata_repairs: Vec<Vec<MetadataRepair>>,
    // Children behind a replaceable scaffold have no inspectable actual state yet.
    blocked_by: Vec<Option<std::path::PathBuf>>,
    withheld: Vec<std::path::PathBuf>,
    desired: DesiredTree,
}

impl Plan {
    /// Classify every entry in `desired` against current state, asking the
    /// registered [`Materializer`](crate::materialize::Materializer) that
    /// owns each entry's intent. Since #110 every intent has a registered
    /// backend. Children blocked by a replaceable scaffold are deferred until
    /// execution can classify their actual state without following that parent.
    pub fn build(desired: &DesiredTree) -> Result<Self> {
        Self::build_executable(desired)
    }

    /// A reporting classification has no execution guards and cannot be executed.
    pub(crate) fn classify_for_reporting(
        desired: &DesiredTree,
        entry: &DesiredEntry,
    ) -> Result<Operation> {
        if desired.blocking_scaffold(&entry.target)?.is_some() {
            return Ok(Operation::Deferred);
        }
        if entry.intent.is_virtual_checkout() {
            // The tracked inspector handles content without deployment discovery.
            return Ok(match metadata_drift(entry)? {
                Some((current, desired)) => Operation::RepairMetadata { current, desired },
                None => Operation::Noop,
            });
        }
        if matches!(entry.intent, MaterializationIntent::Checkout) {
            let operation = crate::materialize::CheckoutMaterializer::classify_layout(entry)?
                .unwrap_or(Operation::Noop);
            return classify_layout(desired, entry, operation);
        }
        classify(desired, entry)
    }

    fn build_executable(desired: &DesiredTree) -> Result<Self> {
        let mut steps = Vec::with_capacity(desired.len());
        let mut blocked_by = Vec::with_capacity(desired.len());
        for entry in desired.entries() {
            let blocker = desired.blocking_scaffold(&entry.target)?;
            blocked_by.push(blocker.clone());
            if blocker.is_some() {
                // Do not read through a scaffold symlink or pretend ENOTDIR means missing.
                steps.push(PlanStep {
                    entry: entry.clone(),
                    operation: Operation::Deferred,
                });
                continue;
            }
            let operation = classify(desired, entry)?;
            steps.push(PlanStep {
                entry: entry.clone(),
                operation,
            });
        }
        let guards = steps
            .iter()
            .zip(&blocked_by)
            .map(|(step, blocker)| {
                if blocker.is_some() {
                    Ok(None)
                } else {
                    crate::materialize::disposal::PathGuard::capture_with(
                        &step.entry.target,
                        &step.entry.access.fs,
                    )
                    .map(Some)
                }
            })
            .collect::<Result<_>>()?;
        let metadata_repairs = steps
            .iter()
            .map(|step| {
                if matches!(step.operation, Operation::RepairMetadata { .. }) {
                    snapshot_metadata(&step.entry)
                } else {
                    Ok(Vec::new())
                }
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            steps,
            guards,
            metadata_repairs,
            blocked_by,
            withheld: Vec::new(),
            desired: desired.clone(),
        })
    }

    pub fn steps(&self) -> &[PlanStep] {
        &self.steps
    }

    /// Preserve the build-time obstruction decision instead of probing through it again.
    pub(crate) fn blocker_for_step(&self, index: usize) -> Option<&std::path::Path> {
        self.blocked_by[index].as_deref()
    }

    pub fn len(&self) -> usize {
        self.steps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    pub fn has_conflicts(&self) -> bool {
        self.steps
            .iter()
            .any(|s| matches!(s.operation, Operation::Conflict { .. }))
    }

    /// Leave alone every step this run cannot settle, and everything that depends on one, so that
    /// the rest of the plan can be executed. For a run that reports obstacles in `ctx.deployment`
    /// instead of failing on the first one.
    ///
    /// `provisioned` tells that repositories were already cloned: one that is still missing has
    /// failed. `note` records the obstacles.
    pub(crate) fn withhold(&mut self, ctx: &Ctx, provisioned: bool, note: bool) -> Result<()> {
        let Some(log) = &ctx.deployment else {
            return Ok(());
        };
        let mut withheld: Vec<std::path::PathBuf> = Vec::new();
        let missing: Vec<_> = self
            .steps
            .iter()
            .filter(|step| {
                provisioned
                    && matches!(step.entry.intent, MaterializationIntent::Checkout)
                    && is_actionable(&step.operation)
            })
            .map(|step| step.entry.target.clone())
            .collect();
        for index in 0..self.steps.len() {
            let step = &self.steps[index];
            let target = &step.entry.target;
            if step.entry.intent.is_virtual_checkout()
                && matches!(step.operation, Operation::RepairMetadata { .. })
            {
                // The refresh that follows enforces it after writing: a directory made
                // read-only here would refuse the files the refresh adds.
                self.steps[index].operation = Operation::Deferred;
                continue;
            }
            // Entries are sorted by target, so an obstacle always precedes what is below it.
            let below = withheld
                .iter()
                .any(|path| target != path && target.starts_with(path));
            let obstacle = if below || missing.contains(target) {
                // Reported with the parent, or by the clone that failed.
                None
            } else if let Some(obstacle) = obstacle(step, ctx.no_prompt)? {
                Some(obstacle)
            } else if step.entry.intent.is_virtual_checkout()
                && matches!(step.operation, Operation::Create)
                && let Some(repository) = missing.iter().find(|path| path.starts_with(target))
            {
                // Creating the checkout would fill the directory the clone needs empty.
                Some((
                    format!(
                        "waits for the repository at {}",
                        crate::utils::short_path(&repository.to_string_lossy())
                    ),
                    None,
                ))
            } else {
                continue;
            };
            withheld.push(target.clone());
            if note && let Some((issue, hint)) = obstacle {
                log.blocked(step.entry.provenance.overlay(), target, issue, hint);
            }
            self.steps[index].operation = Operation::Deferred;
            self.blocked_by[index] = None;
            self.withheld.push(self.steps[index].entry.target.clone());
        }
        Ok(())
    }

    /// The targets [`Self::withhold`] left alone.
    pub(crate) fn withheld_targets(&self) -> Vec<std::path::PathBuf> {
        self.withheld.clone()
    }

    /// Provisioning must wait until child destinations can be inspected safely.
    pub(crate) fn has_blocked_children(&self) -> bool {
        self.blocked_by.iter().any(Option::is_some)
    }

    /// Reconcile scaffolds before parallel repository provisioning needs them.
    pub(crate) async fn prepare_scaffolds(
        &self,
        ctx: Ctx,
        metadata: &mut DirectoryMetadata,
    ) -> Result<()> {
        self.validate_boundaries()?;
        let mut scaffolds = Self {
            desired: self.desired.clone(),
            ..Self::default()
        };
        for (index, step) in self.steps.iter().enumerate() {
            if matches!(step.entry.intent, MaterializationIntent::Directory) {
                // Keep clone orchestration in its normal progress-aware dispatcher;
                // only the parent authorization must happen before provisioning.
                scaffolds.steps.push(step.clone());
                scaffolds.guards.push(self.guards[index].clone());
                scaffolds
                    .metadata_repairs
                    .push(self.metadata_repairs[index].clone());
                scaffolds.blocked_by.push(self.blocked_by[index].clone());
            }
        }
        scaffolds.execute_deferred(ctx, metadata).await
    }

    /// Execute every actionable step (`Create`/`Conflict`/an unblocked
    /// `Migrate`) in the plan's deterministic order (`DesiredTree` sorts
    /// entries by target path, so a directory's entry always precedes
    /// anything nested under it). Blocked children are reclassified after their
    /// scaffold is replaced; remaining `Noop`/`Deferred` steps are skipped. A
    /// blocked `Migrate` fails preflight: silently skipping it could let
    /// descendants write through an unresolved parent and run success hooks.
    pub async fn execute(&self, ctx: Ctx) -> Result<()> {
        let mut metadata = DirectoryMetadata::prepare(&self.desired)?;
        let result = self.execute_deferred(ctx, &mut metadata).await;
        metadata.finish(result).await
    }

    pub(crate) async fn execute_deferred(
        &self,
        ctx: Ctx,
        metadata: &mut DirectoryMetadata,
    ) -> Result<()> {
        self.validate_boundaries()?;
        crate::materialize::encrypted::prepare(&self.desired, &ctx).await?;
        let has_actionable = self.steps.iter().any(|s| is_actionable(&s.operation));
        if !has_actionable {
            return Ok(());
        }

        let mut guards = self.guards.clone();
        for guard in guards.iter().flatten() {
            guard.verify()?;
        }
        let progress = ctx.ui_progress.phase("Reconciling files");
        // Enqueue immediately so an error in a later step cannot abandon published metadata.
        let directory_metadata = &mut metadata.0;

        for (index, step) in self.steps.iter().enumerate() {
            // Written by `reconcile_partials` after every overlay, so that blocks
            // sharing a file get one edit and one final metadata policy.
            if matches!(step.entry.intent, MaterializationIntent::PartialFile { .. }) {
                if ctx.dry_run && is_actionable(&step.operation) {
                    note_change(&ctx, step)?;
                }
                continue;
            }
            let refreshed;
            let step = if let Some(parent) = &self.blocked_by[index] {
                if ctx.dry_run {
                    crate::ui::info(format!(
                        "inspect '{}' after replacing scaffold '{}'",
                        step.entry.target.display(),
                        parent.display()
                    ));
                    continue;
                }
                anyhow::ensure!(
                    self.desired
                        .blocking_scaffold(&step.entry.target)?
                        .is_none(),
                    "scaffold '{}' was not replaced; refusing child writes",
                    parent.display()
                );
                // Parent replacement changes both location and actual state. Reuse the
                // full classifier so checkout ownership/migration boundaries still apply.
                refreshed = PlanStep {
                    entry: step.entry.clone(),
                    operation: classify(&self.desired, &step.entry)?,
                };
                validate_boundary(&refreshed)?;
                &refreshed
            } else if matches!(step.operation, Operation::NeedsUnlock) && !ctx.dry_run {
                refreshed = PlanStep {
                    entry: step.entry.clone(),
                    operation: classify(&self.desired, &step.entry)?,
                };
                &refreshed
            } else {
                step
            };
            if let Some(Some(guard)) = guards.get(index) {
                guard.verify()?;
            }
            if !is_actionable(&step.operation) {
                continue;
            }

            if ctx.dry_run && ctx.deployment.is_some() {
                note_change(&ctx, step)?;
                continue;
            }

            if ctx.verbose || ctx.dry_run {
                crate::ui::info(format!("{step}"));
                if matches!(step.operation, Operation::Conflict { .. }) {
                    crate::ui::info(format!(
                        "  {} '{}': {}",
                        if ctx.dry_run {
                            "would reconcile"
                        } else {
                            "reconcile"
                        },
                        step.entry.target.display(),
                        if ctx.force {
                            "overwrite authorized by --force; directories may be recursively removed"
                        } else if ctx.no_prompt {
                            "unresolved conflict will fail without changes"
                        } else {
                            "requires interactive skip/overwrite/absorb choice before destructive action"
                        }
                    ));
                }
            }
            progress.set_message(format!("{step}"));

            if let Operation::RepairMetadata { .. } = &step.operation {
                if !ctx.dry_run {
                    let mut repairs = if self.blocked_by[index].is_some()
                        || matches!(self.steps[index].operation, Operation::NeedsUnlock)
                    {
                        snapshot_metadata(&step.entry)?
                    } else {
                        self.metadata_repairs[index].clone()
                    };
                    for (guard, _) in &repairs {
                        guard.verify()?;
                    }
                    anyhow::ensure!(
                        matches!(
                            materializer(&step.entry.intent).classify(&step.entry)?,
                            Operation::Noop
                        ),
                        "target ownership changed since metadata planning; rerun to re-evaluate"
                    );
                    // Recheck encrypted link restrictions as well as materializer ownership.
                    metadata_drift(&step.entry)?;
                    if matches!(
                        step.entry.intent,
                        MaterializationIntent::SymlinkFile {
                            link_type: crate::actions::symlink::LinkType::Hard,
                            ..
                        }
                    ) {
                        crate::materialize::SymlinkMaterializer
                            .materialize(ctx.clone(), step)
                            .await?;
                        anyhow::ensure!(
                            matches!(
                                crate::materialize::SymlinkMaterializer.classify(&step.entry)?,
                                Operation::Noop
                            ),
                            "hard-link target changed during ownership repair"
                        );
                        repairs = snapshot_metadata(&step.entry)?;
                    }
                    note_change(&ctx, step)?;
                    if step.entry.intent.is_virtual_checkout() {
                        // A metadata-only checkout can share parents with later participants too.
                        directory_metadata.extend(repairs);
                        continue;
                    }
                    if matches!(step.entry.intent, MaterializationIntent::Directory) {
                        directory_metadata.extend(repairs);
                        continue;
                    }
                    tokio::task::spawn_blocking(move || -> Result<()> {
                        for (guard, permissions) in repairs {
                            guard.apply(&permissions)?;
                        }
                        Ok(())
                    })
                    .await??;
                }
                continue;
            }

            let backend = materializer(&step.entry.intent);
            let mut publication_step = step.clone();
            if publication_step.entry.intent.is_virtual_checkout() {
                let mut scope = publication_step.entry.intent.checkout_scope();
                scope.defer_directory_metadata = true;
                publication_step.entry.intent = MaterializationIntent::ScopedVirtualCheckout(scope);
            }
            let checkout_metadata = if !ctx.dry_run && step.entry.intent.is_virtual_checkout() {
                use crate::materialize::virtual_checkout::{metadata, state};
                let established = match state::record_for_entry(&step.entry)? {
                    Some(record) => {
                        state::verify(&step.entry, &record)?;
                        !record.initializing
                    }
                    None => false,
                };
                let mut directories = Vec::new();
                for (path, access) in metadata::assignments(&step.entry)? {
                    if !access.has_metadata() {
                        continue;
                    }
                    let existed = match access.fs.metadata(&path, false) {
                        Ok(node) => node.is_dir(),
                        // Structural conflicts can hide descendants until authorized replacement.
                        Err(error)
                            if crate::target_fs::is_not_found(&error)
                                || error.downcast_ref::<std::io::Error>().is_some_and(
                                    |error| error.kind() == std::io::ErrorKind::NotADirectory,
                                ) =>
                        {
                            false
                        }
                        Err(error) => return Err(error),
                    };
                    directories.push((path, access, existed));
                }
                Some((established, directories))
            } else {
                None
            };
            let publication = backend
                .materialize(ctx.clone(), &publication_step)
                .await
                .with_context(|| format!("failed to reconcile '{}'", step.entry.target.display()));
            if let Some((established, directories)) = checkout_metadata {
                // Even a failed publication may have created parents. Capture them before
                // returning the error so operation-wide failure finalization still protects them.
                let capture = (|| -> Result<()> {
                    for (path, access, existed) in directories {
                        // Refusing an unassociated conflict grants no metadata authority over
                        // its existing containers, even when they match desired directory paths.
                        if publication.is_err() && !established && existed {
                            continue;
                        }
                        match access.fs.metadata(&path, false) {
                            Ok(node) if node.is_dir() => directory_metadata.push((
                                crate::target_fs::MetadataGuard::capture(&access.fs, &path)?,
                                access.permissions,
                            )),
                            Ok(_) => {}
                            Err(error) if crate::target_fs::is_not_found(&error) => {}
                            Err(error) => return Err(error),
                        }
                    }
                    Ok(())
                })();
                if let Err(error) = capture {
                    return match publication {
                        Ok(()) => Err(error),
                        Err(publication) => Err(publication
                            .context(format!("could not capture directory metadata: {error:#}"))),
                    };
                }
            }
            publication?;
            note_change(&ctx, step)?;
            if !ctx.dry_run
                && !step.entry.intent.is_virtual_checkout()
                && step.entry.access.has_metadata()
                && matches!(
                    materializer(&step.entry.intent).classify(&step.entry)?,
                    Operation::Noop | Operation::Repair { .. }
                )
            {
                let access = step.entry.access.clone();
                let target = step.entry.target.clone();
                if matches!(step.entry.intent, MaterializationIntent::Directory) {
                    directory_metadata.push((
                        crate::target_fs::MetadataGuard::capture(&access.fs, &target)?,
                        access.permissions,
                    ));
                } else {
                    tokio::task::spawn_blocking(move || {
                        access.fs.set_metadata(&target, &access.permissions)
                    })
                    .await??;
                }
            }
            if !ctx.dry_run
                && step.entry.target.is_dir()
                && !step.entry.target.is_symlink()
                && matches!(
                    step.operation,
                    Operation::Migrate { .. } | Operation::Conflict { .. }
                )
            {
                // A completed parent-link migration intentionally changes the
                // physical locations of its children. Refresh only that scope.
                for (child, guard) in self.steps.iter().zip(&mut guards).skip(index + 1) {
                    if child.entry.target.starts_with(&step.entry.target)
                        && self
                            .desired
                            .blocking_scaffold(&child.entry.target)?
                            .is_none()
                    {
                        *guard = Some(crate::materialize::disposal::PathGuard::capture(
                            &child.entry.target,
                        )?);
                    }
                }
            }
        }

        Ok(())
    }

    /// Refuse before any child can execute through an unresolved parent.
    pub(crate) fn validate_boundaries(&self) -> Result<()> {
        for step in &self.steps {
            validate_boundary(step)?;
        }
        Ok(())
    }
}

/// Note a completed step, or the one a preview would run, for a deployment that reports.
fn note_change(ctx: &Ctx, step: &PlanStep) -> Result<()> {
    use crate::deploy::Event;
    let Some(log) = &ctx.deployment else {
        return Ok(());
    };
    let Some(action) = planned_action(step) else {
        return Ok(());
    };
    let event = if ctx.dry_run {
        Event::Planned(action)
    } else if matches!(step.operation, Operation::Create) {
        Event::Added
    } else if matches!(step.operation, Operation::Conflict { .. })
        && !matches!(
            materializer(&step.entry.intent).classify(&step.entry)?,
            Operation::Noop | Operation::Repair { .. }
        )
    {
        // The user chose to keep the file: nothing changed.
        return Ok(());
    } else {
        Event::Updated
    };
    log.note(step.entry.provenance.overlay(), &step.entry.target, event);
    Ok(())
}

fn validate_boundary(step: &PlanStep) -> Result<()> {
    if matches!(step.entry.intent, MaterializationIntent::Checkout)
        && matches!(step.operation, Operation::Conflict { .. })
    {
        anyhow::bail!(
            "refusing checkout replacement at '{}': legacy source ownership is not established; move it aside or unapply its old layout",
            step.entry.target.display()
        );
    }
    if let Operation::Migrate {
        blocked: Some(reason),
        ..
    } = &step.operation
    {
        anyhow::bail!(
            "migration blocked at '{}': {reason}",
            step.entry.target.display()
        );
    }
    Ok(())
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let create = self
            .steps
            .iter()
            .filter(|s| matches!(s.operation, Operation::Create))
            .count();
        let noop = self
            .steps
            .iter()
            .filter(|s| matches!(s.operation, Operation::Noop))
            .count();
        let conflicts = self
            .steps
            .iter()
            .filter(|s| matches!(s.operation, Operation::Conflict { .. }))
            .count();
        let migrate = self
            .steps
            .iter()
            .filter(|s| matches!(s.operation, Operation::Migrate { blocked: None, .. }))
            .count();
        let blocked = self
            .steps
            .iter()
            .filter(|s| {
                matches!(
                    s.operation,
                    Operation::Migrate {
                        blocked: Some(_),
                        ..
                    }
                )
            })
            .count();
        let deferred = self
            .steps
            .iter()
            .filter(|s| matches!(s.operation, Operation::Deferred))
            .count();
        let repair = self
            .steps
            .iter()
            .filter(|s| {
                matches!(
                    s.operation,
                    Operation::Repair { .. } | Operation::RepairMetadata { .. }
                )
            })
            .count();
        let locked = self
            .steps
            .iter()
            .filter(|step| matches!(step.operation, Operation::NeedsUnlock))
            .count();

        let categories = [
            (create, "to create", None),
            (noop, "unchanged", Some(style::Severity::Success)),
            (conflicts, "conflict(s)", Some(style::Severity::Error)),
            (migrate, "to migrate", None),
            (
                blocked,
                "migration(s) blocked",
                Some(style::Severity::Error),
            ),
            (repair, "to repair", Some(style::Severity::Warning)),
            (deferred, "deferred", Some(style::Severity::Warning)),
            (locked, "locked", Some(style::Severity::Warning)),
        ]
        .into_iter()
        .filter(|(count, _, _)| *count > 0)
        .map(|(count, label, severity)| plan_count_label(count, label, severity).to_string())
        .collect::<Vec<_>>();
        if !categories.is_empty() {
            writeln!(f, "{} {}", style::heading("Plan:"), categories.join(", "))?;
        }
        for (index, step) in self
            .steps
            .iter()
            .enumerate()
            .filter(|(_, s)| !matches!(s.operation, Operation::Noop))
        {
            if let Some(parent) = &self.blocked_by[index] {
                writeln!(
                    f,
                    "  inspect '{}' after replacing scaffold '{}'",
                    step.entry.target.display(),
                    parent.display()
                )?;
            } else {
                writeln!(f, "  {step}")?;
            }
        }
        Ok(())
    }
}

fn plan_count_label(
    count: usize,
    label: &str,
    severity: Option<style::Severity>,
) -> console::StyledObject<String> {
    let label = format!("{count} {label}");
    // Pending actions are neutral: planning work does not mean it has succeeded.
    match severity {
        Some(severity) => style::severity(label, severity),
        None => style::mode(label),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::symlink::LinkType;
    use crate::desired::{DesiredEntry, MaterializationIntent, Provenance};
    use crate::exec::Context;
    use crate::overlays::{Overlay, Repository};

    #[cfg(unix)]
    #[tokio::test]
    async fn an_ancestor_retargeted_after_planning_cannot_redirect_writes() {
        let td = tempfile::tempdir().unwrap();
        let first = td.path().join("first");
        let second = td.path().join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        let alias = td.path().join("alias");
        std::os::unix::fs::symlink(&first, &alias).unwrap();
        let source = td.path().join("source");
        fs::write(&source, "overlay").unwrap();
        let desired = DesiredTree::from_entries(vec![DesiredEntry {
            access: Default::default(),
            target: alias.join("file"),
            provenance: Provenance::Overlay {
                overlay: "ov".into(),
                source: source.clone(),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkFile {
                source,
                link_type: LinkType::Soft,
            },
            permissions: None,
        }]);
        let plan = Plan::build(&desired).unwrap();
        fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(&second, &alias).unwrap();
        assert!(
            plan.execute(Context::builder().force(true).build())
                .await
                .is_err()
        );
        assert!(!first.join("file").exists());
        assert!(!second.join("file").exists());
    }
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use rstest::rstest;
    use std::fs;
    use std::path::PathBuf;

    #[cfg(unix)]
    #[tokio::test]
    async fn deferred_partial_children_publish_before_directory_metadata_is_finalized() {
        use std::os::unix::fs::PermissionsExt;
        let temp = TempDir::new().unwrap();
        let parent = temp.path().join("parent");
        let child = parent.join("child");
        let mut access = crate::target_fs::Access::default();
        access.permissions.mode = Some(crate::overlays::FileMode::from_bits(0o500));
        let provenance = Provenance::Overlay {
            overlay: "ov".into(),
            source: temp.path().into(),
            default_branch: None,
        };
        let directory = |target| DesiredEntry {
            target,
            access: access.clone(),
            provenance: provenance.clone(),
            intent: MaterializationIntent::Directory,
            permissions: None,
        };
        // Reverse participant depth order to exercise global, rather than per-plan finalization.
        let mut metadata = DirectoryMetadata::default();
        let ctx = std::sync::Arc::new(Context {
            ..Context::builder().build().as_ref().clone()
        });
        for target in [parent.clone(), child.clone()] {
            Plan::build(&DesiredTree::from_entries(vec![directory(target)]))
                .unwrap()
                .execute_deferred(ctx.clone(), &mut metadata)
                .await
                .unwrap();
        }
        assert_ne!(
            fs::metadata(&parent).unwrap().permissions().mode() & 0o200,
            0
        );
        let partial = DesiredEntry {
            target: child.join("settings"),
            access: Default::default(),
            provenance,
            intent: MaterializationIntent::PartialFile {
                marker: "owned".into(),
                content: "published".into(),
            },
            permissions: None,
        };
        crate::materialize::partial::reconcile_partials(&[partial], ctx).unwrap();
        metadata.finalize().await.unwrap();
        assert_eq!(
            fs::metadata(&parent).unwrap().permissions().mode() & 0o777,
            0o500
        );
        assert_eq!(
            fs::metadata(&child).unwrap().permissions().mode() & 0o777,
            0o500
        );
        assert!(
            fs::read_to_string(child.join("settings"))
                .unwrap()
                .contains("published")
        );
        // Restrictive fixture parents must be reopened before TempDir removes their children.
        for path in [&parent, &child] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn deferred_metadata_rejects_a_directory_replaced_after_publication() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("parent");
        fs::create_dir(&path).unwrap();
        let guard = crate::target_fs::MetadataGuard::capture(
            &crate::target_fs::Access::default().fs,
            &path,
        )
        .unwrap();
        let metadata = DirectoryMetadata(
            vec![(guard, crate::overlays::Permissions::default())],
            Default::default(),
        );
        fs::rename(&path, temp.path().join("old")).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(metadata.finalize().await.is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn checkout_finalization_rejects_stale_children_before_restricting_parents() {
        use std::os::unix::fs::PermissionsExt;
        let temp = TempDir::new().unwrap();
        // Nextest isolates this process; checkout persistence must not touch the user's XDG state.
        unsafe {
            std::env::set_var("XDG_STATE_HOME", temp.path().join("state"));
        }
        let source = temp.path().join("source");
        fs::create_dir_all(source.join("nested/deeper")).unwrap();
        fs::write(source.join("nested/deeper/file"), "owned").unwrap();
        let repo = git2::Repository::init(&source).unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = git2::Signature::now("Fixture", "fixture@example.invalid").unwrap();
        repo.commit(Some("HEAD"), &signature, &signature, "fixture", &tree, &[])
            .unwrap();
        let target = temp.path().join("target");
        let mut access = crate::target_fs::Access::default();
        access.permissions.mode = Some(crate::overlays::FileMode::from_bits(0o500));
        let desired = DesiredTree::from_entries(vec![DesiredEntry {
            target: target.clone(),
            access,
            provenance: Provenance::Overlay {
                overlay: "ov".into(),
                source,
                default_branch: None,
            },
            intent: MaterializationIntent::VirtualCheckout,
            permissions: None,
        }]);
        let mut metadata = DirectoryMetadata::default();
        Plan::build(&desired)
            .unwrap()
            .execute_deferred(Context::builder().build(), &mut metadata)
            .await
            .unwrap();
        assert_ne!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o200,
            0
        );
        fs::rename(target.join("nested/deeper"), target.join("nested/original")).unwrap();
        fs::create_dir(target.join("nested/deeper")).unwrap();
        assert!(metadata.finalize().await.is_err());
        assert_ne!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o200,
            0
        );
        assert_ne!(
            fs::metadata(target.join("nested/deeper"))
                .unwrap()
                .permissions()
                .mode()
                & 0o200,
            0
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_publication_still_finalizes_previously_published_directory_metadata() {
        use std::os::unix::fs::PermissionsExt;
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("parent");
        fs::create_dir(&path).unwrap();
        let guard = crate::target_fs::MetadataGuard::capture(
            &crate::target_fs::Access::default().fs,
            &path,
        )
        .unwrap();
        let permissions = crate::overlays::Permissions {
            mode: Some(crate::overlays::FileMode::from_bits(0o700)),
            ..Default::default()
        };
        let error = DirectoryMetadata(vec![(guard, permissions)], Default::default())
            .finish(Err(anyhow::anyhow!("later participant failed")))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "later participant failed");
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[tokio::test]
    async fn failed_finalization_retains_the_original_publication_error() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("parent");
        fs::create_dir(&path).unwrap();
        let guard = crate::target_fs::MetadataGuard::capture(
            &crate::target_fs::Access::default().fs,
            &path,
        )
        .unwrap();
        fs::remove_dir(&path).unwrap();
        let error = DirectoryMetadata(vec![(guard, Default::default())], Default::default())
            .finish(Err(anyhow::anyhow!("publication failed")))
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("metadata finalization also failed")
        );
        assert_eq!(error.root_cause().to_string(), "publication failed");
    }

    fn repo_and_root() -> (TempDir, Repository) {
        let td = TempDir::new().unwrap();
        let repo = Repository::new(td.path().to_path_buf());
        (td, repo)
    }

    #[cfg(unix)]
    #[rstest]
    #[case("symlink")]
    #[case("directory")]
    #[tokio::test]
    async fn stale_metadata_plans_never_repair_replacement_or_foreign_content(#[case] kind: &str) {
        use std::os::unix::fs::MetadataExt;

        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        let source = temp.path().join("source");
        fs::write(&source, "source").unwrap();
        let intent = match kind {
            "symlink" => {
                std::os::unix::fs::symlink(&source, &target).unwrap();
                MaterializationIntent::SymlinkFile {
                    source: source.clone(),
                    link_type: LinkType::Soft,
                }
            }
            _ => {
                fs::create_dir(&target).unwrap();
                MaterializationIntent::Directory
            }
        };
        let uid = fs::symlink_metadata(&target).unwrap().uid();
        let mut access = crate::target_fs::Access::default();
        access.permissions.owner =
            Some(crate::overlays::Identity::Id(if uid == 0 { 1 } else { 0 }));
        let desired = DesiredTree::from_entries(vec![DesiredEntry {
            access,
            target: target.clone(),
            provenance: Provenance::Overlay {
                overlay: "ov".into(),
                source,
                default_branch: None,
            },
            intent,
            permissions: None,
        }]);
        let plan = Plan::build(&desired).unwrap();
        assert!(matches!(
            plan.steps()[0].operation,
            Operation::RepairMetadata { .. }
        ));
        // Keep the original inode alive so inode reuse cannot mask replacement.
        fs::rename(&target, temp.path().join("old")).unwrap();
        if kind == "directory" {
            fs::create_dir(&target).unwrap();
        } else {
            fs::write(&target, "unrelated replacement").unwrap();
        }
        let before = fs::symlink_metadata(&target).unwrap();
        assert!(
            plan.execute(Context::builder().force(true).build())
                .await
                .is_err()
        );
        let after = fs::symlink_metadata(&target).unwrap();
        assert_eq!(
            (after.uid(), after.gid(), after.mode()),
            (before.uid(), before.gid(), before.mode())
        );
    }

    #[rstest]
    #[case(vec![], "")]
    #[case(vec![Operation::Noop], "Plan: 1 unchanged")]
    #[case::metadata_only(
        vec![Operation::RepairMetadata {
            current: Default::default(),
            desired: Default::default(),
        }],
        "Plan: 1 to repair"
    )]
    #[case::mixed_repairs(
        vec![
            Operation::Create,
            Operation::Noop,
            Operation::Repair {
                current: crate::overlays::FileMode::from_bits(0o644),
                desired: crate::overlays::FileMode::from_bits(0o600),
            },
            Operation::RepairMetadata {
                current: Default::default(),
                desired: Default::default(),
            },
            Operation::Deferred,
        ],
        "Plan: 1 to create, 1 unchanged, 2 to repair, 1 deferred"
    )]
    #[case(
        vec![Operation::NeedsUnlock, Operation::Noop, Operation::Create,
            Operation::Conflict { current: crate::plan::ActualState::File },
            Operation::Create, Operation::Deferred],
        "Plan: 2 to create, 1 unchanged, 1 conflict(s), 1 deferred, 1 locked"
    )]
    fn plan_summaries_only_include_positive_counts_in_category_order(
        #[case] operations: Vec<Operation>,
        #[case] expected: &str,
    ) {
        let steps: Vec<_> = operations
            .into_iter()
            .map(|operation| PlanStep {
                entry: DesiredEntry {
                    access: Default::default(),
                    target: PathBuf::from("/target"),
                    provenance: Provenance::Overlay {
                        overlay: "ov".into(),
                        source: PathBuf::from("/source"),
                        default_branch: None,
                    },
                    intent: MaterializationIntent::Directory,
                    permissions: None,
                },
                operation,
            })
            .collect();
        let plan = Plan {
            withheld: Vec::new(),
            blocked_by: vec![None; steps.len()],
            steps,
            ..Plan::default()
        };
        let output = plan.to_string();
        let plain = console::strip_ansi_codes(&output);
        assert_eq!(plain.lines().next().unwrap_or_default(), expected);
        if expected.is_empty() {
            assert!(plain.is_empty());
        } else if expected.contains("conflict(s)") {
            assert!(plain.contains("✘ conflict: expected directory"));
        }
    }

    #[rstest]
    #[case(
        "unchanged",
        Some(style::Severity::Success),
        "\x1b[32m1 unchanged\x1b[0m"
    )]
    #[case(
        "conflict(s)",
        Some(style::Severity::Error),
        "\x1b[31m1 conflict(s)\x1b[0m"
    )]
    #[case(
        "migration(s) blocked",
        Some(style::Severity::Error),
        "\x1b[31m1 migration(s) blocked\x1b[0m"
    )]
    #[case(
        "to repair",
        Some(style::Severity::Warning),
        "\x1b[33m1 to repair\x1b[0m"
    )]
    #[case("to create", None, "1 to create")]
    fn plan_count_phrases_use_semantic_colors(
        #[case] label: &str,
        #[case] severity: Option<style::Severity>,
        #[case] expected: &str,
    ) {
        assert_eq!(
            plan_count_label(1, label, severity)
                .force_styling(true)
                .to_string(),
            expected
        );
    }

    #[rstest]
    #[case(false, false)]
    #[case(true, false)]
    #[case(true, true)]
    #[tokio::test]
    async fn a_file_scaffold_requires_authorization_before_nested_content_is_materialized(
        #[case] force: bool,
        #[case] dry_run: bool,
    ) {
        let (td, repo) = repo_and_root();
        td.child("ov/over.yaml")
            .write_str("target: '~/blocked'")
            .unwrap();
        td.child("ov/nested/deeper/file")
            .write_str("managed")
            .unwrap();
        td.child("home/blocked")
            .write_str("preserve until authorized")
            .unwrap();
        let overlay = repo.get("ov").unwrap();
        let context = Context::builder()
            .repository(repo)
            .root(td.path().join("home"))
            .no_prompt(true)
            .force(force)
            .dry_run(dry_run)
            .build();
        let desired = DesiredTree::build(&context, &overlay).unwrap();
        desired.validate_ownership().unwrap();
        let plan = Plan::build(&desired).unwrap();
        assert!(plan.has_conflicts());
        let result = overlay.apply(&context).await;
        if force && !dry_run {
            result.unwrap();
            assert_eq!(
                fs::read_to_string(td.path().join("home/blocked/nested/deeper/file")).unwrap(),
                "managed"
            );
            assert!(
                Plan::build(&desired)
                    .unwrap()
                    .steps()
                    .iter()
                    .all(|step| matches!(step.operation, Operation::Noop))
            );
        } else {
            assert_eq!(result.is_err(), !dry_run);
            assert_eq!(
                fs::read_to_string(td.path().join("home/blocked")).unwrap(),
                "preserve until authorized"
            );
            assert_eq!(fs::read_dir(td.path().join("home")).unwrap().count(), 1);
        }
    }

    fn ctx(root: PathBuf, repo: Repository, overlay: Option<Overlay>) -> Ctx {
        let mut builder = Context::builder().root(root).repository(repo).verbose(true);
        if let Some(o) = overlay {
            builder = builder.overlay(o);
        }
        builder.build()
    }

    #[rstest]
    #[case(false)]
    #[case(true)]
    #[tokio::test]
    async fn replacing_a_foreign_scaffold_link_never_writes_through_its_old_referent(
        #[case] force: bool,
    ) {
        let (td, repo) = repo_and_root();
        td.child("ov/over.yaml")
            .write_str("target: '~/blocked'")
            .unwrap();
        td.child("ov/nested/file").write_str("managed").unwrap();
        td.child("foreign/nested/file")
            .write_str("foreign content")
            .unwrap();
        td.child("home").create_dir_all().unwrap();
        symlink::symlink_dir(td.path().join("foreign"), td.path().join("home/blocked")).unwrap();
        let overlay = repo.get("ov").unwrap();
        let context = Context::builder()
            .repository(repo)
            .root(td.path().join("home"))
            .no_prompt(true)
            .force(force)
            .build();
        let desired = DesiredTree::build(&context, &overlay).unwrap();
        let plan = Plan::build(&desired).unwrap();
        assert_eq!(
            plan.blocked_by
                .iter()
                .filter(|parent| parent.is_some())
                .count(),
            2
        );
        assert!(format!("{plan}").contains("after replacing scaffold"));
        let result = plan.execute(context).await;
        assert_eq!(
            fs::read_to_string(td.path().join("foreign/nested/file")).unwrap(),
            "foreign content"
        );
        assert!(!td.path().join("foreign/nested/file").is_symlink());
        if force {
            result.unwrap();
            assert!(!td.path().join("home/blocked").is_symlink());
            assert_eq!(
                fs::read_to_string(td.path().join("home/blocked/nested/file")).unwrap(),
                "managed"
            );
        } else {
            assert!(result.is_err());
            assert!(td.path().join("home/blocked").is_symlink());
        }
    }

    #[rstest]
    #[case("file")]
    #[case("nested/file")]
    fn an_unmanaged_non_directory_ancestor_remains_a_planning_error(#[case] suffix: &str) {
        let td = TempDir::new().unwrap();
        td.child("blocker").write_str("unmanaged").unwrap();
        let desired = DesiredTree::from_entries(vec![DesiredEntry {
            access: Default::default(),
            target: td.path().join("blocker").join(suffix),
            provenance: Provenance::Overlay {
                overlay: "ov".into(),
                source: td.path().join("source"),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkFile {
                source: td.path().join("source"),
                link_type: LinkType::Soft,
            },
            permissions: None,
        }]);
        assert!(desired.validate_ownership().is_err());
        assert!(Plan::build(&desired).is_err());
        assert_eq!(
            fs::read_to_string(td.path().join("blocker")).unwrap(),
            "unmanaged"
        );
    }

    #[rstest]
    #[case(false, false)]
    #[case(true, false)]
    #[case(true, true)]
    #[tokio::test]
    async fn clone_provisioning_waits_for_scaffold_replacement_authorization(
        #[case] force: bool,
        #[case] dry_run: bool,
    ) {
        let (td, repo) = repo_and_root();
        let upstream = git2::Repository::init(td.path().join("upstream")).unwrap();
        let tree_id = upstream.index().unwrap().write_tree().unwrap();
        let tree = upstream.find_tree(tree_id).unwrap();
        let signature = git2::Signature::now("Fixture", "fixture@example.com").unwrap();
        upstream
            .commit(Some("HEAD"), &signature, &signature, "initial", &tree, &[])
            .unwrap();
        td.child("ov/over.yaml")
            .write_str(&format!(
                "target: '~/blocked'\ngit:\n  checkout: '{}'",
                td.path().join("upstream").display()
            ))
            .unwrap();
        td.child("ov/checkout/config").write_str("overlay").unwrap();
        td.child("home/blocked").write_str("preserve").unwrap();
        let overlay = repo.get("ov").unwrap();
        let context = Context::builder()
            .repository(repo)
            .root(td.path().join("home"))
            .no_prompt(true)
            .force(force)
            .dry_run(dry_run)
            .build();
        let result = overlay.apply(&context).await;
        if force && !dry_run {
            result.unwrap();
            assert!(td.path().join("home/blocked/checkout/.git").is_dir());
            assert_eq!(
                fs::read_to_string(td.path().join("home/blocked/checkout/config")).unwrap(),
                "overlay"
            );
        } else {
            assert_eq!(result.is_err(), !dry_run);
            assert_eq!(
                fs::read_to_string(td.path().join("home/blocked")).unwrap(),
                "preserve"
            );
        }
    }

    #[rstest]
    fn empty_desired_tree_produces_empty_plan() {
        let plan = Plan::build(&DesiredTree::default()).unwrap();
        assert!(plan.is_empty());
        assert!(!plan.has_conflicts());
    }

    #[rstest]
    fn missing_directory_classifies_as_create() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~/sub\"")
            .unwrap();
        let overlay = repo.get("ov").unwrap();
        let c = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));

        let desired = DesiredTree::build(&c, &overlay).unwrap();
        let plan = Plan::build(&desired).unwrap();

        assert_eq!(plan.len(), 1);
        assert!(matches!(plan.steps()[0].operation, Operation::Create));
    }

    #[rstest]
    fn existing_directory_classifies_as_noop() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();
        let overlay = repo.get("ov").unwrap();
        let c = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));

        let desired = DesiredTree::build(&c, &overlay).unwrap();
        let plan = Plan::build(&desired).unwrap();

        assert_eq!(plan.len(), 1);
        assert!(matches!(plan.steps()[0].operation, Operation::Noop));
        assert!(!plan.has_conflicts());
    }

    #[rstest]
    fn file_where_directory_expected_is_a_conflict() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~/blocked\"")
            .unwrap();
        // A file already sits where the overlay's target directory should go.
        fs::write(td.path().join("blocked"), "in the way").unwrap();
        let overlay = repo.get("ov").unwrap();
        let c = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));

        let desired = DesiredTree::build(&c, &overlay).unwrap();
        let plan = Plan::build(&desired).unwrap();

        assert!(plan.has_conflicts());
    }

    #[tokio::test]
    async fn create_step_creates_directory_and_symlink() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();
        overlay_dir.child("file.txt").write_str("content").unwrap();
        let overlay = repo.get("ov").unwrap();
        let c = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));

        let desired = DesiredTree::build(&c, &overlay).unwrap();
        let plan = Plan::build(&desired).unwrap();
        plan.execute(c.clone()).await.unwrap();

        let target = td.path().join("file.txt");
        assert!(target.is_symlink());
        assert_eq!(
            fs::read_link(&target).unwrap(),
            overlay.root.join("file.txt")
        );
    }

    #[tokio::test]
    async fn second_execution_is_all_noop_and_idempotent() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();
        overlay_dir.child("file.txt").write_str("content").unwrap();
        let overlay = repo.get("ov").unwrap();
        let c = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));

        let desired = DesiredTree::build(&c, &overlay).unwrap();
        Plan::build(&desired)
            .unwrap()
            .execute(c.clone())
            .await
            .unwrap();

        // Rebuild the plan against post-apply state.
        let desired2 = DesiredTree::build(&c, &overlay).unwrap();
        let plan2 = Plan::build(&desired2).unwrap();
        assert!(
            plan2
                .steps()
                .iter()
                .all(|s| matches!(s.operation, Operation::Noop)),
            "second plan should find nothing left to do"
        );
        plan2.execute(c.clone()).await.unwrap();

        let target = td.path().join("file.txt");
        assert!(target.is_symlink());
    }

    #[tokio::test]
    async fn dry_run_execute_does_not_touch_filesystem() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~/newdir\"")
            .unwrap();
        overlay_dir.child("file.txt").write_str("content").unwrap();
        let overlay = repo.get("ov").unwrap();
        let c = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));
        let dry_ctx = Context::builder()
            .dry_run(true)
            .root(td.path().to_path_buf())
            .repository(repo.clone())
            .overlay(overlay.clone())
            .build();

        let desired = DesiredTree::build(&c, &overlay).unwrap();
        let plan = Plan::build(&desired).unwrap();
        assert!(!plan.is_empty());
        plan.execute(dry_ctx).await.unwrap();

        assert!(!td.path().join("newdir").exists());
    }

    #[tokio::test]
    async fn conflict_with_force_overwrites_target() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();
        overlay_dir.child("file.txt").write_str("overlay").unwrap();
        fs::write(td.path().join("file.txt"), "existing").unwrap();

        let overlay = repo.get("ov").unwrap();
        let read_ctx = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));
        let desired = DesiredTree::build(&read_ctx, &overlay).unwrap();
        let plan = Plan::build(&desired).unwrap();
        assert!(plan.has_conflicts());

        let force_ctx = Context::builder()
            .force(true)
            .root(td.path().to_path_buf())
            .repository(repo.clone())
            .overlay(overlay.clone())
            .build();
        plan.execute(force_ctx).await.unwrap();

        let target = td.path().join("file.txt");
        assert!(target.is_symlink());
        assert_eq!(
            fs::read_link(&target).unwrap(),
            overlay.root.join("file.txt")
        );
    }

    #[tokio::test]
    async fn conflict_with_no_prompt_errors() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();
        overlay_dir.child("file.txt").write_str("overlay").unwrap();
        fs::write(td.path().join("file.txt"), "existing").unwrap();

        let overlay = repo.get("ov").unwrap();
        let read_ctx = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));
        let desired = DesiredTree::build(&read_ctx, &overlay).unwrap();
        let plan = Plan::build(&desired).unwrap();

        let no_prompt_ctx = Context::builder()
            .no_prompt(true)
            .root(td.path().to_path_buf())
            .repository(repo.clone())
            .overlay(overlay.clone())
            .build();
        let result = plan.execute(no_prompt_ctx).await;
        assert!(result.is_err());
    }

    #[test]
    fn unblocked_migrate_is_actionable() {
        let op = Operation::Migrate {
            from: MaterializationIntent::Checkout,
            to: MaterializationIntent::Directory,
            blocked: None,
        };
        assert!(is_actionable(&op));
    }

    #[test]
    fn repair_is_actionable() {
        let op = Operation::Repair {
            current: crate::overlays::FileMode::parse("644").unwrap(),
            desired: crate::overlays::FileMode::parse("600").unwrap(),
        };
        assert!(is_actionable(&op));
    }

    #[test]
    fn blocked_migrate_is_not_actionable() {
        let op = Operation::Migrate {
            from: MaterializationIntent::Checkout,
            to: MaterializationIntent::Directory,
            blocked: Some("has uncommitted changes".to_string()),
        };
        assert!(!is_actionable(&op));
    }

    #[tokio::test]
    async fn blocked_migration_reports_failure_without_executing() {
        let (td, repo) = repo_and_root();
        let c = ctx(td.path().to_path_buf(), repo, None);
        let target = td.path().join("some_target");
        let entry = DesiredEntry {
            access: Default::default(),
            target: target.clone(),
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source: PathBuf::from("/src"),
                default_branch: None,
            },
            intent: MaterializationIntent::SymlinkDirectory {
                source: PathBuf::from("/src"),
                link_type: LinkType::Soft,
            },
            permissions: None,
        };
        let plan = Plan {
            withheld: Vec::new(),
            guards: Vec::new(),
            metadata_repairs: vec![Vec::new()],
            blocked_by: vec![None],
            desired: DesiredTree::default(),
            steps: vec![PlanStep {
                entry,
                operation: Operation::Migrate {
                    from: MaterializationIntent::Checkout,
                    to: MaterializationIntent::SymlinkDirectory {
                        source: PathBuf::from("/src"),
                        link_type: LinkType::Soft,
                    },
                    blocked: Some("has uncommitted changes".to_string()),
                },
            }],
        };
        // No materializer would even be looked up for this step since it's
        // skipped — if it weren't, this would fail trying to remove/link a
        // nonexistent `/src`.
        assert!(plan.execute(c).await.is_err());
        assert!(!target.exists());
    }

    #[tokio::test]
    async fn sidecar_hard_link_is_dispatched_to_ensure_symlink() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();
        let hard_source = td.child("hard_source.txt");
        hard_source.write_str("hard").unwrap();
        // Escape backslashes so Windows paths don't get misparsed as TOML
        // unicode escape sequences (see `Overlay::resolve_target` tests).
        let target_toml = hard_source.path().to_string_lossy().replace('\\', "\\\\");
        overlay_dir
            .child("hardlink.link.toml")
            .write_str(&format!("target = \"{}\"\ntype = \"hard\"", target_toml))
            .unwrap();

        let overlay = repo.get("ov").unwrap();
        let c = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));
        let desired = DesiredTree::build(&c, &overlay).unwrap();
        let plan = Plan::build(&desired).unwrap();
        plan.execute(c.clone()).await.unwrap();

        let target = td.path().join("hardlink");
        // Hard links are real files, not symlinks.
        assert!(!target.is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), "hard");
    }

    // ── #129: end-to-end rule-change migrations ─────────────────────────
    //
    // These use a `.link.toml` sidecar (not `rules`) for the
    // symlink side of each scenario specifically so `conf` doesn't *also*
    // exist as a real directory in the overlay's own source tree —
    // `overlay.git` and `walk_overlay_tree` are two independent,
    // uncoordinated `DesiredEntry` sources (a pre-existing gap, not #129's
    // to fix), and having both resolve the same target would produce two
    // competing entries instead of the single one these tests need.

    fn init_committed_repo(path: &std::path::Path) {
        std::fs::write(path.join("README.md"), "# Test").unwrap();
        crate::test_support::init_committed_repo(path);
    }

    #[tokio::test]
    async fn root_level_checkout_coexists_with_its_own_base_directory_entry() {
        // `git = "<url>"` (the `ROOT_PATH` shorthand) makes the overlay's
        // entire target root a checkout — `collect_own_entries` still
        // unconditionally emits a plain `Directory` entry for that exact
        // same root too (every overlay needs a place to live). A second
        // `apply` (or a `--force` one, as here) must never treat the
        // already-cloned checkout as a pending `Directory` migration and
        // delete it — a real regression #129 introduced and fixed before
        // landing.
        //
        // `target`/`root` must be a *separate* directory from the
        // repository/overlay descriptor tree here (unlike most other tests
        // in this file, which reuse the same `td` for both): the clone
        // target is the root itself, and `libgit2` refuses to clone into a
        // non-empty directory — which the repository root always is, since
        // it holds the overlay's own `ov/` descriptor.
        let (home, repo) = repo_and_root();
        let overlay_dir = home.child("ov");
        overlay_dir.create_dir_all().unwrap();
        let source_repo = home.child("source_repo");
        source_repo.create_dir_all().unwrap();
        init_committed_repo(source_repo.path());
        let repo_url = source_repo.path().to_string_lossy().replace('\\', "\\\\");
        overlay_dir
            .child("over.toml")
            .write_str(&format!("target = \"~\"\ngit = \"{repo_url}\""))
            .unwrap();
        let root = TempDir::new().unwrap();

        let overlay = repo.get("ov").unwrap();
        let c = ctx(
            root.path().to_path_buf(),
            repo.clone(),
            Some(overlay.clone()),
        );
        let clone_ctx = c.clone();
        // Mirrors `Overlay::apply_own`: `clone_repositories` runs before
        // `Plan::build`/`execute` (ADR-014) — by the time the plan sees the
        // `Checkout` entry, the repository already exists and classifies
        // as `Noop`, exactly like a real `apply`.
        crate::actions::git::clone_repositories(clone_ctx.clone(), &overlay)
            .await
            .unwrap();
        assert!(root.path().join(".git").exists());

        let desired = DesiredTree::build(&c, &overlay).unwrap();
        Plan::build(&desired)
            .unwrap()
            .execute(clone_ctx.clone())
            .await
            .unwrap();
        assert!(root.path().join(".git").exists(), "checkout must survive");

        // Re-apply (mirroring `over apply --force` run twice): the plan
        // must find nothing to migrate, and the checkout must survive.
        let desired2 = DesiredTree::build(&c, &overlay).unwrap();
        let plan2 = Plan::build(&desired2).unwrap();
        assert!(
            plan2
                .steps()
                .iter()
                .all(|s| matches!(s.operation, Operation::Noop)),
            "second plan should find nothing to do, got: {plan2}"
        );
        plan2.execute(clone_ctx).await.unwrap();
        assert!(root.path().join(".git").exists(), "checkout must survive");
    }

    #[tokio::test]
    async fn rule_change_to_checkout_preserves_a_foreign_sidecar_link() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();

        // Phase 1: a `.link.toml` sidecar symlinks `conf` to some other
        // real directory — apply creates the symlink.
        let elsewhere = td.child("elsewhere");
        elsewhere.create_dir_all().unwrap();
        let elsewhere_toml = elsewhere.path().to_string_lossy().replace('\\', "\\\\");
        overlay_dir
            .child("conf.link.toml")
            .write_str(&format!("target = \"{elsewhere_toml}\""))
            .unwrap();

        let overlay = repo.get("ov").unwrap();
        let c = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));
        let desired = DesiredTree::build(&c, &overlay).unwrap();
        Plan::build(&desired)
            .unwrap()
            .execute(c.clone())
            .await
            .unwrap();
        let conf_target = td.path().join("conf");
        assert!(conf_target.is_symlink(), "sidecar should create a symlink");

        // Phase 2: drop the sidecar, add `conf` to `overlay.git` instead.
        fs::remove_file(overlay_dir.path().join("conf.link.toml")).unwrap();
        let source_repo = td.child("source_repo");
        source_repo.create_dir_all().unwrap();
        init_committed_repo(source_repo.path());
        let repo_url = source_repo.path().to_string_lossy().replace('\\', "\\\\");
        overlay_dir
            .child("over.toml")
            .write_str(&format!("target = \"~\"\n[git]\nconf = \"{repo_url}\""))
            .unwrap();

        let overlay2 = repo.get("ov").unwrap();
        let desired2 = DesiredTree::build(&c, &overlay2).unwrap();
        let plan2 = Plan::build(&desired2).unwrap();
        let step = plan2
            .steps()
            .iter()
            .find(|s| s.entry.target == conf_target)
            .unwrap();
        assert!(matches!(step.operation, Operation::Conflict { .. }));

        let clone_ctx = c.clone();
        assert!(plan2.execute(clone_ctx).await.is_err());
        assert_eq!(fs::read_link(&conf_target).unwrap(), elsewhere.path());
        assert!(!conf_target.join(".git").exists());
    }

    #[tokio::test]
    async fn clean_checkout_migrates_back_to_symlink_when_git_entry_removed() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();

        // Phase 1: `conf` is a git checkout.
        let source_repo = td.child("source_repo");
        source_repo.create_dir_all().unwrap();
        init_committed_repo(source_repo.path());
        let repo_url = source_repo.path().to_string_lossy().replace('\\', "\\\\");
        overlay_dir
            .child("over.toml")
            .write_str(&format!("target = \"~\"\n[git]\nconf = \"{repo_url}\""))
            .unwrap();

        let overlay = repo.get("ov").unwrap();
        let c = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));
        let clone_ctx = c.clone();
        let desired = DesiredTree::build(&c, &overlay).unwrap();
        Plan::build(&desired)
            .unwrap()
            .execute(clone_ctx)
            .await
            .unwrap();
        let conf_target = td.path().join("conf");
        assert!(conf_target.join(".git").exists());

        // Phase 2: `overlay.git` is dropped, a `.link.toml` sidecar takes
        // over the same path instead.
        let elsewhere = td.child("elsewhere");
        elsewhere.create_dir_all().unwrap();
        let elsewhere_toml = elsewhere.path().to_string_lossy().replace('\\', "\\\\");
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();
        overlay_dir
            .child("conf.link.toml")
            .write_str(&format!("target = \"{elsewhere_toml}\""))
            .unwrap();

        let overlay2 = repo.get("ov").unwrap();
        let desired2 = DesiredTree::build(&c, &overlay2).unwrap();
        let plan2 = Plan::build(&desired2).unwrap();
        let step = plan2
            .steps()
            .iter()
            .find(|s| s.entry.target == conf_target)
            .unwrap();
        match &step.operation {
            Operation::Migrate {
                from,
                blocked: None,
                ..
            } => assert!(matches!(from, MaterializationIntent::Checkout)),
            other => panic!("expected a safe Migrate from Checkout, got {other:?}"),
        }

        let discard = Context::builder()
            .discard_checkout(true)
            .root(td.path().to_path_buf())
            .repository(repo.clone())
            .build();
        plan2.execute(discard).await.unwrap();
        assert!(
            !conf_target.join(".git").exists(),
            "checkout should be gone"
        );
        assert!(conf_target.is_symlink(), "now a symlink instead");
        assert_eq!(fs::read_link(&conf_target).unwrap(), elsewhere.path());
    }

    #[tokio::test]
    async fn dirty_checkout_blocks_migration_back_to_symlink() {
        let (td, repo) = repo_and_root();
        let overlay_dir = td.child("ov");
        overlay_dir.create_dir_all().unwrap();

        let source_repo = td.child("source_repo");
        source_repo.create_dir_all().unwrap();
        init_committed_repo(source_repo.path());
        let repo_url = source_repo.path().to_string_lossy().replace('\\', "\\\\");
        overlay_dir
            .child("over.toml")
            .write_str(&format!("target = \"~\"\n[git]\nconf = \"{repo_url}\""))
            .unwrap();

        let overlay = repo.get("ov").unwrap();
        let c = ctx(td.path().to_path_buf(), repo.clone(), Some(overlay.clone()));
        let clone_ctx = c.clone();
        let desired = DesiredTree::build(&c, &overlay).unwrap();
        Plan::build(&desired)
            .unwrap()
            .execute(clone_ctx)
            .await
            .unwrap();
        let conf_target = td.path().join("conf");

        // Make an uncommitted change inside the checkout.
        fs::write(conf_target.join("README.md"), "local edit").unwrap();

        let elsewhere = td.child("elsewhere");
        elsewhere.create_dir_all().unwrap();
        let elsewhere_toml = elsewhere.path().to_string_lossy().replace('\\', "\\\\");
        overlay_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();
        overlay_dir
            .child("conf.link.toml")
            .write_str(&format!("target = \"{elsewhere_toml}\""))
            .unwrap();

        let overlay2 = repo.get("ov").unwrap();
        let desired2 = DesiredTree::build(&c, &overlay2).unwrap();
        let plan2 = Plan::build(&desired2).unwrap();
        let step = plan2
            .steps()
            .iter()
            .find(|s| s.entry.target == conf_target)
            .unwrap();
        match &step.operation {
            Operation::Migrate { blocked: None, .. } => {}
            other => panic!("expected consent-required checkout disposal, got {other:?}"),
        }

        // Even with `--force`, the dirty checkout must stay untouched.
        let force_ctx = Context::builder()
            .force(true)
            .root(td.path().to_path_buf())
            .repository(repo.clone())
            .overlay(overlay2.clone())
            .build();
        assert!(plan2.execute(force_ctx).await.is_err());
        assert!(conf_target.join(".git").exists(), "checkout must remain");
        assert_eq!(
            fs::read_to_string(conf_target.join("README.md")).unwrap(),
            "local edit",
            "uncommitted change must remain"
        );
    }
    #[cfg(unix)]
    #[test]
    fn encrypted_ownership_repair_cannot_detach_plaintext_into_a_scratch_file() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("private");
        let alias = temp.path().join("unowned");
        fs::write(&target, "private").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        fs::hard_link(&target, &alias).unwrap();
        let uid = fs::metadata(&target).unwrap().uid();
        let mut access = crate::target_fs::Access::default();
        access.permissions.owner =
            Some(crate::overlays::Identity::Id(if uid == 0 { 1 } else { 0 }));
        let entry = crate::desired::DesiredEntry {
            access,
            target: target.clone(),
            provenance: crate::desired::Provenance::Overlay {
                overlay: "private".into(),
                source: temp.path().join("unused.age"),
                default_branch: None,
            },
            intent: crate::desired::MaterializationIntent::EncryptedFile(
                crate::secrets::EncryptedFile {
                    source: temp.path().join("unused.age"),
                    crypto: std::sync::Arc::default(),
                },
            ),
            permissions: None,
        };
        assert!(
            super::metadata_drift(&entry)
                .unwrap_err()
                .to_string()
                .contains("hard-linked encrypted")
        );
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
        assert_eq!(fs::metadata(target).unwrap().nlink(), 2);
    }
}
