//! Reconciliation of applied overlays with their source.
//!
//! What is missing from the target is deployed first, by the engine `over apply` uses
//! ([`crate::deploy`]), for the overlays [`admission`] lets in. This module then refreshes the
//! virtual checkouts and records their local changes.
//!
//! Overlay-declared Git repositories have independent, user-managed lifecycles
//! (#231), apart from drifted remote URLs, which [`remotes`] reconciles. Provisioning remains in [`crate::deploy`];
//! source-repository remote synchronization is orchestrated separately by the CLI.

pub(crate) mod admission;
mod merge;
pub(crate) mod remotes;

pub use merge::MergeMode;

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow};

use crate::commit::{self, CommitOptions, CommitOutcome};
use crate::desired::{DesiredEntry, DesiredTree, MaterializationIntent, Provenance};
use crate::materialize::virtual_checkout::git as vc_git;
use crate::materialize::virtual_checkout::state as vc_state;
use crate::plan::DirectoryMetadata;
use crate::status::{self, Status};
use crate::ui::prompt::Prompts;
use crate::ui::rich::{Rich, command, rich};
use crate::ui::{emojis, style};
use crate::utils::short_path;

/// Local reconciliation directions and options for checkout synchronization.
#[derive(Debug, Clone)]
pub struct SyncOptions {
    /// Refresh targets from their local source repository.
    pub pull: bool,
    /// Offer to commit staged-only target changes into the local source repository.
    pub push: bool,
    /// Preview local reconciliation without writes or commit prompts.
    pub dry_run: bool,
    /// Never prompt interactively (#141): a virtual checkout with local
    /// changes is reported as `Blocked` instead of asking whether to
    /// commit them.
    pub no_prompt: bool,
    /// What to do with a file edited in the target and in the source: report it, or
    /// merge it (a pull-direction operation, so it needs `pull`).
    pub merge: MergeMode,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self {
            pull: true,
            push: true,
            dry_run: false,
            no_prompt: false,
            merge: MergeMode::Off,
        }
    }
}

/// What happened to a single virtual checkout during local reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    /// Prospective action based on local state; no network or writes occurred.
    Preview { path: PathBuf, action: String },
    /// No changes were needed in the requested reconciliation directions.
    UpToDate { path: PathBuf },
    /// Refreshed the target from its source or generated desired state.
    FastForwarded { path: PathBuf },
    /// The overlay declares this target and it did not exist: it was created.
    Added { path: PathBuf },
    /// An existing target was changed to match the overlay.
    Updated { path: PathBuf },
    /// A virtual checkout's local file changes were committed into its
    /// source repository after the user confirmed an interactive prompt
    /// (#141).
    Committed { path: PathBuf, files: usize },
    /// A repository's remote URL was replaced with the one the overlay declares, after the
    /// user chose to overwrite it.
    RemoteOverwritten { path: PathBuf, remote: String },
    /// A repository's remote URL was recorded in the overlay declaration, after the user
    /// chose to backport it.
    RemoteBackported { path: PathBuf, remote: String },
    /// Source and target contain incompatible changes requiring manual resolution.
    /// `files` names each file edited on both sides; it is empty only when the
    /// conflict is not tied to particular files.
    Conflict {
        path: PathBuf,
        files: Vec<ConflictedFile>,
    },
    /// Files edited on both sides were merged into the target. `merged` files combined
    /// cleanly; `unresolved` still hold overlapping edits (conflict markers, or the
    /// target's own version) for the user to settle.
    Merged {
        path: PathBuf,
        merged: usize,
        unresolved: Vec<ConflictedFile>,
    },
    /// Refused to act — local changes need consent, or the association needs repair.
    /// `issue` states what prevents the sync; `hint` says what to do about it.
    Blocked {
        path: PathBuf,
        issue: String,
        hint: Option<Rich>,
    },
}

/// A file edited in the target and in its source since the last sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictedFile {
    /// Where the user's edit is.
    pub target: PathBuf,
    /// The overlay file the same path comes from.
    pub source: PathBuf,
}

/// Pair each conflicting path, relative to the checkout, with its target and source files.
fn conflicted_files(entry: &DesiredEntry, relatives: &[PathBuf]) -> Vec<ConflictedFile> {
    let Provenance::Overlay { source, .. } = &entry.provenance else {
        // Only overlay-owned checkouts can conflict file by file.
        return Vec::new();
    };
    relatives
        .iter()
        .map(|relative| ConflictedFile {
            target: entry.target.join(relative),
            source: source.join(relative),
        })
        .collect()
}

/// A blocked outcome; `hint` is kept apart from `issue` so that each is styled by its role.
fn blocked(path: PathBuf, issue: impl Into<String>, hint: Option<Rich>) -> SyncOutcome {
    SyncOutcome::Blocked {
        path,
        issue: issue.into(),
        hint,
    }
}

/// The hint for local changes that sync may not commit by itself.
fn commit_hint() -> Rich {
    rich![
        "run ",
        command("over commit"),
        " or re-run without ",
        command("--pull-only")
    ]
}

/// The hint for a checkout that only `over apply` can set up or repair.
fn apply_hint(before: &str, after: &str) -> Rich {
    rich![before, command("over apply"), after]
}

impl SyncOutcome {
    /// Whether this outcome needs the user's attention — used by the CLI
    /// to decide the process exit code, mirroring
    /// `status::Status::needs_attention`.
    pub fn needs_attention(&self) -> bool {
        match self {
            SyncOutcome::Merged { unresolved, .. } => !unresolved.is_empty(),
            _ => matches!(
                self,
                SyncOutcome::Conflict { .. } | SyncOutcome::Blocked { .. }
            ),
        }
    }

    fn path(&self) -> &Path {
        match self {
            SyncOutcome::UpToDate { path }
            | SyncOutcome::FastForwarded { path }
            | SyncOutcome::Added { path }
            | SyncOutcome::Updated { path }
            | SyncOutcome::Committed { path, .. }
            | SyncOutcome::RemoteOverwritten { path, .. }
            | SyncOutcome::RemoteBackported { path, .. }
            | SyncOutcome::Conflict { path, .. }
            | SyncOutcome::Merged { path, .. }
            | SyncOutcome::Blocked { path, .. } => path,
            SyncOutcome::Preview { path, .. } => path,
        }
    }
}

impl fmt::Display for SyncOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_line(f, None)
    }
}

impl SyncOutcome {
    /// Render one line about an overlay, or about the target when no overlay is
    /// given (the lines grouped under an overlay name). The overlay leads
    /// because a shared target such as `~` does not say which overlay is concerned.
    fn write_line(&self, f: &mut fmt::Formatter<'_>, overlay: Option<&str>) -> fmt::Result {
        let target = match overlay {
            Some(overlay) => style::overlay(overlay).to_string(),
            None => style::path(self.path().display()).to_string(),
        };
        // Parentheses are dimmed; the hint's own commands keep the command style.
        let hint = |hint: &Rich| format!(" {}{hint}{}", style::dim("("), style::dim(")"));
        match self {
            SyncOutcome::Preview { action, .. } => write!(f, "would {action}: {target}"),
            SyncOutcome::UpToDate { .. } => {
                write!(
                    f,
                    "{} {} {}",
                    emojis::unchanged(),
                    style::white("up to date:"),
                    target
                )
            }
            SyncOutcome::FastForwarded { .. } => write!(
                f,
                "{} {} {}",
                emojis::checkmark(),
                style::white("fast-forwarded:"),
                target
            ),
            // The overlay alone would not say which of its files arrived.
            SyncOutcome::Added { path } | SyncOutcome::Updated { path } => {
                write!(
                    f,
                    "{} {} {}",
                    emojis::checkmark(),
                    style::white(if matches!(self, SyncOutcome::Added { .. }) {
                        "added:"
                    } else {
                        "updated:"
                    }),
                    style::path(short_path(&path.to_string_lossy())),
                )?;
                match overlay {
                    Some(overlay) => write!(f, " {}", style::annotation(format!("({overlay})"))),
                    None => Ok(()),
                }
            }
            SyncOutcome::Committed { files, .. } => write!(
                f,
                "{} {} {} {}",
                emojis::SPARKLE,
                style::white("committed:"),
                target,
                style::annotation(format!(
                    "({files} file{} committed)",
                    if *files == 1 { "" } else { "s" }
                )),
            ),
            SyncOutcome::RemoteOverwritten { path, remote } => write!(
                f,
                "{} {} {} {}",
                emojis::checkmark(),
                style::white("set the declared URL:"),
                target,
                style::annotation(format!(
                    "(remote.{remote}.url of {})",
                    short_path(&path.to_string_lossy())
                )),
            ),
            SyncOutcome::RemoteBackported { path, remote } => write!(
                f,
                "{} {} {} {}",
                emojis::checkmark(),
                style::white("recorded the repository URL:"),
                target,
                style::annotation(format!(
                    "(remote.{remote}.url of {})",
                    short_path(&path.to_string_lossy())
                )),
            ),
            // Both stop the sync with a failing exit status, hence the red cross.
            SyncOutcome::Conflict { files, .. } if files.is_empty() => write!(
                f,
                "{} {} {}{}",
                emojis::crossmark(),
                style::red("conflict:"),
                target,
                hint(&rich![
                    "resolve the conflicting files manually, then rerun synchronization"
                ]),
            ),
            SyncOutcome::Conflict { files, .. } => {
                write!(
                    f,
                    "{} {} {}: {} edited in the target and in the source since the last sync",
                    emojis::crossmark(),
                    style::red("conflict:"),
                    target,
                    if files.len() == 1 {
                        "1 file".to_string()
                    } else {
                        format!("{} files", files.len())
                    },
                )?;
                for file in files {
                    write!(
                        f,
                        "\n      {} {}",
                        style::path(short_path(&file.target.to_string_lossy())),
                        style::annotation(format!(
                            "(source: {})",
                            short_path(&file.source.to_string_lossy())
                        )),
                    )?;
                }
                write!(
                    f,
                    "\n    {}",
                    rich![
                        "merge with ",
                        command("over sync --mergetool"),
                        " or ",
                        command("over sync --merge"),
                        " (conflict markers); ",
                        command("over diff"),
                        " shows both sides; ",
                        command("over restore FILE"),
                        " takes the source version"
                    ]
                )
            }
            SyncOutcome::Merged {
                merged, unresolved, ..
            } if unresolved.is_empty() => write!(
                f,
                "{} {} {} {}",
                emojis::checkmark(),
                style::white("merged:"),
                target,
                style::annotation(format!(
                    "({merged} file{} edited in the target and in the source)",
                    if *merged == 1 { "" } else { "s" }
                )),
            ),
            SyncOutcome::Merged { unresolved, .. } => {
                write!(
                    f,
                    "{} {} {}: {} still to settle",
                    emojis::crossmark(),
                    style::red("conflict:"),
                    target,
                    if unresolved.len() == 1 {
                        "1 file".to_string()
                    } else {
                        format!("{} files", unresolved.len())
                    },
                )?;
                for file in unresolved {
                    write!(
                        f,
                        "\n      {}",
                        style::path(short_path(&file.target.to_string_lossy())),
                    )?;
                }
                write!(
                    f,
                    "\n    {}",
                    rich![
                        "edit each file, then run ",
                        command("over add FILE"),
                        " to mark it resolved; ",
                        command("over restore FILE"),
                        " takes the source version instead"
                    ]
                )
            }
            SyncOutcome::Blocked {
                issue,
                hint: advice,
                ..
            } => write!(
                f,
                "{} {} {}: {issue}{}",
                emojis::crossmark(),
                style::red("blocked:"),
                target,
                advice.as_ref().map(hint).unwrap_or_default(),
            ),
        }
    }
}

