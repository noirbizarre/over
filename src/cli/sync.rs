use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use clap::Args;
use dirs::home_dir;

use crate::actions::git::source_sync::SourceRepository;
use crate::cli::CLI;
use crate::desired::DesiredTree;
use crate::exec::Context;
use crate::overlays::{Overlay, Repository, SyncConfig};
use crate::sync::{self, MergeMode, OverlayOutcome, SyncOptions, SyncOutcome};
use crate::ui;
use crate::ui::{emojis, style};

#[derive(Args, Debug)]
pub struct Params {
    #[arg(
        value_name = "NAME",
        help = "Names of the overlays to sync (infer active context; host_overlay requires sync.default_to_host)"
    )]
    names: Vec<String>,

    #[arg(
        short = 'r',
        long = "target",
        value_name = "TARGET",
        env = "OVER_TARGET",
        value_parser = crate::cli::common::path_argument,
        help = "Set the target directory (defaults to ~)"
    )]
    root: Option<PathBuf>,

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
        help = "Only refresh virtual checkouts from the local source"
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
        help = "Never prompt for overlay selection or to commit local changes; report local changes as blocked instead"
    )]
    no_prompt: bool,

    #[arg(
        long,
        help = "Use sudo to read protected targets, to infer the overlay and for --dry-run"
    )]
    sudo: bool,
}

impl Params {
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
    if cli.debug {
        tracing::debug!(?cli, ?args, "CLI args");
    }

    let home = cli.resolve_home()?;
    // Check Git state before parsing a descriptor that may contain rebase conflicts.
    let source = SourceRepository::discover(home.clone()).await?;
    let repo = Repository::new(home);
    let remote = args.source_options(repo.sync_config()?);
    let root = args
        .root
        .clone()
        .or_else(home_dir)
        .ok_or_else(|| anyhow!("could not determine home directory"))?;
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
    // Before the pull, so a failing hook stops the command while the source is untouched.
    // These hooks come from the descriptors as they are now; a pull may change them.
    run_sync_hooks(
        &repo,
        &root,
        &selection,
        args,
        &opts,
        crate::hooks::Event::PreSync,
    )
    .await?;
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

    // Targets are built from the host branch, so it has to include `HEAD` first.
    if opts.pull && !args.dry_run {
        crate::materialize::virtual_checkout::host::rebase_all(
            overlays.iter().map(|overlay| overlay.root.as_path()),
        )?;
    }

