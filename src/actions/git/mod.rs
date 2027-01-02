pub mod association;
pub(crate) mod commit;
pub mod config;
pub(crate) mod config_diff;
pub(crate) mod diagnostics;
pub(crate) mod diff;
pub(crate) mod index;
pub mod init;
pub(crate) mod layout;
pub(crate) mod patch;
pub(crate) mod remote_urls;
pub(crate) mod restore;
pub(crate) mod source_sync;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use git2::{Progress, Repository};
use git2_credentials::CredentialHandler;
use indicatif::{ProgressBar, ProgressStyle};
use tokio::{
    spawn,
    sync::mpsc::{self, Sender},
    task::spawn_blocking,
};

use crate::actions::fs::remove_target;
use crate::actions::git::config::{GitRepoConfig, ROOT_PATH};
use crate::actions::git::diagnostics::{display_key, network_error, operation_error};
use crate::exec::{Action, Ctx};
use crate::overlays::Overlay;
use crate::plan::actual::{self, ActualState};
use crate::ui::{self, style};

pub async fn clone_repositories(ctx: Ctx, overlay: &Overlay) -> Result<()> {
    ensure_provisioned(provision_repositories(ctx, overlay, &[]).await?)
}

/// A declared repository that could not be cloned or configured.
pub(crate) struct ProvisionFailure {
    pub target: PathBuf,
    pub error: anyhow::Error,
}

/// Turn failures into one error naming every repository.
pub(crate) fn ensure_provisioned(failures: Vec<ProvisionFailure>) -> Result<()> {
    if failures.is_empty() {
        return Ok(());
    }
    // One line per repository, so the caller can print them once under a single heading.
    let msgs: Vec<String> = failures
        .iter()
        .map(|failure| format!("{:#}", failure.error))
        .collect();
    bail!(
        "Failed to clone {} {}:\n  {}",
        msgs.len(),
        if msgs.len() == 1 {
            "repository"
        } else {
            "repositories"
        },
        msgs.join("\n  ")
    );
}

/// Clone the repositories `overlay` declares and apply their settings, except those at or below
/// a path in `withheld`. One failure does not hold back the others.
pub(crate) async fn provision_repositories(
    ctx: Ctx,
    overlay: &Overlay,
    withheld: &[PathBuf],
) -> Result<Vec<ProvisionFailure>> {
    let routing = overlay.resolve_mappings(&ctx)?;
    let Some(git_repos) = &overlay.git else {
        return Ok(Vec::new());
    };
    let _progress = ctx.ui_progress.phase("Cloning repositories");
    let declared: Vec<(PathBuf, GitRepoConfig)> = git_repos
        .iter()
        .map(|(path, repo_config)| {
            let target = if path == ROOT_PATH {
                routing.target_for(Path::new(""))
            } else {
                routing.target_for(Path::new(path))
            };
            (target, repo_config.clone())
        })
        .filter(|(target, _)| !withheld.iter().any(|path| target.starts_with(path)))
        .collect();
    // Existing repositories with the wrong layout are settled before any clone starts: the
    // questions and file moves cannot share the concurrent tasks below.
    let (declared, mut failures) = {
        let ctx = ctx.clone();
        spawn_blocking(move || layout::resolve_all(&ctx, declared)).await?
    };
    // A remote URL changed since the clone is settled the same way, and for the same
    // reason: the question cannot be asked from the concurrent tasks below. It follows the
    // layout step because replacing a repository there makes its old URL irrelevant.
    // Sync has already asked, with the choice of recording the URL in the overlay.
    if ctx.deployment.is_none() {
        failures.extend({
            let ctx = ctx.clone();
            let declared = declared.clone();
            spawn_blocking(move || remote_urls::resolve_all(&ctx, &declared)).await?
        });
    }
    // Collected before the first await: a lazy iterator would clone one repository at a time.
    let tasks: Vec<_> = declared
        .into_iter()
        .map(|(target, repo_config)| {
            let action =
                EnsureGitRepository::new(target.clone(), repo_config, overlay.name.clone());
            let ctx = ctx.clone();
            (target, spawn(async move { action.execute(ctx).await }))
        })
        .collect();
    for (target, task) in tasks {
        let result = match task.await {
            Ok(result) => result,
            Err(error) => Err(anyhow!("clone task panicked: {}", error)),
        };
        if let Err(error) = result {
            failures.push(ProvisionFailure { target, error });
        }
    }
    Ok(failures)
}

pub struct EnsureGitRepository {
    pub path: PathBuf,
    pub config: GitRepoConfig,
    pub overlay_name: String,
}

impl EnsureGitRepository {
    pub fn new(path: PathBuf, config: GitRepoConfig, overlay_name: String) -> Self {
        Self {
            path,
            config,
            overlay_name,
        }
    }

    fn short_name(&self) -> String {
        // Even the last URL segment can contain a query token or user information.
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

impl fmt::Display for EnsureGitRepository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Git repository -> {}", self.path.display())
    }
}

/// Recover the expected source projection from the declaring overlay, rather
/// than treating an arbitrary symlink destination as evidence of ownership.
pub(crate) fn legacy_source(ctx: &Ctx, overlay_name: &str, target: &Path) -> Result<PathBuf> {
    let overlay = ctx.repository.get(overlay_name)?;
    let routing = overlay.resolve_mappings(ctx)?;
    for key in overlay.git.iter().flat_map(|repos| repos.keys()) {
        let destination = if key == ROOT_PATH {
            routing.target_for(Path::new(""))
        } else {
            routing.target_for(Path::new(key))
        };
        if destination == target {
            return Ok(if key == ROOT_PATH {
                overlay.root.clone()
            } else {
                overlay.root.join(key)
            });
        }
    }
    bail!(
        "no declared source for legacy target '{}'",
        target.display()
    )
}

pub(crate) fn remove_legacy_materialization(path: &Path, source: Option<&Path>) -> Result<()> {
    match actual::inspect(path)? {
        ActualState::Missing => Ok(()),
        ActualState::Symlink { points_to } => {
            anyhow::ensure!(
                source == Some(points_to.as_path()),
                "refusing to remove foreign legacy link '{}'",
                path.display()
            );
            remove_target(path)
        }
        ActualState::File => Err(anyhow!(
            "refusing to clone into '{}': a file already exists there \
             (not a reconstructible legacy `over` installation)",
            path.display(),
        )),
        ActualState::Directory => {
            if path.join(".git").exists() || fs::read_dir(path)?.next().is_none() {
                return Ok(());
            }
            let owned = match source {
                Some(source) => {
                    crate::materialize::symlink::directory_is_symlink_mirror(path, source)?
                }
                None => false,
            };
            if owned {
                remove_target(path)
            } else {
                Err(anyhow!(
                    "refusing to clone into '{}': contains real content that isn't a \
                     reconstructible legacy `over` installation — move it aside and rerun",
                    path.display(),
                ))
            }
        }
    }
}

#[async_trait]
impl Action for EnsureGitRepository {
    async fn execute(&self, ctx: Ctx) -> Result<()> {
        // Public callers can construct configurations without deserializing them.
        self.config.validate_worktrees()?;
        validate_worktree_paths(&self.path, &self.path.join(".git"), &self.config)?;
        // For bare repos (worktree mode), repo_path is `path/.git` which is
        // specific enough. For normal repos, check for `.git` inside the
        // directory so a pre-existing empty directory isn't mistaken for a repo
        // (e.g. the target root created by overlay apply before cloning).
        let is_bare = self.config.worktree || self.config.worktrees.is_some();

        // Bare/worktree repos are out of scope (#130): no version of `over`
        // that predates this feature could ever have produced one, so
        // there's nothing legacy to detect here.
        if !is_bare && !ctx.dry_run {
            let path = self.path.clone();
            // Existing checkouts need no legacy source; unresolved legacy
            // ownership must never become an unconditional recursive delete.
            let source = if self.path.is_symlink()
                || (self.path.is_dir()
                    && !self.path.join(".git").exists()
                    && fs::read_dir(&self.path)?.next().is_some())
            {
                Some(legacy_source(&ctx, &self.overlay_name, &self.path)?)
            } else {
                None
            };
            if let Some(source) = &source {
                let overlay = ctx.repository.get(&self.overlay_name)?;
                crate::overlays::ignore::SourcePolicy::new(&ctx.repository.root, &overlay)?
                    .validate_directory_link(&self.path, source)?;
            }
            spawn_blocking(move || remove_legacy_materialization(&path, source.as_deref()))
                .await??;
        }

        let repo_path = if is_bare {
            self.path.join(".git")
        } else {
            self.path.clone()
        };

        let exists = if is_bare {
            repo_path.exists()
        } else {
            repo_path.join(".git").exists()
        };

        if !exists && !ctx.dry_run {
            // A bar exists only while a clone runs: one created earlier would flash and vanish
            // for every repository that is already present, shifting the lines of the others.
            // Dropping it also clears it when the clone fails.
            let progress = ctx.ui_progress.bar(100);
            progress.update(|pb| {
                pb.set_style(CLONE_PROGRESS_STYLE.clone());
                pb.set_prefix(self.short_name());
                // Nothing is received until the connection is up; say so instead of drawing a blank.
                pb.set_message("connecting");
            });
            let mut state = CloneState::default();
            let url = self.config.url.clone();
            let into = repo_path.clone();
            let branch = self.config.branch.clone();
            let recurse = self.config.recurse_submodules;
            let (tx, mut rx) = mpsc::channel(100);
            let tx = Arc::new(tx);
            let task = spawn_blocking(move || {
                clone(&url, &into, branch.as_deref(), is_bare, recurse, &tx)
            });

            while let Some(msg) = rx.recv().await {
                match msg {
                    CloneMessage::Progress(pr) => state.progress = pr,
                    CloneMessage::Stats(s) => state.stats = s,
                }
                progress.update(|pb| state.update_bar(pb))?;
            }

            // The caller reports every failure once, with all the others, so nothing is printed
            // here. The target is named because the aggregate would otherwise be anonymous.
            task.await?
                .with_context(|| format!("failed to clone '{}'", self.path.display()))?;
        }

        // Apply idempotent operations (remotes, worktrees, config) on both new and existing repos
        if !ctx.dry_run && repo_path.exists() {
            let repo_path = repo_path.clone();
            let base_path = self.path.clone();
            let config = self.config.clone();
            let overlay_name = self.overlay_name.clone();
            let verbose = ctx.verbose;
            let already_present = exists;
            // Sync meets the repository in the middle of the user's work, not at its creation.
            let keep_work = exists && ctx.deployment.is_some();
            spawn_blocking(move || {
                // Concurrent repositories would interleave their lines; print each group at once.
                let (result, lines) = capture_verbose(|| {
                    apply_repository_settings(
                        &repo_path,
                        &base_path,
                        &config,
                        &overlay_name,
                        verbose,
                        keep_work,
                    )
                });
                if verbose && (already_present || !lines.is_empty()) {
                    let mut report = vec![format!(
                        "{} {}",
                        style::path(base_path.display()),
                        if already_present {
                            "Repository exists"
                        } else {
                            "Repository cloned"
                        }
                    )];
                    report.extend(lines);
                    ui::info(report.join("\n"));
                }
                result
            })
            .await??;
        }

        Ok(())
    }
}