/// A [`SyncOutcome`] together with the overlay that declares the checkout.
///
/// A selected overlay can pull checkouts in through `uses`, and most of them
/// share the same target (`~`), so the target alone cannot tell the user which
/// overlay needs attention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayOutcome {
    pub overlay: String,
    pub outcome: SyncOutcome,
}

impl fmt::Display for OverlayOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.outcome.write_line(f, Some(&self.overlay))
    }
}

impl From<crate::deploy::Note> for OverlayOutcome {
    fn from(note: crate::deploy::Note) -> Self {
        use crate::deploy::Event;
        let path = note.path;
        Self {
            overlay: note.overlay,
            outcome: match note.event {
                Event::Added => SyncOutcome::Added { path },
                Event::Updated => SyncOutcome::Updated { path },
                Event::Planned(action) => SyncOutcome::Preview { path, action },
                Event::Blocked { issue, hint } => blocked(path, issue, hint),
            },
        }
    }
}

/// Reconcile local working copies without managing overlay-declared Git repositories.
pub async fn sync_local(desired: &DesiredTree, opts: &SyncOptions) -> Result<Vec<SyncOutcome>> {
    let mut outcomes = sync_local_many(std::slice::from_ref(desired), opts).await?;
    Ok(outcomes
        .remove(0)
        .into_iter()
        .map(|item| item.outcome)
        .collect())
}

/// Keep each root's rendered inventory while coordinating shared physical containers.
pub(crate) async fn sync_local_many(
    desired: &[DesiredTree],
    opts: &SyncOptions,
) -> Result<Vec<Vec<OverlayOutcome>>> {
    // Reuse resolved trees so metadata coordination cannot alter each root's template context.
    let mut metadata = DirectoryMetadata::prepare_many(desired)?;
    let mut outcomes = Vec::new();
    let result = async {
        for tree in desired {
            outcomes.push(sync_local_deferred(tree, opts, &mut metadata).await?);
        }
        anyhow::Ok(())
    }
    .await;
    // Each publisher releases its mutation lock before consent; finalization reacquires it only now.
    // Taking the lock creates state storage, so blocked/unmaterialized checkouts must skip it.
    let _ownership = if !metadata.is_empty() {
        Some(tokio::task::spawn_blocking(vc_state::mutation_guard).await??)
    } else {
        None
    };
    metadata.finish(result).await?;
    Ok(outcomes)
}

async fn sync_local_deferred(
    desired: &DesiredTree,
    opts: &SyncOptions,
    metadata: &mut DirectoryMetadata,
) -> Result<Vec<OverlayOutcome>> {
    // Every kind of entry counts: the deployment that precedes this leaves exclusions to it.
    let maintain_exclusions = opts.pull && !opts.dry_run && !desired.is_empty();
    if maintain_exclusions {
        let desired = desired.clone();
        tokio::task::spawn_blocking(move || crate::git_exclude::protect_sync_desired(&desired))
            .await??;
    }
    let mut outcomes = Vec::new();
    for entry in desired.entries() {
        match &entry.intent {
            MaterializationIntent::VirtualCheckout
            | MaterializationIntent::ScopedVirtualCheckout(_) => {
                let mut entry = entry.clone();
                let mut scope = entry.intent.checkout_scope();
                scope.defer_directory_metadata = true;
                entry.intent = MaterializationIntent::ScopedVirtualCheckout(scope);
                outcomes.push(OverlayOutcome {
                    // The declaring overlay, not the selected one: `uses` dependencies share targets.
                    overlay: entry.provenance.overlay().to_string(),
                    outcome: sync_virtual_checkout_deferred(&entry, opts, metadata).await?,
                });
            }
            _ => {}
        }
    }

    if maintain_exclusions && !outcomes.iter().any(|item| item.outcome.needs_attention()) {
        let desired = desired.clone();
        // Piped input and --no-prompt must never answer a question that deletes a file.
        let interactive = !opts.no_prompt && crate::actions::git::layout::terminal_available(false);
        tokio::task::spawn_blocking(move || {
            let report = crate::git_exclude::reconcile_desired(&desired)?;
            crate::git_exclude::tracked::offer_removal(&desired, &report, interactive)
        })
        .await??;
    }
    Ok(outcomes)
}

/// Reconcile a single virtual checkout entry (#141). Entirely local — the
/// "source" is the overlay's own repository, already on disk, so there's
/// never any fetch/push against a remote here. Deterministic per [`Status`]:
///
/// - `Applied` -> [`SyncOutcome::UpToDate`].
/// - `Behind` (source-only changes, nothing local to lose) -> re-checkout
///   the drifted content and advance the recorded `base_oid` ->
///   [`SyncOutcome::FastForwarded`]. Gated on `opts.pull`.
/// - `Modified` (local-only changes) -> gated on `opts.push` (mirrors
///   "push": sending local content back to the source); if allowed and
///   not `opts.no_prompt`, asks for confirmation (and a message) before
///   committing — declining, or `no_prompt`, leaves everything untouched
///   and reports [`SyncOutcome::Blocked`].
/// - `Diverged`: reconcile source-only changes and converged files while
///   preserving independent target/index edits, then handle remaining changes
///   with the `Modified` policy; overlapping edits block.
/// - `Conflict`: never auto-resolve incompatible same-file edits.
/// - `Missing`/`Broken` -> [`SyncOutcome::Blocked`] (nothing to sync;
///   `over apply` materializes it).
async fn sync_virtual_checkout_deferred(
    entry: &DesiredEntry,
    opts: &SyncOptions,
    metadata: &mut DirectoryMetadata,
) -> Result<SyncOutcome> {
    let path = entry.target.clone();
    // Reconcile also initializes during apply; sync must not acquire deployment authority that way.
    let actual = crate::plan::actual::inspect_with(&entry.target, &entry.access.fs)?;
    let record = vc_state::record_for_entry(entry)?;
    let unready = match (&actual, &record) {
        (crate::plan::ActualState::Missing, _) => {
            Some(("not materialized yet", apply_hint("run ", "")))
        }
        (crate::plan::ActualState::Directory, None) => Some((
            "virtual checkout association is broken",
            apply_hint("run ", " to re-adopt it"),
        )),
        (crate::plan::ActualState::Directory, Some(record)) if record.initializing => Some((
            "checkout initialization was interrupted",
            apply_hint("rerun ", " before syncing"),
        )),
        (crate::plan::ActualState::Directory, Some(_)) => None,
        _ => Some((
            "virtual checkout target is not a directory",
            apply_hint("run ", " to repair it"),
        )),
    };
    if let Some((issue, hint)) = unready {
        return Ok(blocked(path, issue, Some(hint)));
    }
    // Report the selected target's apply requirement before checking an older deployment's mapping.
    vc_state::verify_live_target(entry)?;
    if let Some(record) = &record {
        vc_state::verify(entry, record)?;
    }
    if crate::materialize::virtual_checkout::generated::active(entry)? {
        return sync_generated_virtual_checkout(entry, opts, metadata).await;
    }
    let inspection = status::virtual_checkout::inspect_details(entry)?;

    let repaired = matches!(inspection.status, Status::Applied | Status::Modified)
        && opts.pull
        && repair_metadata(entry, opts, metadata).await?;

    match inspection.status {
        Status::Locked => anyhow::bail!("encrypted virtual checkouts are unsupported"),
        Status::Applied => {
            let clean = match (repaired, opts.dry_run) {
                (false, _) => SyncOutcome::UpToDate { path },
                (true, false) => SyncOutcome::Updated { path },
                (true, true) => SyncOutcome::Preview {
                    path,
                    action: "update file permissions".into(),
                },
            };
            finish_virtual_checkout_sync(entry, opts, clean).await
        }
        Status::Behind(_) | Status::Diverged { .. } => {
            if !opts.pull {
                if has_independent_virtual_changes(entry)? {
                    return finish_virtual_checkout_sync(
                        entry,
                        opts,
                        SyncOutcome::UpToDate { path },
                    )
                    .await;
                }
                return Ok(SyncOutcome::UpToDate { path });
            }
            if opts.dry_run {
                reconcile_virtual_checkout(entry, true).await?;
                if has_independent_virtual_changes(entry)? {
                    return Ok(blocked(
                        path,
                        "would refresh from source, local changes remain",
                        Some(rich!["commit them with ", command("over commit")]),
                    ));
                }
                return Ok(SyncOutcome::Preview {
                    path,
                    action: "refresh virtual checkout from source".into(),
                });
            }
            metadata.capture_checkout(entry)?;
            let result = reconcile_virtual_checkout(entry, false).await;
            capture_published_directories(metadata, entry, result)?;
            finish_virtual_checkout_sync(entry, opts, SyncOutcome::FastForwarded { path }).await
        }
        Status::Modified => {
            if !opts.push {
                return Ok(blocked(path, "uncommitted changes", Some(commit_hint())));
            }
            if opts.dry_run {
                // Never prompts, never mutates under dry-run (mirrors
                // `EnsureGitRepository`'s own `!ctx.dry_run` gate).
                return Ok(blocked(
                    path,
                    "uncommitted changes",
                    Some(rich!["would prompt to commit"]),
                ));
            }
            commit_virtual_checkout_interactively(entry, opts).await
        }
        Status::Conflict => {
            let files = conflicted_files(entry, &inspection.unmerged);
            // Merging rewrites target files from the source, so it is a pull-direction act.
            if opts.merge == MergeMode::Off || !opts.pull {
                return Ok(SyncOutcome::Conflict { files, path });
            }
            merge_conflicts(entry, opts, metadata, files).await
        }
        Status::Missing => Ok(blocked(
            path,
            "not materialized yet",
            Some(apply_hint("run ", "")),
        )),
        Status::Broken => Ok(blocked(
            path,
            "virtual checkout association is broken",
            Some(apply_hint("run ", " to re-adopt it")),
        )),
        Status::Ahead(_) => unreachable!(
            "status::virtual_checkout::inspect never reports Ahead \
             (there's no notion of the target being ahead of the source)"
        ),
    }
}

