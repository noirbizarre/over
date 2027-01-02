use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use clap::Args;

use crate::actions::git::source_sync::SourceRepository;
use crate::cli::CLI;
use crate::cli::prepare::{BaseRecovery, follow_renamed_overlays, recover_missing_bases};
use crate::desired::DesiredTree;
use crate::exec::{Context, Ctx};
use crate::hooks::Event;
use crate::overlays::overlay::HookScope;
use crate::overlays::{Overlay, Repository, SyncConfig};
use crate::sync::admission::{self, Admissions, Admitted, NewOverlays};
use crate::sync::{self, MergeMode, OverlayOutcome, SyncOptions, SyncOutcome};
use crate::ui;
use crate::ui::{emojis, style};

#[derive(Args, Debug)]
pub struct Params {
    #[arg(
        value_name = "OVERLAY",
        help = "Names of the overlays to sync (infer active context; host_overlay requires sync.default_to_host)"
    )]
    names: Vec<String>,

    #[command(flatten)]
    target: crate::cli::common::TargetRoot,

    #[arg(long, help = "Skip dependency operations, retaining dependency data")]
    no_uses: bool,

    #[arg(
        long,
        short,
        conflicts_with = "names",
        help = "Sync every overlay, retaining configured host_overlay data"
    )]
    all: bool,

    #[arg(
        long,
        conflicts_with = "no_pull",
        help = "Fetch and rebase the Over source repository before local sync"
    )]
    pull: bool,

    #[arg(
        long,
        conflicts_with = "pull",
        help = "Disable source-repository pull for this invocation"
    )]
    no_pull: bool,

    #[arg(
        long,
        conflicts_with = "no_push",
        help = "Push existing source-repository commits after successful local sync"
    )]
    push: bool,

    #[arg(
        long,
        conflicts_with = "push",
        help = "Disable source-repository push for this invocation"
    )]
    no_push: bool,

    #[arg(
        long,
        conflicts_with = "push_only",
        help = "Only bring targets up to date with the local source"
    )]
    pull_only: bool,

    #[arg(
        long,
        conflicts_with = "pull_only",
        help = "Only record checkout changes and fast-forward the source to them"
    )]
    push_only: bool,

    #[arg(
        long,
        conflicts_with_all = ["mergetool", "push_only"],
        help = "Merge files edited in the target and in the source, writing conflict markers where both sides differ"
    )]
    merge: bool,

    #[arg(
        long,
        value_name = "TOOL",
        num_args = 0..=1,
        // Without this, `--mergetool apps/mise` reads the overlay name as the tool name.
        require_equals = true,
        conflicts_with_all = ["merge", "push_only", "no_prompt"],
        help = "Merge files edited in the target and in the source with Git's merge tool (default: merge.tool)"
    )]
    mergetool: Option<Option<String>>,

    #[arg(long, short = 'n', help = "Report what would happen without syncing")]
    dry_run: bool,

    #[arg(
        long,
        short,
        conflicts_with = "push_only",
        help = "Run root and overlay install lifecycle hooks"
    )]
    install: bool,

    #[arg(
        long,
        help = "Never prompt; report what needs an answer (new overlays, conflicts, local changes) as blocked instead"
    )]
    no_prompt: bool,

    #[arg(
        long,
        help = "Use sudo to read protected targets, to infer the overlay and for --dry-run"
    )]
    sudo: bool,
}

impl Params {
    /// A sync of `names` that contacts no remote, as `over switch` runs it.
    pub(super) fn local(
        names: Vec<String>,
        target: crate::cli::common::TargetRoot,
        no_uses: bool,
        no_prompt: bool,
        sudo: bool,
    ) -> Self {
        Self {
            names,
            target,
            no_uses,
            all: false,
            pull: false,
            no_pull: true,
            push: false,
            no_push: true,
            pull_only: false,
            push_only: false,
            merge: false,
            mergetool: None,
            dry_run: false,
            install: false,
            no_prompt,
            sudo,
        }
    }

    fn source_options(&self, config: SyncConfig) -> SyncConfig {
        SyncConfig {
            pull: self.pull || (config.pull && !self.no_pull),
            push: self.push || (config.push && !self.no_push),
            ..config
        }
    }

    fn options(&self) -> SyncOptions {
        SyncOptions {
            pull: !self.push_only,
            push: !self.pull_only,
            dry_run: self.dry_run,
            no_prompt: self.no_prompt,
            merge: match &self.mergetool {
                Some(tool) => MergeMode::Tool(tool.clone()),
                None if self.merge => MergeMode::Markers,
                None => MergeMode::Off,
            },
        }
    }
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    tracing::debug!(?cli, ?args, "CLI args");