    // A renamed overlay is followed before its tree is built: building reads the
    // checkout records, which still name the old overlay until they are rewritten.
    let followed = {
        let (repo, dry_run) = (repo.clone(), args.dry_run);
        tokio::task::spawn_blocking(move || {
            crate::materialize::virtual_checkout::renamed::follow_renames(&repo, dry_run)
        })
        .await??
    };
    for item in &followed {
        ui::info(format!(
            "{} {}",
            emojis::checkmark(),
            crate::materialize::virtual_checkout::renamed::describe(item, args.dry_run)
        ));
    }
    let mut targets = Vec::new();
    let mut desired = Vec::new();
    for overlay in &overlays {
        let (target, tree) = sync_desired(&repo, &root, overlay, args.no_uses, args.sudo, &opts)?;
        targets.push(target);
        desired.push(tree);
    }
    // Remote URLs are settled first: the questions come before any file is refreshed, and a
    // repository shared by several overlays is asked about once.
    let mut remote_outcomes = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for tree in &desired {
        remote_outcomes.push(sync::remotes::sync_remote_urls(
            &repo, tree, &opts, &mut seen,
        )?);
    }
    // Preflight every root before publication while retaining its resolved template context.
    let mut outcomes = sync::sync_local_many(&desired, &opts).await?;
    for (outcomes, remote_outcomes) in outcomes.iter_mut().zip(remote_outcomes) {
        outcomes.extend(remote_outcomes);
    }
    let mut needs_attention = false;
    for ((overlay, target), outcomes) in overlays.iter().zip(&targets).zip(&outcomes) {
        needs_attention |= report_sync_overlay(cli, overlay, target, outcomes)?;
    }
    // Before reporting trouble: commits already made are not held back by another file.
    if opts.push {
        if args.dry_run {
            ui::info("Would fast-forward the source repository to the host branch.");
        } else {
            crate::materialize::virtual_checkout::host::integrate_all(
                overlays.iter().map(|overlay| overlay.root.as_path()),
            )?;
        }
    }
    if needs_attention {
        // The report above already says what needs attention; repeating it as an error would duplicate it.
        return Err(super::StatusReportDisplayed.into());
    }
    // After reconciliation and before the push, so a failing hook keeps the source unpublished.
    run_sync_hooks(
        &repo,
        &root,
        &overlays,
        args,
        &opts,
        crate::hooks::Event::PostSync,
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

/// Dispatch one sync lifecycle event for the selected overlays.
async fn run_sync_hooks(
    repo: &Repository,
    root: &Path,
    overlays: &[Overlay],
    args: &Params,
    opts: &SyncOptions,
    event: crate::hooks::Event,
) -> Result<()> {
    let ctx = Context::builder()
        .dry_run(opts.dry_run)
        .no_prompt(opts.no_prompt)
        .no_uses(args.no_uses)
        .root(root.to_path_buf())
        .repository(repo.clone())
        .build();
    Overlay::run_sync_hooks(overlays, &ctx, event).await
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
) -> Result<(PathBuf, DesiredTree)> {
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
    let ctx = ctx.resolve_data()?;
    let target = overlay.resolve_target(&ctx)?;
    let ctx = ctx.with_resolved_overlay(overlay.name.clone(), target.to_string_lossy().to_string());

    // Full `uses` graph (not `build_own`): sync reconciles everything an
    // overlay pulls in, exactly like `status`/`diff`/`Overlay::apply` do.
    let desired = DesiredTree::build(&ctx, overlay)?;
    Ok((target, desired))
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
                style::white("has no virtual checkout to reconcile"),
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
    let mut counts = [0usize; 9];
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
    use git2::Signature;
    use std::fs;

    fn make_cli(home: PathBuf) -> CLI {
        CLI::parse_from(vec!["over", "--home", home.to_str().unwrap()])
    }

    fn params(name: Option<&str>, root: PathBuf) -> Params {
        Params {
            names: name.map(String::from).into_iter().collect(),
            root: Some(root),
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
            no_prompt: false,
            sudo: false,
        }
    }

    fn init_committed_repo(path: &std::path::Path) {
        let repo = git2::Repository::init(path).unwrap();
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
    }

    #[tokio::test]
    async fn sync_an_empty_repository_requires_explicit_all() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let cli = make_cli(tmp.path().to_path_buf());
        let mut args = params(None, tmp.path().to_path_buf());
        args.all = true;
        let result = execute(&cli, &args).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn sync_overlay_without_git_reports_nothing_to_sync() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        let ov = tmp.path().join("plain");
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(Some("plain"), root.path().to_path_buf())).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn sync_up_to_date_checkout_succeeds() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let source_td = TempDir::new().unwrap();
        init_committed_repo(source_td.path());

        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        let ov = tmp.path().join("dotfiles");
        fs::create_dir_all(&ov).unwrap();
        fs::write(
            ov.join("over.toml"),
            format!(
                "target = \"~\"\ngit = \"{}\"",
                source_td.path().to_str().unwrap().replace('\\', "\\\\")
            ),
        )
        .unwrap();

        // Materialize the checkout first (mirrors `over apply`'s clone
        // step) — `over sync` itself never clones.
        let root_target = root.path();
        git2::build::RepoBuilder::new()
            .clone(source_td.path().to_str().unwrap(), root_target)
            .unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(Some("dotfiles"), root.path().to_path_buf())).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn sync_unknown_overlay_errors() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(
            &cli,
            &params(Some("does-not-exist"), root.path().to_path_buf()),
        )
        .await;
        assert!(result.is_err());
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
        if crate::cli::common::run_in_isolated_process() {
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
        if crate::cli::common::run_in_isolated_process() {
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
        if crate::cli::common::run_in_isolated_process() {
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

    /// Machine context is not authorization to synchronize the host.
    #[tokio::test]
    async fn sync_requires_context_even_when_a_host_is_configured() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("over.toml"), "host_overlay = \"plain\"").unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        for name in ["plain", "other"] {
            let ov = tmp.path().join(name);
            fs::create_dir_all(&ov).unwrap();
            fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();
        }

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(None, root.path().to_path_buf())).await;
        assert!(result.is_err());
    }

    /// `--all` recovers today's "every overlay" behavior even when a
    /// `host_overlay` is configured.
    #[tokio::test]
    async fn sync_all_flag_overrides_configured_default() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("over.toml"),
            "host_overlay = \"plain\"\nsync.default_to_host = true",
        )
        .unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();
        for name in ["plain", "other"] {
            let ov = tmp.path().join(name);
            fs::create_dir_all(&ov).unwrap();
            fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();
        }

        let cli = make_cli(tmp.path().to_path_buf());
        let mut p = params(None, root.path().to_path_buf());
        p.all = true;
        let result = execute(&cli, &p).await;
        assert!(result.is_ok());
    }

    /// A `host_overlay` naming a nonexistent overlay is a hard error,
    /// not a silent fallback to "all overlays" (#128).
    #[tokio::test]
    async fn sync_misconfigured_host_overlay_errors() {
        if crate::cli::common::run_in_isolated_process() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("over.toml"),
            "host_overlay = \"does-not-exist\"",
        )
        .unwrap();
        let root = tmp.child("root");
        root.create_dir_all().unwrap();

        let cli = make_cli(tmp.path().to_path_buf());
        let result = execute(&cli, &params(None, root.path().to_path_buf())).await;
        assert!(result.is_err());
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
        if crate::cli::common::run_in_isolated_process() {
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
        if crate::cli::common::run_in_isolated_process() {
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