/// Run the idempotent post-clone operations: checkout, remotes, worktrees and settings.
fn apply_repository_settings(
    repo_path: &Path,
    base_path: &Path,
    config: &GitRepoConfig,
    overlay_name: &str,
    verbose: bool,
    keep_work: bool,
) -> Result<()> {
    let repo = if config.worktree || config.worktrees.is_some() {
        Repository::open_bare(repo_path)
    } else {
        Repository::open(repo_path)
    }
    .with_context(|| format!("failed to open repository at {}", repo_path.display()))?;

    // Reject every destination before remote/config changes or branch creation.
    validate_worktree_paths(base_path, repo.path(), config)?;
    if config.worktree {
        validate_worktree_destination(base_path, repo.path(), &detect_default_branch(&repo)?)?;
    }

    // Checkout specific tag or rev if requested (only for non-bare repos)
    if !(config.worktree || config.worktrees.is_some())
        && (!keep_work || ref_may_move(&repo, config)?)
    {
        checkout_ref(&repo, config)?;
    }

    // Ensure extra remotes
    if let Some(remotes) = &config.remotes {
        ensure_remotes(&repo, remotes, verbose)?;
    }

    // Ensure worktrees
    if config.worktree || config.worktrees.is_some() {
        ensure_worktrees(&repo, base_path, config, verbose)?;
    }

    // Apply git config
    if let Some(git_config) = &config.config {
        apply_git_config(&repo, &git_config.entries, verbose)?;
    }

    // After the declared config, so that `branch.*` values from the overlay take priority.
    ensure_upstreams(&repo, config, verbose)?;

    // Apply per-worktree config (auto-managed + user entries)
    apply_per_worktree_config(&repo, config, verbose)?;

    // Associate the overlay with this repository so that
    // subsequent `over git mount` skips the overlay prompt.
    crate::document_edit::git::write(
        &repo.commondir().join("config"),
        std::collections::BTreeMap::from([("over.overlay".into(), Some(overlay_name.into()))]),
    )?;

    Ok(())
}