    let home = cli.resolve_home()?;
    // Check Git state before parsing a descriptor that may contain rebase conflicts.
    let source = SourceRepository::discover(home.clone()).await?;
    let repo = Repository::new(home);
    let remote = args.source_options(repo.sync_config()?);
    let root = args.target.resolve()?;
    // Reject absent/ambiguous intent before an optional pull mutates the source repository.
    let opts = args.options();
    let (selection, picked) =
        sync_selection(&repo, &root, &args.names, args.all, args.sudo, &opts).await?;
    let upstream = if remote.pull || remote.push {
        Some(
            source
                .as_ref()
                .ok_or_else(|| {
                    anyhow!("source synchronization requires a Git worktree containing OVER_HOME")
                })?
                .upstream()
                .await?,
        )
    } else {
        None
    };
    let interactive = crate::actions::git::layout::terminal_available(args.no_prompt);
    // Known before the pull, so that a command that cannot do anything changes nothing.
    let applied = {
        let (repo, root, selection) = (repo.clone(), root.clone(), selection.clone());
        let explicit = args.target.root.clone();
        tokio::task::spawn_blocking(move || {
            applied_selection(&repo, &root, explicit.as_deref(), &selection)
        })
        .await??
    };
    if applied.is_empty() && !selection.is_empty() && !args.all {
        for overlay in &selection {
            report_sync_overlay(
                cli,
                overlay,
                &root,
                &[admission::not_applied(&root, overlay)],
            )?;
        }
        return Err(super::StatusReportDisplayed.into());
    }
    // Before the pull, so a failing hook stops the command while the source is untouched.
    // These hooks come from the descriptors as they are now; a pull may change them.
    {
        // The overlays an applied one uses may be new; their hooks wait until they are applied.
        let known = std::cell::RefCell::new(admissions(&repo).await?);
        run_sync_hooks(
            &repo,
            &root,
            &applied,
            args,
            &opts,
            Event::PreSync,
            &|root, overlay| {
                // An unreadable overlay is reported with its cause when the run is prepared.
                known
                    .borrow_mut()
                    .is_applied(root, overlay)
                    .unwrap_or(false)
            },
        )
        .await?;
    }
    if remote.pull {
        let _progress = ui::progress::current().phase("Pulling source repository");
        let source = source
            .as_ref()
            .expect("upstream validation requires a source");
        if args.dry_run {
            ui::info(
                "Would fetch and rebase the Over source repository (remote state may have changed since the last fetch).",
            );
        } else {
            source
                .pull(upstream.as_ref().expect("validated upstream"))
                .await?;
            // Re-read even for explicit/--all selections, which otherwise might miss an invalid root.
            repo.sync_config()?;
        }
    }
    let overlays = if remote.pull && !args.dry_run {
        // A pull can change descriptors; never execute the preflight snapshot afterward.
        // A deliberate picker choice survives reload; inferred intent must still be checked for changes.
        let names: Vec<String> = if picked {
            selection
                .iter()
                .map(|overlay| overlay.name.clone())
                .collect()
        } else {
            args.names.clone()
        };
        let refresh_opts = SyncOptions {
            no_prompt: true,
            ..opts.clone()
        };
        let (refreshed, _) =
            sync_selection(&repo, &root, &names, args.all, args.sudo, &refresh_opts).await?;
        if args.names.is_empty() && !args.all {
            anyhow::ensure!(
                selection.first().map(|overlay| &overlay.name)
                    == refreshed.first().map(|overlay| &overlay.name),
                "inferred overlay selection changed after pulling; specify NAME explicitly and rerun"
            );
        }
        refreshed
    } else {
        selection
    };

    if overlays.is_empty() {
        ui::info("No overlays found.");
    }

    // Targets are built from the host branch, so it has to include the tracked branch
    // first. An overlay whose branch cannot be prepared does not hold back the others.
    let (overlays, roots, blocked) = {
        let (repo, root) = (repo.clone(), root.clone());
        let (no_uses, rebase) = (args.no_uses, opts.pull && !args.dry_run);
        let remote = (remote.pull, remote.push);
        tokio::task::spawn_blocking(move || {
            prepare_branches(&repo, &root, overlays, no_uses, rebase, remote)
        })
        .await??
    };