/// Enforce the declared permissions and ownership of a checkout whose content needs no refresh:
/// a refresh does it itself, after writing. Returns whether something differed.
async fn repair_metadata(
    entry: &DesiredEntry,
    opts: &SyncOptions,
    metadata: &mut DirectoryMetadata,
) -> Result<bool> {
    use crate::materialize::virtual_checkout::metadata as vc_metadata;
    if vc_metadata::drift(entry)?.is_none() {
        return Ok(false);
    }
    if !opts.dry_run {
        // Directories are finalized after every checkout, so later ones can still write there.
        metadata.capture_checkout(entry)?;
        let entry = entry.clone();
        tokio::task::spawn_blocking(move || vc_metadata::apply(&entry)).await??;
    }
    Ok(true)
}

/// Merge the files edited on both sides (`--merge`, `--mergetool`), refresh the rest
/// as an ordinary pull does, and move the checkpoint to the source revision.
async fn merge_conflicts(
    entry: &DesiredEntry,
    opts: &SyncOptions,
    metadata: &mut DirectoryMetadata,
    conflicting: Vec<ConflictedFile>,
) -> Result<SyncOutcome> {
    let path = entry.target.clone();
    let tool = matches!(opts.merge, MergeMode::Tool(_));
    if opts.dry_run {
        return Ok(SyncOutcome::Preview {
            path,
            action: if tool {
                format!(
                    "open the merge tool on {} conflicting file(s)",
                    conflicting.len()
                )
            } else {
                format!(
                    "merge {} conflicting file(s) with conflict markers",
                    conflicting.len()
                )
            },
        });
    }
    if tool {
        let interactive = crate::actions::git::layout::terminal_available(false);
        if opts.no_prompt || !interactive {
            return Ok(blocked(
                path,
                "the merge tool needs a terminal",
                Some(rich![
                    "use ",
                    command("--merge"),
                    " to write conflict markers instead"
                ]),
            ));
        }
    }
    metadata.capture_checkout(entry)?;
    // A merge tool takes over the terminal; progress output would draw over it.
    let _pause = crate::ui::progress::pause()?;
    let result = reconcile_virtual_checkout_with(entry, false, &opts.merge).await;
    let merged = capture_published_directories(metadata, entry, result)?;
    let unresolved = vc_state::record_for_entry(entry)?
        .map(|record| record.unresolved.into_iter().collect::<Vec<_>>())
        .unwrap_or_default();
    if merged == 0 && unresolved.is_empty() {
        // Nothing was edited on both sides: the conflict came from somewhere merging cannot reach.
        return Ok(SyncOutcome::Conflict {
            path,
            files: conflicting,
        });
    }
    let outcome = SyncOutcome::Merged {
        path,
        merged,
        unresolved: conflicted_files(entry, &unresolved),
    };
    if outcome.needs_attention() {
        // Pending local changes would include the unresolved files; commit only after they are settled.
        return Ok(outcome);
    }
    finish_virtual_checkout_sync(entry, opts, outcome).await
}

/// Source-only target differences disappear after a previewed pull; do not call them local edits.
fn has_independent_virtual_changes(entry: &DesiredEntry) -> Result<bool> {
    let (staged, unstaged) = ordinary_virtual_checkout_changes(entry)?;
    if !staged.is_empty() {
        return Ok(true);
    }
    let record =
        vc_state::record_for_entry(entry)?.context("missing virtual checkout association")?;
    let Provenance::Overlay {
        source,
        default_branch,
        ..
    } = &entry.provenance
    else {
        anyhow::bail!("virtual checkout has no source");
    };
    let (repo, managed_path) = vc_git::discover_source(source, default_branch.as_deref())?;
    let scope = entry.intent.checkout_scope();
    let base = vc_git::scoped_entries(
        &repo,
        &vc_git::base_tree(&repo, Some(&record.base_oid))?,
        &managed_path,
        &scope,
    )?;
    let head = vc_git::scoped_entries(
        &repo,
        &vc_git::base_tree(&repo, None)?,
        &managed_path,
        &scope,
    )?;
    Ok(unstaged
        .iter()
        .any(|change| base.get(&change.path) == head.get(&change.path)))
}

/// Both backends must handle pending ordinary edits in the same invocation as their pull.
async fn finish_virtual_checkout_sync(
    entry: &DesiredEntry,
    opts: &SyncOptions,
    clean: SyncOutcome,
) -> Result<SyncOutcome> {
    let (staged, unstaged) = ordinary_virtual_checkout_changes(entry)?;
    if staged.is_empty() && unstaged.is_empty() {
        return Ok(clean);
    }
    if !opts.push {
        return Ok(blocked(
            entry.target.clone(),
            "uncommitted changes",
            Some(commit_hint()),
        ));
    }
    commit_virtual_checkout_interactively(entry, opts).await
}

async fn sync_generated_virtual_checkout(
    entry: &DesiredEntry,
    opts: &SyncOptions,
    metadata: &mut DirectoryMetadata,
) -> Result<SyncOutcome> {
    let path = entry.target.clone();
    let mut prospective_changes = None;
    if opts.pull {
        if !opts.dry_run {
            metadata.capture_checkout(entry)?;
        }
        let reconcile_entry = entry.clone();
        let dry_run = opts.dry_run;
        let result = tokio::task::spawn_blocking(move || {
            let _guard = if dry_run {
                None
            } else {
                Some(vc_state::mutation_guard()?)
            };
            crate::materialize::virtual_checkout::generated::reconcile(&reconcile_entry, dry_run)
        })
        .await?;
        let result = if opts.dry_run {
            result
        } else {
            capture_published_directories(metadata, entry, result)
        };
        match result.and_then(|outcome| {
            outcome.ensure_clean()?;
            Ok(outcome)
        }) {
            Ok(outcome) => prospective_changes = outcome.prospective_changes,
            Err(error) => {
                // The error text is the issue itself; it carries no known remedy.
                return Ok(blocked(path, error.to_string(), None));
            }
        }
    }
    let clean = if opts.pull && opts.dry_run {
        SyncOutcome::Preview {
            path,
            action: "reconcile generated checkout with local edits preserved".into(),
        }
    } else if opts.pull {
        SyncOutcome::FastForwarded { path }
    } else {
        SyncOutcome::UpToDate { path }
    };
    if let Some((staged, unstaged)) = prospective_changes {
        // Preview the consent requirement after the pull, without snapshotting
        // or prompting against files that have deliberately not been published.
        return Ok(if staged.is_empty() && unstaged.is_empty() {
            clean
        } else {
            blocked(
                entry.target.clone(),
                "uncommitted changes",
                Some(if opts.push {
                    rich!["would prompt to commit"]
                } else {
                    commit_hint()
                }),
            )
        });
    }
    finish_virtual_checkout_sync(entry, opts, clean).await
}

fn capture_published_directories<T>(
    metadata: &mut DirectoryMetadata,
    entry: &DesiredEntry,
    publication: Result<T>,
) -> Result<T> {
    // A publisher may fail after creating parents; retain their guards on the failure path too.
    match (publication, metadata.capture_checkout(entry)) {
        (result, Ok(())) => result,
        (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(capture)) => {
            Err(error.context(format!("could not capture directory metadata: {capture:#}")))
        }
    }
}

#[cfg(test)]
async fn sync_virtual_checkout(entry: &DesiredEntry, opts: &SyncOptions) -> Result<SyncOutcome> {
    Ok(
        sync_local(&DesiredTree::from_entries(vec![entry.clone()]), opts)
            .await?
            .remove(0),
    )
}

fn ordinary_virtual_checkout_changes(
    entry: &DesiredEntry,
) -> Result<(Vec<vc_git::FileChange>, Vec<vc_git::FileChange>)> {
    let mut staged = status::virtual_checkout::staged_changes(entry)?;
    let mut unstaged = status::virtual_checkout::unstaged_changes(entry)?;
    if crate::materialize::virtual_checkout::generated::active(entry)? {
        let generated = crate::materialize::virtual_checkout::generated::generated_paths(entry)?;
        // Generated local edits stay one-way and must not block committing an ordinary sibling.
        staged.retain(|change| !generated.contains(&change.path));
        unstaged.retain(|change| !generated.contains(&change.path));
    }
    Ok((staged, unstaged))
}

/// Ask whether to commit a virtual checkout's local changes, then a commit
/// message, and commit if confirmed — never touches anything if the user
/// declines. `opts.no_prompt` skips straight to `Blocked` instead of
/// asking, per the issue's "the user must be able to decline committing"
/// and "never auto-commit without explicit user consent".
async fn commit_virtual_checkout_interactively(
    entry: &DesiredEntry,
    opts: &SyncOptions,
) -> Result<SyncOutcome> {
    commit_virtual_checkout_with_prompt(entry, opts, |files, path| {
        let crate::desired::Provenance::Overlay { overlay, .. } = &entry.provenance else {
            anyhow::bail!("virtual checkout has no overlay provenance");
        };
        prompt_virtual_checkout_commit(files, path, overlay)
    })
    .await
}