thread_local! {
    // Blocking tasks run on one thread each, so a per-thread buffer groups one repository's lines.
    static VERBOSE_LINES: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Print a verbose line now, or hold it when a repository's report is being assembled.
fn verbose_line(line: String) {
    let unbuffered = VERBOSE_LINES.with(|lines| match lines.borrow_mut().as_mut() {
        Some(buffer) => {
            buffer.push(line);
            None
        }
        None => Some(line),
    });
    if let Some(line) = unbuffered {
        ui::info(line);
    }
}

/// Run `work`, returning its result and the verbose lines it produced.
fn capture_verbose<R>(work: impl FnOnce() -> R) -> (R, Vec<String>) {
    VERBOSE_LINES.with(|lines| *lines.borrow_mut() = Some(Vec::new()));
    let result = work();
    let lines = VERBOSE_LINES
        .with(|lines| lines.borrow_mut().take())
        .unwrap_or_default();
    (result, lines)
}

/// A `Set` line for one setting, naming the file only when it is not the repository's own.
fn set_line(key: &str, value: &str, file: Option<&Path>) -> String {
    let setting = style::config(display_key(key), diagnostics::display_value(key, value));
    match file {
        Some(file) => format!("  Set {setting} in {}", style::path(file.display())),
        None => format!("  Set {setting}"),
    }
}

/// Whether HEAD has to move to the declared tag or rev, refusing when that would lose work.
fn ref_may_move(repo: &Repository, config: &GitRepoConfig) -> Result<bool> {
    let (declared, name) = match (&config.tag, &config.rev) {
        (Some(tag), _) => (resolve_tag(repo, tag), format!("tag '{tag}'")),
        (None, Some(rev)) => (
            repo.revparse_single(rev)
                .and_then(|object| object.peel_to_commit())
                .map_err(Into::into),
            format!("revision '{rev}'"),
        ),
        (None, None) => return Ok(false),
    };
    // Sync never fetches a declared repository, so a new tag may not have arrived yet.
    let declared = declared
        .with_context(|| format!("{name} is not in the repository; fetch it with git fetch"))?;
    let Some(current) = found(repo.head())?.and_then(|head| head.peel_to_commit().ok()) else {
        return Ok(true);
    };
    if current.id() == declared.id() {
        return Ok(false);
    }
    let mut options = git2::StatusOptions::new();
    options.include_untracked(false).include_ignored(false);
    anyhow::ensure!(
        repo.state() == git2::RepositoryState::Clean
            && repo.statuses(Some(&mut options))?.is_empty(),
        "cannot move to {name}: the repository has uncommitted changes"
    );
    // Commits on a detached HEAD belong to no branch; only the reflog would remember them.
    if repo.head_detached()? {
        let mut kept = false;
        for reference in repo.references()? {
            let Ok(tip) = reference?.peel_to_commit() else {
                continue;
            };
            if tip.id() == current.id() || repo.graph_descendant_of(tip.id(), current.id())? {
                kept = true;
                break;
            }
        }
        anyhow::ensure!(
            kept,
            "cannot move to {name}: HEAD holds commits that are on no branch"
        );
    }
    Ok(true)
}

/// A missing or unborn reference is an answer here, not a failure.
fn found(
    result: std::result::Result<git2::Reference<'_>, git2::Error>,
) -> Result<Option<git2::Reference<'_>>> {
    match result {
        Ok(reference) => Ok(Some(reference)),
        Err(error)
            if matches!(
                error.code(),
                git2::ErrorCode::NotFound | git2::ErrorCode::UnbornBranch
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

/// Checkout a specific tag or rev on a non-bare repo.
fn checkout_ref(repo: &Repository, config: &GitRepoConfig) -> Result<()> {
    // Ignored obstructions have no Git recovery copy and must survive reconciliation.
    let mut checkout = git2::build::CheckoutBuilder::new();
    checkout.safe().overwrite_ignored(false);
    // branch is handled at clone time via RepoBuilder; tag/rev are post-clone operations
    if let Some(tag) = &config.tag {
        let commit = resolve_tag(repo, tag)?;
        repo.checkout_tree(commit.as_object(), Some(&mut checkout))?;
        repo.set_head_detached(commit.id())?;
    } else if let Some(rev) = &config.rev {
        let obj = repo.revparse_single(rev)?;
        repo.checkout_tree(&obj, Some(&mut checkout))?;
        repo.set_head_detached(obj.id())?;
    }
    Ok(())
}

pub(crate) fn resolve_tag<'repo>(
    repo: &'repo Repository,
    tag: &str,
) -> Result<git2::Commit<'repo>> {
    // Restrict configuration to real tags; rev is the separate revision-expression escape hatch.
    Ok(repo
        .find_reference(&format!("refs/tags/{tag}"))?
        .peel_to_commit()?)
}

/// Ensure extra remotes exist and carry the declared refspecs and settings.
///
/// A remote that already exists keeps its URL; see [`remote_urls`].
fn ensure_remotes(
    repo: &Repository,
    remotes: &HashMap<String, config::RemoteConfig>,
    verbose: bool,
) -> Result<()> {
    ensure_remotes_inner(repo, remotes, verbose).map_err(|error| {
        match error.downcast::<git2::Error>() {
            Ok(error) => operation_error("failed to provision remote settings", error),
            // Contexts and transport errors can quote arbitrary remote settings.
            Err(_) => anyhow!("failed to provision remote settings"),
        }
    })
}

fn ensure_remotes_inner(
    repo: &Repository,
    remotes: &HashMap<String, config::RemoteConfig>,
    verbose: bool,
) -> Result<()> {
    for name in remotes.keys() {
        anyhow::ensure!(git2::Remote::is_valid_name(name), "invalid remote name");
    }
    if remotes
        .values()
        .any(|remote| remote.fetch.is_some() || remote.push.is_some())
    {
        // git2 exposes refspec parsing only through persisted remote APIs. Stage
        // native validation elsewhere so an invalid spec cannot publish even a URL change.
        let temporary = tempfile::tempdir()?;
        let validation = Repository::init_bare(temporary.path())?;
        for (name, remote) in remotes {
            if let Some(fetch) = &remote.fetch {
                validation.remote_with_fetch(name, &remote.url, fetch)?;
            } else {
                validation.remote(name, &remote.url)?;
            }
            if let Some(push) = &remote.push {
                validation.remote_add_push(name, push)?;
            }
        }
    }
    let existing_remotes = repo.remotes()?;
    let existing_names: Vec<&str> = existing_remotes
        .iter()
        .filter_map(|r| r.ok().flatten())
        .collect();

    for (name, remote_config) in remotes {
        let config_path = repo.commondir().join("config");
        if existing_names.contains(&name.as_str()) {
            // The URL of an existing remote is left alone: replacing it discards what the user
            // may have set on purpose, so `remote_urls::resolve_all` asks before `apply` gets here.
        } else {
            // Create new remote
            let fetch = remote_config
                .fetch
                .clone()
                .unwrap_or_else(|| format!("+refs/heads/*:refs/remotes/{name}/*"));
            crate::document_edit::git::write(
                &config_path,
                std::collections::BTreeMap::from([
                    (
                        format!("remote.{name}.url"),
                        Some(remote_config.url.clone().into()),
                    ),
                    (format!("remote.{name}.fetch"), Some(fetch.into())),
                ]),
            )?;
            if verbose {
                verbose_line(format!("  Added remote {}", style::key(name)));
            }
        }

        if let Some(fetch) = &remote_config.fetch {
            let existing = repo.find_remote(name)?.fetch_refspecs()?;
            if existing.len() != 1 || existing.get(0)? != Some(fetch.as_str()) {
                let key = format!("remote.{name}.fetch");
                crate::document_edit::git::write(
                    &config_path,
                    std::collections::BTreeMap::from([(key, Some(fetch.clone().into()))]),
                )?;
            }
        }

        // Apply push refspec if specified (check if already present to be idempotent)
        if let Some(push) = &remote_config.push {
            let existing = repo.find_remote(name.as_str())?;
            let already_has = existing
                .push_refspecs()?
                .into_iter()
                .filter_map(|r| r.ok().flatten())
                .any(|r| r == push.as_str());
            drop(existing);
            if !already_has {
                let mut values = repo
                    .find_remote(name)?
                    .push_refspecs()?
                    .into_iter()
                    .map(|value| {
                        value?
                            .map(str::to_owned)
                            .ok_or_else(|| anyhow!("push refspec is not UTF-8"))
                    })
                    .collect::<Result<Vec<_>>>()?;
                values.push(push.clone());
                crate::document_edit::git::write(
                    &config_path,
                    std::collections::BTreeMap::from([(
                        format!("remote.{name}.push"),
                        Some(config::ConfigValue::Multiple(values)),
                    )]),
                )?;
            }
        }

        // Apply arbitrary extra config keys to the remote section
        if !remote_config.extras.is_empty() {
            for (key, value) in &remote_config.extras {
                let config_key = format!("remote.{name}.{key}");
                crate::document_edit::git::write(
                    &config_path,
                    std::collections::BTreeMap::from([(config_key, Some(value.clone().into()))]),
                )?;
            }
        }

        // Apply tagopt
        if let Some(tagopt) = &remote_config.tagopt {
            let config_key = format!("remote.{name}.tagopt");
            crate::document_edit::git::write(
                &config_path,
                std::collections::BTreeMap::from([(config_key, Some(tagopt.clone().into()))]),
            )?;
        }
    }

    Ok(())
}

fn validate_worktree_destination(base: &Path, admin: &Path, name: &str) -> Result<()> {
    use crate::overlays::mapping::physical;

    config::validate_worktree_name(name)?;
    // Existing aliases must not redirect otherwise-valid identifiers outside ownership.
    anyhow::ensure!(
        physical(&base.join(name))?.starts_with(physical(base)?)
            && physical(&admin.join("worktrees").join(name).join("config.worktree"))?
                .starts_with(physical(admin)?),
        "worktree '{name}' escapes its managed repository"
    );
    Ok(())
}

fn validate_worktree_paths(base: &Path, admin: &Path, config: &GitRepoConfig) -> Result<()> {
    config.validate_worktrees()?;
    for name in config.worktrees.iter().flat_map(|entries| entries.keys()) {
        validate_worktree_destination(base, admin, name)?;
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WorktreePresence {
    Missing,
    Valid,
    Broken,
}

pub(crate) fn worktree_presence(
    repo: &Repository,
    name: &str,
    path: &Path,
) -> Result<WorktreePresence> {
    let registered = match repo.find_worktree(name) {
        Ok(worktree) => Some(worktree),
        Err(error) if error.code() == git2::ErrorCode::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let present = match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    match (registered, present) {
        (None, false) => Ok(WorktreePresence::Missing),
        (Some(worktree), true) => {
            // Registration alone does not prove that the declared destination is its worktree.
            if worktree.validate().is_err()
                || !matches!((fs::canonicalize(worktree.path()), fs::canonicalize(path)), (Ok(a), Ok(b)) if a == b)
            {
                return Ok(WorktreePresence::Broken);
            }
            Ok(WorktreePresence::Valid)
        }
        _ => Ok(WorktreePresence::Broken),
    }
}

/// Ensure worktrees exist for a bare repository.
fn ensure_worktrees(
    repo: &Repository,
    base_path: &Path,
    config: &GitRepoConfig,
    verbose: bool,
) -> Result<()> {
    validate_worktree_paths(base_path, repo.path(), config)?;
    if config.worktree {
        validate_worktree_destination(base_path, repo.path(), &detect_default_branch(repo)?)?;
    }
    // Auto-create default branch worktree when worktree=true
    if config.worktree {
        let default_branch = detect_default_branch(repo)?;
        let wt_path = base_path.join(&default_branch);
        match worktree_presence(repo, &default_branch, &wt_path)? {
            WorktreePresence::Missing => {
                create_worktree(repo, &default_branch, &default_branch, &wt_path, verbose)?
            }
            WorktreePresence::Valid => {}
            WorktreePresence::Broken => anyhow::bail!(
                "worktree '{}' is obstructed or has an invalid registration",
                wt_path.display()
            ),
        }
    }

    // Create explicitly named worktrees
    if let Some(worktrees) = &config.worktrees {
        for (name, entry) in worktrees {
            let wt_path = base_path.join(name);
            match worktree_presence(repo, name, &wt_path)? {
                WorktreePresence::Missing => {
                    create_worktree(repo, name, &entry.branch, &wt_path, verbose)?
                }
                WorktreePresence::Valid => {}
                WorktreePresence::Broken => anyhow::bail!(
                    "worktree '{}' is obstructed or has an invalid registration",
                    wt_path.display()
                ),
            }

            // Apply per-worktree config if specified
            if let Some(ref wt_config) = entry.config {
                let wt_config_path = repo
                    .path()
                    .join("worktrees")
                    .join(name)
                    .join("config.worktree");
                // Only apply if the worktree directory exists (i.e. was created or already existed)
                if wt_config_path.parent().is_some_and(|p| p.exists()) {
                    apply_config_to_file(&wt_config_path, &wt_config.entries, verbose)?;
                }
            }
        }
    }

    Ok(())
}

/// Detect the default branch name from a repository's HEAD or remote refs.
///
/// `pub(crate)`: reused read-only by `status::git::inspect_declared` (#140)
/// to check the auto-created default-branch worktree's presence for a
/// declared (non-root) bare+worktree repository, without re-deriving the
/// same HEAD/`origin/HEAD`/main/master fallback chain.
pub(crate) fn detect_default_branch(repo: &Repository) -> Result<String> {
    // Try HEAD reference first
    if let Ok(head) = repo.head()
        && let Ok(name) = head.shorthand()
    {
        return Ok(name.to_string());
    }

    // For bare repos, try to read the symbolic ref from origin/HEAD
    if let Ok(reference) = repo.find_reference("refs/remotes/origin/HEAD")
        && let Ok(Some(target)) = reference.symbolic_target()
        && let Some(branch) = target.strip_prefix("refs/remotes/origin/")
    {
        return Ok(branch.to_string());
    }

    // Fallback to common defaults
    for candidate in &["main", "master"] {
        let refname = format!("refs/remotes/origin/{candidate}");
        if repo.find_reference(&refname).is_ok() {
            return Ok(candidate.to_string());
        }
    }

    Ok("main".to_string())
}

/// Create a single worktree from a branch.
fn create_worktree(
    repo: &Repository,
    name: &str,
    branch: &str,
    wt_path: &Path,
    verbose: bool,
) -> Result<()> {
    // Try to find the branch as a local branch first, then as a remote tracking branch
    let reference = if let Ok(branch_ref) = repo.find_branch(branch, git2::BranchType::Local) {
        Some(branch_ref.into_reference())
    } else {
        let remote_ref = format!("refs/remotes/origin/{branch}");
        if let Ok(reference) = repo.find_reference(&remote_ref) {
            // `ensure_upstreams` sets the upstream, for new and existing branches alike.
            let commit = reference.peel_to_commit()?;
            let local_branch = repo.branch(branch, &commit, false)?;
            Some(local_branch.into_reference())
        } else {
            None
        }
    };

    if let Some(reference) = reference {
        let mut opts = git2::WorktreeAddOptions::new();
        opts.reference(Some(&reference));
        repo.worktree(name, wt_path, Some(&opts)).with_context(|| {
            format!(
                "failed to create worktree '{name}' at {}",
                wt_path.display()
            )
        })?;
        if verbose {
            verbose_line(format!(
                "  Created worktree {} at {} (branch: {})",
                style::key(name),
                style::path(wt_path.display()),
                style::key(branch)
            ));
        }
    } else {
        bail!("branch '{branch}' not found for worktree '{name}'");
    }

    Ok(())
}

/// Make declared worktree branches track their `origin` counterpart.
///
/// Runs on every apply, so worktrees created without an upstream are repaired too.
fn ensure_upstreams(repo: &Repository, config: &GitRepoConfig, verbose: bool) -> Result<()> {
    // Several worktree names may declare one branch, and a sorted set keeps the report stable.
    let mut branches: BTreeSet<String> = config
        .worktrees
        .iter()
        .flat_map(|worktrees| worktrees.values())
        .map(|entry| entry.branch.clone())
        .collect();
    if config.worktree {
        branches.insert(detect_default_branch(repo)?);
    }
    if branches.is_empty() {
        return Ok(());
    }

    let config_path = repo.commondir().join("config");
    // The file was just rewritten as text; the repository's own handle can serve a stale copy.
    let fresh = Repository::open_bare(repo.path())?;
    let live = fresh.config()?;
    let mut edits = BTreeMap::new();
    let mut tracked = Vec::new();
    for branch in branches {
        // Without a remote-tracking branch, an upstream would point at nothing.
        if !reference_exists(repo, &format!("refs/heads/{branch}"))?
            || !reference_exists(repo, &format!("refs/remotes/origin/{branch}"))?
        {
            continue;
        }
        let remote = format!("branch.{branch}.remote");
        let merge = format!("branch.{branch}.merge");
        // Resolving the upstream would fail once its remote branch is deleted, and the user's
        // choice would be overwritten; the settings themselves show that one was made.
        if config_key_exists(&live, &remote)? || config_key_exists(&live, &merge)? {
            continue;
        }
        edits.insert(remote, Some("origin".into()));
        edits.insert(merge, Some(format!("refs/heads/{branch}").into()));
        tracked.push(branch);
    }
    if edits.is_empty() {
        return Ok(());
    }
    crate::document_edit::git::write(&config_path, edits)
        .context("failed to set the upstream of worktree branches")?;
    if verbose {
        for branch in tracked {
            verbose_line(format!(
                "  Set upstream of {} to {}",
                style::key(&branch),
                style::key(format!("origin/{branch}"))
            ));
        }
    }
    Ok(())
}

fn reference_exists(repo: &Repository, name: &str) -> Result<bool> {
    match repo.find_reference(name) {
        Ok(_) => Ok(true),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn config_key_exists(config: &git2::Config, key: &str) -> Result<bool> {
    match config.get_entry(key) {
        Ok(_) => Ok(true),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Apply arbitrary git config entries to a repository.
fn apply_git_config<V: Clone + Into<config::ConfigValue>>(
    repo: &Repository,
    entries: &HashMap<String, V>,
    verbose: bool,
) -> Result<()> {
    // A repository config handle includes global files; only edit the shared local file.
    crate::document_edit::git::write(
        &repo.commondir().join("config"),
        entries
            .iter()
            .map(|(key, value)| (key.clone(), Some(value.clone().into())))
            .collect(),
    )?;
    if verbose {
        let mut keys: Vec<_> = entries.keys().collect();
        keys.sort();
        for key in keys {
            let value: config::ConfigValue = entries[key].clone().into();
            verbose_line(set_line(key, &value.to_string(), None));
        }
    }
    Ok(())
}

/// Apply git config entries to a `config.worktree` file at the given path.
///
/// Edits selected entries without reformatting the file. Used for the bare repository's own
/// `.git/config.worktree` and for per-worktree files under
/// `.git/worktrees/<name>/config.worktree`.
fn apply_config_to_file<V: Clone + Into<config::ConfigValue>>(
    path: &Path,
    entries: &HashMap<String, V>,
    verbose: bool,
) -> Result<()> {
    let edits = entries
        .iter()
        .map(|(key, value)| (key.clone(), Some(value.clone().into())))
        .collect();
    crate::document_edit::git::write(path, edits)?;
    if verbose {
        let mut keys: Vec<_> = entries.keys().collect();
        keys.sort();
        for key in keys {
            let value: config::ConfigValue = entries[key].clone().into();
            verbose_line(set_line(key, &value.to_string(), Some(path)));
        }
    }
    Ok(())
}

/// Apply auto-managed worktree config entries for bare repos.
///
/// When `per_worktree_config` is enabled:
/// - Writes `core.bare = false` and `extensions.worktreeConfig = true` to
///   `.git/config` (shared config).
/// - Writes `core.bare = true` to `.git/config.worktree` (bare repo's own
///   worktree config).
/// - Writes any additional user-specified entries from `worktree_config`
///   to `.git/config.worktree`.
fn apply_per_worktree_config(
    repo: &Repository,
    config: &GitRepoConfig,
    verbose: bool,
) -> Result<()> {
    if !config.per_worktree_config {
        return Ok(());
    }

    // Auto-managed shared config entries
    let mut shared = std::collections::BTreeMap::from([(
        "extensions.worktreeConfig".into(),
        Some("true".to_owned().into()),
    )]);
    if verbose {
        verbose_line(set_line("extensions.worktreeConfig", "true", None));
    }

    let is_bare = config.worktree || config.worktrees.is_some();
    if is_bare {
        shared.insert("core.bare".into(), Some("false".to_owned().into()));
        if verbose {
            verbose_line(set_line("core.bare", "false", None));
        }
    }
    crate::document_edit::git::write(&repo.commondir().join("config"), shared)?;

    // Auto-managed + user entries in config.worktree
    let wt_config_path = repo.path().join("config.worktree");
    if is_bare {
        let mut auto_entries = HashMap::new();
        auto_entries.insert("core.bare".to_string(), "true".to_string());
        apply_config_to_file(&wt_config_path, &auto_entries, verbose)?;
    }

    // Additional user-specified worktree config entries
    if let Some(ref wt_config) = config.worktree_config {
        apply_config_to_file(&wt_config_path, &wt_config.entries, verbose)?;
    }

    Ok(())
}

static CLONE_PROGRESS_STYLE: LazyLock<ProgressStyle> = LazyLock::new(|| {
    // The padded prefix aligns concurrent bars; `wide_msg` is cut to the terminal width, since
    // a wrapped line makes indicatif miscount rows and leave stale bars behind.
    ProgressStyle::with_template("{spinner:.cyan} {prefix:<28} {bar:20.green/blue} {wide_msg:.dim}")
        .expect("static progress template must be valid")
        .tick_chars(style::TICK_CHARS_BRAILLE_4_6_DOWN.as_str())
        .progress_chars(style::THIN_PROGRESS.as_str())
});

/// Credential-enabled `RemoteCallbacks` shared by every git2 network
/// operation (clone and source-repository fetch/push): a fresh
/// `git2::Config::open_default()` per call so the system/global credential
/// helpers are always read from their current on-disk state.
pub(crate) fn remote_callbacks<'cb>() -> Result<git2::RemoteCallbacks<'cb>> {
    let mut cb = git2::RemoteCallbacks::new();
    let git_config = git2::Config::open_default()?;
    let mut ch = CredentialHandler::new(git_config);
    cb.credentials(move |url, username, allowed| {
        // Credential helpers may fall back to terminal username/password prompts.
        let _pause =
            ui::progress::pause().map_err(|error| git2::Error::from_str(&error.to_string()))?;
        ch.try_next_credential(url, username, allowed)
    });
    Ok(cb)
}

fn clone(
    url: &str,
    dst: &Path,
    branch: Option<&str>,
    bare: bool,
    recurse_submodules: bool,
    progress: &Sender<CloneMessage>,
) -> Result<Repository> {
    let mut cb = remote_callbacks()?;
    cb.transfer_progress(|stats| {
        let stats = CloneStats::from(stats);
        // Ignore send errors (receiver may have dropped)
        let _ = progress.blocking_send(CloneMessage::Stats(stats));
        true
    });

    let mut co = git2::build::CheckoutBuilder::new();
    co.progress(|path, cur, total| {
        let prog = CloneProgress {
            path: path.map(|p| p.to_path_buf()),
            current: cur,
            total,
        };
        let _ = progress.blocking_send(CloneMessage::Progress(prog));
    });

    // Clone the repository
    let mut fo = git2::FetchOptions::new();
    fo.remote_callbacks(cb)
        .download_tags(git2::AutotagOption::All)
        .update_fetchhead(true);

    let mut builder = git2::build::RepoBuilder::new();
    builder.fetch_options(fo);

    if bare {
        builder.bare(true);
    } else {
        builder.with_checkout(co);
    }

    if let Some(branch) = branch {
        builder.branch(branch);
    }

    // The library message is what tells a refused key from a dropped connection.
    let repo = builder
        .clone(url, dst)
        .map_err(|error| network_error("cannot fetch from", url, &error))?;

    // Recurse submodules if requested (only for non-bare repos)
    if recurse_submodules && !bare {
        update_submodules(&repo)?;
    }

    Ok(repo)
}

fn update_submodules(repo: &Repository) -> Result<()> {
    for mut submodule in repo
        .submodules()
        .map_err(|error| operation_error("failed to list submodules", error))?
    {
        // Nested transports need the same credential helpers and prompt handling as the root clone.
        let mut fetch = git2::FetchOptions::new();
        fetch.remote_callbacks(remote_callbacks()?);
        let mut options = git2::SubmoduleUpdateOptions::new();
        options.fetch(fetch);
        submodule
            .update(true, Some(&mut options))
            .map_err(|error| operation_error("failed to initialize submodule", error))?;
        let child = submodule
            .open()
            .map_err(|error| operation_error("failed to open submodule", error))?;
        // libgit2 updates only one level; descendants become discoverable after their parent checkout.
        update_submodules(&child)?;
    }
    Ok(())
}

#[derive(Debug, Default)]
struct CloneStats {
    total_objects: usize,
    indexed_objects: usize,
    received_objects: usize,
    total_deltas: usize,
    indexed_deltas: usize,
    received_bytes: usize,
}

impl From<Progress<'_>> for CloneStats {
    fn from(stats: Progress) -> Self {
        Self {
            total_objects: stats.total_objects(),
            indexed_objects: stats.indexed_objects(),
            received_objects: stats.received_objects(),
            total_deltas: stats.total_deltas(),
            indexed_deltas: stats.indexed_deltas(),
            received_bytes: stats.received_bytes(),
        }
    }
}

#[derive(Debug, Default)]
struct CloneProgress {
    total: usize,
    current: usize,
    path: Option<PathBuf>,
}

#[derive(Debug)]
enum CloneMessage {
    Stats(CloneStats),
    Progress(CloneProgress),
}

#[derive(Debug, Default)]
struct CloneState {
    stats: CloneStats,
    progress: CloneProgress,
}

impl CloneState {
    fn update_bar(&self, bar: &ProgressBar) -> Result<()> {
        let stats = &self.stats;
        if stats.total_objects == 0 {
            return Ok(());
        }
        let network_pct = (100 * stats.received_objects) / stats.total_objects;
        let index_pct = (100 * stats.indexed_objects) / stats.total_objects;
        let co_pct = (100 * self.progress.current)
            .checked_div(self.progress.total)
            .unwrap_or(0);
        bar.set_length(u64::try_from(stats.total_objects)?);
        bar.set_position(u64::try_from(stats.indexed_objects)?);
        let kbytes = stats.received_bytes / 1024;
        if stats.received_objects == stats.total_objects {
            bar.set_message(format!(
                "Resolving deltas {}/{}",
                stats.indexed_deltas, stats.total_deltas
            ));
        } else {
            bar.set_message(format!(
                "net {:3}% ({:4} kb, {:5}/{:5})  /  idx {:3}% ({:5}/{:5})  \
                    /  chk {:3}% ({:4}/{:4}) {}",
                network_pct,
                kbytes,
                stats.received_objects,
                stats.total_objects,
                index_pct,
                stats.indexed_objects,
                stats.total_objects,
                co_pct,
                self.progress.current,
                self.progress.total,
                self.progress
                    .path
                    .as_ref()
                    .map(|s| crate::utils::short_path(&s.to_string_lossy()))
                    .unwrap_or_default()
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// Create a source git repo with an initial commit and a branch for testing.
    fn create_source_repo() -> (TempDir, Repository) {
        let td = TempDir::new().unwrap();
        let repo = Repository::init(td.path()).unwrap();

        // Configure committer identity for the test repo
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "test@test.com").unwrap();
        drop(cfg);

        // Create initial commit on main
        let sig = git2::Signature::now("Test", "test@test.com").unwrap();
        fs::write(td.path().join("README.md"), "# Test").unwrap();
        let commit_id = {
            let mut index = repo.index().unwrap();
            index
                .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            index.write().unwrap();
            let tree_id = index.write_tree().unwrap();
            let tree = repo.find_tree(tree_id).unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
                .unwrap()
        };

        // Rename default branch to "main"
        {
            let mut head = repo.find_branch("master", git2::BranchType::Local);
            if head.is_err() {
                head = repo.find_branch("main", git2::BranchType::Local);
            }
            if let Ok(mut branch) = head {
                let _ = branch.rename("main", true);
            }
        }

        // Create a "develop" branch
        {
            let commit = repo.find_commit(commit_id).unwrap();
            repo.branch("develop", &commit, false).unwrap();
        }

        (td, repo)
    }

    #[test]
    fn worktree_presence_distinguishes_valid_obstructed_and_stale_paths() {
        let (_source, repo) = create_source_repo();
        let target = TempDir::new().unwrap();
        let path = target.path().join("development");
        assert_eq!(
            worktree_presence(&repo, "development", &path).unwrap(),
            WorktreePresence::Missing
        );
        fs::create_dir(&path).unwrap();
        assert_eq!(
            worktree_presence(&repo, "development", &path).unwrap(),
            WorktreePresence::Broken
        );
        fs::remove_dir(&path).unwrap();
        create_worktree(&repo, "development", "develop", &path, false).unwrap();
        assert_eq!(
            worktree_presence(&repo, "development", &path).unwrap(),
            WorktreePresence::Valid
        );
        fs::remove_dir_all(&path).unwrap();
        assert_eq!(
            worktree_presence(&repo, "development", &path).unwrap(),
            WorktreePresence::Broken
        );
    }

    #[rstest::rstest]
    #[case("")]
    #[case("..")]
    #[case("../external")]
    #[case("/external")]
    #[case("nested/name")]
    #[case("nested\\name")]
    #[case(".git")]
    fn invalid_worktree_names_fail_before_creating_any_worktrees(#[case] name: &str) {
        let td = TempDir::new().unwrap();
        let repo = Repository::init_bare(td.path().join(".git")).unwrap();
        let mut config = git_config("unused");
        config.worktrees = Some(HashMap::from([(
            name.into(),
            config::WorktreeEntry {
                branch: "main".into(),
                config: None,
            },
        )]));
        let error = ensure_worktrees(&repo, td.path(), &config, false).unwrap_err();
        assert!(error.to_string().contains("invalid worktree name"));
        assert!(repo.worktrees().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn worktree_config_aliases_cannot_write_outside_git_administration() {
        let td = TempDir::new().unwrap();
        let external = TempDir::new().unwrap();
        let repo = Repository::init_bare(td.path().join(".git")).unwrap();
        fs::create_dir_all(repo.path().join("worktrees")).unwrap();
        std::os::unix::fs::symlink(external.path(), repo.path().join("worktrees/development"))
            .unwrap();
        let mut config = git_config("unused");
        config.worktrees = Some(HashMap::from([(
            "development".into(),
            config::WorktreeEntry {
                branch: "main".into(),
                config: Some(config::GitConfig {
                    entries: HashMap::from([("user.name".into(), "changed".into())]),
                }),
            },
        )]));
        assert!(ensure_worktrees(&repo, td.path(), &config, false).is_err());
        assert!(!external.path().join("config.worktree").exists());
    }

    #[test]
    fn ensure_remotes_creates_missing_remote_with_configured_url() {
        let (_td, repo) = create_source_repo();
        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            config::RemoteConfig {
                url: "https://github.com/upstream/repo.git".to_string(),
                fetch: Some("+refs/heads/*:refs/remotes/upstream/*".to_string()),
                push: None,
                tagopt: None,
                extras: HashMap::new(),
            },
        );

        ensure_remotes(&repo, &remotes, false).unwrap();

        let remote = repo.find_remote("upstream").unwrap();
        assert_eq!(
            remote.url().unwrap(),
            "https://github.com/upstream/repo.git"
        );
    }

    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    fn explicit_fetch_replaces_existing_values_and_remains_idempotent(#[case] existing: bool) {
        let (_td, repo) = create_source_repo();
        if existing {
            repo.remote("managed", "https://example.com/old.git")
                .unwrap();
            repo.remote_add_fetch("managed", "+refs/tags/*:refs/tags/*")
                .unwrap();
        }
        let fetch = "+refs/heads/main:refs/remotes/managed/main";
        let push = "refs/heads/main:refs/heads/main";
        let mut remotes = HashMap::from([(
            "managed".to_owned(),
            config::RemoteConfig {
                url: "https://example.com/new.git".to_owned(),
                fetch: Some(fetch.to_owned()),
                push: Some(push.to_owned()),
                tagopt: None,
                extras: HashMap::new(),
            },
        )]);
        for _ in 0..2 {
            ensure_remotes(&repo, &remotes, false).unwrap();
            let remote = repo.find_remote("managed").unwrap();
            // A created remote takes the declared URL; an existing one keeps its own.
            assert_eq!(
                remote.url().unwrap(),
                if existing {
                    "https://example.com/old.git"
                } else {
                    "https://example.com/new.git"
                }
            );
            assert_eq!(
                remote
                    .fetch_refspecs()
                    .unwrap()
                    .iter()
                    .map(|value| value.unwrap())
                    .collect::<Vec<_>>(),
                vec![Some(fetch)]
            );
            assert_eq!(
                remote
                    .push_refspecs()
                    .unwrap()
                    .iter()
                    .map(|value| value.unwrap())
                    .collect::<Vec<_>>(),
                vec![Some(push)]
            );
        }
        remotes.get_mut("managed").unwrap().fetch = None;
        ensure_remotes(&repo, &remotes, false).unwrap();
        assert_eq!(
            repo.find_remote("managed")
                .unwrap()
                .fetch_refspecs()
                .unwrap()
                .iter()
                .map(|value| value.unwrap())
                .collect::<Vec<_>>(),
            vec![Some(fetch)]
        );
    }

    #[rstest::rstest]
    #[case(Some("+refs/heads/*:refs/remotes/managed/main"), None)]
    #[case(Some("refs/heads/main:refs/remotes/bad name"), None)]
    #[case(None, Some("refs/heads/*:refs/heads/main"))]
    #[case(None, Some("refs/heads/main:refs/heads/bad name"))]
    fn invalid_remote_refspecs_leave_all_config_bytes_unchanged(
        #[case] fetch: Option<&str>,
        #[case] push: Option<&str>,
        #[values(false, true)] existing: bool,
    ) {
        let (_td, repo) = create_source_repo();
        if existing {
            repo.remote("managed", "https://example.com/old.git")
                .unwrap();
        }
        let valid = config::RemoteConfig {
            url: "https://example.com/new.git".into(),
            fetch: Some("+refs/heads/*:refs/remotes/managed/*".into()),
            push: Some("refs/heads/main:refs/heads/main".into()),
            tagopt: Some("--tags".into()),
            extras: HashMap::from([("prune".into(), "true".into())]),
        };
        let mut invalid = valid.clone();
        if let Some(fetch) = fetch {
            invalid.fetch = Some(fetch.into());
        }
        if let Some(push) = push {
            invalid.push = Some(push.into());
        }
        // A bad declaration must also prevent publication of other valid remotes.
        let remotes = HashMap::from([("managed".into(), invalid), ("other".into(), valid)]);
        let path = repo.commondir().join("config");
        let before = fs::read(&path).unwrap();

        assert!(ensure_remotes(&repo, &remotes, false).is_err());
        assert_eq!(fs::read(path).unwrap(), before);
    }

    #[test]
    fn ensure_remotes_keeps_the_url_of_an_existing_remote_that_differs() {
        let (_td, repo) = create_source_repo();

        // Add a remote manually
        repo.remote("upstream", "https://old.example.com/repo.git")
            .unwrap();

        // Now ensure with a new URL
        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            config::RemoteConfig {
                url: "https://new-url.com/repo.git".to_string(),
                fetch: None,
                push: None,
                tagopt: None,
                extras: HashMap::new(),
            },
        );

        ensure_remotes(&repo, &remotes, false).unwrap();

        // The config is rewritten as text; libgit2 keeps serving its cached copy on
        // Windows when size and mtime look unchanged, so read it through a fresh handle.
        let repo = Repository::open(repo.workdir().unwrap()).unwrap();
        let remote = repo.find_remote("upstream").unwrap();
        // Only the user's answer to the prompt may replace it.
        assert_eq!(remote.url().unwrap(), "https://old.example.com/repo.git");
    }

    #[test]
    fn ensure_remotes_applies_extra_config_keys_and_tagopt_on_create() {
        let (_td, repo) = create_source_repo();
        let mut extras = HashMap::new();
        extras.insert("dmb-hierarchical".to_string(), "true".to_string());

        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            config::RemoteConfig {
                url: "https://github.com/upstream/repo.git".to_string(),
                fetch: None,
                push: None,
                tagopt: Some("--tags".to_string()),
                extras,
            },
        );

        ensure_remotes(&repo, &remotes, false).unwrap();

        let cfg = repo.config().unwrap();
        assert_eq!(
            cfg.get_string("remote.upstream.dmb-hierarchical").unwrap(),
            "true"
        );
        assert_eq!(cfg.get_string("remote.upstream.tagopt").unwrap(), "--tags");
    }

    #[test]
    fn ensure_remotes_running_twice_does_not_duplicate_remote() {
        let (_td, repo) = create_source_repo();
        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            config::RemoteConfig {
                url: "https://github.com/upstream/repo.git".to_string(),
                fetch: None,
                push: None,
                tagopt: None,
                extras: HashMap::new(),
            },
        );

        // Run twice — should not fail
        ensure_remotes(&repo, &remotes, false).unwrap();
        ensure_remotes(&repo, &remotes, false).unwrap();

        let all_remotes = repo.remotes().unwrap();
        let remote_names: Vec<&str> = all_remotes
            .iter()
            .filter_map(|r| r.ok().flatten())
            .collect();
        assert_eq!(remote_names.iter().filter(|n| **n == "upstream").count(), 1);
    }

    #[test]
    fn apply_git_config_writes_provided_entries() {
        let (_td, repo) = create_source_repo();
        let mut entries = HashMap::new();
        entries.insert("user.email".to_string(), "work@example.com".to_string());
        entries.insert("core.autocrlf".to_string(), "true".to_string());

        apply_git_config(&repo, &entries, false).unwrap();

        let cfg = repo.config().unwrap();
        assert_eq!(cfg.get_string("user.email").unwrap(), "work@example.com");
        assert_eq!(cfg.get_string("core.autocrlf").unwrap(), "true");
    }

    #[test]
    fn apply_git_config_running_twice_keeps_same_value() {
        let (_td, repo) = create_source_repo();
        let mut entries = HashMap::new();
        entries.insert("user.email".to_string(), "work@example.com".to_string());

        apply_git_config(&repo, &entries, false).unwrap();
        apply_git_config(&repo, &entries, false).unwrap();

        let cfg = repo.config().unwrap();
        assert_eq!(cfg.get_string("user.email").unwrap(), "work@example.com");
    }

    #[test]
    fn checkout_ref_annotated_tag_moves_head_to_tagged_commit() {
        let (td, repo) = create_source_repo();
        let sig = git2::Signature::now("Test", "test@test.com").unwrap();

        // Create a second commit
        fs::write(td.path().join("file.txt"), "content").unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        let commit2 = repo
            .commit(Some("HEAD"), &sig, &sig, "second", &tree, &[&head])
            .unwrap();

        // Tag the first commit
        let first_commit = head;
        repo.tag(
            "v1.0.0",
            first_commit.as_object(),
            &sig,
            "release v1.0.0",
            false,
        )
        .unwrap();

        // We are on second commit now
        assert_eq!(repo.head().unwrap().peel_to_commit().unwrap().id(), commit2);

        // Checkout the tag
        let config = GitRepoConfig {
            tag: Some("v1.0.0".to_string()),
            ..Default::default()
        };
        checkout_ref(&repo, &config).unwrap();

        assert_eq!(
            repo.head().unwrap().peel_to_commit().unwrap().id(),
            first_commit.id()
        );
    }

    #[test]
    fn checkout_ref_rev_moves_head_to_specified_commit() {
        let (td, repo) = create_source_repo();
        let sig = git2::Signature::now("Test", "test@test.com").unwrap();

        let first_commit_id = repo.head().unwrap().peel_to_commit().unwrap().id();

        // Create a second commit
        fs::write(td.path().join("file.txt"), "content").unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let head = repo.find_commit(first_commit_id).unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "second", &tree, &[&head])
            .unwrap();

        // Checkout the first commit by rev
        let config = GitRepoConfig {
            rev: Some(first_commit_id.to_string()),
            ..Default::default()
        };
        checkout_ref(&repo, &config).unwrap();

        assert_eq!(
            repo.head().unwrap().peel_to_commit().unwrap().id(),
            first_commit_id
        );
    }

    #[rstest::rstest]
    #[case(true)]
    #[case(false)]
    fn checkout_ref_preserves_ignored_obstructions_and_repository_state(#[case] tag: bool) {
        let (td, repo) = create_source_repo();
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        let mut tree = repo.treebuilder(Some(&head.tree().unwrap())).unwrap();
        tree.insert("private", repo.blob(b"incoming").unwrap(), 0o100644)
            .unwrap();
        let tree = repo.find_tree(tree.write().unwrap()).unwrap();
        let sig = git2::Signature::now("Test", "test@test.com").unwrap();
        // Build an incoming revision without touching the current worktree or index.
        let incoming = repo
            .commit(None, &sig, &sig, "incoming", &tree, &[&head])
            .unwrap();
        repo.tag_lightweight(
            "incoming",
            repo.find_commit(incoming).unwrap().as_object(),
            false,
        )
        .unwrap();
        fs::write(repo.path().join("info/exclude"), "private\n").unwrap();
        fs::write(td.path().join("private"), "irreplaceable").unwrap();
        let index = fs::read(repo.path().join("index")).unwrap();
        let mut config: GitRepoConfig = serde_json::from_str("\"unused\"").unwrap();
        if tag {
            config.tag = Some("incoming".into());
        } else {
            config.rev = Some(incoming.to_string());
        }

        assert!(checkout_ref(&repo, &config).is_err());
        assert_eq!(
            fs::read(td.path().join("private")).unwrap(),
            b"irreplaceable"
        );
        assert_eq!(repo.head().unwrap().target(), Some(head.id()));
        assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
    }

    #[test]
    fn ensure_worktrees_creates_default_branch_worktree_when_enabled() {
        let (source_td, _source_repo) = create_source_repo();

        // Clone as bare
        let dest_td = TempDir::new().unwrap();
        let bare_path = dest_td.path().join("repo.git");
        let bare_repo = Repository::clone(source_td.path().to_str().unwrap(), &bare_path).unwrap();
        // Convert to bare for the test by opening as bare
        drop(bare_repo);

        // Re-init as bare clone properly
        let bare_path = dest_td.path().join("bare.git");
        let mut builder = git2::build::RepoBuilder::new();
        builder.bare(true);
        let bare_repo = builder
            .clone(source_td.path().to_str().unwrap(), &bare_path)
            .unwrap();

        let base_path = dest_td.path().join("worktree-base");
        fs::create_dir_all(&base_path).unwrap();
        let config = GitRepoConfig {
            worktree: true,
            per_worktree_config: true,
            ..Default::default()
        };

        let wt_base = bare_path.parent().unwrap();
        ensure_worktrees(&bare_repo, wt_base, &config, false).unwrap();

        // The default branch worktree should exist
        let main_wt = wt_base.join("main");
        assert!(
            main_wt.exists(),
            "Default branch worktree should be created"
        );
        assert!(
            main_wt.join("README.md").exists(),
            "Worktree should contain repo files"
        );
    }

    #[test]
    fn ensure_worktrees_creates_explicitly_named_worktree_alongside_default() {
        let (source_td, _source_repo) = create_source_repo();

        let dest_td = TempDir::new().unwrap();
        let bare_path = dest_td.path().join("bare.git");
        let mut builder = git2::build::RepoBuilder::new();
        builder.bare(true);
        let bare_repo = builder
            .clone(source_td.path().to_str().unwrap(), &bare_path)
            .unwrap();

        let mut worktrees = HashMap::new();
        worktrees.insert(
            "dev".to_string(),
            config::WorktreeEntry {
                branch: "develop".to_string(),
                config: None,
            },
        );

        let config = GitRepoConfig {
            worktree: true,
            per_worktree_config: true,
            worktrees: Some(worktrees),
            ..Default::default()
        };

        let wt_base = bare_path.parent().unwrap();
        ensure_worktrees(&bare_repo, wt_base, &config, false).unwrap();

        // Both main and dev worktrees should exist
        assert!(wt_base.join("main").exists());
        assert!(wt_base.join("dev").exists());
        assert!(wt_base.join("dev").join("README.md").exists());
    }

    #[test]
    fn ensure_worktrees_running_twice_keeps_default_worktree() {
        let (source_td, _source_repo) = create_source_repo();

        let dest_td = TempDir::new().unwrap();
        let bare_path = dest_td.path().join("bare.git");
        let mut builder = git2::build::RepoBuilder::new();
        builder.bare(true);
        let bare_repo = builder
            .clone(source_td.path().to_str().unwrap(), &bare_path)
            .unwrap();

        let config = GitRepoConfig {
            worktree: true,
            per_worktree_config: true,
            ..Default::default()
        };

        let wt_base = bare_path.parent().unwrap();
        ensure_worktrees(&bare_repo, wt_base, &config, false).unwrap();
        // Second call should succeed without errors
        ensure_worktrees(&bare_repo, wt_base, &config, false).unwrap();

        assert!(wt_base.join("main").exists());
    }

    /// A bare clone at `<dir>/.git`, declared with `main` and a `feature/x` worktree.
    fn worktree_clone() -> (TempDir, TempDir, GitRepoConfig) {
        let (source_td, source_repo) = create_source_repo();
        let commit = source_repo.head().unwrap().peel_to_commit().unwrap();
        source_repo.branch("feature/x", &commit, false).unwrap();
        let dest_td = TempDir::new().unwrap();
        git2::build::RepoBuilder::new()
            .bare(true)
            .clone(
                source_td.path().to_str().unwrap(),
                &dest_td.path().join(".git"),
            )
            .unwrap();
        let config = GitRepoConfig {
            worktree: true,
            per_worktree_config: true,
            worktrees: Some(HashMap::from([(
                "feature".into(),
                config::WorktreeEntry {
                    branch: "feature/x".into(),
                    config: None,
                },
            )])),
            ..Default::default()
        };
        (source_td, dest_td, config)
    }

    fn apply_settings(base: &Path, config: &GitRepoConfig) {
        apply_repository_settings(&base.join(".git"), base, config, "ov", false, false).unwrap();
    }

    fn upstream(base: &Path, branch: &str) -> Option<String> {
        // A fresh handle avoids configuration cached before the last edit.
        let repo = Repository::open_bare(base.join(".git")).unwrap();
        let branch = repo.find_branch(branch, git2::BranchType::Local).unwrap();
        let upstream = branch.upstream().ok()?;
        Some(upstream.name().unwrap().unwrap().to_owned())
    }

    fn edit_config(base: &Path, edits: &[(&str, Option<&str>)]) {
        crate::document_edit::git::write(
            &base.join(".git/config"),
            edits
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.map(Into::into)))
                .collect(),
        )
        .unwrap();
    }

    fn config_value(base: &Path, key: &str) -> Option<String> {
        git2::Config::open(&base.join(".git/config"))
            .unwrap()
            .get_string(key)
            .ok()
    }

    #[test]
    fn declared_worktree_branches_track_origin_after_a_fresh_clone() {
        let (_source, dest, config) = worktree_clone();
        apply_settings(dest.path(), &config);
        assert_eq!(upstream(dest.path(), "main").unwrap(), "origin/main");
        assert_eq!(
            upstream(dest.path(), "feature/x").unwrap(),
            "origin/feature/x"
        );
    }

    #[test]
    fn applying_again_restores_missing_upstreams_of_existing_worktrees() {
        let (_source, dest, config) = worktree_clone();
        apply_settings(dest.path(), &config);
        for branch in ["main", "feature/x"] {
            edit_config(
                dest.path(),
                &[
                    (&format!("branch.{branch}.remote"), None),
                    (&format!("branch.{branch}.merge"), None),
                ],
            );
            assert_eq!(upstream(dest.path(), branch), None);
        }
        apply_settings(dest.path(), &config);
        assert_eq!(upstream(dest.path(), "main").unwrap(), "origin/main");
        assert_eq!(
            upstream(dest.path(), "feature/x").unwrap(),
            "origin/feature/x"
        );
        let settled = fs::read(dest.path().join(".git/config")).unwrap();
        apply_settings(dest.path(), &config);
        assert_eq!(
            fs::read(dest.path().join(".git/config")).unwrap(),
            settled,
            "an apply with nothing to repair must not rewrite the configuration"
        );
    }

    #[rstest::rstest]
    #[case::another_branch("refs/heads/develop")]
    #[case::deleted_remote_branch("refs/heads/gone")]
    fn an_existing_upstream_is_kept(#[case] merge: &str) {
        let (_source, dest, config) = worktree_clone();
        apply_settings(dest.path(), &config);
        edit_config(dest.path(), &[("branch.main.merge", Some(merge))]);
        apply_settings(dest.path(), &config);
        assert_eq!(
            config_value(dest.path(), "branch.main.merge").as_deref(),
            Some(merge)
        );
    }

    #[test]
    fn a_branch_missing_from_origin_gets_no_upstream() {
        let (_source, dest, mut config) = worktree_clone();
        let repo = Repository::open_bare(dest.path().join(".git")).unwrap();
        let commit = repo.head().unwrap().peel_to_commit().unwrap();
        repo.branch("local", &commit, false).unwrap();
        config.worktrees.as_mut().unwrap().insert(
            "local".into(),
            config::WorktreeEntry {
                branch: "local".into(),
                config: None,
            },
        );
        apply_settings(dest.path(), &config);
        assert!(dest.path().join("local").exists());
        assert_eq!(config_value(dest.path(), "branch.local.remote"), None);
        assert_eq!(config_value(dest.path(), "branch.local.merge"), None);
    }

    #[test]
    fn an_upstream_declared_in_the_overlay_is_not_replaced() {
        let (_source, dest, mut config) = worktree_clone();
        config.config = Some(config::GitConfig {
            entries: HashMap::from([
                ("branch.feature/x.remote".into(), "origin".into()),
                ("branch.feature/x.merge".into(), "refs/heads/main".into()),
            ]),
        });
        apply_settings(dest.path(), &config);
        assert_eq!(upstream(dest.path(), "feature/x").unwrap(), "origin/main");
    }

    #[test]
    fn detect_default_branch_reads_current_head_branch_name() {
        let (_td, repo) = create_source_repo();
        let branch = detect_default_branch(&repo).unwrap();
        assert_eq!(branch, "main");
    }

    #[test]
    fn progress_names_use_the_destination_instead_of_the_url() {
        let action = EnsureGitRepository::new(
            PathBuf::from("test"),
            GitRepoConfig {
                url: "https://github.com/user/my-repo.git".to_string(),
                ..Default::default()
            },
            "test-overlay".to_string(),
        );
        assert_eq!(action.short_name(), "test");
    }

    #[test]
    fn progress_names_do_not_depend_on_transport_spelling() {
        let action = EnsureGitRepository::new(
            PathBuf::from("test"),
            GitRepoConfig {
                url: "https://github.com/user/my-repo".to_string(),
                ..Default::default()
            },
            "test-overlay".to_string(),
        );
        assert_eq!(action.short_name(), "test");
    }

    #[test]
    fn apply_per_worktree_config_sets_auto_managed_entries_for_bare_repo() {
        let (source_td, _source_repo) = create_source_repo();

        let dest_td = TempDir::new().unwrap();
        let bare_path = dest_td.path().join("bare.git");
        let mut builder = git2::build::RepoBuilder::new();
        builder.bare(true);
        let bare_repo = builder
            .clone(source_td.path().to_str().unwrap(), &bare_path)
            .unwrap();

        let config = GitRepoConfig {
            worktree: true,
            per_worktree_config: true,
            ..Default::default()
        };

        apply_per_worktree_config(&bare_repo, &config, false).unwrap();

        // Shared config should have core.bare=false and extensions.worktreeConfig=true
        let cfg = bare_repo.config().unwrap();
        assert_eq!(cfg.get_string("core.bare").unwrap(), "false");
        assert_eq!(cfg.get_string("extensions.worktreeConfig").unwrap(), "true");

        // config.worktree should have core.bare=true
        let wt_config_path = bare_path.join("config.worktree");
        assert!(wt_config_path.exists());
        let wt_cfg = git2::Config::open(&wt_config_path).unwrap();
        assert_eq!(wt_cfg.get_string("core.bare").unwrap(), "true");
    }

    #[test]
    fn apply_per_worktree_config_merges_user_entries_with_auto_managed_ones() {
        let (source_td, _source_repo) = create_source_repo();

        let dest_td = TempDir::new().unwrap();
        let bare_path = dest_td.path().join("bare.git");
        let mut builder = git2::build::RepoBuilder::new();
        builder.bare(true);
        let bare_repo = builder
            .clone(source_td.path().to_str().unwrap(), &bare_path)
            .unwrap();

        let mut wt_entries = HashMap::new();
        wt_entries.insert("core.sparseCheckout".to_string(), "true".into());

        let config = GitRepoConfig {
            worktree: true,
            per_worktree_config: true,
            worktree_config: Some(config::GitConfig {
                entries: wt_entries,
            }),
            ..Default::default()
        };

        apply_per_worktree_config(&bare_repo, &config, false).unwrap();

        // config.worktree should have both auto-managed and user entries
        let wt_config_path = bare_path.join("config.worktree");
        let wt_cfg = git2::Config::open(&wt_config_path).unwrap();
        assert_eq!(wt_cfg.get_string("core.bare").unwrap(), "true");
        assert_eq!(wt_cfg.get_string("core.sparseCheckout").unwrap(), "true");
    }

    #[test]
    fn apply_per_worktree_config_noop_when_feature_disabled() {
        let (_td, repo) = create_source_repo();

        let config = GitRepoConfig {
            ..Default::default()
        };

        apply_per_worktree_config(&repo, &config, false).unwrap();

        // Should not have set extensions.worktreeConfig
        let cfg = repo.config().unwrap();
        assert!(cfg.get_string("extensions.worktreeConfig").is_err());
    }

    #[test]
    fn ensure_worktrees_writes_per_worktree_config_for_named_worktree() {
        let (source_td, _source_repo) = create_source_repo();

        let dest_td = TempDir::new().unwrap();
        let bare_path = dest_td.path().join("bare.git");
        let mut builder = git2::build::RepoBuilder::new();
        builder.bare(true);
        let bare_repo = builder
            .clone(source_td.path().to_str().unwrap(), &bare_path)
            .unwrap();

        let mut wt_entries = HashMap::new();
        wt_entries.insert("user.email".to_string(), "dev@example.com".into());

        let mut worktrees = HashMap::new();
        worktrees.insert(
            "dev".to_string(),
            config::WorktreeEntry {
                branch: "develop".to_string(),
                config: Some(config::GitConfig {
                    entries: wt_entries,
                }),
            },
        );

        let config = GitRepoConfig {
            worktree: true,
            per_worktree_config: true,
            worktrees: Some(worktrees),
            ..Default::default()
        };

        let wt_base = bare_path.parent().unwrap();
        ensure_worktrees(&bare_repo, wt_base, &config, false).unwrap();

        // The "dev" worktree should exist
        assert!(wt_base.join("dev").exists());

        // Per-worktree config should be written
        let wt_config_path = bare_path
            .join("worktrees")
            .join("dev")
            .join("config.worktree");
        assert!(wt_config_path.exists());
        let wt_cfg = git2::Config::open(&wt_config_path).unwrap();
        assert_eq!(wt_cfg.get_string("user.email").unwrap(), "dev@example.com");
    }

    // ── Display for EnsureGitRepository ─────────────────────────────────

    #[test]
    fn ensure_git_repository_display_omits_transport_credentials() {
        let config = GitRepoConfig {
            url: "https://github.com/user/repo.git".to_string(),
            ..Default::default()
        };
        let action = EnsureGitRepository::new(
            PathBuf::from("/home/user/repos/repo"),
            config,
            "my-overlay".to_string(),
        );
        let display = format!("{action}");
        assert!(display.contains("/home/user/repos/repo"));
        assert!(!display.contains("https://github.com/user/repo.git"));
        assert!(display.contains(" -> "));
    }

    // ── legacy symlink-only installation migration (#130) ───────────────
    //
    // `Overlay::apply_own` calls `clone_repositories` (and so
    // `EnsureGitRepository::execute`) directly, *before* `Plan::build`
    // classifies anything — this is the actual `over apply` path a legacy
    // install with zero prior XDG state hits, distinct from
    // `materialize::checkout`'s classify-only tests, which only cover
    // `over status`/`over diff`/`--dry-run` previews.

    fn git_config(url: &str) -> GitRepoConfig {
        GitRepoConfig {
            url: url.to_string(),
            ..Default::default()
        }
    }

    fn temp_repository_ctx() -> crate::exec::Ctx {
        use crate::exec::Context;
        use crate::overlays::Repository;
        Context::builder()
            .repository(Repository::new(std::env::temp_dir()))
            .build()
    }

    #[tokio::test]
    async fn execute_preserves_a_legacy_link_without_verified_source_ownership() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();
        let stale_source = dest_td.path().join("stale_source");
        fs::create_dir_all(&stale_source).unwrap();
        let target = dest_td.path().join("checkout");
        symlink::symlink_dir(&stale_source, &target).unwrap();

        let action = EnsureGitRepository::new(
            target.clone(),
            git_config(source_td.path().to_str().unwrap()),
            "ov".to_string(),
        );
        assert!(action.execute(temp_repository_ctx()).await.is_err());
        assert_eq!(fs::read_link(&target).unwrap(), stale_source);
        assert!(!target.join(".git").exists());
    }

    #[tokio::test]
    async fn execute_preserves_foreign_links_without_verified_source_ownership() {
        // The actual shape a legacy `over` install predating rules/checkout
        // produces: every file recursed and symlinked individually
        // (ADR-006), not a single top-level symlink.
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();

        let legacy_source = dest_td.path().join("legacy_source");
        fs::create_dir_all(&legacy_source).unwrap();
        fs::write(legacy_source.join("a.txt"), "a").unwrap();

        let target = dest_td.path().join("checkout");
        fs::create_dir_all(&target).unwrap();
        symlink::symlink_file(legacy_source.join("a.txt"), target.join("a.txt")).unwrap();

        let action = EnsureGitRepository::new(
            target.clone(),
            git_config(source_td.path().to_str().unwrap()),
            "ov".to_string(),
        );
        assert!(action.execute(temp_repository_ctx()).await.is_err());
        assert!(!target.join(".git").exists());
        assert_eq!(
            fs::read_link(target.join("a.txt")).unwrap(),
            legacy_source.join("a.txt")
        );
    }

    #[tokio::test]
    async fn execute_refuses_to_clone_over_real_file() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();
        let target = dest_td.path().join("checkout");
        fs::write(&target, "not from over").unwrap();

        let action = EnsureGitRepository::new(
            target.clone(),
            git_config(source_td.path().to_str().unwrap()),
            "ov".to_string(),
        );
        let result = action.execute(temp_repository_ctx()).await;

        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "not from over");
    }

    #[tokio::test]
    async fn execute_refuses_to_clone_over_dirty_directory() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();

        let legacy_source = dest_td.path().join("legacy_source");
        fs::create_dir_all(&legacy_source).unwrap();
        fs::write(legacy_source.join("a.txt"), "a").unwrap();

        let target = dest_td.path().join("checkout");
        fs::create_dir_all(&target).unwrap();
        symlink::symlink_file(legacy_source.join("a.txt"), target.join("a.txt")).unwrap();
        fs::write(target.join("foreign.txt"), "not from over").unwrap();

        let action = EnsureGitRepository::new(
            target.clone(),
            git_config(source_td.path().to_str().unwrap()),
            "ov".to_string(),
        );
        let result = action.execute(temp_repository_ctx()).await;

        assert!(result.is_err());
        assert!(
            target.join("foreign.txt").exists(),
            "conflicting content must remain untouched"
        );
        assert!(
            target.join("a.txt").is_symlink(),
            "pre-existing symlink must remain untouched"
        );
        assert!(!target.join(".git").exists());
    }

    #[tokio::test]
    async fn execute_dry_run_never_touches_a_legacy_symlink_or_directory() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();
        let stale_source = dest_td.path().join("stale_source");
        fs::create_dir_all(&stale_source).unwrap();
        let target = dest_td.path().join("checkout");
        symlink::symlink_dir(&stale_source, &target).unwrap();

        let action = EnsureGitRepository::new(
            target.clone(),
            git_config(source_td.path().to_str().unwrap()),
            "ov".to_string(),
        );
        let ctx = {
            use crate::exec::Context;
            use crate::overlays::Repository;
            Context::builder()
                .repository(Repository::new(std::env::temp_dir()))
                .dry_run(true)
                .build()
        };
        action.execute(ctx).await.unwrap();

        assert!(
            target.is_symlink(),
            "dry-run must never remove the legacy symlink"
        );
        assert_eq!(fs::read_link(&target).unwrap(), stale_source);
    }

    // ── CloneState::update_bar ──────────────────────────────────────────

    #[test]
    fn update_bar_returns_early_when_total_objects_is_zero() {
        let bar = ProgressBar::hidden();
        let state = CloneState::default();
        // total_objects == 0 → early return
        assert!(state.update_bar(&bar).is_ok());
    }

    #[test]
    fn update_bar_reports_network_receive_progress() {
        let bar = ProgressBar::hidden();
        let state = CloneState {
            stats: CloneStats {
                total_objects: 100,
                indexed_objects: 50,
                received_objects: 75,
                total_deltas: 20,
                indexed_deltas: 10,
                received_bytes: 4096,
            },
            progress: CloneProgress {
                total: 10,
                current: 3,
                path: Some(PathBuf::from("src/main.rs")),
            },
        };
        assert!(state.update_bar(&bar).is_ok());
        // Bar message should contain "net" (network progress)
        // Bar position should have been set
    }

    #[test]
    fn update_bar_reports_delta_resolution_once_all_objects_received() {
        let bar = ProgressBar::hidden();
        let state = CloneState {
            stats: CloneStats {
                total_objects: 100,
                indexed_objects: 100,
                received_objects: 100, // all received
                total_deltas: 50,
                indexed_deltas: 30,
                received_bytes: 8192,
            },
            progress: CloneProgress::default(),
        };
        assert!(state.update_bar(&bar).is_ok());
    }

    #[test]
    fn update_bar_handles_zero_checkout_total_without_dividing_by_zero() {
        let bar = ProgressBar::hidden();
        let state = CloneState {
            stats: CloneStats {
                total_objects: 50,
                indexed_objects: 25,
                received_objects: 30,
                total_deltas: 0,
                indexed_deltas: 0,
                received_bytes: 1024,
            },
            progress: CloneProgress {
                total: 0, // no checkout progress yet
                current: 0,
                path: None,
            },
        };
        assert!(state.update_bar(&bar).is_ok());
    }

    // ── Static progress styles ──────────────────────────────────────────

    #[test]
    fn progress_style_templates_initialize_without_panic() {
        // Dereference lazy statics to ensure they initialize without panic
        let _ = &*CLONE_PROGRESS_STYLE;
    }

    // ── checkout_ref: lightweight tag ────────────────────────────────────

    #[test]
    fn checkout_ref_lightweight_tag_detaches_head_at_tagged_commit() {
        let (source_td, _source_repo) = create_source_repo();
        // Create destination by cloning
        let dest_td = TempDir::new().unwrap();
        let dest_path = dest_td.path().join("repo");
        let dest_repo = git2::build::RepoBuilder::new()
            .clone(source_td.path().to_str().unwrap(), &dest_path)
            .unwrap();

        // Create a lightweight tag in the destination repo
        let head_commit = dest_repo.head().unwrap().peel_to_commit().unwrap();
        dest_repo
            .tag_lightweight("v0.1.0", head_commit.as_object(), false)
            .unwrap();

        let config = GitRepoConfig {
            tag: Some("v0.1.0".to_string()),
            ..Default::default()
        };

        checkout_ref(&dest_repo, &config).unwrap();
        // HEAD should be detached at the tagged commit
        assert!(dest_repo.head_detached().unwrap());
    }

    #[rstest::rstest]
    #[case("missing")]
    #[case("lightweight")]
    #[case("annotated")]
    fn tag_checkout_uses_only_the_tag_namespace(#[case] kind: &str) {
        let (_temp, repo) = create_source_repo();
        let original = repo.head().unwrap().peel_to_commit().unwrap();
        let signature = git2::Signature::now("Test", "test@example.com").unwrap();
        let branch_commit = repo
            .commit(
                None,
                &signature,
                &signature,
                "branch only",
                &original.tree().unwrap(),
                &[&original],
            )
            .unwrap();
        repo.reference(
            "refs/heads/release",
            branch_commit,
            false,
            "branch collision",
        )
        .unwrap();
        match kind {
            "lightweight" => {
                repo.tag_lightweight("release", original.as_object(), false)
                    .unwrap();
            }
            "annotated" => {
                repo.tag(
                    "release",
                    original.as_object(),
                    &signature,
                    "release",
                    false,
                )
                .unwrap();
            }
            _ => {}
        }
        let config: GitRepoConfig = toml::from_str("url = ''\ntag = 'release'\n").unwrap();
        let result = checkout_ref(&repo, &config);
        if kind == "missing" {
            assert!(result.is_err(), "a branch must not satisfy a declared tag");
            assert_eq!(repo.head().unwrap().target(), Some(original.id()));
        } else {
            result.unwrap();
            assert!(repo.head_detached().unwrap());
            assert_eq!(
                repo.head().unwrap().peel_to_commit().unwrap().id(),
                original.id()
            );
        }
    }

    // ── checkout_ref: no tag, no rev (no-op) ────────────────────────────

    #[test]
    fn checkout_ref_without_tag_or_rev_leaves_head_untouched() {
        let (_td, repo) = create_source_repo();
        let config = GitRepoConfig {
            ..Default::default()
        };
        // Should succeed and do nothing
        checkout_ref(&repo, &config).unwrap();
        assert!(!repo.head_detached().unwrap());
    }

    // ── ensure_remotes: verbose paths ───────────────────────────────────

    #[test]
    fn ensure_remotes_verbose_logs_when_adding_new_remote() {
        let (_td, repo) = create_source_repo();
        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            config::RemoteConfig {
                url: "https://github.com/upstream/repo.git".to_string(),
                fetch: None,
                push: None,
                tagopt: None,
                extras: HashMap::new(),
            },
        );
        // Should not panic with verbose=true
        ensure_remotes(&repo, &remotes, true).unwrap();
    }

    // ── ensure_remotes: push refspec ────────────────────────────────────

    #[test]
    fn ensure_remotes_sets_push_refspec_when_specified() {
        let (_td, repo) = create_source_repo();
        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            config::RemoteConfig {
                url: "https://github.com/upstream/repo.git".to_string(),
                fetch: Some("+refs/heads/*:refs/remotes/upstream/*".to_string()),
                push: Some("+refs/heads/*:refs/heads/*".to_string()),
                tagopt: None,
                extras: HashMap::new(),
            },
        );
        ensure_remotes(&repo, &remotes, false).unwrap();

        // Verify push refspec was set
        let remote = repo.find_remote("upstream").unwrap();
        let push_refspecs: Vec<String> = remote
            .push_refspecs()
            .unwrap()
            .into_iter()
            .filter_map(|r| r.ok().flatten())
            .map(|s| s.to_string())
            .collect();
        assert!(push_refspecs.contains(&"+refs/heads/*:refs/heads/*".to_string()));
    }

    #[test]
    fn ensure_remotes_running_twice_does_not_duplicate_push_refspec() {
        let (_td, repo) = create_source_repo();
        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            config::RemoteConfig {
                url: "https://github.com/upstream/repo.git".to_string(),
                fetch: None,
                push: Some("+refs/heads/*:refs/heads/*".to_string()),
                tagopt: None,
                extras: HashMap::new(),
            },
        );
        // Apply twice
        ensure_remotes(&repo, &remotes, false).unwrap();
        ensure_remotes(&repo, &remotes, false).unwrap();

        let remote = repo.find_remote("upstream").unwrap();
        let push_refspecs: Vec<String> = remote
            .push_refspecs()
            .unwrap()
            .into_iter()
            .filter_map(|r| r.ok().flatten())
            .map(|s| s.to_string())
            .collect();
        // Should only have one push refspec, not duplicated
        assert_eq!(
            push_refspecs
                .iter()
                .filter(|s| *s == "+refs/heads/*:refs/heads/*")
                .count(),
            1
        );
    }

    // ── ensure_remotes: tagopt ──────────────────────────────────────────

    #[test]
    fn ensure_remotes_sets_tagopt_config_key() {
        let (_td, repo) = create_source_repo();
        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            config::RemoteConfig {
                url: "https://github.com/upstream/repo.git".to_string(),
                fetch: None,
                push: None,
                tagopt: Some("--no-tags".to_string()),
                extras: HashMap::new(),
            },
        );
        ensure_remotes(&repo, &remotes, false).unwrap();

        // Verify tagopt is set in git config
        let git_cfg = repo.config().unwrap();
        let tagopt = git_cfg.get_string("remote.upstream.tagopt").unwrap();
        assert_eq!(tagopt, "--no-tags");
    }

    // ── ensure_remotes: extras ──────────────────────────────────────────

    #[test]
    fn ensure_remotes_applies_arbitrary_extra_config_keys() {
        let (_td, repo) = create_source_repo();
        let mut extras = HashMap::new();
        extras.insert("prune".to_string(), "true".to_string());
        extras.insert("skipDefaultUpdate".to_string(), "true".to_string());

        let mut remotes = HashMap::new();
        remotes.insert(
            "upstream".to_string(),
            config::RemoteConfig {
                url: "https://github.com/upstream/repo.git".to_string(),
                fetch: None,
                push: None,
                tagopt: None,
                extras,
            },
        );
        ensure_remotes(&repo, &remotes, false).unwrap();

        let git_cfg = repo.config().unwrap();
        assert_eq!(git_cfg.get_string("remote.upstream.prune").unwrap(), "true");
        assert_eq!(
            git_cfg
                .get_string("remote.upstream.skipDefaultUpdate")
                .unwrap(),
            "true"
        );
    }

    // ── apply_git_config: verbose ───────────────────────────────────────

    #[test]
    fn apply_git_config_verbose_logs_set_entries() {
        let (_td, repo) = create_source_repo();
        let mut entries = HashMap::new();
        entries.insert("user.name".to_string(), "Verbose Test".to_string());
        apply_git_config(&repo, &entries, true).unwrap();
        let cfg = repo.config().unwrap();
        assert_eq!(cfg.get_string("user.name").unwrap(), "Verbose Test");
    }

    // ── apply_per_worktree_config: verbose ──────────────────────────────

    #[test]
    fn apply_per_worktree_config_verbose_does_not_panic() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();
        let bare_path = dest_td.path().join("bare.git");
        let mut builder = git2::build::RepoBuilder::new();
        builder.bare(true);
        let bare_repo = builder
            .clone(source_td.path().to_str().unwrap(), &bare_path)
            .unwrap();

        let config = GitRepoConfig {
            worktree: true,
            per_worktree_config: true,
            ..Default::default()
        };
        // Should not panic with verbose=true
        apply_per_worktree_config(&bare_repo, &config, true).unwrap();
    }

    // ── create_worktree: branch not found ───────────────────────────────

    #[test]
    fn create_worktree_errors_when_branch_does_not_exist() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();
        let bare_path = dest_td.path().join("bare.git");
        let mut builder = git2::build::RepoBuilder::new();
        builder.bare(true);
        let bare_repo = builder
            .clone(source_td.path().to_str().unwrap(), &bare_path)
            .unwrap();

        let wt_path = dest_td.path().join("nonexistent-branch-wt");
        let result = create_worktree(&bare_repo, "my-wt", "nonexistent-branch", &wt_path, false);
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("nonexistent-branch"),
            "Error should mention the branch name: {err_msg}"
        );
    }

    // ── create_worktree: verbose ────────────────────────────────────────

    #[test]
    fn create_worktree_verbose_creates_worktree_from_remote_tracking_branch() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();
        let bare_path = dest_td.path().join("bare.git");
        let mut builder = git2::build::RepoBuilder::new();
        builder.bare(true);
        let bare_repo = builder
            .clone(source_td.path().to_str().unwrap(), &bare_path)
            .unwrap();

        let wt_path = dest_td.path().join("develop-wt");
        // "develop" branch should exist from the source repo
        create_worktree(&bare_repo, "dev", "develop", &wt_path, true).unwrap();
        assert!(wt_path.exists());
    }

    // ── detect_default_branch: fallback paths ───────────────────────────

    #[test]
    fn detect_default_branch_falls_back_to_main_when_no_head_or_origin_refs() {
        // Create a bare repo with no HEAD and no origin refs
        let td = TempDir::new().unwrap();
        let bare_path = td.path().join("empty.git");
        let repo = git2::Repository::init_bare(&bare_path).unwrap();
        // No commits, no HEAD, no origin refs → should fallback to "main"
        let branch = detect_default_branch(&repo).unwrap();
        assert_eq!(branch, "main");
    }

    #[test]
    fn detect_default_branch_reads_branch_from_origin_head_symbolic_ref() {
        // Bare repo with no commits (HEAD is unborn) but with a symbolic
        // `refs/remotes/origin/HEAD` ref, as set up by `git clone --bare` or
        // `git remote set-head`.
        let td = TempDir::new().unwrap();
        let bare_path = td.path().join("empty.git");
        let repo = git2::Repository::init_bare(&bare_path).unwrap();
        repo.reference_symbolic(
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/develop",
            false,
            "test",
        )
        .unwrap();

        let branch = detect_default_branch(&repo).unwrap();
        assert_eq!(branch, "develop");
    }

    // ── ensure_worktrees: idempotent (worktree already exists) ──────────

    #[test]
    fn ensure_worktrees_idempotent_when_default_branch_worktree_already_exists() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();
        let bare_path = dest_td.path().join("bare.git");
        let mut builder = git2::build::RepoBuilder::new();
        builder.bare(true);
        let bare_repo = builder
            .clone(source_td.path().to_str().unwrap(), &bare_path)
            .unwrap();

        let config = GitRepoConfig {
            worktree: true,
            per_worktree_config: true,
            ..Default::default()
        };

        let wt_base = bare_path.parent().unwrap();
        // First call: creates the default worktree
        ensure_worktrees(&bare_repo, wt_base, &config, false).unwrap();
        // Second call: should be idempotent (worktree already exists)
        ensure_worktrees(&bare_repo, wt_base, &config, false).unwrap();
    }

    #[test]
    fn ensure_worktrees_idempotent_when_named_worktree_already_exists() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();
        let bare_path = dest_td.path().join("bare.git");
        let mut builder = git2::build::RepoBuilder::new();
        builder.bare(true);
        let bare_repo = builder
            .clone(source_td.path().to_str().unwrap(), &bare_path)
            .unwrap();

        let mut worktrees = HashMap::new();
        worktrees.insert(
            "dev".to_string(),
            config::WorktreeEntry {
                branch: "develop".to_string(),
                config: None,
            },
        );

        let config = GitRepoConfig {
            worktree: true,
            per_worktree_config: true,
            worktrees: Some(worktrees.clone()),
            ..Default::default()
        };

        let wt_base = bare_path.parent().unwrap();
        // First call: creates worktrees
        ensure_worktrees(&bare_repo, wt_base, &config, false).unwrap();
        // Second call: named worktree already exists → skip
        ensure_worktrees(&bare_repo, wt_base, &config, false).unwrap();
    }

    // ── clone function ──────────────────────────────────────────────────

    #[tokio::test]
    async fn clone_local_repo_creates_checkout_and_emits_progress_messages() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();
        let dest_path = dest_td.path().join("cloned");

        let (tx, mut rx) = tokio::sync::mpsc::channel::<CloneMessage>(32);

        // Pass the local path directly rather than synthesizing a `file://`
        // URL: naively prepending `file://` to a Windows path (backslashes,
        // drive letter, no leading slash) produces an invalid URI that
        // libgit2 rejects. A plain local path is accepted on every platform.
        let url = source_td.path().to_string_lossy().to_string();
        let dst = dest_path.clone();
        let result =
            tokio::task::spawn_blocking(move || clone(&url, &dst, None, false, false, &tx))
                .await
                .unwrap();

        assert!(result.is_ok(), "clone failed: {:?}", result.err());
        assert!(dest_path.join(".git").exists());

        // Should have received at least some progress messages
        let mut count = 0;
        while rx.try_recv().is_ok() {
            count += 1;
        }
        assert!(count > 0, "Expected to receive clone progress messages");
    }

    #[tokio::test]
    async fn clone_local_repo_bare_creates_head_at_repo_root() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();
        let dest_path = dest_td.path().join("cloned.git");

        let (tx, _rx) = tokio::sync::mpsc::channel::<CloneMessage>(32);

        let url = source_td.path().to_string_lossy().to_string();
        let dst = dest_path.clone();
        let result = tokio::task::spawn_blocking(move || clone(&url, &dst, None, true, false, &tx))
            .await
            .unwrap();

        assert!(result.is_ok());
        // Bare repos have HEAD directly, not in .git/
        assert!(dest_path.join("HEAD").exists());
    }

    #[tokio::test]
    async fn clone_local_repo_checks_out_specified_branch() {
        let (source_td, _source_repo) = create_source_repo();
        let dest_td = TempDir::new().unwrap();
        let dest_path = dest_td.path().join("cloned");

        let (tx, _rx) = tokio::sync::mpsc::channel::<CloneMessage>(32);

        let url = source_td.path().to_string_lossy().to_string();
        let dst = dest_path.clone();
        let result = tokio::task::spawn_blocking(move || {
            clone(&url, &dst, Some("develop"), false, false, &tx)
        })
        .await
        .unwrap();

        assert!(result.is_ok());
        let repo = result.unwrap();
        let head = repo.head().unwrap();
        assert_eq!(head.shorthand().unwrap(), "develop");
    }

    fn add_local_submodule(repo: &Repository, source: &Path, path: &str) {
        let mut submodule = repo
            .submodule(source.to_str().unwrap(), Path::new(path), true)
            .unwrap();
        submodule.clone(None).unwrap();
        submodule.add_finalize().unwrap();
        let mut index = repo.index().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let parent = repo.head().unwrap().peel_to_commit().unwrap();
        let sig = git2::Signature::now("Test", "test@test.com").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "add submodule", &tree, &[&parent])
            .unwrap();
    }

    #[rstest::rstest]
    #[case::recursive_checkout(true, false)]
    #[case::ordinary_checkout(false, false)]
    #[case::bare_clone(true, true)]
    fn clone_initializes_two_submodule_levels_only_when_requested_for_a_non_bare_repo(
        #[case] recurse: bool,
        #[case] bare: bool,
    ) {
        let (leaf_dir, leaf) = create_source_repo();
        let (middle_dir, middle) = create_source_repo();
        add_local_submodule(&middle, leaf_dir.path(), "nested");
        let (source_dir, source) = create_source_repo();
        add_local_submodule(&source, middle_dir.path(), "dependency");
        let destination = TempDir::new().unwrap();
        let path = destination.path().join("clone");
        let (tx, rx) = mpsc::channel(32);
        // Progress delivery must not block a synchronous clone without a UI consumer.
        drop(rx);

        let cloned = clone(
            source_dir.path().to_str().unwrap(),
            &path,
            None,
            bare,
            recurse,
            &tx,
        )
        .unwrap();

        assert_eq!(cloned.is_bare(), bare);
        if recurse && !bare {
            for (relative, expected) in [("dependency", &middle), ("dependency/nested", &leaf)] {
                // Opening the exact checkout prevents discovery of an ancestor repo hiding a missing submodule.
                let checkout = Repository::open(path.join(relative)).unwrap();
                assert_eq!(
                    checkout.head().unwrap().target(),
                    expected.head().unwrap().target()
                );
                assert_eq!(
                    fs::read(path.join(relative).join("README.md")).unwrap(),
                    b"# Test"
                );
            }
        } else {
            assert!(!path.join("dependency/README.md").exists());
            assert!(!path.join("dependency/nested/README.md").exists());
        }
    }

    // ── update_submodules (repo without submodules) ─────────────────────

    #[test]
    fn update_submodules_succeeds_when_repo_has_no_submodules() {
        let (_td, repo) = create_source_repo();
        // Should succeed with no submodules
        update_submodules(&repo).unwrap();
    }

    // ── apply_config_to_file ────────────────────────────────────────────

    #[test]
    fn apply_config_to_file_creates_file_and_writes_entries() {
        let td = TempDir::new().unwrap();
        let config_path = td.path().join("config.worktree");
        let mut entries = HashMap::new();
        entries.insert("core.autocrlf".to_string(), "false".to_string());
        entries.insert("user.name".to_string(), "File Test".to_string());

        apply_config_to_file(&config_path, &entries, false).unwrap();

        let cfg = git2::Config::open(&config_path).unwrap();
        assert_eq!(cfg.get_string("core.autocrlf").unwrap(), "false");
        assert_eq!(cfg.get_string("user.name").unwrap(), "File Test");
    }

    #[test]
    fn apply_config_to_file_verbose_does_not_panic() {
        let td = TempDir::new().unwrap();
        let config_path = td.path().join("config.worktree");
        let mut entries = HashMap::new();
        entries.insert("user.name".to_string(), "Verbose".to_string());

        apply_config_to_file(&config_path, &entries, true).unwrap();
    }
}