    // A renamed overlay is followed before its tree is built: building reads the
    // checkout records, which still name the old overlay until they are rewritten.
    let renamed = follow_renamed_overlays(repo.clone(), args.dry_run).await?;
    recover_missing_bases(
        BaseRecovery {
            revision: None,
            no_prompt: args.no_prompt,
            dry_run: args.dry_run,
        },
        repo.clone(),
        &overlays,
    )
    .await?;
    let new = match (opts.pull, args.dry_run, args.no_prompt) {
        // Nothing is added to targets in the push direction.
        (false, _, _) => NewOverlays::Ignore,
        (true, true, false) => NewOverlays::Preview,
        _ if interactive => NewOverlays::Ask,
        _ => NewOverlays::Report,
    };
    // Building trees walks sources and targets, which would stall the runtime thread.
    let (mut runs, skipped) = {
        let request = RunRequest {
            repo: repo.clone(),
            root: root.clone(),
            explicit: args.target.root.clone(),
            no_uses: args.no_uses,
            sudo: args.sudo,
            install: args.install,
            verbose: cli.verbose,
            debug: cli.debug,
            interactive,
            all: args.all,
            new,
            renamed,
            opts: opts.clone(),
        };
        tokio::task::spawn_blocking(move || request.prepare(overlays)).await??
    };
    if skipped > 0 {
        ui::info(format!(
            "{skipped} overlay(s) are not applied and were left out. Apply one with `over apply NAME`."
        ));
    }
    let overlays: Vec<Overlay> = runs
        .iter()
        .filter(|run| run.applied)
        .map(|run| run.overlay.clone())
        .collect();
    let admitted: BTreeSet<String> = runs
        .iter()
        .flat_map(|run| run.admitted.names.iter().cloned())
        .collect();
    // Remote URLs are settled first: the questions come before any file is refreshed, and a
    // repository shared by several overlays is asked about once.
    {
        let (repo, opts) = (repo.clone(), opts.clone());
        // It can prompt and writes files, so the trees are moved there and handed back.
        runs = tokio::task::spawn_blocking(move || -> Result<_> {
            let mut seen = BTreeSet::new();
            for run in &mut runs {
                let outcomes =
                    sync::remotes::sync_remote_urls(&repo, &run.desired, &opts, &mut seen)?;
                run.remote_outcomes = outcomes;
            }
            Ok(runs)
        })
        .await??;
    }
    if args.install {
        run_sync_hooks(
            &repo,
            &root,
            &overlays,
            args,
            &opts,
            Event::Install,
            // Overlay installation consumes deployed files, so it comes later.
            &|_, _| false,
        )
        .await?;
    }
    if opts.pull {
        let mut deployed = BTreeSet::new();
        for run in &mut runs {
            run.deploy(&mut deployed).await?;
        }
        let opts = opts.clone();
        runs = tokio::task::spawn_blocking(move || -> Result<_> {
            for run in &mut runs {
                run.rebuild(&opts)?;
            }
            Ok(runs)
        })
        .await??;
    }
    // Preflight every root before publication while retaining its resolved template context.
    let desired: Vec<_> = runs.iter().map(|run| run.desired.clone()).collect();
    let refreshed = sync::sync_local_many(&desired, &opts).await?;
    let mut needs_attention = blocked;
    for (run, refreshed) in runs.iter().zip(refreshed) {
        let mut outcomes = run.admitted.outcomes.clone();
        outcomes.extend(run.log.notes().into_iter().map(OverlayOutcome::from));
        outcomes.extend(refreshed);
        outcomes.extend(run.remote_outcomes.iter().cloned());
        needs_attention |= report_sync_overlay(cli, &run.overlay, &run.target, &outcomes)?;
    }
    // Before reporting trouble: commits already made are not held back by another file.
    if opts.push {
        if args.dry_run {
            ui::info("Would fast-forward the source repository to the host branch.");
        } else {
            tokio::task::spawn_blocking(move || {
                crate::materialize::virtual_checkout::host::integrate_all(
                    roots
                        .iter()
                        .map(|(path, branch)| (path.as_path(), branch.as_deref())),
                )
            })
            .await??;
        }
    }
    let takes_part = |_: &Path, overlay: &Overlay| admitted.contains(&overlay.name);
    if args.install && !needs_attention {
        run_overlay_hooks(&runs, Event::Install, &takes_part).await?;
    }
    // Even when another overlay needs attention: this overlay is not new at the next sync,
    // so its hooks would never run.
    run_post_apply_hooks(&runs).await?;
    if needs_attention {
        // The report above already says what needs attention; repeating it as an error would duplicate it.
        return Err(super::StatusReportDisplayed.into());
    }
    if args.install {
        run_sync_hooks(
            &repo,
            &root,
            &overlays,
            args,
            &opts,
            Event::PostInstall,
            &|_, _| false,
        )
        .await?;
    }
    // After reconciliation and before the push, so a failing hook keeps the source unpublished.
    run_sync_hooks(
        &repo,
        &root,
        &overlays,
        args,
        &opts,
        Event::PostSync,
        &takes_part,
    )
    .await?;
    if remote.push {
        let _progress = ui::progress::current().phase("Pushing source repository");
        if args.dry_run {
            ui::info(
                "Would push existing Over source commits after successful local reconciliation.",
            );
        } else {
            source
                .as_ref()
                .expect("validated source")
                .push(upstream.as_ref().expect("validated upstream"))
                .await?;
        }
    }
    Ok(())
}

/// Read what tells applied overlays apart, taking a rename not followed yet into account.
async fn admissions(repo: &Repository) -> Result<Admissions> {
    let repo = repo.clone();
    tokio::task::spawn_blocking(move || {
        let renamed = crate::materialize::virtual_checkout::renamed::follow_renames(&repo, true)?;
        Admissions::new(repo, renamed.into_iter().map(|item| item.to))
    })
    .await?
}

/// The selected overlays that are applied.
fn applied_selection(
    repo: &Repository,
    root: &Path,
    explicit: Option<&Path>,
    selection: &[Overlay],
) -> Result<Vec<Overlay>> {
    let renamed = crate::materialize::virtual_checkout::renamed::follow_renames(repo, true)?;
    let mut admissions = Admissions::new(repo.clone(), renamed.into_iter().map(|item| item.to))?;
    let mut applied = Vec::new();
    for overlay in selection {
        let root = super::common::overlay_root(explicit, overlay, root)?;
        if admissions.is_applied(&root, overlay)? {
            applied.push(overlay.clone());
        }
    }
    Ok(applied)
}

/// One selected overlay on its way through a sync.
struct Run {
    overlay: Overlay,
    /// An overlay that was never applied is reported and otherwise left alone.
    applied: bool,
    root: PathBuf,
    target: PathBuf,
    ctx: Ctx,
    log: Arc<crate::deploy::Log>,
    admitted: Admitted,
    desired: DesiredTree,
    remote_outcomes: Vec<OverlayOutcome>,
    no_uses: bool,
    sudo: bool,
    /// Renamed overlays a preview did not follow: their records still name the old overlay.
    unfollowed: BTreeSet<String>,
    /// New overlays this run applied completely.
    completed: BTreeSet<String>,
}

/// What every [`Run`] of one command shares.
struct RunRequest {
    repo: Repository,
    root: PathBuf,
    explicit: Option<PathBuf>,
    no_uses: bool,
    sudo: bool,
    install: bool,
    verbose: bool,
    debug: bool,
    interactive: bool,
    all: bool,
    new: NewOverlays,
    renamed: Vec<String>,
    opts: SyncOptions,
}

