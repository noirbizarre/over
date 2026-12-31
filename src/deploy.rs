//! Deploying overlays: the step `over apply` and `over sync` share.
//!
//! Both commands clone declared repositories, create what is missing and settle what differs
//! through the same [`Plan`]. They differ in what an obstacle means. `over apply` stops at the
//! first one. `over sync` runs every day over overlays that are already applied, so it carries a
//! [`Log`] in its context: an obstacle is noted there, the entries that depend on it are left
//! alone, and the rest is still deployed.
//!
//! Lifecycle hooks are not run here: each command decides which events its run stands for.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context as _, Result};

use crate::actions;
use crate::desired::{DesiredEntry, DesiredTree, MaterializationIntent};
use crate::exec::Ctx;
use crate::git_exclude;
use crate::materialize::virtual_checkout::{legacy, state as vc_state};
use crate::overlays::Overlay;
use crate::plan::{DirectoryMetadata, Operation, Plan};
use crate::ui::rich::Rich;
use crate::ui::{self, emojis, style};
use crate::utils::short_path;

/// What a deployment did to one target, or why it left it alone.
#[derive(Debug, Clone)]
pub(crate) enum Event {
    /// The target did not exist and was created.
    Added,
    /// The target existed and now matches the overlay.
    Updated,
    /// What a real run would do, noted by a preview.
    Planned(String),
    /// The target was left as it is.
    Blocked { issue: String, hint: Option<Rich> },
}

#[derive(Debug, Clone)]
pub(crate) struct Note {
    pub overlay: String,
    pub path: PathBuf,
    pub event: Event,
}

/// Collects what a deployment did. Its presence in a context is what makes an obstacle
/// something to report instead of an error that stops the command.
#[derive(Debug, Default)]
pub(crate) struct Log {
    notes: Mutex<Vec<Note>>,
    /// Overlays whose deployment stopped with an error: nothing is known about their entries.
    failed: Mutex<BTreeSet<String>>,
}

impl Log {
    pub(crate) fn note(&self, overlay: &str, path: &Path, event: Event) {
        self.notes
            .lock()
            .expect("deployment log lock poisoned")
            .push(Note {
                overlay: overlay.to_owned(),
                path: path.to_path_buf(),
                event,
            });
    }

    pub(crate) fn blocked(
        &self,
        overlay: &str,
        path: &Path,
        issue: impl Into<String>,
        hint: Option<Rich>,
    ) {
        self.note(
            overlay,
            path,
            Event::Blocked {
                issue: issue.into(),
                hint,
            },
        );
    }

    fn fail(&self, overlay: &str, path: &Path, error: &anyhow::Error) {
        self.failed
            .lock()
            .expect("deployment log lock poisoned")
            .insert(overlay.to_owned());
        self.blocked(overlay, path, format!("{error:#}"), None);
    }

    pub(crate) fn notes(&self) -> Vec<Note> {
        self.notes
            .lock()
            .expect("deployment log lock poisoned")
            .clone()
    }

    pub(crate) fn is_blocked(&self, overlay: &str) -> bool {
        self.notes
            .lock()
            .expect("deployment log lock poisoned")
            .iter()
            .any(|note| note.overlay == overlay && matches!(note.event, Event::Blocked { .. }))
    }

    /// Whether the deployment left this entry out, so nothing after it may treat it as deployed.
    pub(crate) fn left_out(&self, entry: &DesiredEntry) -> bool {
        let overlay = entry.provenance.overlay();
        self.failed
            .lock()
            .expect("deployment log lock poisoned")
            .contains(overlay)
            || self
                .notes
                .lock()
                .expect("deployment log lock poisoned")
                .iter()
                .any(|note| {
                    note.overlay == overlay
                        && note.path == entry.target
                        && matches!(note.event, Event::Blocked { .. } | Event::Planned(_))
                })
    }
}