async fn commit_virtual_checkout_with_prompt(
    entry: &DesiredEntry,
    opts: &SyncOptions,
    prompt: impl FnOnce(&[vc_git::FileChange], &Path) -> Result<Option<String>>,
) -> Result<SyncOutcome> {
    let path = entry.target.clone();
    // Consent must refer to the HEAD/index inspected before either prompt can pause execution.
    let snapshot_entry = entry.clone();
    let expected =
        tokio::task::spawn_blocking(move || commit::snapshot(&[snapshot_entry])).await??;
    let (pending, unstaged) = ordinary_virtual_checkout_changes(entry)?;
    if pending.is_empty() || !unstaged.is_empty() {
        return Ok(blocked(
            path,
            "uncommitted changes, unstaged edits are preserved",
            Some(rich![
                "stage selected paths with ",
                command("over add"),
                ", then run ",
                command("over commit")
            ]),
        ));
    }
    if opts.dry_run {
        return Ok(blocked(
            path,
            "uncommitted changes",
            Some(rich!["would prompt to commit"]),
        ));
    }
    if opts.no_prompt {
        return Ok(blocked(
            path,
            "uncommitted changes",
            Some(rich![
                "run ",
                command("over commit"),
                ", as ",
                command("--no-prompt"),
                " disables the confirmation"
            ]),
        ));
    }

    let Some(message) = prompt(&pending, &path)? else {
        return Ok(blocked(
            path,
            "local changes not committed (declined)",
            None,
        ));
    };
    let message = if message.trim().is_empty() {
        None
    } else {
        Some(message)
    };

    match commit::commit_entries_checked(
        std::slice::from_ref(entry),
        &CommitOptions {
            message,
            ..Default::default()
        },
        Some(expected),
    )
    .await?
    {
        CommitOutcome::Committed { files, .. } => Ok(SyncOutcome::Committed { path, files }),
        // Raced with something else changing the checkout between
        // `inspect` above and now — report accurately rather than
        // pretending the earlier snapshot still holds.
        CommitOutcome::NothingToCommit => Ok(SyncOutcome::UpToDate { path }),
        CommitOutcome::Blocked { conflicting_files } => Ok(SyncOutcome::Conflict {
            files: conflicted_files(entry, &conflicting_files),
            path,
        }),
        CommitOutcome::ReversePatch { .. } => unreachable!("sync does not select rendered edits"),
        CommitOutcome::NotVirtualCheckout => unreachable!(
            "sync_virtual_checkout only ever calls commit::commit for a VirtualCheckout entry"
        ),
    }
}

fn prompt_virtual_checkout_commit(
    files: &[vc_git::FileChange],
    path: &Path,
    overlay: &str,
) -> Result<Option<String>> {
    let count = files.len();
    let prompts = Prompts::default();
    let confirmed = prompts
        .confirm()
        .with_prompt(format!(
            "{} staged file{} changed at {} — commit {} now?",
            count,
            if count == 1 { "" } else { "s" },
            short_path(&path.to_string_lossy()),
            if count == 1 { "it" } else { "them" },
        ))
        .default(true)
        .interact()
        .map_err(|e| anyhow!("commit confirmation prompt failed: {}", e))?;
    if !confirmed {
        return Ok(None);
    }
    let mut changes: Vec<_> = files
        .iter()
        .map(|file| commit::PendingChange {
            path: path.join(&file.path),
            kind: file.kind,
            staged: true,
        })
        .collect();
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes.dedup_by(|a, b| a.path == b.path);
    crate::ui::message_input(&crate::ui::commit_summary(overlay, &changes))
        .map(Some)
        .map_err(|e| anyhow!("commit message prompt failed: {}", e))
}

/// Update `entry`'s managed subtree in place to reflect the source
/// repository's current last commit (writing/removing only the paths that
/// actually drifted since the recorded `base_oid`) and advance that
/// `base_oid`. Recheck every source-changed path against both base and last commit:
/// independent local/index edits survive, and already-converged files only
/// need their checkpoint advanced. All git2/filesystem work is synchronous.
///
/// Reconcile only changed paths rather than rerunning first initialization:
/// local/index edits already have a recorded base and must survive independently
/// of source updates. Explicit blob writes also avoid libgit2 checkout's unreliable
/// existing-file comparison when redirected to a different target directory.
async fn reconcile_virtual_checkout(entry: &DesiredEntry, dry_run: bool) -> Result<()> {
    reconcile_virtual_checkout_with(entry, dry_run, &MergeMode::Off)
        .await
        .map(drop)
}