impl RunRequest {
    /// Decide what takes part and describe what each target should contain. Also returns how
    /// many overlays of `--all` were left out because they are not applied.
    fn prepare(self, overlays: Vec<Overlay>) -> Result<(Vec<Run>, usize)> {
        let mut admissions = Admissions::new(self.repo.clone(), self.renamed.iter().cloned())?;
        let mut runs = Vec::new();
        let mut skipped = 0;
        for overlay in overlays {
            let root = super::common::overlay_root(self.explicit.as_deref(), &overlay, &self.root)?;
            let applied = admissions.is_applied(&root, &overlay)?;
            if !applied && self.all {
                skipped += 1;
                continue;
            }
            let log = Arc::new(crate::deploy::Log::default());
            let ctx = Context::builder()
                .dry_run(self.opts.dry_run)
                // Only a preview needs the opt-in; a real sync elevates its targets already.
                .privileged_inspection(self.sudo && self.opts.dry_run)
                // Piped input must never answer a question about a conflict.
                .no_prompt(!self.interactive)
                .no_uses(self.no_uses)
                .install(self.install)
                .verbose(self.verbose)
                .debug(self.debug)
                .root(root.clone())
                .repository(self.repo.clone())
                .deployment(log.clone())
                .build()
                .prepare_rendering_many(std::slice::from_ref(&overlay))?;
            let mut run = Run {
                target: overlay.resolve_target(&ctx.with_overlay(overlay.clone()))?,
                overlay,
                applied,
                root,
                ctx,
                log,
                admitted: Admitted::default(),
                desired: DesiredTree::default(),
                remote_outcomes: Vec::new(),
                no_uses: self.no_uses,
                sudo: self.sudo,
                unfollowed: if self.opts.dry_run {
                    self.renamed.iter().cloned().collect()
                } else {
                    BTreeSet::new()
                },
                completed: BTreeSet::new(),
            };
            if applied {
                run.admitted =
                    admissions.admit(&run.ctx, &run.overlay, self.new, &mut admission::ask)?;
                run.desired = run.build(&self.opts)?;
            } else {
                run.admitted
                    .outcomes
                    .push(admission::not_applied(&run.root, &run.overlay));
            }
            runs.push(run);
        }
        Ok((runs, skipped))
    }
}

impl Run {
    fn build(&self, opts: &SyncOptions) -> Result<DesiredTree> {
        let tree = sync_desired(
            &self.ctx.repository,
            &self.root,
            &self.overlay,
            self.no_uses,
            self.sudo,
            opts,
        )?;
        Ok(tree.filter_entries(|entry| {
            self.admitted.names.contains(entry.provenance.overlay()) && !self.log.left_out(entry)
        }))
    }

    /// Deploy what is missing, except for overlays an earlier selection already handled.
    async fn deploy(&mut self, deployed: &mut BTreeSet<(PathBuf, String)>) -> Result<()> {
        let participants: Vec<Overlay> = self
            .ctx
            .application_overlays
            .iter()
            .filter(|overlay| {
                self.admitted.names.contains(&overlay.name)
                    && !self.unfollowed.contains(&overlay.name)
                    && deployed.insert((self.root.clone(), overlay.name.clone()))
            })
            .cloned()
            .collect();
        if participants.is_empty() {
            return Ok(());
        }
        let applied = crate::deploy::deploy(
            std::slice::from_ref(&self.overlay),
            &participants,
            &self.ctx,
        )
        .await?;
        self.completed = applied
            .into_iter()
            .map(|(overlay, _)| overlay.name)
            .filter(|name| self.admitted.new.contains(name) && !self.log.is_blocked(name))
            .collect();
        Ok(())
    }

    /// Describe the targets again when the deployment changed or left out some of them.
    fn rebuild(&mut self, opts: &SyncOptions) -> Result<()> {
        if !self.log.notes().is_empty() {
            self.desired = self.build(opts)?;
        }
        Ok(())
    }
}

/// An overlay directory and its `branch`, which together open its source.
type SourceRoot = (PathBuf, Option<String>);

/// Rebase the host branches the selected overlays read, and drop the overlays whose branch
/// cannot be used. Returns the overlays left, their source roots, and whether any was dropped.
fn prepare_branches(
    repo: &Repository,
    root: &Path,
    overlays: Vec<Overlay>,
    no_uses: bool,
    rebase: bool,
    (pull, push): (bool, bool),
) -> Result<(Vec<Overlay>, Vec<SourceRoot>, bool)> {
    use crate::materialize::virtual_checkout::{git, host};

    let ctx = Context::builder()
        .read_only(true)
        .no_uses(no_uses)
        .root(root.to_path_buf())
        .repository(repo.clone())
        .build();
    let mut ready = Vec::new();
    let mut roots = Vec::new();
    let mut blocked = false;
    for overlay in overlays {
        // A `uses` graph that cannot be read is reported when the trees are built.
        let participants = ctx
            .prepare_rendering_many(std::slice::from_ref(&overlay))
            .map(|prepared| prepared.application_overlays.to_vec())
            .unwrap_or_else(|_| vec![overlay.clone()]);
        let own: Vec<SourceRoot> = participants
            .iter()
            .map(|participant| (participant.root.clone(), participant.branch.clone()))
            .collect();
        let prepared = (|| -> Result<()> {
            for (path, default_branch) in &own {
                // An overlay outside Git has no branch; reconciliation reports it itself.
                let Ok((source, _)) = git::discover_source(path, default_branch.as_deref()) else {
                    continue;
                };
                if source.follows_head() {
                    continue;
                }
                source.ensure_same_encryption_rules(&source.upstream()?.tree()?)?;
                let branch = source.tracked().unwrap_or("HEAD");
                if pull || push {
                    ui::warn(format!(
                        "Overlay {} tracks '{branch}': --pull and --push cover only the checked-out branch",
                        style::overlay(&overlay.name).for_stderr()
                    ));
                }
                if source.suffix().is_some()
                    && let Some(owner) = source.pending_host_owner()?
                    && owner != branch
                {
                    ui::warn(format!(
                        "'{}' holds commits for '{owner}', which overlay {} does not track; run `over switch {owner}` to bring them in",
                        host::primary_reference().trim_start_matches("refs/heads/"),
                        overlay.name
                    ));
                }
            }
            if rebase {
                host::rebase_all(
                    own.iter()
                        .map(|(path, branch)| (path.as_path(), branch.as_deref())),
                )?;
            }
            Ok(())
        })();
        match prepared {
            Ok(()) => {
                ready.push(overlay);
                roots.extend(own);
            }
            Err(error) => {
                ui::warn(format!(
                    "Overlay {}: {error:#}",
                    style::overlay(&overlay.name).for_stderr()
                ));
                blocked = true;
            }
        }
    }
    Ok((ready, roots, blocked))
}