/// Discover the desired state off the runtime thread: it walks sources and targets.
async fn build_blocking(
    ctx: &Ctx,
    overlays: &[Overlay],
    names: &BTreeSet<String>,
) -> Result<DesiredTree> {
    let (ctx, overlays, names) = (ctx.clone(), overlays.to_vec(), names.clone());
    tokio::task::spawn_blocking(move || {
        let tree = DesiredTree::build_apply(&ctx, &overlays)?;
        // An overlay left out of this run claims nothing: its files must neither be written
        // nor stand in the way of the others.
        Ok(tree.filter_entries(|entry| names.contains(entry.provenance.overlay())))
    })
    .await?
}

/// Deploy `participants`, the overlays to handle among `overlays` and what they use, in
/// dependency-first order. `ctx` must be prepared for `overlays`.
///
/// Returns each overlay that was deployed, with its target.
pub(crate) async fn deploy(
    overlays: &[Overlay],
    participants: &[Overlay],
    ctx: &Ctx,
) -> Result<Vec<(Overlay, PathBuf)>> {
    let names: BTreeSet<String> = participants
        .iter()
        .map(|overlay| overlay.name.clone())
        .collect();
    let mut desired = build_blocking(ctx, overlays, &names).await?;
    if ctx.source_read_only {
        crate::materialize::ephemeral::validate_source(&ctx.repository.root)?;
        crate::materialize::ephemeral::validate_entries(ctx, desired.entries())?;
    }
    let has_virtual_checkouts = desired
        .entries()
        .iter()
        .any(|entry| entry.intent.is_virtual_checkout());
    let ownership = if ctx.dry_run || ctx.source_read_only || !has_virtual_checkouts {
        None
    } else {
        Some(tokio::task::spawn_blocking(vc_state::mutation_guard).await??)
    };
    if ownership.is_some() {
        // Waiting for another mutation may have changed effective persisted ownership.
        let current = build_blocking(ctx, overlays, &names).await?;
        verify_checkout_links(&desired, &current, None)?;
        desired = current;
    }
    // A flat union has no winner: reject every claim before any participant writes.
    desired.validate_ownership()?;
    if has_virtual_checkouts {
        let checkout_state = vc_state::state_file()?.inspect_blocking()?;
        for entry in desired
            .entries()
            .iter()
            .filter(|entry| entry.intent.is_virtual_checkout())
        {
            vc_state::validate_claims(&checkout_state, entry)?;
            if let Some(record) = vc_state::record_in_snapshot(&checkout_state, entry)? {
                vc_state::verify(entry, &record)?;
            }
        }
    }
    // Freeze the compatible graph-wide union before any participant publishes;
    // metadata-only and Noop participants still contribute independent fields.
    tracing::debug!(
        overlays = ?participants.iter().map(|overlay| overlay.name.as_str()).collect::<Vec<_>>(),
        entries = desired.entries().len(),
        "applying overlays in dependency order"
    );
    let mut directory_metadata = DirectoryMetadata::prepare(&desired)?;
    crate::materialize::encrypted::prepare(&desired, ctx).await?;
    let mut applied: Vec<(Overlay, PathBuf)> = Vec::new();
    let publication = async {
        for (index, overlay) in participants.iter().enumerate() {
            let overlay_ctx = ctx.with_overlay(overlay.clone());
            let target = overlay.resolve_target(&overlay_ctx)?;
            if let Err(error) =
                deploy_own(overlay, &overlay_ctx, &mut directory_metadata, &desired).await
            {
                // Without this, the file says which overlay failed only through
                // the final error text, and never which ones were left undone.
                tracing::debug!(overlay = %overlay.name, error = %format!("{error:#}"), "overlay failed to apply");
                if let Some(log) = &ctx.deployment {
                    log.fail(&overlay.name, &target, &error);
                    continue;
                }
                let not_applied = participants[index + 1..]
                    .iter()
                    .map(|overlay| overlay.name.as_str())
                    .collect::<Vec<_>>();
                tracing::debug!(
                    applied = ?applied.iter().map(|(overlay, _)| overlay.name.as_str()).collect::<Vec<_>>(),
                    not_applied = ?not_applied,
                    "apply stopped at the first failing overlay"
                );
                return Err(error);
            }
            tracing::debug!(overlay = %overlay.name, dry_run = ctx.dry_run, "overlay applied");
            applied.push((overlay.clone(), target));
        }
        if !ctx.dry_run {
            let entries: Vec<_> = desired
                .entries()
                .iter()
                .filter(|entry| {
                    !ctx.deployment
                        .as_ref()
                        .is_some_and(|log| log.left_out(entry))
                })
                .cloned()
                .collect();
            let ctx = ctx.clone();
            tokio::task::spawn_blocking(move || reconcile_partials(&entries, ctx)).await??;
        }
        anyhow::Ok(())
    }
    .await;
    // Failed publication retains earlier writes; finalize their ownership before returning.
    directory_metadata.finish(publication).await?;
    drop(ownership);
    // A preview deploys nothing, and a read-only apply promises no persistent state.
    if !ctx.dry_run && !ctx.source_read_only && !applied.is_empty() {
        let deployed = applied
            .iter()
            .map(|(overlay, _)| {
                (
                    overlay.name.clone(),
                    crate::applied::witness(&desired, &overlay.name),
                )
            })
            .collect();
        // The list only speeds up later reads, and unlisted overlays are still
        // probed: failing a successful apply over it would be the wrong trade.
        if let Err(error) = crate::applied::record(&ctx.repository, &ctx.root, deployed).await {
            ui::warn(format!(
                "{} could not update the list of applied overlays: {error:#}",
                emojis::warning().for_stderr()
            ));
        }
    }
    Ok(applied)
}