/// [`reconcile_virtual_checkout`], merging files edited on both sides according to `merge`
/// instead of refusing them. Returns how many files merged without overlapping edits.
/// Files that still need the user are recorded as unresolved in the checkout's association.
async fn reconcile_virtual_checkout_with(
    entry: &DesiredEntry,
    dry_run: bool,
    merge: &MergeMode,
) -> Result<usize> {
    let _ownership = if dry_run {
        None
    } else {
        Some(tokio::task::spawn_blocking(vc_state::mutation_guard).await??)
    };
    vc_state::validate_claims(&vc_state::state_file()?.inspect_blocking()?, entry)?;
    let Provenance::Overlay {
        source,
        default_branch,
        ..
    } = &entry.provenance
    else {
        unreachable!(
            "VirtualCheckout entries only ever carry Provenance::Overlay \
             (see desired::tree::{{collect_own_entries,walk_overlay_tree}})"
        );
    };
    let Some(mut record) = vc_state::record_for_entry(entry)? else {
        anyhow::bail!(
            "no virtual checkout association recorded for '{}' — run `over apply` first",
            entry.target.display(),
        );
    };
    anyhow::ensure!(
        !record.initializing,
        "checkout initialization was interrupted; rerun over apply before syncing"
    );

    let target = entry.target.clone();
    let source = source.clone();
    let default_branch = default_branch.clone();
    let base_oid = record.base_oid.clone();
    let inspect_entry = entry.clone();
    let scope = entry.intent.checkout_scope();
    let verification_record = record.clone();
    let merge = merge.clone();
    let (new_base_oid, merged, unresolved) = tokio::task::spawn_blocking(move || {
        vc_state::verify(&inspect_entry, &verification_record)?;
        let (repo, managed_path) = vc_git::discover_source(&source, default_branch.as_deref())?;
        let from_tree = vc_git::base_tree(&repo, Some(&base_oid))?;
        // The host branch tip, as status compares against it: `HEAD` lags behind until
        // the end of `over sync`. Native Git can advance it while filters run;
        // checkpoint only the revision whose contents this reconciliation publishes.
        let source_commit = crate::materialize::virtual_checkout::host::tip(&repo)?;
        let to_tree = source_commit.tree()?;
        // Entry maps are read-only; filtered subtree construction writes objects.
        let base_entries = vc_git::scoped_entries(&repo, &from_tree, &managed_path, &scope)?;
        let head_entries = vc_git::scoped_entries(&repo, &to_tree, &managed_path, &scope)?;
        let index = repo.index()?;
        anyhow::ensure!(
            !index.has_conflicts(),
            "source index has unresolved conflicts"
        );
        let paths: std::collections::BTreeSet<_> =
            base_entries.keys().chain(head_entries.keys()).collect();
        let mut updates_from = std::collections::BTreeMap::new();
        let mut updates_to = std::collections::BTreeMap::new();
        // Files edited on both sides, merged only once everything else has been applied.
        let mut both_edited = Vec::new();
        for relative in paths {
            let base = base_entries.get(relative).copied();
            let head = head_entries.get(relative).copied();
            if base == head {
                continue;
            }
            let local = crate::materialize::virtual_checkout::snapshot::canonical_target_entry(
                &repo,
                &target,
                relative,
                &managed_path.join(relative),
                &[base, head],
                &scope.access,
            )?;
            let indexed = index
                .get_path(&managed_path.join(relative), 0)
                .map(|entry| (entry.id, entry.mode as i32));
            let both = vc_git::entries_conflict(base, head, local);
            anyhow::ensure!(
                !both || merge != MergeMode::Off,
                "target '{}' changed incompatibly with its source",
                target.join(relative).display()
            );
            anyhow::ensure!(
                indexed == base || indexed == head,
                "staged path '{}' changed incompatibly with its source",
                relative.display()
            );
            if both {
                // The user's version stays in place until the merge below decides what replaces it.
                both_edited.push((relative.clone(), base, head));
                continue;
            }
            // Do not rewrite converged files: they may have private permissions
            // or be read-only. Unchanged local/index paths remain untouched too.
            if !vc_git::entries_match(local, head) {
                if dry_run {
                    crate::ui::info(format!(
                        "would {}: {}",
                        if head.is_none() {
                            "remove"
                        } else if local.is_none() {
                            "create"
                        } else {
                            "replace"
                        },
                        target.join(relative).display()
                    ));
                }
                if let Some(base) = base {
                    updates_from.insert(relative.clone(), base);
                }
                if let Some(head) = head {
                    updates_to.insert(relative.clone(), head);
                }
            }
        }
        let changes = vc_git::preflight_tree_changes(
            &repo,
            &target,
            &managed_path,
            &base_entries,
            &updates_from,
            &updates_to,
            &scope.access,
        )?;
        let mut merged = 0;
        let mut unresolved = Vec::new();
        if !dry_run {
            changes.apply(&target)?;
            crate::materialize::virtual_checkout::metadata::apply(&inspect_entry)?;
            // Every outcome below ends at the new checkpoint, so each file must be
            // decided (merged, or marked unresolved) before it moves; a file left out
            // would then look like a plain local edit and lose its conflict.
            for (relative, base, head) in both_edited {
                let logical = managed_path.join(&relative);
                let blob = |entry: Option<(git2::Oid, i32)>| -> Result<merge::Side> {
                    entry
                        .map(|(oid, mode)| {
                            Ok((
                                crate::crypt::policy::materialized_blob(&repo, &logical, oid)?
                                    .to_vec(),
                                mode,
                            ))
                        })
                        .transpose()
                };
                let local = crate::materialize::virtual_checkout::snapshot::target_content(
                    &target,
                    &relative,
                    &scope.access,
                )?
                .map(|(bytes, mode)| (bytes.to_vec(), mode));
                match merge::merge(&relative, &blob(base)?, &local, &blob(head)?, &merge)? {
                    merge::Merged::Clean { content, mode } => {
                        merge::write_merged(&target, &relative, &scope.access, &content, mode)?;
                        merged += 1;
                    }
                    merge::Merged::Conflicted { content, mode } => {
                        merge::write_merged(&target, &relative, &scope.access, &content, mode)?;
                        unresolved.push(relative);
                    }
                    merge::Merged::Kept => unresolved.push(relative),
                }
            }
        }
        anyhow::Ok((source_commit.id().to_string(), merged, unresolved))
    })
    .await??;

    if !dry_run {
        record.base_oid = new_base_oid;
        record.scope = entry.intent.checkout_scope();
        record.unresolved.extend(unresolved);
        vc_state::persist(&entry.target, record).await?;
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::git::config::GitRepoConfig;
    use crate::test_support::commit_all;
    use crate::test_support::isolate_xdg_state;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use git2::{Repository, Signature};
    use std::fs;

    fn git_config(worktree: bool) -> GitRepoConfig {
        GitRepoConfig {
            worktree,
            ..Default::default()
        }
    }

    fn checkout_entry(target: PathBuf, repo_key: &str, config: GitRepoConfig) -> DesiredEntry {
        DesiredEntry {
            access: Default::default(),
            target,
            provenance: Provenance::Git {
                overlay: "ov".to_string(),
                repo_key: repo_key.to_string(),
                config: Box::new(config),
            },
            intent: MaterializationIntent::Checkout,
            permissions: None,
        }
    }

    fn init_committed_repo(path: &std::path::Path) -> git2::Repository {
        std::fs::write(path.join("README.md"), "# Test").unwrap();
        let repo = crate::test_support::init_committed_repo(path);
        crate::materialize::virtual_checkout::host::testing::integrate_on_commit(path);
        repo
    }

    fn checkout_snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        fn collect(
            root: &Path,
            directory: &Path,
            files: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>,
        ) {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    collect(root, &path, files);
                } else {
                    files.insert(
                        path.strip_prefix(root).unwrap().to_path_buf(),
                        fs::read(path).unwrap(),
                    );
                }
            }
        }
        // Include .git so object creation, index writes and cleared merge state
        // cannot hide behind an otherwise unchanged working tree.
        let mut files = std::collections::BTreeMap::new();
        collect(root, root, &mut files);
        files
    }

    #[rstest::rstest]
    #[case(".")]
    #[case(".config/nvim")]
    #[tokio::test]
    async fn local_sync_ignores_declared_repositories_without_opening_them(#[case] key: &str) {
        let xdg = isolate_xdg_state();
        let td = TempDir::new().unwrap();
        let desired = DesiredTree::from_entries(vec![checkout_entry(
            td.path().join("not-even-a-repository"),
            key,
            git_config(false),
        )]);
        assert!(
            sync_local(&desired, &SyncOptions::default())
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(fs::read_dir(td.path()).unwrap().count(), 0);
        assert_eq!(fs::read_dir(xdg.path()).unwrap().count(), 0);
    }

    // ── #141: virtual checkout sync tests ──────────────────────────────

    fn virtual_checkout_entry(target: PathBuf, source: PathBuf) -> DesiredEntry {
        DesiredEntry {
            access: Default::default(),
            target,
            provenance: Provenance::Overlay {
                overlay: "ov".to_string(),
                source,
                default_branch: None,
            },
            intent: MaterializationIntent::VirtualCheckout,
            permissions: None,
        }
    }

    async fn materialize_virtual_checkout(source_root: &std::path::Path, target: &std::path::Path) {
        let repo = Repository::open(source_root).unwrap();
        fs::create_dir_all(target).unwrap();
        let head_tree = repo.head().unwrap().peel_to_tree().unwrap();
        vc_git::checkout_subtree(&repo, &head_tree, target).unwrap();
        let base_oid = repo
            .head()
            .unwrap()
            .peel_to_commit()
            .unwrap()
            .id()
            .to_string();
        vc_state::persist(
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

    #[cfg(unix)]
    #[tokio::test]
    async fn sync_checkpoints_the_deployed_revision_when_a_filter_advances_head() {
        let _xdg = isolate_xdg_state();
        let source = TempDir::new().unwrap();
        source.child("file").write_str("original").unwrap();
        source
            .child(".gitattributes")
            .write_str("file filter=advance\n")
            .unwrap();
        init_committed_repo(source.path());
        let repo = Repository::open(source.path()).unwrap();
        let target = TempDir::new().unwrap();
        materialize_virtual_checkout(source.path(), target.path()).await;
        let entry = virtual_checkout_entry(target.path().into(), source.path().into());
        let base = repo.head().unwrap().peel_to_commit().unwrap();
        let mut builder = repo.treebuilder(Some(&base.tree().unwrap())).unwrap();
        builder
            .insert("file", repo.blob(b"first update").unwrap(), 0o100644)
            .unwrap();
        let signature = repo.signature().unwrap();
        let first = repo
            .commit(
                Some("HEAD"),
                &signature,
                &signature,
                "first",
                &repo.find_tree(builder.write().unwrap()).unwrap(),
                &[&base],
            )
            .unwrap();
        builder
            .insert("file", repo.blob(b"second update").unwrap(), 0o100644)
            .unwrap();
        let second = repo
            .commit(
                None,
                &signature,
                &signature,
                "second",
                &repo.find_tree(builder.write().unwrap()).unwrap(),
                &[&repo.find_commit(first).unwrap()],
            )
            .unwrap();
        let mut index = repo.index().unwrap();
        index
            .read_tree(&repo.find_commit(first).unwrap().tree().unwrap())
            .unwrap();
        index.write().unwrap();
        // A noncanonical target forces filtering inside reconciliation, after
        // its source snapshot is captured, without a timing-dependent thread.
        target.child("file").write_str("ORIGINAL").unwrap();
        repo.config()
            .unwrap()
            .set_str(
                "filter.advance.clean",
                &format!("git update-ref HEAD {second}; tr '[:upper:]' '[:lower:]'"),
            )
            .unwrap();
        reconcile_virtual_checkout(&entry, false).await.unwrap();
        assert_eq!(
            fs::read_to_string(target.path().join("file")).unwrap(),
            "first update"
        );
        assert_eq!(repo.head().unwrap().target().unwrap(), second);
        assert_eq!(
            vc_state::record_for_entry(&entry)
                .unwrap()
                .unwrap()
                .base_oid,
            first.to_string()
        );
        reconcile_virtual_checkout(&entry, false).await.unwrap();
        assert_eq!(
            fs::read_to_string(target.path().join("file")).unwrap(),
            "second update"
        );
    }

    #[tokio::test]
    async fn refreshing_a_checkout_delivers_commits_that_are_only_on_the_host_branch() {
        let _xdg = isolate_xdg_state();
        let source = TempDir::new().unwrap();
        source.child("a.txt").write_str("original").unwrap();
        init_committed_repo(source.path());
        let repo = Repository::open(source.path()).unwrap();
        let target = TempDir::new().unwrap();
        materialize_virtual_checkout(source.path(), target.path()).await;
        let entry = virtual_checkout_entry(target.path().into(), source.path().into());
        // What `over commit` from another checkout leaves until `over sync` moves `HEAD`.
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        let mut builder = repo.treebuilder(Some(&head.tree().unwrap())).unwrap();
        builder
            .insert("a.txt", repo.blob(b"pending").unwrap(), 0o100644)
            .unwrap();
        let tree = repo.find_tree(builder.write().unwrap()).unwrap();
        let signature = Signature::now("Test", "test@example.com").unwrap();
        let pending = repo
            .commit(
                Some(&crate::materialize::virtual_checkout::host::reference(
                    &crate::materialize::virtual_checkout::source::Source::tracking(
                        git2::Repository::open(repo.path()).unwrap(),
                        None,
                    ),
                )),
                &signature,
                &signature,
                "pending",
                &tree,
                &[&head],
            )
            .unwrap();

        reconcile_virtual_checkout(&entry, false).await.unwrap();

        assert_eq!(
            fs::read_to_string(target.path().join("a.txt")).unwrap(),
            "pending"
        );
        assert_eq!(
            vc_state::record_for_entry(&entry)
                .unwrap()
                .unwrap()
                .base_oid,
            pending.to_string()
        );
    }

    #[rstest::rstest]
    #[case("index")]
    #[case("head")]
    #[case("unchanged")]
    #[tokio::test]
    async fn sync_commits_only_the_snapshot_inspected_before_consent(#[case] change: &str) {
        let _xdg = isolate_xdg_state();
        let source = TempDir::new().unwrap();
        source.child("a.txt").write_str("original").unwrap();
        init_committed_repo(source.path());
        let repo = Repository::open(source.path()).unwrap();
        let target = TempDir::new().unwrap();
        materialize_virtual_checkout(source.path(), target.path()).await;
        let entry = virtual_checkout_entry(target.path().into(), source.path().into());
        let mut index = repo.index().unwrap();
        let selected = index.get_path(Path::new("a.txt"), 0).unwrap();
        index.add_frombuffer(&selected, b"approved").unwrap();
        index.write().unwrap();
        target.child("a.txt").write_str("approved").unwrap();
        let mut head = repo.head().unwrap().target();
        let result =
            commit_virtual_checkout_with_prompt(&entry, &SyncOptions::default(), |files, _| {
                assert_eq!(files.len(), 1);
                if change == "index" {
                    index.add_frombuffer(&selected, b"not approved").unwrap();
                    index.write().unwrap();
                } else if change == "head" {
                    let parent = repo.head().unwrap().peel_to_commit().unwrap();
                    let signature = git2::Signature::now("Test", "test@example.com").unwrap();
                    head = Some(
                        repo.commit(
                            Some("HEAD"),
                            &signature,
                            &signature,
                            "native commit",
                            &parent.tree().unwrap(),
                            &[&parent],
                        )
                        .unwrap(),
                    );
                }
                Ok(Some("approved message".into()))
            })
            .await;
        if change == "unchanged" {
            assert!(matches!(
                result.unwrap(),
                SyncOutcome::Committed { files: 1, .. }
            ));
            assert_ne!(repo.head().unwrap().target(), head);
            return;
        }
        let error = result.unwrap_err();
        assert!(
            error.to_string().contains("source repository changed"),
            "{error:#}"
        );
        assert_eq!(repo.head().unwrap().target(), head);
        let staged = repo
            .index()
            .unwrap()
            .get_path(Path::new("a.txt"), 0)
            .unwrap();
        let expected: &[u8] = if change == "index" {
            b"not approved"
        } else {
            b"approved"
        };
        assert_eq!(repo.find_blob(staged.id).unwrap().content(), expected);
        target.child("a.txt").assert("approved");
    }

    #[tokio::test]
    async fn virtual_checkout_up_to_date_reports_up_to_date() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        materialize_virtual_checkout(source_td.path(), target_td.path()).await;

        let entry = virtual_checkout_entry(
            target_td.path().to_path_buf(),
            source_td.path().to_path_buf(),
        );
        let desired = DesiredTree::from_entries(vec![entry]);
        let outcomes = sync_local(&desired, &SyncOptions::default()).await.unwrap();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(
            outcomes[0],
            SyncOutcome::UpToDate {
                path: target_td.path().to_path_buf()
            }
        );
    }

    #[cfg(unix)]
    #[rstest::rstest]
    #[case("a", 0o755, "b", 0o644, true)]
    #[case("b", 0o644, "a", 0o755, true)]
    #[case("b", 0o755, "b", 0o644, true)]
    #[case("b", 0o755, "b", 0o755, false)]
    #[case("a", 0o755, "a", 0o644, false)]
    #[tokio::test]
    async fn status_and_sync_agree_on_content_and_executable_conflicts(
        #[case] source_content: &str,
        #[case] source_mode: u32,
        #[case] local_content: &str,
        #[case] local_mode: u32,
        #[case] conflict: bool,
    ) {
        use std::os::unix::fs::PermissionsExt;
        let _xdg = isolate_xdg_state();
        let source = TempDir::new().unwrap();
        source.child("a.txt").write_str("a").unwrap();
        fs::set_permissions(
            source.path().join("a.txt"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let repo = init_committed_repo(source.path());
        let target = TempDir::new().unwrap();
        materialize_virtual_checkout(source.path(), target.path()).await;
        source.child("a.txt").write_str(source_content).unwrap();
        fs::set_permissions(
            source.path().join("a.txt"),
            fs::Permissions::from_mode(source_mode),
        )
        .unwrap();
        commit_all(&repo, "source advancement");
        target.child("a.txt").write_str(local_content).unwrap();
        fs::set_permissions(
            target.path().join("a.txt"),
            fs::Permissions::from_mode(local_mode),
        )
        .unwrap();
        let entry = virtual_checkout_entry(target.path().into(), source.path().into());
        let inspection =
            status::virtual_checkout::inspect_tracked_cached(&entry, &mut Default::default())
                .unwrap();
        assert_eq!(matches!(inspection.status, Status::Conflict), conflict);
        let outcome = sync_virtual_checkout(&entry, &SyncOptions::default())
            .await
            .unwrap();
        assert_eq!(matches!(outcome, SyncOutcome::Conflict { .. }), conflict);
        target.child("a.txt").assert(if conflict {
            local_content
        } else {
            source_content
        });
        assert_eq!(
            fs::metadata(target.path().join("a.txt"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            if conflict { local_mode } else { source_mode }
        );
    }

    #[tokio::test]
    #[rstest::rstest]
    async fn virtual_sync_preflights_shape_transitions_before_any_target_mutation(
        #[values(false, true)] directory_to_file: bool,
        #[values(
            "clean",
            "edited",
            "untracked",
            "empty-untracked",
            "readonly",
            "hole",
            "missing-old"
        )]
        obstruction: &str,
        #[values(false, true)] dry_run: bool,
    ) {
        let xdg = isolate_xdg_state();
        let source = TempDir::new().unwrap();
        let repo = init_committed_repo(source.path());
        let old = if directory_to_file {
            "shape/nested/leaf"
        } else {
            "shape"
        };
        let new = if directory_to_file {
            "shape"
        } else {
            "shape/nested/leaf"
        };
        fs::create_dir_all(source.path().join(old).parent().unwrap()).unwrap();
        fs::write(source.path().join(old), "old").unwrap();
        fs::write(source.path().join("aaa"), "old unrelated").unwrap();
        if directory_to_file && obstruction == "hole" {
            fs::write(source.path().join("shape/foreign"), "independently owned").unwrap();
        }
        commit_all(&repo, "base shape");
        let target = TempDir::new().unwrap();
        materialize_virtual_checkout(source.path(), target.path()).await;
        if directory_to_file {
            fs::remove_dir_all(source.path().join("shape")).unwrap();
        } else {
            fs::remove_file(source.path().join(old)).unwrap();
            fs::create_dir_all(source.path().join(new).parent().unwrap()).unwrap();
        }
        fs::write(source.path().join(new), "new").unwrap();
        fs::write(source.path().join("aaa"), "new unrelated").unwrap();
        commit_all(&repo, "new shape");
        match obstruction {
            "missing-old" => fs::remove_file(target.path().join(old)).unwrap(),
            "edited" => fs::write(target.path().join(old), "local edit").unwrap(),
            "untracked" if directory_to_file => {
                fs::write(target.path().join("shape/foreign"), "private").unwrap()
            }
            "empty-untracked" if directory_to_file => {
                fs::create_dir(target.path().join("shape/foreign")).unwrap()
            }
            "readonly" => {
                let file = target.path().join(old);
                let mut permissions = fs::metadata(&file).unwrap().permissions();
                permissions.set_readonly(true);
                fs::set_permissions(file, permissions).unwrap();
            }
            _ => {}
        }
        let mut entry = virtual_checkout_entry(target.path().into(), source.path().into());
        if directory_to_file && obstruction == "hole" {
            let scope = crate::desired::CheckoutScope {
                source_excludes: vec![PathBuf::from("shape/foreign")],
                target_excludes: vec![PathBuf::from("shape/foreign")],
                ..Default::default()
            };
            entry.intent = MaterializationIntent::ScopedVirtualCheckout(scope.clone());
            let mut record = vc_state::record_for(target.path()).await.unwrap().unwrap();
            record.scope = scope;
            vc_state::persist(target.path(), record).await.unwrap();
        }
        let before = checkout_snapshot(target.path());
        let state_before = fs::read(xdg.path().join("over/virtual_checkout.toml")).unwrap();
        let result = if obstruction == "clean" {
            // Exercise public dispatch too: shape-only upstream changes must be
            // classified as pullable rather than reaching a commit prompt.
            sync_local(
                &DesiredTree::from_entries(vec![entry.clone()]),
                &SyncOptions {
                    dry_run,
                    no_prompt: true,
                    ..Default::default()
                },
            )
            .await
            .map(|outcomes| {
                assert!(matches!(
                    outcomes[0],
                    SyncOutcome::FastForwarded { .. } | SyncOutcome::Preview { .. }
                ));
            })
        } else {
            reconcile_virtual_checkout(&entry, dry_run).await
        };
        let blocked = obstruction == "edited"
            || obstruction == "readonly"
            || (directory_to_file
                && matches!(obstruction, "untracked" | "empty-untracked" | "hole"));
        assert_eq!(result.is_err(), blocked, "{result:?}");
        if blocked || dry_run {
            assert_eq!(checkout_snapshot(target.path()), before);
            assert_eq!(
                fs::read(xdg.path().join("over/virtual_checkout.toml")).unwrap(),
                state_before
            );
        } else {
            assert_eq!(fs::read(target.path().join(new)).unwrap(), b"new");
            assert_eq!(
                fs::read(target.path().join("aaa")).unwrap(),
                b"new unrelated"
            );
            assert_eq!(
                status::virtual_checkout::inspect(&entry).unwrap(),
                Status::Applied
            );
        }
        // Windows cannot clean up read-only fixture files.
        if obstruction == "readonly" {
            let file = target.path().join(old);
            fs::set_permissions(
                &file,
                fs::metadata(source.path().join(new)).unwrap().permissions(),
            )
            .unwrap();
        }
    }

    /// A checkout whose `a.txt` was edited in the target and, differently, committed in
    /// the source. The returned directories and state keep the fixture alive.
    struct Diverged {
        _xdg: tempfile::TempDir,
        source: TempDir,
        target: TempDir,
        entry: DesiredEntry,
    }

    async fn diverged_checkout(base: &[u8], local: &[u8], source_text: &[u8]) -> Diverged {
        let xdg = isolate_xdg_state();
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("a.txt"), base).unwrap();
        fs::write(source.path().join("b.txt"), "untouched").unwrap();
        let repo = init_committed_repo(source.path());
        let target = TempDir::new().unwrap();
        materialize_virtual_checkout(source.path(), target.path()).await;
        fs::write(target.path().join("a.txt"), local).unwrap();
        fs::write(source.path().join("a.txt"), source_text).unwrap();
        commit_all(&repo, "source edit");
        let entry = virtual_checkout_entry(target.path().into(), source.path().into());
        Diverged {
            _xdg: xdg,
            source,
            target,
            entry,
        }
    }

    fn merging(merge: MergeMode) -> SyncOptions {
        SyncOptions {
            no_prompt: true,
            merge,
            ..Default::default()
        }
    }

    async fn sync_one(fixture: &Diverged, opts: &SyncOptions) -> SyncOutcome {
        sync_local(
            &DesiredTree::from_entries(vec![fixture.entry.clone()]),
            opts,
        )
        .await
        .unwrap()
        .remove(0)
    }

    #[tokio::test]
    async fn a_conflict_names_the_files_edited_in_the_target_and_in_the_source() {
        let fixture = diverged_checkout(b"one\n", b"target\n", b"source\n").await;
        let outcome = sync_one(&fixture, &merging(MergeMode::Off)).await;
        assert_eq!(
            outcome,
            SyncOutcome::Conflict {
                path: fixture.target.path().to_path_buf(),
                files: vec![ConflictedFile {
                    target: fixture.target.path().join("a.txt"),
                    source: fixture.source.path().join("a.txt"),
                }],
            }
        );
        // Naming the files must not touch them.
        fixture.target.child("a.txt").assert("target\n");
    }

    #[tokio::test]
    async fn a_conflict_message_lists_each_file_and_the_ways_to_resolve_it() {
        let fixture = diverged_checkout(b"one\n", b"target\n", b"source\n").await;
        let outcome = sync_one(&fixture, &merging(MergeMode::Off)).await;
        let text = console::strip_ansi_codes(&outcome.to_string()).to_string();
        assert!(
            text.contains("1 file edited in the target and in the source"),
            "{text}"
        );
        assert!(text.contains("a.txt"), "{text}");
        assert!(text.contains("over sync --mergetool"), "{text}");
        assert!(text.contains("over sync --merge"), "{text}");
    }

    #[tokio::test]
    async fn merging_with_markers_writes_both_sides_into_the_target() {
        let fixture = diverged_checkout(b"one\n", b"target\n", b"source\n").await;
        let outcome = sync_one(&fixture, &merging(MergeMode::Markers)).await;
        assert!(
            matches!(&outcome, SyncOutcome::Merged { merged: 0, unresolved, .. } if unresolved.len() == 1),
            "{outcome:?}"
        );
        assert!(outcome.needs_attention());
        let text = fs::read_to_string(fixture.target.path().join("a.txt")).unwrap();
        assert!(
            text.contains("<<<<<<< target") && text.contains(">>>>>>> source"),
            "{text}"
        );
        // The source repository is never written by a merge.
        let source = fs::read_to_string(fixture.source.path().join("a.txt")).unwrap();
        assert_eq!(source, "source\n");
    }

    #[tokio::test]
    async fn a_file_merged_with_markers_stays_a_conflict_until_it_is_settled() {
        let fixture = diverged_checkout(b"one\n", b"target\n", b"source\n").await;
        sync_one(&fixture, &merging(MergeMode::Markers)).await;
        // The checkpoint already moved to the source revision, so only the record remembers.
        let again = sync_one(&fixture, &merging(MergeMode::Off)).await;
        assert!(
            matches!(&again, SyncOutcome::Conflict { files, .. } if files.len() == 1),
            "{again:?}"
        );
        assert_eq!(
            status::virtual_checkout::inspect(&fixture.entry).unwrap(),
            Status::Conflict
        );
        assert_eq!(
            status::virtual_checkout::commit_conflicts(&fixture.entry, &[]).unwrap(),
            vec![PathBuf::from("a.txt")]
        );
        // The unresolved file keeps its markers however often sync runs.
        let text = fs::read_to_string(fixture.target.path().join("a.txt")).unwrap();
        assert_eq!(text.matches("<<<<<<<").count(), 1, "{text}");
    }

    #[tokio::test]
    async fn settling_a_merged_file_clears_its_conflict() {
        let fixture = diverged_checkout(b"one\n", b"target\n", b"source\n").await;
        sync_one(&fixture, &merging(MergeMode::Markers)).await;
        vc_state::clear_unresolved(&fixture.entry, &[fixture.target.path().join("a.txt")]).unwrap();
        assert!(
            status::virtual_checkout::commit_conflicts(&fixture.entry, &[])
                .unwrap()
                .is_empty()
        );
        assert_ne!(
            status::virtual_checkout::inspect(&fixture.entry).unwrap(),
            Status::Conflict
        );
    }

    #[tokio::test]
    async fn edits_to_different_lines_merge_into_the_target_without_markers() {
        let fixture = diverged_checkout(
            b"one\ntwo\nthree\n",
            b"ONE\ntwo\nthree\n",
            b"one\ntwo\nTHREE\n",
        )
        .await;
        let outcome = sync_one(&fixture, &merging(MergeMode::Markers)).await;
        // Merging succeeded; what remains is the merged edit, awaiting the user's commit.
        assert!(
            matches!(&outcome, SyncOutcome::Blocked { issue, .. } if issue.starts_with("uncommitted changes")),
            "{outcome:?}"
        );
        fixture.target.child("a.txt").assert("ONE\ntwo\nTHREE\n");
        assert!(
            vc_state::record_for_entry(&fixture.entry)
                .unwrap()
                .unwrap()
                .unresolved
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_binary_file_edited_on_both_sides_keeps_the_targets_version() {
        let fixture = diverged_checkout(&[0, 1], &[0, 2], &[0, 3]).await;
        let outcome = sync_one(&fixture, &merging(MergeMode::Markers)).await;
        assert!(
            matches!(&outcome, SyncOutcome::Merged { unresolved, .. } if unresolved.len() == 1),
            "{outcome:?}"
        );
        assert_eq!(
            fs::read(fixture.target.path().join("a.txt")).unwrap(),
            [0, 2]
        );
    }

    #[tokio::test]
    async fn previewing_a_merge_changes_nothing() {
        let fixture = diverged_checkout(b"one\n", b"target\n", b"source\n").await;
        let outcome = sync_one(
            &fixture,
            &SyncOptions {
                dry_run: true,
                ..merging(MergeMode::Markers)
            },
        )
        .await;
        assert!(
            matches!(outcome, SyncOutcome::Preview { .. }),
            "{outcome:?}"
        );
        fixture.target.child("a.txt").assert("target\n");
        assert!(
            vc_state::record_for_entry(&fixture.entry)
                .unwrap()
                .unwrap()
                .unresolved
                .is_empty()
        );
    }

    #[tokio::test]
    async fn merging_is_refused_when_sync_only_pushes() {
        let fixture = diverged_checkout(b"one\n", b"target\n", b"source\n").await;
        let outcome = sync_one(
            &fixture,
            &SyncOptions {
                pull: false,
                ..merging(MergeMode::Markers)
            },
        )
        .await;
        assert!(
            matches!(outcome, SyncOutcome::Conflict { .. }),
            "{outcome:?}"
        );
        fixture.target.child("a.txt").assert("target\n");
    }

    #[tokio::test]
    async fn the_merge_tool_is_blocked_without_a_terminal() {
        let fixture = diverged_checkout(b"one\n", b"target\n", b"source\n").await;
        let outcome = sync_one(&fixture, &merging(MergeMode::Tool(None))).await;
        assert!(
            matches!(&outcome, SyncOutcome::Blocked { issue, .. } if issue.contains("terminal")),
            "{outcome:?}"
        );
        fixture.target.child("a.txt").assert("target\n");
    }

    #[tokio::test]
    async fn virtual_checkout_behind_fast_forwards_without_prompting() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        let source_repo = init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        materialize_virtual_checkout(source_td.path(), target_td.path()).await;

        fs::write(source_td.path().join("a.txt"), "advanced").unwrap();
        commit_all(&source_repo, "advance");

        let entry = virtual_checkout_entry(
            target_td.path().to_path_buf(),
            source_td.path().to_path_buf(),
        );
        let desired = DesiredTree::from_entries(vec![entry]);
        let outcomes = sync_local(&desired, &SyncOptions::default()).await.unwrap();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(
            outcomes[0],
            SyncOutcome::FastForwarded {
                path: target_td.path().to_path_buf()
            }
        );
        assert_eq!(
            fs::read_to_string(target_td.path().join("a.txt")).unwrap(),
            "advanced"
        );
    }

    #[tokio::test]
    async fn virtual_checkout_dry_run_behind_does_not_mutate() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        let source_repo = init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        materialize_virtual_checkout(source_td.path(), target_td.path()).await;

        fs::write(source_td.path().join("a.txt"), "advanced").unwrap();
        commit_all(&source_repo, "advance");

        let entry = virtual_checkout_entry(
            target_td.path().to_path_buf(),
            source_td.path().to_path_buf(),
        );
        let desired = DesiredTree::from_entries(vec![entry]);
        let opts = SyncOptions {
            dry_run: true,
            ..SyncOptions::default()
        };
        let outcomes = sync_local(&desired, &opts).await.unwrap();
        assert_eq!(
            outcomes[0],
            SyncOutcome::Preview {
                path: target_td.path().to_path_buf(),
                action: "refresh virtual checkout from source".into(),
            }
        );
        // Reports what *would* happen without actually touching the target.
        assert_eq!(
            fs::read_to_string(target_td.path().join("a.txt")).unwrap(),
            "a"
        );
    }

    #[tokio::test]
    async fn virtual_checkout_modified_with_no_prompt_is_blocked_and_untouched() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        materialize_virtual_checkout(source_td.path(), target_td.path()).await;

        fs::write(target_td.path().join("a.txt"), "local edit").unwrap();

        let entry = virtual_checkout_entry(
            target_td.path().to_path_buf(),
            source_td.path().to_path_buf(),
        );
        let desired = DesiredTree::from_entries(vec![entry]);
        let opts = SyncOptions {
            no_prompt: true,
            ..SyncOptions::default()
        };
        let outcomes = sync_local(&desired, &opts).await.unwrap();
        assert_eq!(outcomes.len(), 1);
        assert!(matches!(outcomes[0], SyncOutcome::Blocked { .. }));
        assert!(outcomes[0].needs_attention());
        // Untouched: neither the target nor the source repository changed.
        assert_eq!(
            fs::read_to_string(target_td.path().join("a.txt")).unwrap(),
            "local edit"
        );
        let source_repo = Repository::open(source_td.path()).unwrap();
        assert_eq!(
            source_repo
                .head()
                .unwrap()
                .peel_to_commit()
                .unwrap()
                .parent_count(),
            0
        );
    }

    #[tokio::test]
    async fn virtual_checkout_push_only_disabled_reports_blocked_for_local_changes() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        materialize_virtual_checkout(source_td.path(), target_td.path()).await;

        fs::write(target_td.path().join("a.txt"), "local edit").unwrap();

        let entry = virtual_checkout_entry(
            target_td.path().to_path_buf(),
            source_td.path().to_path_buf(),
        );
        let desired = DesiredTree::from_entries(vec![entry]);
        let opts = SyncOptions {
            push: false,
            ..SyncOptions::default()
        };
        let outcomes = sync_local(&desired, &opts).await.unwrap();
        assert!(matches!(outcomes[0], SyncOutcome::Blocked { .. }));
    }

    #[tokio::test]
    async fn virtual_checkout_conflicting_file_reports_conflict_without_mutating() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        let source_repo = init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        materialize_virtual_checkout(source_td.path(), target_td.path()).await;

        fs::write(target_td.path().join("a.txt"), "local edit").unwrap();
        fs::write(source_td.path().join("a.txt"), "source edit").unwrap();
        commit_all(&source_repo, "advance differently");

        let entry = virtual_checkout_entry(
            target_td.path().to_path_buf(),
            source_td.path().to_path_buf(),
        );
        let desired = DesiredTree::from_entries(vec![entry]);
        let outcomes = sync_local(&desired, &SyncOptions::default()).await.unwrap();
        assert_eq!(outcomes.len(), 1);
        assert!(matches!(outcomes[0], SyncOutcome::Conflict { .. }));
        assert!(outcomes[0].needs_attention());
        // Neither side touched: still exactly the diverging content.
        assert_eq!(
            fs::read_to_string(target_td.path().join("a.txt")).unwrap(),
            "local edit"
        );
    }

    #[tokio::test]
    async fn virtual_checkout_missing_is_blocked() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        let missing_target = target_td.path().join("does-not-exist");

        let entry = virtual_checkout_entry(missing_target, source_td.path().to_path_buf());
        let desired = DesiredTree::from_entries(vec![entry]);
        let outcomes = sync_local(&desired, &SyncOptions::default()).await.unwrap();
        assert_eq!(outcomes.len(), 1);
        assert!(matches!(outcomes[0], SyncOutcome::Blocked { .. }));
    }

    #[tokio::test]
    async fn virtual_checkout_malformed_base_oid_errors_rather_than_misreporting() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        materialize_virtual_checkout(source_td.path(), target_td.path()).await;
        // Corrupt the recorded association so `inspect` can't resolve a
        // base tree from it.
        vc_state::persist(
            target_td.path(),
            crate::materialize::virtual_checkout::state::VirtualCheckoutRecord {
                overlay: "ov".to_string(),
                managed_path: PathBuf::new(),
                base_oid: "not-a-real-oid".to_string(),
                created_at: 0,
                last_commit_at: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let entry = virtual_checkout_entry(
            target_td.path().to_path_buf(),
            source_td.path().to_path_buf(),
        );
        let desired = DesiredTree::from_entries(vec![entry]);
        let result = sync_local(&desired, &SyncOptions::default()).await;
        // `inspect` propagates the malformed-oid error rather than
        // silently misreporting status.
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn virtual_checkout_broken_with_no_recorded_association_is_blocked() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(source_td.path());
        // A real directory exists at the target, but no XDG association
        // was ever recorded for it (e.g. the state file was lost) —
        // `Status::Broken`, mapped to a `Blocked` sync outcome rather than
        // guessed at.
        let target_td = TempDir::new().unwrap();
        fs::create_dir_all(target_td.path().join("checkout")).unwrap();
        let target = target_td.path().join("checkout");

        let entry = virtual_checkout_entry(target, source_td.path().to_path_buf());
        let desired = DesiredTree::from_entries(vec![entry]);
        let outcomes = sync_local(&desired, &SyncOptions::default()).await.unwrap();
        assert_eq!(outcomes.len(), 1);
        assert!(matches!(outcomes[0], SyncOutcome::Blocked { .. }));
    }

    #[tokio::test]
    async fn virtual_checkout_pull_only_disabled_leaves_behind_status_untouched() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        let source_repo = init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        materialize_virtual_checkout(source_td.path(), target_td.path()).await;

        fs::write(source_td.path().join("a.txt"), "advanced").unwrap();
        commit_all(&source_repo, "advance");

        let entry = virtual_checkout_entry(
            target_td.path().to_path_buf(),
            source_td.path().to_path_buf(),
        );
        let desired = DesiredTree::from_entries(vec![entry]);
        let opts = SyncOptions {
            pull: false,
            ..SyncOptions::default()
        };
        let outcomes = sync_local(&desired, &opts).await.unwrap();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(
            outcomes[0],
            SyncOutcome::UpToDate {
                path: target_td.path().to_path_buf()
            }
        );
        // Never fast-forwarded: `--push-only` means the pull direction is
        // disabled entirely, not just gated on dry-run.
        assert_eq!(
            fs::read_to_string(target_td.path().join("a.txt")).unwrap(),
            "a"
        );
    }

    #[tokio::test]
    async fn virtual_checkout_dry_run_modified_reports_blocked_without_prompting() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        materialize_virtual_checkout(source_td.path(), target_td.path()).await;

        fs::write(target_td.path().join("a.txt"), "local edit").unwrap();

        let entry = virtual_checkout_entry(
            target_td.path().to_path_buf(),
            source_td.path().to_path_buf(),
        );
        let desired = DesiredTree::from_entries(vec![entry]);
        let opts = SyncOptions {
            dry_run: true,
            ..SyncOptions::default()
        };
        let outcomes = sync_local(&desired, &opts).await.unwrap();
        assert_eq!(outcomes.len(), 1);
        assert!(matches!(outcomes[0], SyncOutcome::Blocked { .. }));
        // Never mutated, and no interactive prompt was ever reached.
        assert_eq!(
            fs::read_to_string(target_td.path().join("a.txt")).unwrap(),
            "local edit"
        );
    }

    #[tokio::test]
    async fn virtual_checkout_sync_preserves_local_edits_while_advancing_unrelated_source_paths() {
        let _xdg = isolate_xdg_state();
        // Reconcile source-only paths without staging or rewriting local edits.
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        source_td.child("b.txt").write_str("b").unwrap();
        let source_repo = init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        materialize_virtual_checkout(source_td.path(), target_td.path()).await;

        fs::write(target_td.path().join("a.txt"), "local edit").unwrap();
        fs::write(source_td.path().join("b.txt"), "source edit").unwrap();
        commit_all(&source_repo, "advance b only");

        let entry = virtual_checkout_entry(
            target_td.path().to_path_buf(),
            source_td.path().to_path_buf(),
        );
        let desired = DesiredTree::from_entries(vec![entry]);
        let outcomes = sync_local(&desired, &SyncOptions::default()).await.unwrap();
        assert_eq!(outcomes.len(), 1);
        assert!(matches!(outcomes[0], SyncOutcome::Blocked { .. }));
        assert_eq!(
            fs::read_to_string(target_td.path().join("a.txt")).unwrap(),
            "local edit"
        );
        assert_eq!(
            fs::read_to_string(target_td.path().join("b.txt")).unwrap(),
            "source edit"
        );
    }

    #[rstest::rstest]
    #[tokio::test]
    async fn incoming_changes_do_not_hide_pending_local_changes(
        #[values("staged", "unstaged", "mixed")] local: &str,
        #[values("both", "pull", "push", "preview")] direction: &str,
    ) {
        let xdg = isolate_xdg_state();
        let source = TempDir::new().unwrap();
        source.child("a.txt").write_str("a").unwrap();
        source.child("b.txt").write_str("b").unwrap();
        let repo = init_committed_repo(source.path());
        let target = TempDir::new().unwrap();
        materialize_virtual_checkout(source.path(), target.path()).await;
        source.child("b.txt").write_str("incoming").unwrap();
        commit_all(&repo, "advance b");
        target.child("a.txt").write_str("local").unwrap();
        if local != "unstaged" {
            let mut index = repo.index().unwrap();
            let original = index.get_path(Path::new("a.txt"), 0).unwrap();
            index.add_frombuffer(&original, b"local").unwrap();
            index.write().unwrap();
        }
        if local == "mixed" {
            target.child("a.txt").write_str("unstaged").unwrap();
        }
        let entry = virtual_checkout_entry(target.path().into(), source.path().into());
        let state_before = fs::read(xdg.path().join("over/virtual_checkout.toml")).unwrap();
        let head_before = repo.head().unwrap().target();
        let index_before = fs::read(repo.path().join("index")).unwrap();
        let outcome = sync_virtual_checkout(
            &entry,
            &SyncOptions {
                no_prompt: true,
                pull: direction != "push",
                push: direction != "pull",
                dry_run: direction == "preview",
                merge: MergeMode::Off,
            },
        )
        .await
        .unwrap();
        assert!(
            matches!(outcome, SyncOutcome::Blocked { .. }),
            "{outcome:?}"
        );
        target.child("a.txt").assert(if local == "mixed" {
            "unstaged"
        } else {
            "local"
        });
        target
            .child("b.txt")
            .assert(if matches!(direction, "push" | "preview") {
                "b"
            } else {
                "incoming"
            });
        assert_eq!(repo.head().unwrap().target(), head_before);
        assert_eq!(fs::read(repo.path().join("index")).unwrap(), index_before);
        if matches!(direction, "push" | "preview") {
            assert_eq!(
                fs::read(xdg.path().join("over/virtual_checkout.toml")).unwrap(),
                state_before
            );
        } else {
            assert_eq!(
                vc_state::record_for_entry(&entry)
                    .unwrap()
                    .unwrap()
                    .base_oid,
                head_before.unwrap().to_string()
            );
        }
    }

    #[tokio::test]
    async fn fast_forward_virtual_checkout_errors_without_a_recorded_association() {
        let _xdg = isolate_xdg_state();
        let source_td = TempDir::new().unwrap();
        source_td.child("a.txt").write_str("a").unwrap();
        let source_repo = init_committed_repo(source_td.path());
        let target_td = TempDir::new().unwrap();
        // Materialized on disk, but never recorded in the XDG state file —
        // a corrupted/lost-state scenario `fast_forward_virtual_checkout`
        // must refuse outright rather than guessing a base.
        fs::create_dir_all(target_td.path()).unwrap();
        let head_tree = source_repo.head().unwrap().peel_to_tree().unwrap();
        vc_git::checkout_subtree(&source_repo, &head_tree, target_td.path()).unwrap();
        fs::write(source_td.path().join("a.txt"), "advanced").unwrap();
        commit_all(&source_repo, "advance");

        let entry = virtual_checkout_entry(
            target_td.path().to_path_buf(),
            source_td.path().to_path_buf(),
        );
        let result = reconcile_virtual_checkout(&entry, false).await;
        assert!(result.is_err());
    }
}