/// Dispatch one lifecycle event of the collection root, then of the overlays `includes` accepts
/// for the target root they are deployed under.
async fn run_sync_hooks(
    repo: &Repository,
    root: &Path,
    overlays: &[Overlay],
    args: &Params,
    opts: &SyncOptions,
    event: Event,
    includes: &dyn Fn(&Path, &Overlay) -> bool,
) -> Result<()> {
    // One context serves every selected overlay, so the recorded root is only used when
    // they agree on it.
    let mut roots = overlays
        .iter()
        .map(|overlay| super::common::overlay_root(args.target.root.as_deref(), overlay, root))
        .collect::<Result<Vec<_>>>()?;
    roots.dedup();
    let root = match roots.as_slice() {
        [recorded] => recorded.clone(),
        _ => root.to_path_buf(),
    };
    let ctx = Context::builder()
        .dry_run(opts.dry_run)
        .no_prompt(opts.no_prompt)
        .no_uses(args.no_uses)
        .root(root.clone())
        .repository(repo.clone())
        .build();
    Overlay::run_sync_hooks(
        overlays,
        &ctx,
        event,
        HookScope {
            root: true,
            overlays: &|overlay| includes(&root, overlay),
        },
    )
    .await
}

/// Run one event of the overlays `includes` accepts, once each and without the root's hooks.
async fn run_overlay_hooks(
    runs: &[Run],
    event: Event,
    includes: &dyn Fn(&Path, &Overlay) -> bool,
) -> Result<()> {
    let done = std::cell::RefCell::new(BTreeSet::new());
    for run in runs.iter().filter(|run| run.applied) {
        Overlay::run_sync_hooks(
            std::slice::from_ref(&run.overlay),
            &run.ctx,
            event,
            HookScope {
                root: false,
                overlays: &|overlay| {
                    includes(&run.root, overlay)
                        && done
                            .borrow_mut()
                            .insert((run.root.clone(), overlay.name.clone()))
                },
            },
        )
        .await?;
    }
    Ok(())
}

/// Run the post-apply hooks of the overlays this sync applied for the first time.
async fn run_post_apply_hooks(runs: &[Run]) -> Result<()> {
    for run in runs {
        for name in run.admitted.new.difference(&run.completed) {
            // The hooks may need what is missing, and the overlay is not new at the next sync.
            if !run.ctx.dry_run && run.log.is_blocked(name) {
                ui::warn(format!(
                    "The post-apply hooks of {} did not run; run `over apply {name}` once it is no longer blocked",
                    style::overlay(name).for_stderr(),
                ));
            }
        }
    }
    let completed: BTreeSet<(&Path, &str)> = runs
        .iter()
        .flat_map(|run| {
            run.completed
                .iter()
                .map(|name| (run.root.as_path(), name.as_str()))
        })
        .collect();
    if completed.is_empty() {
        return Ok(());
    }
    run_overlay_hooks(runs, Event::PostApply, &|root, overlay| {
        completed.contains(&(root, overlay.name.as_str()))
    })
    .await
}

async fn sync_selection(
    repo: &Repository,
    root: &Path,
    names: &[String],
    all: bool,
    sudo: bool,
    opts: &SyncOptions,
) -> Result<(Vec<Overlay>, bool)> {
    match (names.is_empty(), all) {
        (false, _) => {
            // A repeated overlay would be reconciled (and reported) twice, however
            // each operand spells it.
            let mut overlays = Vec::<Overlay>::new();
            for name in names {
                let overlay = repo.get(name)?;
                if overlays.iter().all(|seen| seen.name != overlay.name) {
                    overlays.push(overlay);
                }
            }
            Ok((overlays, false))
        }
        (true, true) => Ok((
            repo.inspect_overlays()?
                .into_iter()
                .collect::<Result<_>>()?,
            false,
        )),
        (true, false) => {
            let ctx = Context::builder()
                .dry_run(opts.dry_run)
                .no_prompt(opts.no_prompt)
                .privileged_inspection(sudo)
                .root(root.to_path_buf())
                .repository(repo.clone())
                .build();
            tokio::task::spawn_blocking(move || {
                let result = (|| {
                    // Sync has its own opt-in; enabling bare apply must not authorize sync.
                    let host = if ctx.repository.sync_config()?.default_to_host {
                        crate::selection::HostFallback::WhenAbsent
                    } else {
                        crate::selection::HostFallback::Never
                    };
                    if let Some(overlay) = crate::selection::infer_with_host(&ctx, host)? {
                        return Ok(overlay);
                    }
                    Err(crate::selection::missing("cannot infer an overlay; use `over sync NAME...`, `over sync --all`, or configure host_overlay and sync.default_to_host = true"))
                })();
                let mut picked = false;
                let overlay = super::selection::resolve(&ctx, result, |_| true, |name, _| {
                    picked = true;
                    super::selection::chosen(&ctx, name, &[])
                })?;
                Ok((vec![overlay], picked))
            })
                .await?
        }
    }
}