/// Write the managed blocks, noting those that changed.
fn reconcile_partials(entries: &[DesiredEntry], ctx: Ctx) -> Result<()> {
    use crate::materialize::{Materializer as _, PartialFileMaterializer, partial};

    let Some(log) = ctx.deployment.clone() else {
        return partial::reconcile_partials(entries, ctx);
    };
    // Compared around the write: a person can choose to keep a block as it is.
    let mut pending = Vec::new();
    for entry in entries
        .iter()
        .filter(|entry| matches!(entry.intent, MaterializationIntent::PartialFile { .. }))
    {
        match PartialFileMaterializer.classify(entry)? {
            Operation::Noop => {}
            Operation::Create => pending.push((entry, Event::Added)),
            _ => pending.push((entry, Event::Updated)),
        }
    }
    partial::reconcile_partials(entries, ctx)?;
    for (entry, event) in pending {
        if matches!(PartialFileMaterializer.classify(entry)?, Operation::Noop) {
            log.note(entry.provenance.overlay(), &entry.target, event);
        }
    }
    Ok(())
}

async fn deploy_own(
    overlay: &Overlay,
    ctx: &Ctx,
    metadata: &mut DirectoryMetadata,
    composed: &DesiredTree,
) -> Result<()> {
    let target = overlay.resolve_target(ctx)?;
    // Match plan output's home-relative paths instead of leaking sandbox paths.
    let display_target = short_path(&target.to_string_lossy());
    let _progress = ctx.ui_progress.phase(format!(
        "{} {} {} {} {}",
        emojis::PACKAGE,
        style::heading("Applying overlay"),
        style::overlay(&overlay.name),
        style::white_b("to"),
        style::path(&display_target),
    ));

    // Preflight before clone-time reconciliation, then rebuild after
    // provisioning so no stale migration deletes a newly cloned repository.
    let ctx_with_target =
        ctx.with_resolved_overlay(overlay.name.clone(), target.to_string_lossy().to_string());
    let desired = DesiredTree::build_apply_own(&ctx_with_target, overlay)?;
    verify_checkout_links(composed, &desired, Some(&overlay.name))?;
    let mut plan = Plan::build(&desired)?;
    // Human-readable paths under the home directory are shortened everywhere,
    // including debug output; the plan goes in its own event so it does not
    // split the fields of the first one.
    tracing::debug!(overlay = %overlay.name, target = %display_target, "planned steps follow");
    tracing::debug!("{plan}");
    // A sync preview reports each change among its outcomes instead of printing every entry.
    if ctx.verbose || (ctx.dry_run && ctx.deployment.is_none()) {
        ui::info(format!("{plan}"));
    }
    let has_repositories = overlay.git.is_some();
    if ctx.deployment.is_some() {
        // The plan that is executed notes the obstacles, so that none is noted twice.
        plan.withhold(ctx, false, !has_repositories)?;
    }
    plan.validate_boundaries()?;
    if has_repositories && plan.has_blocked_children() {
        // Parallel clone provisioning cannot run through an obstructed scaffold.
        // The plan authorizes its replacement before provisioning inspects children.
        plan.prepare_scaffolds(ctx_with_target.clone(), metadata)
            .await?;
        plan = Plan::build(&desired)?;
        if ctx.deployment.is_some() {
            plan.withhold(ctx, false, false)?;
        }
        plan.validate_boundaries()?;
    }
    let missing_repositories = missing_repositories(&plan);
    // Classify every ownership scope before cloning can mutate a destination.
    if !ctx.dry_run || !plan.has_blocked_children() {
        // A preview cannot inspect clone destinations through a scaffold it
        // deliberately leaves intact; the plan reports those pending children.
        let withheld = plan.withheld_targets();
        let failures =
            actions::git::provision_repositories(ctx.clone(), overlay, &withheld).await?;
        match &ctx.deployment {
            Some(log) => {
                for failure in failures {
                    log.blocked(
                        &overlay.name,
                        &failure.target,
                        format!("{:#}", failure.error),
                        None,
                    );
                }
            }
            None => actions::git::ensure_provisioned(failures)?,
        }
    }
    if has_repositories {
        // Cloning may already perform a legacy-checkout migration;
        // never execute the stale pre-clone destructive operation.
        if !legacy::observations(composed.entries(), Some(&overlay.name)).is_empty() {
            let current = DesiredTree::build_apply_own(&ctx_with_target, overlay)?;
            verify_checkout_links(composed, &current, Some(&overlay.name))?;
        }
        plan = Plan::build(&desired)?;
        if let Some(log) = &ctx.deployment {
            if !ctx.dry_run {
                let still_missing = self::missing_repositories(&plan);
                for path in missing_repositories.difference(&still_missing) {
                    log.note(&overlay.name, path, Event::Added);
                }
            }
            plan.withhold(ctx, !ctx.dry_run, true)?;
        }
    }
    plan.execute_deferred(ctx_with_target, metadata).await?;

    // #146: exclude this overlay's managed paths (symlinks,
    // checkouts) from any git repository they landed in, so a
    // target repo's `git status` stops listing them as untracked.
    // Skipped on `--dry-run` (nothing was actually materialized to
    // exclude). Real I/O failures propagate like any other apply
    // step; tracked-path conflicts and malformed blocks are
    // reported as warnings by `reconcile` itself, never as errors —
    // it only ever touches `over`'s own marker block, never the
    // repo's tracked state.
    //
    // Sync reconciles them itself, around the refresh of its checkouts: doing it here too
    // would ask the user twice about each file the host repository tracks.
    if !ctx.dry_run && ctx.deployment.is_none() {
        // A read-only source cannot lose a file, so it is never offered.
        let interactive = !ctx.source_read_only && actions::git::layout::can_prompt(ctx);
        let name = overlay.name.clone();
        // Git I/O and a prompt: keep them off the async executor, as `sync` does.
        tokio::task::spawn_blocking(move || -> Result<()> {
            let report = git_exclude::reconcile_applied(&desired, false).with_context(|| {
                format!("failed to reconcile git excludes for overlay '{name}'")
            })?;
            git_exclude::tracked::offer_removal(&desired, &report, interactive)?;
            Ok(())
        })
        .await??;
    }

    Ok(())
}

/// The declared repositories the plan would clone.
fn missing_repositories(plan: &Plan) -> BTreeSet<PathBuf> {
    plan.steps()
        .iter()
        .filter(|step| {
            matches!(step.entry.intent, MaterializationIntent::Checkout)
                && matches!(step.operation, Operation::Create)
        })
        .map(|step| step.entry.target.clone())
        .collect()
}

fn verify_checkout_links(
    expected: &DesiredTree,
    current: &DesiredTree,
    participant: Option<&str>,
) -> Result<()> {
    anyhow::ensure!(
        legacy::observations(expected.entries(), participant)
            == legacy::observations(current.entries(), participant),
        "destination symlinks changed since apply preflight; rerun to re-evaluate"
    );
    Ok(())
}