fn sync_desired(
    repo: &Repository,
    root: &Path,
    overlay: &Overlay,
    no_uses: bool,
    sudo: bool,
    opts: &SyncOptions,
) -> Result<DesiredTree> {
    let ctx = Context::builder()
        .dry_run(opts.dry_run)
        // Only a preview needs the opt-in; a real sync elevates its targets already.
        .privileged_inspection(sudo && opts.dry_run)
        .no_prompt(opts.no_prompt)
        .root(root.to_path_buf())
        .repository(repo.clone())
        .overlay(overlay.clone())
        .no_uses(no_uses)
        .build();
    let (ctx, _) = ctx.prepare(overlay)?;

    // Full `uses` graph (not `build_own`): sync reconciles everything an
    // overlay pulls in, exactly like `status`/`diff`/`Overlay::apply` do.
    DesiredTree::build(&ctx, overlay)
}

fn report_sync_overlay(
    cli: &CLI,
    overlay: &Overlay,
    target: &Path,
    outcomes: &[OverlayOutcome],
) -> Result<bool> {
    if outcomes.is_empty() {
        if cli.verbose {
            ui::info(format!(
                "{} {} {} {}",
                emojis::PACKAGE,
                style::heading("Overlay"),
                style::overlay(&overlay.name),
                style::white("is up to date"),
            ));
        }
        return Ok(false);
    }

    ui::info(format!(
        "{} {} {} {} {}",
        emojis::PACKAGE,
        style::heading("Overlay"),
        style::overlay(&overlay.name),
        style::white_b("->"),
        style::path(target.display()),
    ));
    // Unconditional summary (mirrors `status::Report::counts()`), so a
    // plain `over sync` still reports e.g. "1 up to date" without needing
    // `--verbose` — only the noisier per-checkout lines below are gated.
    ui::info(format!("  {}", summarize(outcomes)));

    let needs_attention = outcomes.iter().any(|item| item.outcome.needs_attention());
    if cli.verbose {
        // Group by declaring overlay: the selected overlay first, then the
        // overlays it uses in the order their checkouts were reconciled.
        let mut groups: Vec<(&str, Vec<&SyncOutcome>)> = vec![(overlay.name.as_str(), Vec::new())];
        for item in outcomes {
            match groups.iter_mut().find(|(name, _)| *name == item.overlay) {
                Some((_, group)) => group.push(&item.outcome),
                None => groups.push((item.overlay.as_str(), vec![&item.outcome])),
            }
        }
        for (name, group) in groups.into_iter().filter(|(_, group)| !group.is_empty()) {
            ui::info(format!("  {}", style::overlay(name)));
            for outcome in group {
                ui::info(format!("    {outcome}"));
            }
        }
    } else {
        // Without --verbose only what needs a decision is listed, each line
        // naming its overlay because the target alone is often just `~`.
        for item in outcomes
            .iter()
            .filter(|item| !matches!(item.outcome, SyncOutcome::UpToDate { .. }))
        {
            ui::info(format!("  {item}"));
        }
    }
    ui::info("");

    Ok(needs_attention)
}

/// One-line digest of every outcome for an overlay, e.g. "✔ 1 up to date, ✔ 1
/// committed, ✘ 1 conflict(s)". Only non-zero counts are listed. Glyphs and
/// colors follow `over doctor`'s closing line: green for success, red for what
/// makes the command fail.
fn summarize(outcomes: &[OverlayOutcome]) -> String {
    let mut counts = [0usize; 11];
    for item in outcomes {
        let idx = match item.outcome {
            // Files still to settle fail the command, like any other conflict.
            SyncOutcome::Merged { ref unresolved, .. } if !unresolved.is_empty() => 3,
            SyncOutcome::Merged { .. } => 8,
            SyncOutcome::UpToDate { .. } => 0,
            SyncOutcome::FastForwarded { .. } => 1,
            SyncOutcome::Committed { .. } => 2,
            SyncOutcome::Conflict { .. } => 3,
            SyncOutcome::Blocked { .. } => 4,
            SyncOutcome::Preview { .. } => 5,
            SyncOutcome::RemoteOverwritten { .. } => 6,
            SyncOutcome::RemoteBackported { .. } => 7,
            SyncOutcome::Added { .. } => 9,
            SyncOutcome::Updated { .. } => 10,
        };
        counts[idx] += 1;
    }
    let labels = [
        ("up to date", style::Severity::Success),
        ("fast-forwarded", style::Severity::Success),
        ("committed", style::Severity::Success),
        ("conflict(s)", style::Severity::Error),
        ("blocked", style::Severity::Error),
        ("preview(s)", style::Severity::Warning),
        (
            "remote URL(s) set from the overlay",
            style::Severity::Success,
        ),
        (
            "remote URL(s) recorded in the overlay",
            style::Severity::Success,
        ),
        ("merged", style::Severity::Success),
        ("added", style::Severity::Success),
        ("updated", style::Severity::Success),
    ];
    counts
        .into_iter()
        .zip(labels)
        .filter(|(n, _)| *n > 0)
        .map(|(n, (label, severity))| {
            let glyph = match severity {
                style::Severity::Success => "✔",
                style::Severity::Error => "✘",
                _ => "⚠",
            };
            style::severity(format!("{glyph} {n} {label}"), severity).to_string()
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::rich::{command, rich};
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use clap::Parser;
    use std::fs;

    fn make_cli(home: PathBuf) -> CLI {
        CLI::parse_from(vec!["over", "--home", home.to_str().unwrap()])
    }

    fn params(name: Option<&str>, root: PathBuf) -> Params {
        Params {
            names: name.map(String::from).into_iter().collect(),
            target: crate::cli::common::TargetRoot { root: Some(root) },
            no_uses: false,
            all: false,
            pull: false,
            no_pull: false,
            push: false,
            no_push: false,
            pull_only: false,
            push_only: false,
            merge: false,
            mergetool: None,
            dry_run: false,
            install: false,
            no_prompt: false,
            sudo: false,
        }
    }

    fn plain_overlays(tmp: &TempDir, names: &[&str]) {
        for name in names {
            let ov = tmp.path().join(name);
            fs::create_dir_all(&ov).unwrap();
            fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();
        }
    }

    #[tokio::test]
    async fn several_explicit_overlays_are_each_selected_in_the_order_given() {
        if crate::test_support::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        plain_overlays(&tmp, &["a", "b", "c"]);
        let repo = Repository::new(tmp.path().to_path_buf());
        let names = ["c".to_string(), "a".to_string()];

        let (overlays, picked) = sync_selection(
            &repo,
            tmp.path(),
            &names,
            false,
            false,
            &params(None, tmp.path().to_path_buf()).options(),
        )
        .await
        .unwrap();

        let selected: Vec<_> = overlays.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(selected, ["c", "a"]);
        assert!(!picked);
    }

    #[tokio::test]
    async fn a_repeated_overlay_name_is_selected_once() {
        if crate::test_support::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        plain_overlays(&tmp, &["a", "b"]);
        let repo = Repository::new(tmp.path().to_path_buf());
        let names = ["a".to_string(), "b".to_string(), "a".to_string()];

        let (overlays, _) = sync_selection(
            &repo,
            tmp.path(),
            &names,
            false,
            false,
            &params(None, tmp.path().to_path_buf()).options(),
        )
        .await
        .unwrap();

        assert_eq!(overlays.len(), 2);
    }

    #[tokio::test]
    async fn an_unknown_name_among_several_fails_the_whole_command() {
        if crate::test_support::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        plain_overlays(&tmp, &["a"]);
        let root = tmp.child("root");
        root.create_dir_all().unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let mut args = params(None, root.path().to_path_buf());
        args.names = vec!["a".into(), "does-not-exist".into()];

        assert!(execute(&cli, &args).await.is_err());
    }

    #[derive(clap::Parser)]
    struct SyncArgs {
        #[command(flatten)]
        params: Params,
    }

    #[test]
    fn a_merge_tool_is_named_only_with_an_equals_sign() {
        // The overlay names after a bare `--mergetool` must stay overlay names.
        let bare = SyncArgs::try_parse_from(["sync", "--mergetool", "apps/mise", "apps/git"])
            .unwrap()
            .params;
        assert_eq!(bare.names, ["apps/mise", "apps/git"]);
        assert_eq!(bare.options().merge, MergeMode::Tool(None));

        let named = SyncArgs::try_parse_from(["sync", "--mergetool=meld", "apps/mise"])
            .unwrap()
            .params;
        assert_eq!(named.names, ["apps/mise"]);
        assert_eq!(named.options().merge, MergeMode::Tool(Some("meld".into())));
    }

    #[test]
    fn names_cannot_be_combined_with_all() {
        assert!(CLI::try_parse_from(["over", "sync", "a", "b", "--all"]).is_err());
        assert!(CLI::try_parse_from(["over", "sync", "a", "b"]).is_ok());
    }

    #[test]
    fn options_default_syncs_both_directions() {
        let p = params(None, PathBuf::from("/tmp"));
        let opts = p.options();
        assert!(opts.pull);
        assert!(opts.push);
        assert!(!opts.dry_run);
    }

    #[rstest::rstest]
    fn source_overrides_are_independent(
        #[values(false, true)] pull: bool,
        #[values(false, true)] push: bool,
        #[values(None, Some(true), Some(false))] pull_override: Option<bool>,
        #[values(None, Some(true), Some(false))] push_override: Option<bool>,
    ) {
        let mut p = params(None, PathBuf::new());
        p.pull = pull_override == Some(true);
        p.no_pull = pull_override == Some(false);
        p.push = push_override == Some(true);
        p.no_push = push_override == Some(false);
        assert_eq!(
            p.source_options(SyncConfig {
                pull,
                push,
                default_to_host: false
            }),
            SyncConfig {
                pull: pull_override.unwrap_or(pull),
                push: push_override.unwrap_or(push),
                default_to_host: false,
            }
        );
    }

    #[rstest::rstest]
    #[case(&["--pull", "--no-pull"])]
    #[case(&["--push", "--no-push"])]
    #[case(&["--fetch"])]
    #[case(&["--no-fetch"])]
    #[case(&["--abort"])]
    #[case(&["--continue"])]
    fn contradictory_or_unsupported_remote_flags_are_rejected(#[case] flags: &[&str]) {
        assert!(
            CLI::try_parse_from(["over", "sync"].into_iter().chain(flags.iter().copied())).is_err()
        );
    }

    #[test]
    fn options_pull_only_disables_push() {
        let mut p = params(None, PathBuf::from("/tmp"));
        p.pull_only = true;
        let opts = p.options();
        assert!(opts.pull);
        assert!(!opts.push);
    }

    #[test]
    fn options_push_only_disables_pull() {
        let mut p = params(None, PathBuf::from("/tmp"));
        p.push_only = true;
        let opts = p.options();
        assert!(!opts.pull);
        assert!(opts.push);
    }

    fn outcome(overlay: &str, outcome: SyncOutcome) -> OverlayOutcome {
        OverlayOutcome {
            overlay: overlay.into(),
            outcome,
        }
    }

    fn up_to_date(path: &str) -> SyncOutcome {
        SyncOutcome::UpToDate {
            path: PathBuf::from(path),
        }
    }

    fn blocked(path: &str) -> SyncOutcome {
        SyncOutcome::Blocked {
            path: PathBuf::from(path),
            issue: "uncommitted changes".into(),
            hint: Some(rich![
                "stage selected paths with ",
                command("over add"),
                ", then run ",
                command("over commit")
            ]),
        }
    }

    #[test]
    fn summarize_lists_only_non_zero_counts() {
        let outcomes = vec![
            outcome("a", up_to_date("/a")),
            outcome("a", up_to_date("/b")),
            outcome(
                "a",
                SyncOutcome::Committed {
                    path: PathBuf::from("/c"),
                    files: 1,
                },
            ),
        ];
        let summary = console::strip_ansi_codes(&summarize(&outcomes)).to_string();
        assert_eq!(summary, "✔ 2 up to date, ✔ 1 committed");
    }

    #[test]
    fn summarize_colors_successes_green_and_failures_red() {
        if crate::test_support::run_in_isolated_process() {
            return;
        }
        // Isolate console's global color switch from concurrently rendered tests.
        console::set_colors_enabled(true);
        let summary = summarize(&[outcome("a", up_to_date("/a")), outcome("a", blocked("/b"))]);
        assert!(summary.contains("\x1b[32m✔ 1 up to date\x1b[0m"));
        assert!(summary.contains("\x1b[31m✘ 1 blocked\x1b[0m"));
    }

    #[test]
    fn a_blocked_line_names_its_overlay_before_the_shared_target() {
        let line = outcome("apps/kitty", blocked("/home/me")).to_string();
        let plain = console::strip_ansi_codes(&line).to_string();
        assert_eq!(
            plain,
            "✘ blocked: apps/kitty: uncommitted changes (stage selected paths with over add, then run over commit)"
        );
    }

    #[test]
    fn a_blocked_line_in_a_group_names_its_target() {
        let line = console::strip_ansi_codes(&blocked("/home/me").to_string()).to_string();
        assert!(
            line.starts_with("✘ blocked: /home/me: uncommitted changes"),
            "{line}"
        );
    }

    #[test]
    fn a_blocked_line_shows_no_backticks_and_styles_commands() {
        if crate::test_support::run_in_isolated_process() {
            return;
        }
        // Isolate console's global color switch from concurrently rendered tests.
        console::set_colors_enabled(true);
        let line = outcome("apps/kitty", blocked("/home/me")).to_string();
        assert!(!line.contains('`'), "{line}");
        assert!(
            line.contains(&style::command("over add").to_string()),
            "{line}"
        );
        assert!(
            line.contains(&style::command("over commit").to_string()),
            "{line}"
        );
    }

    #[test]
    fn a_blocked_line_without_a_hint_has_no_empty_parentheses() {
        let line = outcome(
            "apps/kitty",
            SyncOutcome::Blocked {
                path: PathBuf::from("/home/me"),
                issue: "local changes not committed (declined)".into(),
                hint: None,
            },
        )
        .to_string();
        let plain = console::strip_ansi_codes(&line).to_string();
        assert_eq!(
            plain,
            "✘ blocked: apps/kitty: local changes not committed (declined)"
        );
    }

    #[test]
    fn an_unchanged_line_uses_a_neutral_glyph_instead_of_the_success_check() {
        let line = console::strip_ansi_codes(&up_to_date("/a").to_string()).to_string();
        assert!(line.starts_with("● up to date:"), "{line}");
    }

    #[test]
    fn summarize_empty_outcomes_is_empty_string() {
        assert_eq!(summarize(&[]), "");
    }

    #[tokio::test]
    async fn an_overlay_spelled_several_ways_is_selected_once() {
        let temp = tempfile::TempDir::new().unwrap();
        std::fs::create_dir(temp.path().join("a")).unwrap();
        std::fs::write(temp.path().join("a/over.toml"), "target = \"~\"").unwrap();
        let repo = Repository::new(temp.path().to_path_buf());
        let names = ["a", "a/", "./a"].map(String::from);

        let (overlays, _) = sync_selection(
            &repo,
            temp.path(),
            &names,
            false,
            false,
            &SyncOptions::default(),
        )
        .await
        .unwrap();

        assert_eq!(overlays.len(), 1);
    }
}
